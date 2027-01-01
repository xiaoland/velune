using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

public sealed partial class ConversationView
{
    (string Directory, string? Branch, string? LastTurn)? branch;
    bool readingBranch;

    sealed record StatusItem(StatusLineItem Item, string Label, string Shown, string Detail);

    List<StatusItem> StatusItems()
    {
        var items = new List<StatusItem>();
        if (Model.Snapshot is not { } snapshot)
        {
            return items;
        }
        var remaining = Model.Configuration.Usage == UsageDisplay.Remaining;
        var contextRemaining = Model.Configuration.ContextUsage == UsageDisplay.Remaining;
        var usage = snapshot.Usage;
        if (usage.ContextTokens is { } context)
        {
            if (usage.ContextWindow is { } window and > 0)
            {
                var used = Math.Clamp(100.0 * context / window, 0, 100);
                items.Add(new(StatusLineItem.ContextUsage, L10n.Text("上下文"),
                    contextRemaining ? L10n.Text("上下文剩余 {value}%", (100 - used).ToString("0")) : L10n.Text("上下文 {value}%", used.ToString("0")),
                    contextRemaining ? L10n.Text("上下文剩余 {0} / {1} token。", Count(window > context ? window - context : 0), Count(window)) : L10n.Text("上下文占用 {0} / {1} token。", Count(context), Count(window))));
            }
            else
            {
                items.Add(new(StatusLineItem.ContextUsage, L10n.Text("上下文"), L10n.Text("上下文 {value}", Count(context)), L10n.Text("模型的上下文窗口未知，只显示最近一次请求的 token 数。")));
            }
        }
        if (usage.SessionTokens is { } tokens)
        {
            items.Add(new(StatusLineItem.SessionTokens, usage.TokensComplete ? L10n.Text("本会话累计") : L10n.Text("本会话已知用量"),
                usage.TokensComplete ? L10n.Text("{value} 个 token", Count(tokens)) : L10n.Text("已知 {value} token", Count(tokens)),
                L10n.Text("本会话记录的输入与输出 token。")));
        }
        if (snapshot.Conversation.Cwd is { Length: > 0 } cwd)
        {
            var shownBranch = branch is { } known && known.Directory == cwd ? known.Branch : null;
            items.Add(new(StatusLineItem.WorkingDirectory, L10n.Text("工作目录"),
                Listing.LastPart(cwd) + (shownBranch != null ? " · " + shownBranch : ""),
                shownBranch != null ? L10n.Text("{0}，分支 {1}", cwd, shownBranch) : cwd));
            ReadBranch(cwd, snapshot.TranscriptTurns.LastOrDefault()?.Id);
        }
        if (usage.RateLimits.Length > 0)
        {
            var limits = usage.RateLimits.Select(limit =>
                (limit.WindowMinutes is { } minutes ? Period(minutes) + " " : "") + (remaining ? L10n.Text("剩余 {value}%", 100 - Math.Min(limit.UsedPercent, 100)) : $"{limit.UsedPercent}%"));
            items.Add(new(StatusLineItem.RateLimits, L10n.Text("账户额度"), string.Join(" · ", limits), L10n.Text("代理最近报告的账户用量限额。")));
        }
        if (usage.SessionCostMicroUsd is { } cost)
        {
            var amount = $"${cost / 1_000_000.0:0.00####}";
            items.Add(new(StatusLineItem.SessionCost, usage.CostComplete ? L10n.Text("费用估算") : L10n.Text("已知部分的费用估算"),
                usage.CostComplete ? amount : L10n.Text("已知 {value}", amount), L10n.Text("代理按其价格表估算的本会话费用；经网关或订阅时不代表实际计费。")));
        }
        return items;
    }

    void RenderStatus()
    {
        var items = StatusItems();
        var kept = items.Where(item => Model.Configuration.StatusLine.Contains(item.Item)).ToList();
        StatusText.Text = string.Join("  ", kept.Select(item => item.Shown));
        StatusButton.Visibility = Visible(items.Count > 0);
        if (kept.Count == 0 && items.Count > 0)
        {
            StatusText.Text = L10n.Text("状态");
        }
        ToolTipService.SetToolTip(StatusButton, kept.Count > 0
            ? string.Join("\n", kept.Select(item => L10n.Text("{0}：{1}", item.Label, item.Detail))) + "\n" + L10n.Text("点按查看全部状态。")
            : L10n.Text("点按查看会话状态。"));
    }

    void ShowStatus()
    {
        var panel = new StackPanel { Spacing = 10, MinWidth = 260, MaxWidth = 360 };
        foreach (var item in StatusItems())
        {
            var lines = new StackPanel { Spacing = 2 };
            lines.Children.Add(Ui.Text(L10n.Text("{0}：{1}", item.Label, item.Shown), "BodyStrongTextBlockStyle"));
            lines.Children.Add(Ui.Muted(item.Detail));
            panel.Children.Add(lines);
        }
        panel.Children.Add(Ui.Muted(L10n.Text("在设置的“通用”中选择常驻显示的项。")));
        new Flyout { Content = panel, Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.Top }.ShowAt(StatusButton);
    }

    async void ReadBranch(string cwd, string? lastTurn)
    {
        if (readingBranch || (branch is { } known && known.Directory == cwd && known.LastTurn == lastTurn) || Model.Snapshot is not { } snapshot)
        {
            return;
        }
        readingBranch = true;
        try
        {
            var changes = await Model.WorkingChanges(snapshot.ContextRuntimeId, snapshot.Conversation.Id);
            branch = (cwd, changes.Branch, lastTurn);
            RenderStatus();
        }
        catch (Exception)
        {
            branch = (cwd, null, lastTurn);
        }
        readingBranch = false;
    }

    static string Period(ulong minutes) =>
        minutes % 1440 == 0 ? L10n.Text("{value} 天", minutes / 1440) : minutes % 60 == 0 ? L10n.Text("{value} 小时", minutes / 60) : L10n.Text("{value} 分钟", minutes);

    static string Count(ulong count) => TokenCount.Format(count);
}
