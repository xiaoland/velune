using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Velune;

sealed partial class LibraryWindow
{
    static readonly string[] Efforts = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

    StackPanel enabledRows = new();
    TextBlock formError = Ui.Error();
    Button save = new();
    Button revert = new();
    int shownDetail;

    void ShowDetail()
    {
        var shown = ++shownDetail;
        if (!Equals(chosen, noticed))
        {
            notice.IsOpen = false;
        }
        if (chosen is UnmanagedRuntimeResource entry)
        {
            ShowOther(entry, shown);
            return;
        }
        if (chosen is not string key)
        {
            detail.Content = Placeholder(Kinds.First(entry => entry.Kind == kind).Name);
            return;
        }
        if (Library.Drafts.TryGetValue(key, out var draft) && (draft.Dirty || draft.Id.Length == 0))
        {
            ShowDraft(draft);
            return;
        }
        ShowSaved(key, shown);
    }

    static TextBlock Placeholder(string kindName) => new()
    {
        Text = L10n.Text("选择左侧的{value}，或用＋新建。", kindName),
        Style = Ui.Style("SecondaryTextStyle"),
        Margin = new Thickness(24),
        TextWrapping = TextWrapping.Wrap,
    };

    async void ShowSaved(string id, int shown)
    {
        try
        {
            var template = await Task.Run(() => App.ReadResourceTemplate(id));
            if (shown != shownDetail || closed)
            {
                return;
            }
            var draft = Draft.From(template);
            Library.Drafts[id] = draft;
            ShowDraft(draft);
        }
        catch (Exception failure)
        {
            if (closed)
            {
                return;
            }
            Problems.Report(L10n.Text("读取资源"), failure);
            detail.Content = new TextBlock { Text = L10n.Text("读取失败，详见问题。"), Margin = new Thickness(24), Style = Ui.Style("SecondaryTextStyle") };
        }
    }

    void ShowDraft(Draft draft)
    {
        var panel = new StackPanel { Spacing = 16, Padding = new Thickness(24, 16, 24, 24), MaxWidth = 760, HorizontalAlignment = HorizontalAlignment.Left };
        void Touched()
        {
            if (!draft.Dirty)
            {
                draft.Dirty = true;
                ShowList();
            }
            ShowSaveState(draft);
        }
        var name = new TextBox { Header = L10n.Text("名称"), Text = draft.Name };
        name.TextChanged += (_, _) =>
        {
            draft.Name = name.Text;
            Touched();
        };
        panel.Children.Add(Ui.Field(name, draft.Kind == RuntimeResourceKind.UserInstructions
            ? L10n.Text("只在资源库中区分各份指令。")
            : L10n.Text("用作原生文件名或服务器名：只能含字母、数字、-、_、.，不超过 64 个字符。")));
        panel.Children.Add(Editor(draft, Touched, readOnly: false));
        formError = Ui.Error();
        panel.Children.Add(formError);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        save = new Button { Content = L10n.Text("保存"), Style = Ui.Style("AccentButtonStyle") };
        save.Click += (_, _) => Save();
        revert = new Button { Content = L10n.Text("还原") };
        revert.Click += (_, _) => Revert();
        actions.Children.Add(save);
        actions.Children.Add(revert);
        actions.Children.Add(new TextBlock { Text = L10n.Text("保存后同步到已启用的代理"), Style = Ui.Style("SecondaryTextStyle"), VerticalAlignment = VerticalAlignment.Center });
        panel.Children.Add(actions);
        ShowSaveState(draft);

        var enabledHeader = new Grid { Margin = new Thickness(0, 8, 0, 0) };
        enabledHeader.Children.Add(Ui.Text(L10n.Text("启用于"), "BodyStrongTextBlockStyle"));
        var all = new Button { Content = L10n.Text("全部启用"), HorizontalAlignment = HorizontalAlignment.Right };
        all.Click += (_, _) => EnableAll();
        enabledHeader.Children.Add(all);
        panel.Children.Add(enabledHeader);
        enabledRows = new StackPanel { Spacing = 8 };
        panel.Children.Add(enabledRows);
        panel.Children.Add(Ui.Muted(L10n.Text("启用时写入的是已保存的内容。有任务执行期间不能更改启用状态；保存的修改会在“待同步”的代理上稍后重试。")));
        panel.Children.Add(Ui.Muted(EffectNote));
        detail.Content = panel;
        ShowEnabled();
    }

