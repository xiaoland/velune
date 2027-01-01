using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;

namespace Velune;

sealed class ProblemsWindow : Window
{
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single };
    readonly TextBlock detail = new() { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
    readonly TextBlock state = new() { Style = Ui.Style("SecondaryTextStyle"), Margin = new Thickness(0, 0, 0, 8) };
    readonly TextBlock empty = new() { Text = L10n.Text("没有问题。"), Style = Ui.Style("SecondaryTextStyle"), HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
    readonly Button copy = new() { Content = L10n.Text("复制") };
    readonly Button copyAll = new() { Content = L10n.Text("全部复制") };
    readonly Button remove = new() { Content = L10n.Text("移除") };
    readonly Button clear = new() { Content = L10n.Text("全部清除") };
    readonly Grid body = new() { ColumnSpacing = 0 };

    readonly Button discard = new() { Content = L10n.Text("放弃恢复") };
    readonly Button refresh = new() { Content = L10n.Text("刷新轮次恢复") };
    readonly InfoBar recoveryError = new() { Severity = InfoBarSeverity.Error };
    readonly Hub hub;
    readonly List<Recovery> recoveries = [];
    bool closed;
    bool working;

    sealed record Recovery(Device Device, DetachedRecoveryProblem Entry);

    public ProblemsWindow(Hub hub)
    {
        this.hub = hub;
        var root = Ui.Chrome(this, L10n.Text("问题"));

        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Margin = new Thickness(16, 0, 16, 12) };
        actions.Children.Add(copy);
        actions.Children.Add(remove);
        actions.Children.Add(copyAll);
        actions.Children.Add(clear);
        actions.Children.Add(discard);
        actions.Children.Add(refresh);
        Ui.Row(root, actions, GridLength.Auto);
        Ui.Row(root, recoveryError, GridLength.Auto);

        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(300) });
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        body.Children.Add(list);
        var pane = new StackPanel { Padding = new Thickness(20, 4, 20, 20) };
        pane.Children.Add(state);
        pane.Children.Add(detail);
        var reading = new ScrollViewer { Content = pane };
        Grid.SetColumn(reading, 1);
        body.Children.Add(reading);
        var content = new Grid();
        content.Children.Add(body);
        content.Children.Add(empty);
        Ui.Row(root, Ui.Divided(content), new GridLength(1, GridUnitType.Star));
        WorkspaceWindow.Size(this, 820, 520, 520, 320);

        list.SelectionChanged += (_, _) => ShowSelected();
        copy.Click += (_, _) =>
        {
            if (Selected is { } problem)
            {
                Copy(problem.Text);
            }
        };
        copyAll.Click += (_, _) => Copy(string.Join("\n\n", Problems.Entries.Select(problem => problem.Text)));
        remove.Click += (_, _) =>
        {
            if (Selected is { } problem)
            {
                Problems.Remove(problem);
            }
        };
        clear.Click += (_, _) => Problems.Clear();
        discard.Click += (_, _) => Discard();
        refresh.Click += (_, _) => ReadRecoveries();
        Problems.Changed += Render;
        Closed += (_, _) =>
        {
            closed = true;
            Problems.Changed -= Render;
        };
        Render();
        ReadRecoveries();
    }

    object? SelectedTag => (list.SelectedItem as ListViewItem)?.Tag;
    Problem? Selected => SelectedTag as Problem;
    Recovery? SelectedRecovery => SelectedTag as Recovery;

    void Render()
    {
        var selected = SelectedTag;
        list.Items.Clear();
        foreach (var recovery in recoveries)
        {
            var title = L10n.Text("无法恢复远端轮次");
            var row = new ListViewItem { Tag = recovery, Content = Ui.TwoLines(title, hub.DeviceName(recovery.Device)) };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(row, title);
            list.Items.Add(row);
        }
        foreach (var problem in Problems.Entries)
        {
            var when = problem.Time.ToLocalTime().ToString(problem.Time.Date == DateTimeOffset.Now.Date ? "HH:mm:ss" : "MM-dd HH:mm");
            var row = new ListViewItem { Tag = problem, Content = Ui.TwoLines(problem.Source, $"{problem.Device} · {when}" + (problem.Ongoing ? " · " + L10n.Text("仍在发生") : "")) };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(row, problem.Source);
            list.Items.Add(row);
        }
        var any = list.Items.Count > 0;
        body.Visibility = any ? Visibility.Visible : Visibility.Collapsed;
        empty.Visibility = any ? Visibility.Collapsed : Visibility.Visible;
        copyAll.IsEnabled = Problems.Entries.Count > 0;
        clear.IsEnabled = copyAll.IsEnabled;
        var keep = list.Items.OfType<ListViewItem>().FirstOrDefault(row => (row.Tag, selected) switch
        {
            (Problem { Key: { } key }, Problem previous) => key == previous.Key,
            (Recovery recovery, Recovery previous) => recovery.Device == previous.Device && recovery.Entry.RecoveryId == previous.Entry.RecoveryId,
            _ => ReferenceEquals(row.Tag, selected),
        });
        list.SelectedItem = keep ?? list.Items.FirstOrDefault();
        ShowSelected();
    }

    void ShowSelected()
    {
        var problem = Selected;
        var recovery = SelectedRecovery;
        copy.IsEnabled = problem != null;
        remove.IsEnabled = problem != null;
        refresh.IsEnabled = !working;
        discard.Visibility = recovery == null ? Visibility.Collapsed : Visibility.Visible;
        discard.IsEnabled = recovery != null && !working;
        detail.Text = recovery is { Entry: var entry }
            ? L10n.Text("{0}\n\n会话：{1}\n代理：{2}", L10n.Diagnostic(entry.Detail), entry.ConversationId, entry.RuntimeId)
            : problem?.Text ?? "";
        state.Text = problem is { Ongoing: true } ? L10n.Text("这项读取仍然失败；成功后自动移除。") : "";
        state.Visibility = state.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    async void ReadRecoveries()
    {
        if (closed || working) return;
        working = true;
        recoveryError.IsOpen = false;
        ShowSelected();
        try
        {
            var devices = hub.Devices().Select(contact => new Device(contact.PeerId)).Prepend(Device.Local);
            var results = await Task.WhenAll(devices.Select(ReadDevice));
            if (closed) return;
            recoveries.Clear();
            recoveries.AddRange(results.SelectMany(result => result.Rows));
            var errors = results.Select(result => result.Error).OfType<string>().ToArray();
            if (errors.Length > 0) ShowRecoveryError(string.Join("\n", errors));
        }
        catch (Exception error)
        {
            if (!closed) ShowRecoveryError(Core.Describe(error));
        }
        finally
        {
            working = false;
            if (!closed) Render();
        }
    }

    async Task<(IEnumerable<Recovery> Rows, string? Error)> ReadDevice(Device device)
    {
        try
        {
            var entries = await hub.Core.Call(device, NativeOperation.ConversationRead, app => app.ListDetachedRecoveryProblems());
            return (entries.Select(entry => new Recovery(device, entry)), null);
        }
        catch (Exception error) { return ([], L10n.Text("{0}：{1}", hub.DeviceName(device), Core.Describe(error))); }
    }

    async void Discard()
    {
        if (closed || working || SelectedRecovery is not { } recovery) return;
        working = true;
        ShowSelected();
        try
        {
            var dialog = new ContentDialog
            {
                XamlRoot = Content.XamlRoot,
                RequestedTheme = ((FrameworkElement)Content).ActualTheme,
                Title = L10n.Text("放弃恢复？"),
                Content = Ui.Text(L10n.Text("Velune 将停止尝试恢复这一轮。已有会话、消息和草稿会保留。")),
                PrimaryButtonText = L10n.Text("放弃恢复"), CloseButtonText = L10n.Text("取消"), DefaultButton = ContentDialogButton.Close,
            };
            if (await dialog.ShowAsync() != ContentDialogResult.Primary || closed) return;
            await hub.Core.Call(recovery.Device, NativeOperation.ConversationWrite,
                app => app.DiscardDetachedRecovery(recovery.Entry.RecoveryId));
            if (!closed)
            {
                recoveries.Remove(recovery);
                recoveryError.IsOpen = false;
            }
        }
        catch (Exception error)
        {
            if (!closed) ShowRecoveryError(Core.Describe(error));
        }
        finally
        {
            working = false;
            if (!closed) Render();
        }
    }

    void ShowRecoveryError(string message)
    {
        recoveryError.Message = message;
        recoveryError.IsOpen = true;
    }

    static void Copy(string text)
    {
        var package = new DataPackage();
        package.SetText(text);
        Clipboard.SetContent(package);
    }
}

sealed class ProblemsButton : Button
{
    readonly TextBlock count = new() { VerticalAlignment = VerticalAlignment.Center };

    public ProblemsButton(Action open)
    {
        Content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            Children = { new FontIcon { Glyph = "\uE7BA", FontSize = 14 }, count },
        };
        Click += (_, _) => open();
        Loaded += (_, _) =>
        {
            Problems.Changed += Show;
            Show();
        };
        Unloaded += (_, _) => Problems.Changed -= Show;
        Show();
    }

    void Show()
    {
        var number = Problems.Entries.Count;
        count.Text = number.ToString();
        Visibility = number > 0 ? Visibility.Visible : Visibility.Collapsed;
        var label = L10n.Text("问题（{value}）", number);
        ToolTipService.SetToolTip(this, label);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(this, label);
    }
}
