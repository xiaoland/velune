using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

public sealed partial class WorkspaceWindow
{
    CommandPalette? palette;

    static readonly (SettingsPage Page, string Name, string English)[] settingsPages =
    [
        (SettingsPage.General, L10n.Text("通用"), "General"),
        (SettingsPage.Providers, L10n.Text("AI提供商"), "AI Providers"),
        (SettingsPage.Routes, L10n.Text("模型路由"), "Model Routes"),
        (SettingsPage.Environments, L10n.Text("运行环境"), "Runtime Environments"),
        (SettingsPage.Runtimes, L10n.Text("代理"), "Agents"),
        (SettingsPage.Devices, L10n.Text("设备"), "Devices"),
    ];

    internal void RunCommand(Command command) => Run(command);

    internal bool CanRun(Command command)
    {
        var view = FocusedView;
        var model = view?.Model;
        var composing = view?.Composing == true;
        return command switch
        {
            Command.Attach => composing && model!.Busy == false,
            Command.ChooseRuntime => composing && model!.ExecutionAgents.Any(),
            Command.ChooseModel => composing && model!.Next.Length > 0,
            Command.ChooseEffort => composing && model!.NextTurn.Efforts.Length > 0,
            Command.ChoosePermission => composing && model!.NextTurn.PermissionModes.Length > 0,
            Command.Continue => composing && model!.Submission.CanResume,
            Command.CompactContext => model is { CanCompact: true },
            Command.Stop => model is { CanCancel: true, Busy: false },
            Command.FocusTranscript => view != null,
            Command.CloseTab or Command.Rename => Editor.Focused.Selected != null,
            Command.ReopenClosedTab => Editor.CanReopenClosed,
            Command.GlobalShow or Command.GlobalNewConversation => false,
            _ => true,
        };
    }

    internal string CommandTitle(Command command) =>
        command == Command.Stop && FocusedView is { } view ? view.Model.StopTitle : Commands.Table[command].Name;

    void ShowPalette(PaletteMode mode)
    {
        palette ??= new CommandPalette(PaletteItems, FocusComposer);
        if (Root.XamlRoot != null)
        {
            palette.Show(mode, Root.XamlRoot);
        }
    }

    List<PaletteItem> PaletteItems(PaletteMode mode)
    {
        var view = FocusedView;
        switch (mode)
        {
            case PaletteMode.Commands:
                var items = Commands.Table
                    .Where(entry => !Commands.IsGlobal(entry.Key) && entry.Key != Command.CommandPalette)
                    .Select(entry => new PaletteItem("command:" + entry.Key, CommandTitle(entry.Key), _ => Run(entry.Key),
                        Detail: entry.Key == Command.Stop ? view?.Model.StopHelp : null,
                        Shortcut: Commands.Shortcut(entry.Key), Enabled: CanRun(entry.Key), Aliases: Commands.SearchTerms(entry.Key)))
                    .ToList();
                foreach (var (page, name, english) in settingsPages)
                {
                    items.Add(new PaletteItem("settings:" + page, L10n.Text("设置：{value}", name), _ => OpenSettings(page), L10n.Text("设置"), Aliases: ["Settings: " + english, "preferences"]));
                }
                if (view?.HasQueued == true)
                {
                    items.Add(new PaletteItem("queue:last", L10n.Text("编辑最后一条排队消息"), _ => view.TakeLastQueued(), L10n.Text("输入区"), "Alt+↑", Aliases: ["Edit Last Queued Message", "queue"]));
                }
                return items;
            case PaletteMode.Conversations:
                var listing = Listing;
                return [.. listing.Conversations.Where(listed => !listed.Archived).Select(listed =>
                {
                    var summary = listed.Conversation;
                    var active = listing.Active.GetValueOrDefault(summary.Id);
                    var state = active?.NeedsAttention == true ? L10n.Text("等待回应")
                        : active?.Running == true ? L10n.Text("运行中")
                        : listed.Unread ? listed.Failed ? L10n.Text("失败") : L10n.Text("未读") : null;
                    var where = listed.Project ?? summary.Cwd;
                    var detail = string.Join(" · ", new[] { where is { Length: > 0 } ? Listing.LastPart(where) : null, state }.OfType<string>());
                    var target = new Target(summary.RuntimeId, summary.Id, summary.Title.DisplayTitle());
                    return new PaletteItem("conversation:" + summary.Id, summary.Title.DisplayTitle(), newTab =>
                    {
                        Open(target, newTab ? Opening.NewTab : Opening.CurrentTab);
                        FocusComposer();
                    }, detail.Length > 0 ? detail : null);
                })];
            default:
                return view?.ChoiceItems(mode) ?? [];
        }
    }