    void ShowSaveState(Draft draft)
    {
        save.IsEnabled = !busy && (draft.Dirty || draft.Id.Length == 0);
        revert.IsEnabled = !busy && draft.Dirty && draft.Id.Length > 0;
    }

    void Revert()
    {
        if (chosen is string key && Chosen is { Id.Length: > 0 } draft)
        {
            Library.Drafts.Remove(key);
            ShowList();
            ShowSaved(draft.Id, ++shownDetail);
        }
    }

    async void Save()
    {
        if (chosen is not string key || Chosen is not { } draft)
        {
            return;
        }
        ResourceTemplate template;
        try
        {
            template = draft.Template();
        }
        catch (FormatException wrong)
        {
            Ui.Show(formError, wrong.Message);
            return;
        }
        Ui.Show(formError, "");
        ResourceSaveResult? result;
        busy = true;
        ShowActions();
        ShowSaveState(draft);
        try
        {
            result = await Task.Run(() => App.SaveResourceTemplate(template));
        }
        catch (Exception failure)
        {
            if (closed)
            {
                return;
            }
            Problems.Report(L10n.Text("保存资源“{value}”", template.Name), failure);
            Ui.Show(formError, Core.Describe(failure));
            return;
        }
        finally
        {
            busy = false;
            if (!closed)
            {
                ShowActions();
                ShowSaveState(draft);
            }
        }
        Library.Drafts.Remove(key);
        draft.Id = result.Summary.Id;
        draft.Dirty = false;
        Library.Drafts[draft.Id] = draft;
        if (closed)
        {
            return;
        }
        chosen = draft.Id;
        Report(L10n.Text("已保存。"), L10n.Text("已保存，但以下代理未能同步："), result.Reports);
        Reload(keepDetail: true);
        ShowDraft(draft);
    }

    void Report(string lead, string failedLead, IEnumerable<TemplateApplyReport> reports)
    {
        var lines = new List<string>();
        var failed = false;
        foreach (var report in reports)
        {
            var runtime = RuntimeName(report.RuntimeId);
            var outcome = report.Outcome switch
            {
                TemplateApplyOutcome.Create => L10n.Text("已写入"),
                TemplateApplyOutcome.Update => L10n.Text("已更新"),
                TemplateApplyOutcome.Unchanged => L10n.Text("无变化"),
                TemplateApplyOutcome.Conflict => L10n.Text("有同名的原生内容，未写入"),
                TemplateApplyOutcome.Skipped skipped => L10n.Text("跳过：{value}", L10n.Diagnostic(skipped.Reason)),
                TemplateApplyOutcome.Failed failure => L10n.Text("失败：{value}", L10n.Diagnostic(failure.Reason)),
                TemplateApplyOutcome.Partial partial => string.Join(L10n.Text("；"),
                    new[] { L10n.Diagnostic(partial.Failure.Message) }.Concat(report.Files.Select(FileEffect))),
                TemplateApplyOutcome.NotAttempted => L10n.Text("尚未尝试"),
                _ => "",
            };
            if (report.Outcome is TemplateApplyOutcome.Failed or TemplateApplyOutcome.Skipped
                or TemplateApplyOutcome.Partial or TemplateApplyOutcome.NotAttempted or TemplateApplyOutcome.Conflict)
            {
                failed = true;
                Problems.Report(L10n.Text("同步到“{value}”", runtime), outcome);
            }
            lines.Add(L10n.Text("{0}：{1}", runtime, outcome) + (report.Notes.Length > 0 ? L10n.Text("（{value}）", string.Join(L10n.Text("；"), report.Notes.Select(L10n.Diagnostic))) : ""));
        }
        noticed = chosen;
        notice.Severity = failed ? InfoBarSeverity.Warning : InfoBarSeverity.Success;
        Ui.Show(notice, lines.Count > 0 ? (failed ? failedLead : lead) + "\n" + string.Join("\n", lines) + (failed ? "" : "\n" + EffectNote) : lead);
    }

