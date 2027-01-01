using System.Threading;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class LibraryWindow : Window
{
    const string ReadKey = "library";
    static readonly string EffectNote = L10n.Text("写入后，代理通常在新会话中加载这些内容；正在进行的会话何时使用新内容由代理决定，Velune 不会重启会话。");

    static readonly (RuntimeResourceKind Kind, string Name, string Glyph)[] Kinds =
    [
        (RuntimeResourceKind.UserInstructions, L10n.Text("指令"), "\uE8A5"),
        (RuntimeResourceKind.Skills, L10n.Text("技能"), "\uE945"),
        (RuntimeResourceKind.McpServers, L10n.Text("MCP 服务器"), "\uE968"),
        (RuntimeResourceKind.PathRules, L10n.Text("路径规则"), "\uE8B7"),
        (RuntimeResourceKind.OutputStyles, L10n.Text("输出风格"), "\uE8D2"),
        (RuntimeResourceKind.CommandPolicies, L10n.Text("命令审批"), "\uEA18"),
        (RuntimeResourceKind.Commands, L10n.Text("命令"), "\uE756"),
        (RuntimeResourceKind.Hooks, L10n.Text("Hook"), "\uE8D6"),
        (RuntimeResourceKind.NativeAgentDefinitions, L10n.Text("子代理"), "\uE716"),
    ];

    readonly Core core;
    readonly NavigationView nav = new()
    {
        PaneDisplayMode = NavigationViewPaneDisplayMode.Left,
        IsSettingsVisible = false,
        IsBackButtonVisible = NavigationViewBackButtonVisible.Collapsed,
        IsPaneToggleButtonVisible = false,
        OpenPaneLength = 180,
    };
    readonly TextBox search = new() { PlaceholderText = L10n.Text("搜索") };
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single };
    readonly Button add = Ui.IconButton("\uE710", L10n.Text("新建资源"));
    readonly Button remove = Ui.IconButton("\uE738", L10n.Text("删除资源"));
    readonly Button duplicate = new() { Content = L10n.Text("复制") };
    readonly Button import = new() { Content = L10n.Text("从代理导入…") };
    readonly ScrollViewer detail = new() { HorizontalScrollMode = ScrollMode.Disabled };
    readonly InfoBar notice = new() { IsClosable = true, Margin = new Thickness(12, 0, 12, 8) };

    RuntimeResourceKind kind = RuntimeResourceKind.UserInstructions;
    ResourceTemplateSummary[] templates = [];
    ResourceSyncStatus[] statuses = [];
    UnmanagedRuntimeResource[] unmanaged = [];
    RuntimeInstance[] runtimes = [];
    GatewaySummary[] gateways = [];
    object? chosen;
    object? noticed;
    bool busy;
    bool closed;
    int reads;

    public LibraryWindow(Core core)
    {
        this.core = core;
        var root = Ui.Chrome(this, L10n.Text("资源库"));
        foreach (var (shown, name, glyph) in Kinds)
        {
            nav.MenuItems.Add(new NavigationViewItem { Content = name, Tag = shown, Icon = new FontIcon { Glyph = glyph } });
        }
        nav.SelectedItem = nav.MenuItems[0];
        nav.SelectionChanged += (_, e) =>
        {
            if (e.SelectedItemContainer?.Tag is RuntimeResourceKind picked && picked != kind)
            {
                kind = picked;
                chosen = null;
                search.Text = "";
                unmanaged = [];
                ShowList();
                ShowDetail();
                Reload();
            }
        };

        var middle = new Grid { Width = 300, RowSpacing = 8, Padding = new Thickness(0, 8, 0, 12) };
        middle.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        search.Margin = new Thickness(12, 0, 12, 0);
        middle.Children.Add(search);
        Ui.Row(middle, list, new GridLength(1, GridUnitType.Star));
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4, Margin = new Thickness(12, 0, 12, 0) };
        actions.Children.Add(add);
        actions.Children.Add(remove);
        actions.Children.Add(duplicate);
        actions.Children.Add(import);
        Ui.Row(middle, actions, GridLength.Auto);

        var body = new Grid();
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        body.Children.Add(middle);
        var right = new Grid();
        right.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        notice.Margin = new Thickness(24, 12, 24, 0);
        right.Children.Add(notice);
        Ui.Row(right, detail, new GridLength(1, GridUnitType.Star));
        var column = new Border { BorderThickness = new Thickness(1, 0, 0, 0), Style = Ui.Style("DividedStyle"), Child = right };
        Grid.SetColumn(column, 1);
        body.Children.Add(column);
        nav.Content = body;
        Ui.Row(root, nav, new GridLength(1, GridUnitType.Star));
        WorkspaceWindow.Size(this, 1040, 680, 820, 500);

        search.TextChanged += (_, _) => ShowList();
        list.SelectionChanged += (_, _) =>
        {
            if (list.SelectedItem is ListViewItem { Tag: { } tag } && !Equals(tag, chosen))
            {
                chosen = tag;
                ShowDetail();
            }
            ShowActions();
        };
        add.Click += (_, _) => Choose(Library.Add(Draft.New(kind)));
        duplicate.Click += (_, _) =>
        {
            if (Chosen is { } draft)
            {
                Choose(Library.Add(draft.Copy()));
            }
        };
        remove.Click += (_, _) => Delete();
        import.Click += (_, _) => ImportFromRuntime();
        Closed += (_, _) => closed = true;
        Activated += (_, e) =>
        {
            if (e.WindowActivationState != WindowActivationState.Deactivated && reads > 0)
            {
                Reload(keepDetail: true);
            }
        };
        Reload();
    }

    VeluneApplication App => core.Local;

    Draft? Chosen => chosen is string key && Library.Drafts.TryGetValue(key, out var draft) ? draft : null;

    string RuntimeName(string id) => runtimes.FirstOrDefault(runtime => runtime.Id == id)?.Name ?? L10n.Text("已移除的代理");

    ResourceSyncState State(string templateId, string runtimeId) =>
        statuses.FirstOrDefault(status => status.TemplateId == templateId && status.RuntimeId == runtimeId)?.State
        ?? new ResourceSyncState.NotEnabled();

    async void Reload(bool keepDetail = false)
    {
        var shown = kind;
        var read = ++reads;
        try
        {
            var (snapshot, catalog) = await Task.Run(() => (App.List(), App.ResourceCatalog()));
            if (read != reads || closed)
            {
                return;
            }
            Problems.Recovered(ReadKey);
            runtimes = snapshot.RuntimeInstances;
            gateways = snapshot.Gateways;
            templates = catalog.Templates;
            statuses = catalog.Statuses;
            unmanaged = [.. catalog.Unmanaged.Where(entry => entry.Kind == shown)];
            foreach (var (key, draft) in Library.Drafts.Where(entry => entry.Value.Id.Length > 0).ToList())
            {
                if (!templates.Any(template => template.Id == draft.Id))
                {
                    Library.Drafts.Remove(key);
                }
            }
            ShowList();
            if (!keepDetail || chosen is not string || Chosen is { Dirty: false })
            {
                ShowDetail();
            }
            else
            {
                ShowEnabled();
            }
        }
        catch (Exception failure)
        {
            if (read == reads && !closed)
            {
                Problems.Failing(ReadKey, L10n.Text("读取资源库"), failure);
                Ui.Show(notice, L10n.Text("读取资源库失败，详见问题。"));
            }
        }
    }

    void ShowList()
    {
        var query = search.Text.Trim();
        bool Matches(string text) => query.Length == 0 || text.Contains(query, StringComparison.CurrentCultureIgnoreCase);
        list.Items.Clear();
        foreach (var template in templates.Where(template => template.Kind == kind && Matches(template.Name)).OrderBy(template => template.Name, StringComparer.CurrentCulture))
        {
            var draft = Library.Drafts.GetValueOrDefault(template.Id);
            list.Items.Add(Row(template.Id, (draft?.Dirty == true ? "● " : "") + template.Name, Summary(template.Id)));
        }
        foreach (var (key, draft) in Library.Drafts.Where(entry => entry.Value.Id.Length == 0 && entry.Value.Kind == kind && Matches(entry.Value.Name)))
        {
            list.Items.Add(Row(key, "● " + (draft.Name.Trim() is { Length: > 0 } name ? name : L10n.Text("未命名")), L10n.Text("尚未保存")));
        }
        if (list.Items.Count == 0)
        {
            list.Items.Add(Heading(query.Length > 0 ? L10n.Text("没有匹配的资源。") : L10n.Text("资源库中的内容可以启用到多个代理，并由 Velune 保持同步。")));
        }
        var others = unmanaged.Where(entry => Matches(entry.Path) || Matches(RuntimeName(entry.RuntimeId))).ToList();
        if (others.Count > 0)
        {
            list.Items.Add(Heading(L10n.Text("代理中的其他内容")));
            foreach (var entry in others)
            {
                list.Items.Add(Row(entry, entry.Path, RuntimeName(entry.RuntimeId)));
            }
        }
        list.SelectedItem = list.Items.OfType<ListViewItem>().FirstOrDefault(item => item.Tag != null && Equals(item.Tag, chosen));
        ShowActions();

        static ListViewItem Row(object tag, string title, string detail)
        {
            var row = new ListViewItem { Tag = tag, Content = Ui.TwoLines(title, detail), Padding = new Thickness(12, 6, 12, 6) };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(row, title.TrimStart('●', ' '));
            return row;
        }

        static ListViewItem Heading(string text) => new()
        {
            IsEnabled = false,
            IsTabStop = false,
            Padding = new Thickness(12, 12, 12, 4),
            Content = new TextBlock { Text = text, Style = Ui.Style("CaptionTextBlockStyle"), TextWrapping = TextWrapping.Wrap },
        };
    }

    string Summary(string templateId)
    {
        var mine = statuses.Where(status => status.TemplateId == templateId).Select(status => status.State).ToList();
        var enabled = mine.Count(state => state is not (ResourceSyncState.NotEnabled or ResourceSyncState.Unsupported));
        var parts = new List<string> { enabled > 0 ? L10n.Text("已启用于 {value} 个代理", enabled) : L10n.Text("未启用") };
        if (mine.Count(state => state is ResourceSyncState.Pending) is var pending and > 0)
        {
            parts.Add(L10n.Text("{value} 个待同步", pending));
        }
        if (mine.Any(state => state is ResourceSyncState.Drifted or ResourceSyncState.Missing))
        {
            parts.Add(L10n.Text("原生内容有变化"));
        }
        return string.Join(" · ", parts);
    }

    void ShowActions()
    {
        remove.IsEnabled = !busy && Chosen != null;
        duplicate.IsEnabled = !busy && Chosen != null;
        add.IsEnabled = !busy;
        import.IsEnabled = !busy;
    }

    void Choose(string key)
    {
        chosen = key;
        search.Text = "";
        ShowList();
        ShowDetail();
    }

    async Task<T?> Write<T>(string source, Func<VeluneApplication, T> work) where T : class
    {
        busy = true;
        ShowActions();
        try
        {
            var done = await Task.Run(() => work(App));
            return closed ? null : done;
        }
        catch (Exception failure)
        {
            Problems.Report(source, failure);
            noticed = chosen;
            Ui.Show(notice, L10n.Text("{0}失败：{1}", source, Core.Describe(failure)));
            notice.Severity = InfoBarSeverity.Error;
            return null;
        }
        finally
        {
            busy = false;
            if (!closed)
            {
                ShowActions();
            }
        }
    }

    async Task<bool> Write(string source, Action<VeluneApplication> work) =>
        await Write(source, application =>
        {
            work(application);
            return (object)true;
        }) != null;

    void Inform(string message)
    {
        noticed = chosen;
        notice.Severity = InfoBarSeverity.Informational;
        Ui.Show(notice, message);
    }

    async void Delete()
    {
        if (chosen is not string key || Chosen is not { } draft)
        {
            return;
        }
        if (draft.Id.Length == 0)
        {
            Library.Drafts.Remove(key);
            chosen = null;
            ShowList();
            ShowDetail();
            return;
        }
        if (await Ask(L10n.Text("删除“{value}”？", draft.Name), L10n.Text("已启用它的代理保留各自的原生内容，但不再由 Velune 同步。"), L10n.Text("删除")) != ContentDialogResult.Primary)
        {
            return;
        }
        if (await Write(L10n.Text("删除资源“{value}”", draft.Name), application => application.DeleteResourceTemplate(draft.Id)))
        {
            Library.Drafts.Remove(key);
            chosen = null;
            Reload();
        }
    }

    async void ImportFromRuntime()
    {
        if (runtimes.Length == 0)
        {
            Inform(L10n.Text("还没有代理。"));
            return;
        }
        var source = new ComboBox { Header = L10n.Text("代理"), MinWidth = 280 };
        foreach (var runtime in runtimes)
        {
            source.Items.Add(new ComboBoxItem { Content = runtime.Name, Tag = runtime.Id });
        }
        var candidates = new ListView { SelectionMode = ListViewSelectionMode.Multiple, MaxHeight = 320, MinWidth = 420 };
        var state = Ui.Muted("");
        Task<UnmanagedRuntimeResource[]>? discovery = null;
        var selection = 0;
        var panel = new StackPanel { Spacing = 12 };
        panel.Children.Add(source);
        panel.Children.Add(Ui.Muted(L10n.Text("选中的内容将加入资源库，并继续启用于该代理；原生文件改写为资源库的形式。")));
        panel.Children.Add(candidates);
        panel.Children.Add(state);
        var dialog = new ContentDialog
        {
            Title = L10n.Text("从代理导入"),
            Content = panel,
            PrimaryButtonText = L10n.Text("导入"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Primary,
            IsPrimaryButtonEnabled = false,
        };
        async void ShowCandidates()
        {
            var read = ++selection;
            candidates.Items.Clear();
            if (source.SelectedItem is not ComboBoxItem { Tag: string runtimeId })
            {
                return;
            }
            state.Text = L10n.Text("正在读取…");
            try
            {
                discovery ??= Task.Run(() => App.ResourceCatalog().Unmanaged);
                var found = await discovery;
                if (read != selection) return;
                foreach (var (shown, name, _) in Kinds)
                {
                    foreach (var entry in found.Where(entry => entry.Kind == shown && entry.RuntimeId == runtimeId))
                    {
                        var item = new ListViewItem { Tag = entry, Content = Ui.TwoLines(entry.Path, name) };
                        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(item, entry.Path);
                        candidates.Items.Add(item);
                    }
                }
                state.Text = candidates.Items.Count == 0 ? L10n.Text("没有可导入的内容。") : "";
            }
            catch (Exception failure)
            {
                if (read != selection) return;
                discovery = null;
                state.Text = L10n.Text("读取失败：{value}", Core.Describe(failure));
            }
        }
        source.SelectionChanged += (_, _) => ShowCandidates();
        candidates.SelectionChanged += (_, _) =>
        {
            var count = candidates.SelectedItems.Count;
            dialog.IsPrimaryButtonEnabled = count > 0;
            dialog.PrimaryButtonText = count > 0 ? L10n.Text("导入 {value} 项", count) : L10n.Text("导入");
        };
        source.SelectedIndex = 0;
        if (await Show(dialog) != ContentDialogResult.Primary)
        {
            return;
        }
        var chosenEntries = candidates.SelectedItems.OfType<ListViewItem>().Select(item => (UnmanagedRuntimeResource)item.Tag).ToList();
        var notes = new List<string>();
        foreach (var entry in chosenEntries)
        {
            if (await Write(L10n.Text("读取“{value}”", entry.Path), application => application.ImportRuntimeResource(entry.RuntimeId, entry.Kind, entry.Path)) is { Notes.Length: > 0 } preview)
            {
                notes.Add(L10n.Text("{0}：{1}", entry.Path, string.Join(L10n.Text("；"), preview.Notes.Select(L10n.Diagnostic))));
            }
        }
        if (notes.Count > 0 && await Ask(L10n.Text("部分字段无法带入"), L10n.Text("以下内容资源库无法表达，不会带入，原生文件将改写为资源库的形式：\n{value}", string.Join("\n", notes)), L10n.Text("继续导入")) != ContentDialogResult.Primary)
        {
            return;
        }
        var added = 0;
        var incomplete = new List<TemplateApplyReport>();
        var failed = new List<string>();
        foreach (var entry in chosenEntries)
        {
            try
            {
                var receipt = await Task.Run(() => App.AdoptRuntimeResource(entry.RuntimeId, entry.Kind, entry.Path));
                incomplete.AddRange(receipt.Reports.Where(report => report.Outcome is TemplateApplyOutcome.Partial or TemplateApplyOutcome.Failed));
                added++;
            }
            catch (Exception failure)
            {
                Problems.Report(L10n.Text("导入“{value}”", entry.Path), failure);
                failed.Add(L10n.Text("{0}（{1}）", entry.Path, Core.Describe(failure)));
            }
        }
        var message = failed.Count == 0 ? L10n.Text("已导入 {value} 项。", added)
            : L10n.Text("已导入 {0} 项，未导入 {1}。", added, string.Join(L10n.Text("、"), failed));
        Report(message, message, incomplete);
        Reload();
    }

    readonly SemaphoreSlim dialogs = new(1, 1);

    async Task<ContentDialogResult> Show(ContentDialog dialog)
    {
        await dialogs.WaitAsync();
        try
        {
            dialog.XamlRoot = Content.XamlRoot;
            return await dialog.ShowAsync();
        }
        finally
        {
            dialogs.Release();
        }
    }

    Task<ContentDialogResult> Ask(string title, string message, string primary, string? secondary = null)
    {
        var dialog = new ContentDialog
        {
            Title = title,
            Content = new ScrollViewer { Content = Ui.Text(message), MaxHeight = 360 },
            PrimaryButtonText = primary,
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Close,
        };
        if (secondary != null)
        {
            dialog.SecondaryButtonText = secondary;
        }
        return Show(dialog);
    }
}
