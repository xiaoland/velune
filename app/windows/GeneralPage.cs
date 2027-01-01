using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;
using Windows.UI.Core;

namespace Velune;

sealed class GeneralPage : UserControl
{
    static readonly (StatusLineItem Item, string Name)[] statusItems =
    [
        (StatusLineItem.ContextUsage, L10n.Text("上下文用量")),
        (StatusLineItem.SessionTokens, L10n.Text("本会话累计 token")),
        (StatusLineItem.WorkingDirectory, L10n.Text("工作目录与分支")),
        (StatusLineItem.RateLimits, L10n.Text("账户额度")),
        (StatusLineItem.SessionCost, L10n.Text("费用估算")),
    ];

    readonly Core core;
    readonly SettingsWindow window;
    readonly Updates updates;
    readonly Func<Task> installUpdate;
    readonly TextBlock updateStatus = new() { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    readonly ProgressBar updateProgress = new() { Minimum = 0, Maximum = 100, Visibility = Visibility.Collapsed };
    readonly Button updateButton = new();
    bool updateAction;
    readonly ComboBox usage = new() { Items = { L10n.Text("占用"), L10n.Text("剩余") }, MinWidth = 120 };
    readonly ComboBox contextUsage = new() { Items = { L10n.Text("占用"), L10n.Text("剩余") }, MinWidth = 120 };
    readonly NumberBox page = new() { Minimum = 1, Maximum = 500, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact, MinWidth = 120 };
    readonly NumberBox total = new() { Minimum = 1, Maximum = 5000, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact, MinWidth = 120 };
    readonly ComboBox outline = new() { Items = { L10n.Text("弹出面板"), L10n.Text("就地折叠") }, MinWidth = 120 };
    static readonly (LinkedConversationOpening Opening, string Name)[] openings =
    [
        (LinkedConversationOpening.CurrentTab, L10n.Text("当前标签页")),
        (LinkedConversationOpening.NewTab, L10n.Text("新标签页")),
        (LinkedConversationOpening.Sheet, L10n.Text("浮层")),
        (LinkedConversationOpening.NewWindow, L10n.Text("新窗口")),
    ];
    readonly ComboBox linked = new() { MinWidth = 120 };
    readonly Commands commands;
    (Command Command, Button Button, TextBlock Error, Action Show)? recording;
    readonly List<(StatusLineItem Item, CheckBox Box)> status = [];
    bool showing;

    internal GeneralPage(Core core, Commands commands, SettingsWindow window, Updates updates, Func<Task> installUpdate)
    {
        this.core = core;
        this.commands = commands;
        this.window = window;
        this.updates = updates;
        this.installUpdate = installUpdate;
        var panel = new StackPanel { Spacing = 4, Padding = new Thickness(24, 12, 24, 20), MaxWidth = 760, HorizontalAlignment = HorizontalAlignment.Left };
        panel.Children.Add(Ui.Text(L10n.Text("通用"), "SubtitleTextBlockStyle"));
        panel.Children.Add(LanguageCard(core.Home));

        panel.Children.Add(Ui.Heading(L10n.Text("用量")));
        panel.Children.Add(Ui.Card(Ui.Text(L10n.Text("额度")), usage));
        panel.Children.Add(Ui.Card(Ui.Text(L10n.Text("上下文")), contextUsage));

        panel.Children.Add(Ui.Heading(L10n.Text("会话列表")));
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("每次加载"), L10n.Text("每个分组一次读取的会话数，组内用“加载更多”继续。"), true), page));
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("总数上限"), L10n.Text("整个列表先读取的会话数，其余在展开分组时读取。"), true), total));

        panel.Children.Add(Ui.Heading(L10n.Text("会话")));
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("大纲按钮"), L10n.Text("弹出面板列出用户消息；就地折叠把消息列表收起为只剩用户消息。"), true), outline));
        var boxes = new StackPanel { Spacing = 0 };
        foreach (var (item, name) in statusItems)
        {
            var box = new CheckBox { Content = name };
            box.Click += (_, _) => SaveStatus();
            boxes.Children.Add(box);
            status.Add((item, box));
        }
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("状态栏"), L10n.Text("输入区操作行右侧常驻显示的项；只显示代理记录中已有的项。点按状态栏可查看全部。"), true), boxes));
        foreach (var (_, name) in openings)
        {
            linked.Items.Add(name);
        }
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("关联会话"), L10n.Text("从转录中的协作者、子代理或“打开父会话”打开会话的方式。浮层可再转到标签页或新窗口。"), true), linked));

        panel.Children.Add(Ui.Heading(L10n.Text("输入区")));
        var sendMode = new ComboBox { MinWidth = 260, Items = { L10n.Text("Enter 发送，Shift+Enter 换行"), L10n.Text("Ctrl+Enter 发送，Enter 换行") } };
        sendMode.SelectedIndex = commands.SendMode == SendMode.CtrlEnter ? 1 : 0;
        sendMode.SelectionChanged += (_, _) => commands.SetSendMode(sendMode.SelectedIndex == 1 ? SendMode.CtrlEnter : SendMode.Enter);
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("发送方式"), L10n.Text("运行中按发送键加入发送队列；插入本轮用 Ctrl+Enter，Ctrl+Enter 发送时用 Ctrl+Shift+Enter。"), true), sendMode));

        panel.Children.Add(Ui.Heading(L10n.Text("快捷键")));
        panel.Children.Add(Ui.Muted(L10n.Text("点按快捷键后按下新的组合即可更改，Backspace 移除，Esc 取消。输入框的发送、换行与插入本轮见上方“发送方式”。全局命令在其他应用中也有效，默认不设。")));
        panel.Children.Add(Shortcuts());

        var version = typeof(App).Assembly
            .GetCustomAttributes(typeof(System.Reflection.AssemblyInformationalVersionAttribute), false)
            .OfType<System.Reflection.AssemblyInformationalVersionAttribute>()
            .FirstOrDefault()?.InformationalVersion ?? "development";
        var releaseTag = $"v{version.Split('+')[0]}";
        panel.Children.Add(Ui.Heading(L10n.Text("关于")));
        panel.Children.Add(Ui.Card(Ui.TwoLines("Velune", L10n.Text("版本 {value}", version), true)));
        var updatePanel = new StackPanel { Spacing = 8 };
        updatePanel.Children.Add(updateStatus);
        updatePanel.Children.Add(updateProgress);
        updatePanel.Children.Add(updateButton);
        updatePanel.Children.Add(new HyperlinkButton
        {
            Content = L10n.Text("在 GitHub Releases 查看版本与下载安装器"),
            NavigateUri = new Uri(Updates.ReleasesUrl),
            HorizontalAlignment = HorizontalAlignment.Left,
        });
        panel.Children.Add(Ui.Card(updatePanel));
        updateButton.Click += UpdateClicked;
        Loaded += (_, _) => { updates.Changed += ShowUpdate; ShowUpdate(); };
        Unloaded += (_, _) => updates.Changed -= ShowUpdate;
        ShowUpdate();
        var relayKitCredit = new StackPanel { Spacing = 6 };
        relayKitCredit.Children.Add(Ui.Text(L10n.Text("Velune 使用 New API RelayKit 进行协议转换。")));
        relayKitCredit.Children.Add(Ui.Text("Frontend design and development by New API contributors."));
        relayKitCredit.Children.Add(new HyperlinkButton
        {
            Content = L10n.Text("New API 项目"),
            NavigateUri = new Uri("https://github.com/QuantumNous/new-api"),
            HorizontalAlignment = HorizontalAlignment.Left,
        });
        relayKitCredit.Children.Add(new HyperlinkButton
        {
            Content = L10n.Text("对应版本的 Velune 源码归档"),
            NavigateUri = new Uri($"https://github.com/xiaoland/velune/releases/download/{releaseTag}/velune-{releaseTag}-source.tar.gz"),
            HorizontalAlignment = HorizontalAlignment.Left,
        });
        panel.Children.Add(Ui.Card(relayKitCredit));
        var legalActions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var thirdParty = new Button { Content = L10n.Text("第三方声明…") };
        thirdParty.Click += (_, _) => ShowLegalDocument(L10n.Text("开源声明"), "THIRD_PARTY_NOTICES.md", markdown: true);
        legalActions.Children.Add(thirdParty);
        var projectLicense = new Button { Content = L10n.Text("AGPL-3.0 许可证…") };
        projectLicense.Click += (_, _) => ShowLegalDocument("GNU AGPL-3.0-only", "LICENSE", markdown: false);
        legalActions.Children.Add(projectLicense);
        var relayKitLicense = new Button { Content = L10n.Text("RelayKit 许可证与声明…") };
        relayKitLicense.Click += (_, _) => ShowLegalDocument(L10n.Text("New API RelayKit 许可证"), Path.Combine("RelayKit", "new-api-LICENSE.txt"), markdown: false);
        legalActions.Children.Add(relayKitLicense);
        var relayKitNotice = new Button { Content = L10n.Text("RelayKit 上游声明…") };
        relayKitNotice.Click += (_, _) => ShowLegalDocument(L10n.Text("New API RelayKit 声明"), Path.Combine("RelayKit", "new-api-NOTICE.txt"), markdown: false);
        legalActions.Children.Add(relayKitNotice);
        panel.Children.Add(legalActions);

        Content = new ScrollViewer { Content = panel };
        usage.SelectionChanged += (_, _) => Save(application => application.SetUsageDisplay(usage.SelectedIndex == 1 ? UsageDisplay.Remaining : UsageDisplay.Used));
        contextUsage.SelectionChanged += (_, _) => Save(application => application.SetContextUsageDisplay(contextUsage.SelectedIndex == 1 ? UsageDisplay.Remaining : UsageDisplay.Used));
        outline.SelectionChanged += (_, _) => Save(application => application.SetOutlinePresentation(outline.SelectedIndex == 1 ? OutlinePresentation.InPlace : OutlinePresentation.Popover));
        linked.SelectionChanged += (_, _) =>
        {
            if (linked.SelectedIndex >= 0)
            {
                var opening = openings[linked.SelectedIndex].Opening;
                Save(application => application.SetLinkedConversationOpening(opening));
            }
        };
        page.ValueChanged += (_, _) => SaveLimits();
        total.ValueChanged += (_, _) => SaveLimits();
        Load();
    }

    static Border LanguageCard(string home)
    {
        (string? Tag, string Name)[] choices =
        [
            (null, L10n.Text("跟随系统")),
            (LanguagePreference.Simplified, "简体中文"),
            (LanguagePreference.Traditional, "繁體中文（台灣）"),
            (LanguagePreference.English, "English"),
        ];
        var title = L10n.Text("界面语言");
        var picker = new ComboBox { MinWidth = 156, ItemsSource = choices.Select(choice => choice.Name).ToArray() };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(picker, title);
        var label = Ui.TwoLines(title, "");
        var notice = Ui.Muted(L10n.Text("下次启动 Velune 时生效。"));
        var error = Ui.Error();
        label.Children.Add(notice);
        label.Children.Add(error);

        void Refresh()
        {
            picker.SelectedIndex = Array.FindIndex(choices, choice => choice.Tag == LanguagePreference.Selected);
            notice.Visibility = L10n.RestartNeeded ? Visibility.Visible : Visibility.Collapsed;
        }

        Refresh();
        picker.SelectionChanged += (_, _) =>
        {
            if (picker.SelectedIndex < 0) return;
            var language = choices[picker.SelectedIndex].Tag;
            if (language == LanguagePreference.Selected) return;
            try
            {
                LanguagePreference.Save(home, language);
                Ui.Show(error, "");
            }
            catch (Exception failure) when (failure is IOException or UnauthorizedAccessException)
            {
                Ui.Show(error, L10n.Text("无法保存界面语言，请重试。"));
                Problems.Report(L10n.Text("保存通用设置"), failure);
            }
            Refresh();
        };
        return Ui.Card(label, picker);
    }

    void ShowUpdate()
    {
        updateStatus.Text = updates.State switch
        {
            UpdateState.Unavailable => L10n.Text("此实例使用开发目录、便携包或隔离数据目录。请下载安装器以启用应用内更新。"),
            UpdateState.Idle => L10n.Text("当前没有可用的新版本。应用每 12 小时检查一次，也可手动检查。"),
            UpdateState.Checking => L10n.Text("正在检查新版本…"),
            UpdateState.Available => L10n.Text("发现新版本 {value}。下载期间可以继续工作。", updates.Version),
            UpdateState.Downloading => L10n.Text("正在下载 {0}，已完成 {1}%。可以继续工作。", updates.Version, updates.Progress),
            UpdateState.Ready => L10n.Text("{value} 已下载。由你选择退出并更新的时机。", updates.Version),
            UpdateState.Failed => L10n.Text("更新失败：{value}。可以重试或从 GitHub Releases 下载安装器。", updates.Failure),
            _ => L10n.Text("正在保存并退出，更新后会重新打开 Velune…"),
        };
        updateProgress.Visibility = updates.State is UpdateState.Checking or UpdateState.Downloading ? Visibility.Visible : Visibility.Collapsed;
        updateProgress.IsIndeterminate = updates.State == UpdateState.Checking;
        updateProgress.Value = updates.Progress;
        updateButton.Content = updates.State switch
        {
            UpdateState.Available => L10n.Text("下载更新"),
            UpdateState.Ready => L10n.Text("退出并更新…"),
            UpdateState.Failed when updates.CanApply => L10n.Text("重试退出并更新…"),
            UpdateState.Failed when updates.CanRetryDownload => L10n.Text("重试下载"),
            UpdateState.Failed => L10n.Text("重试检查"),
            _ => L10n.Text("检查更新"),
        };
        updateButton.Visibility = updates.State == UpdateState.Unavailable ? Visibility.Collapsed : Visibility.Visible;
        updateButton.IsEnabled = !updateAction && updates.State is (UpdateState.Idle or UpdateState.Available or UpdateState.Ready or UpdateState.Failed);
    }

    async void UpdateClicked(object sender, RoutedEventArgs args)
    {
        if (updateAction) return;
        updateAction = true;
        ShowUpdate();
        try
        {
            if (updates.CanApply) await installUpdate();
            else if (updates.CanRetryDownload) await updates.DownloadAsync();
            else await updates.CheckAsync();
        }
        catch (Exception failure)
        {
            updates.Fail(failure);
            Problems.Report(L10n.Text("安装更新"), failure);
        }
        finally
        {
            updateAction = false;
            if (IsLoaded) ShowUpdate();
        }
    }

    async void ShowLegalDocument(string title, string relativePath, bool markdown)
    {
        try
        {
            var path = Path.Combine(AppContext.BaseDirectory, "resources", "ThirdParty", relativePath);
            var text = await File.ReadAllTextAsync(path);
            UIElement content = markdown
                ? Markdown.View(text)
                : new TextBlock
                {
                    Text = text,
                    FontFamily = (Microsoft.UI.Xaml.Media.FontFamily)Application.Current.Resources["MonoFont"],
                    TextWrapping = TextWrapping.Wrap,
                    IsTextSelectionEnabled = true,
                };
            await window.ShowDialog(new ContentDialog
            {
                Title = title,
                Content = new ScrollViewer { Content = content, MaxHeight = 560, MaxWidth = 860 },
                CloseButtonText = L10n.Text("关闭"),
                DefaultButton = ContentDialogButton.None,
            });
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取开源许可"), problem);
        }
    }

    async void Load()
    {
        try
        {
            var snapshot = await Task.Run(() => core.Local.List());
            showing = true;
            usage.SelectedIndex = snapshot.UsageDisplay == UsageDisplay.Remaining ? 1 : 0;
            contextUsage.SelectedIndex = snapshot.ContextUsageDisplay == UsageDisplay.Remaining ? 1 : 0;
            outline.SelectedIndex = snapshot.OutlinePresentation == OutlinePresentation.InPlace ? 1 : 0;
            linked.SelectedIndex = Array.FindIndex(openings, entry => entry.Opening == snapshot.LinkedConversationOpening);
            page.Value = snapshot.ConversationBrowserLimits.Page;
            total.Value = snapshot.ConversationBrowserLimits.Total;
            foreach (var (item, box) in status)
            {
                box.IsChecked = snapshot.StatusLine.Contains(item);
            }
            showing = false;
        }
        catch (Exception problem)
        {
            showing = false;
            Problems.Report(L10n.Text("读取通用设置"), problem);
        }
    }

    Border Shortcuts()
    {
        var rows = new StackPanel { Spacing = 6 };
        var shows = new List<Action>();
        foreach (var (command, (name, _, _)) in Commands.Table)
        {
            var row = new Grid { ColumnSpacing = 8 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(96) });
            var label = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            label.Children.Add(new TextBlock { Text = name });
            var error = Ui.Error();
            label.Children.Add(error);
            row.Children.Add(label);
            var button = new Button { MinWidth = 160, HorizontalContentAlignment = HorizontalAlignment.Center };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, L10n.Text("{value}的快捷键", name));
            Grid.SetColumn(button, 1);
            row.Children.Add(button);
            var reset = new HyperlinkButton { Content = L10n.Text("恢复默认") };
            Grid.SetColumn(reset, 2);
            row.Children.Add(reset);
            void Show()
            {
                button.Content = commands.Shortcut(command) is { Length: > 0 } keys ? keys : L10n.Text("无");
                reset.Visibility = commands.IsChanged(command) ? Visibility.Visible : Visibility.Collapsed;
                if (Commands.IsGlobal(command))
                {
                    Ui.Show(error, commands.GlobalFailed.Contains(command) ? L10n.Text("已被系统或其他应用占用，没有生效。") : "");
                }
            }
            button.Click += (_, _) =>
            {
                var again = recording?.Command == command;
                StopRecording();
                if (!again)
                {
                    recording = (command, button, error, Show);
                    button.Content = L10n.Text("按下新的快捷键…");
                }
            };
            button.PreviewKeyDown += (_, e) => Record(command, e);
            button.LostFocus += (_, _) =>
            {
                if (recording?.Command == command)
                {
                    StopRecording();
                }
            };
            reset.Click += (_, _) =>
            {
                commands.Reset(command);
                Ui.Show(error, "");
                Show();
            };
            Show();
            shows.Add(Show);
            rows.Children.Add(row);
        }
        var all = new Button { Content = L10n.Text("全部恢复默认"), Margin = new Thickness(0, 8, 0, 0) };
        all.Click += (_, _) =>
        {
            StopRecording();
            commands.ResetAll();
            foreach (var show in shows)
            {
                show();
            }
        };
        rows.Children.Add(all);
        return new Border { Style = Ui.Style("CardStyle"), CornerRadius = new CornerRadius(4), Padding = new Thickness(16, 12, 16, 12), Child = rows };
    }

    void StopRecording()
    {
        if (recording is var (_, _, _, show))
        {
            recording = null;
            show();
        }
    }

    void Record(Command command, KeyRoutedEventArgs e)
    {
        if (recording is not var (recorded, _, error, show) || recorded != command)
        {
            return;
        }
        e.Handled = true;
        if (e.Key is VirtualKey.Control or VirtualKey.Shift or VirtualKey.Menu or VirtualKey.LeftControl or VirtualKey.RightControl
            or VirtualKey.LeftShift or VirtualKey.RightShift or VirtualKey.LeftMenu or VirtualKey.RightMenu or VirtualKey.LeftWindows or VirtualKey.RightWindows)
        {
            return;
        }
        bool Down(VirtualKey key) => InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);
        var modifiers = VirtualKeyModifiers.None;
        if (Down(VirtualKey.Control))
        {
            modifiers |= VirtualKeyModifiers.Control;
        }
        if (Down(VirtualKey.Menu))
        {
            modifiers |= VirtualKeyModifiers.Menu;
        }
        if (Down(VirtualKey.Shift))
        {
            modifiers |= VirtualKeyModifiers.Shift;
        }
        if (modifiers == VirtualKeyModifiers.None && e.Key == VirtualKey.Escape)
        {
            StopRecording();
            return;
        }
        var problem = modifiers == VirtualKeyModifiers.None && e.Key == VirtualKey.Back
            ? commands.Bind(command, null)
            : commands.Bind(command, new Shortcut(modifiers, e.Key));
        Ui.Show(error, problem ?? "");
        if (problem == null)
        {
            recording = null;
            show();
        }
    }

    void SaveStatus()
    {
        var items = status.Where(entry => entry.Box.IsChecked == true).Select(entry => entry.Item).ToArray();
        Save(application => application.SetStatusLine(items));
    }

    void SaveLimits()
    {
        if (double.IsNaN(page.Value) || double.IsNaN(total.Value))
        {
            return;
        }
        var limits = new ConversationBrowserLimits((uint)page.Value, (uint)total.Value);
        Save(application => application.SetConversationBrowserLimits(limits));
    }

    async void Save<T>(Func<VeluneApplication, T> change)
    {
        if (showing)
        {
            return;
        }
        try
        {
            await Task.Run(() => change(core.Local));
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("保存通用设置"), problem);
            Load();
        }
    }
}