    static string FileEffect(ResourceFileResult file) => L10n.Text("{0}（{1}）", file.Key.Path, file.Effect switch
    {
        ResourceFileEffect.Written => L10n.Text("已写入"),
        ResourceFileEffect.Removed => L10n.Text("已移除"),
        ResourceFileEffect.AlreadySatisfied => L10n.Text("已符合"),
        ResourceFileEffect.Rejected => L10n.Text("失败"),
        ResourceFileEffect.Unknown => L10n.Text("待核对"),
        ResourceFileEffect.NotAttempted => L10n.Text("尚未尝试"),
        _ => "",
    });

    void ShowEnabled()
    {
        enabledRows.Children.Clear();
        if (Chosen is not { } draft)
        {
            return;
        }
        if (draft.Id.Length == 0)
        {
            enabledRows.Children.Add(Ui.Muted(L10n.Text("创建后可以启用到代理。")));
            return;
        }
        if (runtimes.Length == 0)
        {
            enabledRows.Children.Add(Ui.Muted(L10n.Text("还没有代理。")));
            return;
        }
        foreach (var runtime in runtimes)
        {
            var state = State(draft.Id, runtime.Id);
            var row = new Grid { ColumnSpacing = 12 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var check = new CheckBox
            {
                Content = runtime.Name + (runtime.Enabled ? "" : L10n.Text("（已停用）")),
                IsChecked = state is not (ResourceSyncState.NotEnabled or ResourceSyncState.Unsupported),
                IsEnabled = !busy && state is not ResourceSyncState.Unsupported,
            };
            check.Click += (_, _) =>
            {
                if (check.IsChecked == true)
                {
                    Enable(draft, [runtime]);
                }
                else
                {
                    Disable(draft, runtime);
                }
            };
            var lines = new StackPanel { Spacing = 2 };
            lines.Children.Add(check);
            var (text, actions) = StateParts(draft, runtime, state);
            if (text.Length > 0)
            {
                var status = Ui.Muted(text);
                status.Margin = new Thickness(28, 0, 0, 0);
                if (state is ResourceSyncState.Drifted or ResourceSyncState.Missing)
                {
                    status.Style = Ui.Style("ErrorTextStyle");
                }
                lines.Children.Add(status);
            }
            row.Children.Add(lines);
            if (actions != null)
            {
                Grid.SetColumn(actions, 1);
                row.Children.Add(actions);
            }
            enabledRows.Children.Add(new Border { Style = Ui.Style("CardStyle"), CornerRadius = new CornerRadius(4), Padding = new Thickness(12, 8, 12, 8), Child = row });
        }
    }

    (string Text, FrameworkElement? Actions) StateParts(Draft draft, RuntimeInstance runtime, ResourceSyncState state)
    {
        Button Action(string text, Action act)
        {
            var button = new Button { Content = text, IsEnabled = !busy };
            button.Click += (_, _) => act();
            return button;
        }
        DropDownButton Menu(string text, params MenuFlyoutItem[] items)
        {
            var menu = new MenuFlyout();
            foreach (var item in items)
            {
                menu.Items.Add(item);
            }
            return new DropDownButton { Content = text, Flyout = menu, IsEnabled = !busy };
        }
        return state switch
        {
            ResourceSyncState.Unsupported unsupported => (L10n.Diagnostic(unsupported.Reason), null),
            ResourceSyncState.Synced => (L10n.Text("已同步"), null),
            ResourceSyncState.Pending => (L10n.Text("待同步：代理空闲后自动写入"), Action(L10n.Text("立即同步"), () => Enable(draft, [runtime]))),
            ResourceSyncState.Drifted drifted => (L10n.Text("原生内容已被修改：{value}", string.Join(L10n.Text("、"), drifted.Paths)), Menu(L10n.Text("处理"),
                Ui.MenuItem(L10n.Text("比较…"), () => Compare(draft, runtime)),
                Ui.MenuItem(L10n.Text("用资源库的内容覆盖"), () => Resolve(draft, runtime, ResourceBindingResolution.Overwrite)),
                Ui.MenuItem(L10n.Text("用原生内容更新资源库…"), () => TakeNative(draft, runtime)),
                Ui.MenuItem(L10n.Text("不再同步，保留原生内容"), () => Resolve(draft, runtime, ResourceBindingResolution.Unmanage)))),
            ResourceSyncState.Missing missing => (L10n.Text("原生内容已被删除：{value}", string.Join(L10n.Text("、"), missing.Paths)), Menu(L10n.Text("处理"),
                Ui.MenuItem(L10n.Text("用资源库的内容重新写入"), () => Resolve(draft, runtime, ResourceBindingResolution.Overwrite)),
                Ui.MenuItem(L10n.Text("不再同步"), () => Resolve(draft, runtime, ResourceBindingResolution.Unmanage)))),
            _ => ("", null),
        };
    }

    async void EnableAll()
    {
        if (Chosen is not { Id.Length: > 0 } draft)
        {
            return;
        }
        var targets = runtimes.Where(runtime => State(draft.Id, runtime.Id) is ResourceSyncState.NotEnabled or ResourceSyncState.Pending).ToList();
        if (targets.Count == 0)
        {
            Inform(L10n.Text("已启用于所有可用的代理。"));
            return;
        }
        await EnableOn(draft, targets);
    }

    async void Enable(Draft draft, RuntimeInstance[] targets) => await EnableOn(draft, targets);

    async Task EnableOn(Draft draft, IReadOnlyList<RuntimeInstance> targets)
    {
        var reports = await Write(L10n.Text("启用“{value}”", draft.Name), application =>
            application.ApplyResourceTemplate(draft.Id, [.. targets.Select(runtime => new TemplateApplyTarget(runtime.Id, false))]));
        if (reports == null)
        {
            Reload(keepDetail: true);
            return;
        }
        var shown = reports.ToList();
        foreach (var report in reports.Where(report => report.Outcome is TemplateApplyOutcome.Conflict))
        {
            var conflict = (TemplateApplyOutcome.Conflict)report.Outcome;
            var runtime = RuntimeName(report.RuntimeId);
            var paths = string.Join(L10n.Text("、"), conflict.Unmanaged.Concat(conflict.Drifted));
            var message = draft.Kind == RuntimeResourceKind.UserInstructions
                ? L10n.Text("{0} 已有指令文件或已启用另一份指令（{1}）。每个代理只能启用一份指令，继续将替换它。", runtime, paths)
                : L10n.Text("{0} 中已有同名的原生内容（{1}），启用后将被资源库的内容替换。", runtime, paths);
            if (await Ask(L10n.Text("覆盖已有的原生内容？"), message, L10n.Text("覆盖")) != ContentDialogResult.Primary)
            {
                continue;
            }
            if (await Write(L10n.Text("覆盖“{value}”中的内容", runtime), application =>
                application.ApplyResourceTemplate(draft.Id, [new TemplateApplyTarget(report.RuntimeId, true)])) is { } again)
            {
                shown.Remove(report);
                shown.AddRange(again);
            }
        }
        Report(L10n.Text("已启用。"), L10n.Text("未能全部启用："), shown);
        Reload(keepDetail: true);
    }

    async void Disable(Draft draft, RuntimeInstance runtime)
    {
        var answer = await Ask(L10n.Text("停用于“{value}”", runtime.Name), L10n.Text("删除原生内容：从该代理移除 Velune 写入的内容。\n保留原生内容：原生内容留在该代理，但不再由 Velune 同步。"), L10n.Text("删除原生内容"), L10n.Text("保留原生内容"));
        if (answer == ContentDialogResult.None)
        {
            ShowEnabled();
            return;
        }
        Resolve(draft, runtime, answer == ContentDialogResult.Primary ? ResourceBindingResolution.Remove : ResourceBindingResolution.Unmanage);
    }

    async void Resolve(Draft draft, RuntimeInstance runtime, ResourceBindingResolution resolution)
    {
        var what = resolution switch
        {
            ResourceBindingResolution.Overwrite => L10n.Text("用资源库的内容覆盖“{value}”", runtime.Name),
            ResourceBindingResolution.Remove => L10n.Text("从“{value}”删除", runtime.Name),
            ResourceBindingResolution.Unmanage => L10n.Text("停止同步到“{value}”", runtime.Name),
            _ => L10n.Text("用“{value}”的内容更新资源库", runtime.Name),
        };
        if (await Write(what, application => application.ResolveResourceBinding(runtime.Id, draft.Id, resolution)) is { } receipt)
        {
            Report(L10n.Text("{value}：已完成。", what), L10n.Text("同步待完成"), [receipt.Target]);
        }
        Reload(keepDetail: true);
    }

    async void TakeNative(Draft draft, RuntimeInstance runtime)
    {
        if (await Write(L10n.Text("读取“{value}”中的内容", runtime.Name), application => application.ResourceNativeImport(runtime.Id, draft.Id)) is not { } preview)
        {
            return;
        }
        var lines = new List<string> { L10n.Text("资源库中的“{0}”将改为 {1} 中的内容，并按保存同步到其他已启用的代理。", draft.Name, runtime.Name) };
        if (preview.Notes.Length > 0)
        {
            lines.Add(L10n.Text("以下原生内容无法带入，将被丢弃：\n{value}", string.Join("\n", preview.Notes.Select(L10n.Diagnostic))));
        }
        if (draft.Dirty)
        {
            lines.Add(L10n.Text("此资源未保存的修改也将被替换。"));
        }
        if (await Ask(L10n.Text("用原生内容更新资源库？"), string.Join("\n\n", lines), L10n.Text("更新资源库")) != ContentDialogResult.Primary)
        {
            return;
        }
        if (await Write(L10n.Text("用“{value}”的内容更新资源库", runtime.Name), application => application.ResolveResourceBinding(runtime.Id, draft.Id, ResourceBindingResolution.TakeNative)) is { } receipt)
        {
            if (receipt.SavedTemplate != null) draft.Dirty = false;
            Report(L10n.Text("已用 {0} 中的内容更新“{1}”。", runtime.Name, draft.Name),
                L10n.Text("资源已保存，原生同步待完成"), [receipt.Target, .. receipt.Synchronization]);
        }
        Reload();
    }

    async void Compare(Draft draft, RuntimeInstance runtime)
    {
        if (await Write(L10n.Text("比较“{value}”中的内容", runtime.Name), application => application.ResourceDrift(runtime.Id, draft.Id)) is not { } files)
        {
            return;
        }
        var panel = new StackPanel { Spacing = 16 };
        foreach (var file in files)
        {
            panel.Children.Add(Ui.Text(file.Path, "BodyStrongTextBlockStyle"));
            if (file.Binary)
            {
                panel.Children.Add(Ui.Muted(L10n.Text("二进制文件，不显示内容。")));
                continue;
            }
            var sides = new Grid { ColumnSpacing = 12 };
            sides.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            sides.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            sides.Children.Add(Side(L10n.Text("当前原生内容"), file.Native, L10n.Text("原生侧没有这个文件；覆盖将创建它。")));
            var library = Side(L10n.Text("覆盖后（资源库）"), file.Library, L10n.Text("资源库不再包含这个文件；覆盖将删除它。"));
            Grid.SetColumn(library, 1);
            sides.Children.Add(library);
            panel.Children.Add(sides);
        }
        if (files.Length == 0)
        {
            panel.Children.Add(Ui.Muted(L10n.Text("没有差异。")));
        }
        var dialog = new ContentDialog
        {
            Title = L10n.Text("{0} 中的“{1}”", runtime.Name, draft.Name),
            Content = new ScrollViewer { Content = panel, MaxHeight = 480 },
            PrimaryButtonText = L10n.Text("用资源库的内容覆盖"),
            SecondaryButtonText = L10n.Text("用原生内容更新资源库…"),
            CloseButtonText = L10n.Text("关闭"),
            DefaultButton = ContentDialogButton.Close,
        };
        dialog.Resources["ContentDialogMaxWidth"] = 960.0;
        switch (await Show(dialog))
        {
            case ContentDialogResult.Primary:
                Resolve(draft, runtime, ResourceBindingResolution.Overwrite);
                break;
            case ContentDialogResult.Secondary:
                TakeNative(draft, runtime);
                break;
        }

        static StackPanel Side(string title, string? text, string absent)
        {
            var side = new StackPanel { Spacing = 4 };
            side.Children.Add(Ui.Muted(title));
            side.Children.Add(text == null ? Ui.Muted(absent) : new TextBox
            {
                Text = text,
                IsReadOnly = true,
                AcceptsReturn = true,
                TextWrapping = TextWrapping.NoWrap,
                FontFamily = new FontFamily("Cascadia Mono, Consolas"),
                MaxHeight = 320,
                MinWidth = 380,
            });
            return side;
        }
    }

    async void ShowOther(UnmanagedRuntimeResource entry, int shown)
    {
        var runtime = RuntimeName(entry.RuntimeId);
        var panel = new StackPanel { Spacing = 16, Padding = new Thickness(24, 16, 24, 24), MaxWidth = 760, HorizontalAlignment = HorizontalAlignment.Left };
        panel.Children.Add(Ui.Text(entry.Path, "SubtitleTextBlockStyle"));
        panel.Children.Add(Ui.Muted(L10n.Text("{0} 中的 {1} 不在资源库中，Velune 不编辑它。加入资源库后即可编辑，并可启用到其他代理。", runtime, entry.Path)));
        var adopt = new Button { Content = L10n.Text("加入资源库…"), Style = Ui.Style("AccentButtonStyle"), IsEnabled = false };
        panel.Children.Add(adopt);
        detail.Content = panel;
        ResourceTemplateImport preview;
        try
        {
            preview = await Task.Run(() => App.ImportRuntimeResource(entry.RuntimeId, entry.Kind, entry.Path));
        }
        catch (Exception failure)
        {
            if (shown == shownDetail && !closed)
            {
                Problems.Report(L10n.Text("读取“{value}”", entry.Path), failure);
                panel.Children.Add(Ui.Muted(L10n.Text("读取失败，详见问题。")));
            }
            return;
        }
        if (shown != shownDetail || closed)
        {
            return;
        }
        if (preview.Notes.Length > 0)
        {
            panel.Children.Add(Ui.Muted(L10n.Text("资源库无法表达，不会带入：{value}", string.Join(L10n.Text("；"), preview.Notes.Select(L10n.Diagnostic)))));
        }
        panel.Children.Add(Editor(Draft.From(preview.Template), () => { }, readOnly: true));
        adopt.IsEnabled = true;
        adopt.Click += async (_, _) =>
        {
            var message = (preview.Notes.Length > 0
                ? L10n.Text("以下内容资源库无法表达，不会带入；{0} 中的原生文件将改写为资源库的形式：\n{1}\n\n", runtime, string.Join("\n", preview.Notes.Select(L10n.Diagnostic)))
                : L10n.Text("{value} 中的原生文件将改写为资源库的形式。\n\n", runtime)) + L10n.Text("加入后它继续启用于该代理，并由 Velune 保持同步。");
            if (await Ask(L10n.Text("加入资源库"), message, L10n.Text("加入资源库")) != ContentDialogResult.Primary)
            {
                return;
            }
            if (await Write(L10n.Text("把“{value}”加入资源库", entry.Path), application => application.AdoptRuntimeResource(entry.RuntimeId, entry.Kind, entry.Path)) is { } added)
            {
                chosen = added.Summary.Id;
                Report(L10n.Text("已加入资源库"), L10n.Text("已加入资源库，原生同步待完成"), added.Reports);
                Reload();
            }
        };
    }
}