    void GoToNextAttention()
    {
        if (FocusedView is { } view && view.Model.Interaction != null)
        {
            view.FocusInteraction();
            return;
        }
        var listing = Listing;
        var shown = ShownID;
        var waiting = listing.Active.Values.Where(active => active.NeedsAttention && active.ConversationId != shown).ToList();
        var candidates = listing.Conversations.Where(listed => listed.Conversation.Id != shown && listed.Conversation.ParentConversationId == null).ToList();
        static long Updated(ListedConversation conversation) => conversation.Conversation.UpdatedAtUnixMs ?? 0;
        Target? next = null;
        var asks = false;
        if (waiting.Count > 0)
        {
            var ids = waiting.Select(active => active.ConversationId).ToHashSet();
            var shownWaiting = candidates.Where(candidate => ids.Contains(candidate.Conversation.Id)).OrderByDescending(Updated).FirstOrDefault();
            next = shownWaiting != null
                ? new Target(shownWaiting.Conversation.RuntimeId, shownWaiting.Conversation.Id, shownWaiting.Conversation.Title.DisplayTitle())
                : new Target(waiting[0].ContextRuntimeId, waiting[0].ConversationId, "");
            asks = true;
        }
        else if ((candidates.Where(listed => listed.Unread && !listed.Failed).OrderByDescending(Updated).FirstOrDefault()
            ?? candidates.Where(listed => listed.Unread && listed.Failed).OrderByDescending(Updated).FirstOrDefault()) is { } ended)
        {
            next = new Target(ended.Conversation.RuntimeId, ended.Conversation.Id, ended.Conversation.Title.DisplayTitle());
        }
        if (next == null)
        {
            return;
        }
        Open(next, Opening.CurrentTab);
        FocusAttention(asks);
    }

    internal void FocusAttention(bool asks)
    {
        if (asks && FocusedView is { } view)
        {
            view.FocusInteractionWhenShown();
        }
        else
        {
            FocusComposer();
        }
    }

    async void ShowShortcutHelp()
    {
        var panel = new StackPanel { Spacing = 2, MinWidth = 480 };
        void Section(string title, IEnumerable<(string Keys, string What)> rows)
        {
            panel.Children.Add(new TextBlock { Text = title, Style = Ui.Style("BodyStrongTextBlockStyle"), Margin = new Thickness(0, panel.Children.Count == 0 ? 0 : 12, 0, 4) });
            foreach (var (keys, what) in rows)
            {
                var row = new Grid { ColumnSpacing = 16 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(150) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.Children.Add(new TextBlock { Text = keys, Style = Ui.Style("SecondaryTextStyle") });
                var text = new TextBlock { Text = what, TextWrapping = TextWrapping.Wrap };
                Grid.SetColumn(text, 1);
                row.Children.Add(text);
                panel.Children.Add(row);
            }
        }
        var commands = Commands;
        Section(L10n.Text("命令"), Commands.Table.Where(entry => commands.Shortcut(entry.Key).Length > 0).Select(entry => (commands.Shortcut(entry.Key), entry.Value.Name)));
        Section(L10n.Text("输入区"), new[]
        {
            (commands.SendKey, L10n.Text("发送；运行中加入发送队列")),
            (commands.SteerKey, L10n.Text("插入本轮；代理不支持时加入队列")),
            (commands.NewLineKey, L10n.Text("换行")),
            ("Alt+↑", L10n.Text("编辑最后一条排队消息")),
            ("/", L10n.Text("Velune 命令")),
            ("@", L10n.Text("工作目录中的文件")),
            ("Esc", L10n.Text("关闭候选列表，或停止当前生成。正在停止并提供强制结束时，再按 Esc 可强制结束")),
        });
        Section(L10n.Text("命令面板"), new[] { ("↑ ↓", L10n.Text("选择")), ("Enter", L10n.Text("执行")), ("Ctrl+Enter", L10n.Text("在新标签页打开会话")), ("Esc", L10n.Text("关闭")) });
        Section(L10n.Text("审批与提问卡片"), new[]
        {
            ("1–9", L10n.Text("选择对应的选项")),
            ("Ctrl+Backspace", L10n.Text("取消请求")),
            ("Enter", L10n.Text("回答完毕后提交提问")),
            ("Tab", L10n.Text("在字段之间移动")),
            ("Esc", L10n.Text("回到输入区")),
        });
        Section(L10n.Text("消息列表"), new[]
        {
            ("↑ ↓", L10n.Text("在消息之间移动")),
            ("Alt+↑ ↓", L10n.Text("在用户消息之间跳转")),
            ("Home End", L10n.Text("第一条、最后一条")),
            ("Enter Space", L10n.Text("展开或收起工作过程")),
            ("Ctrl+C", L10n.Text("拷贝所选消息")),
            ("Ctrl+Shift+C", L10n.Text("拷贝其中最后一个代码块")),
            ("E", L10n.Text("编辑所选的用户消息")),
        });
        Section(L10n.Text("会话列表"), new[] { ("↑ ↓", L10n.Text("选择并打开会话")), ("F2", L10n.Text("重命名")), ("Delete", L10n.Text("删除，需确认")), (L10n.Text("输入文字"), L10n.Text("转到搜索框")) });
        var dialog = new ContentDialog
        {
            Title = L10n.Text("快捷键速查"),
            Content = new ScrollViewer { Content = panel, MaxHeight = 520, Padding = new Thickness(0, 0, 16, 0) },
            CloseButtonText = L10n.Text("完成"),
            SecondaryButtonText = L10n.Text("更改快捷键…"),
            DefaultButton = ContentDialogButton.Close,
        };
        if (await ShowDialog(dialog) == ContentDialogResult.Secondary)
        {
            Shell.OpenSettings(SettingsPage.General);
        }
    }
}
