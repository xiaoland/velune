using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.AppLifecycle;
using Microsoft.Windows.AppNotifications;
using Windows.ApplicationModel.Activation;

namespace Velune;

// What the app's windows share: the core and its remote service, each
// device's conversation list, the settings window, pairing requests and the
// saved layout. The app quits with its last workspace window.
sealed class Shell
{
    public Core Core { get; }
    public Hub Hub { get; }
    public Listings Listings { get; }
    public Commands Commands { get; }
    public Updates Updates { get; }
    readonly LayoutStore store;
    readonly SavedLayout saved;
    readonly List<WorkspaceWindow> windows = [];
    // The window the user worked in last, where requests from elsewhere show.
    WorkspaceWindow? latest;
    SettingsWindow? settings;
    ProblemsWindow? problems;
    AnalyticsWindow? analytics;
    readonly Dictionary<Device, ArchivedConversationsWindow> archived = [];
    LibraryWindow? library;
    // The user chose to quit with the library's edits unsaved.
    bool discardDrafts;
    bool restoringWindows;
    readonly Notifier notifier;
    readonly DispatcherQueue dispatcher;
    // The window the global shortcuts are registered on.
    WorkspaceWindow? hotKeyHost;
    // The pairing attempts already put to the user.
    readonly HashSet<string> prompted = [];
    bool approving;
    bool quitting;
    bool askingUpdate;

    public Shell(Core core, DispatcherQueue dispatcher)
    {
        Core = core;
        this.dispatcher = dispatcher;
        Hub = new Hub(core, dispatcher);
        Problems.Start(dispatcher, Hub.DeviceName);
        notifier = new Notifier(this, dispatcher);
        Listings = new Listings(core);
        Listings.Polled += notifier.Polled;
        Commands = new Commands(core.Home);
        Updates = new Updates(dispatcher);
        store = new LayoutStore(core.Home, dispatcher);
        saved = store.Read();
        Hub.Changed += HubChanged;
    }

    // Start reopens the windows open when the app last quit, else one window.
    public void Start()
    {
        Hub.Start();
        // This PC's conversations notify whichever device the windows show.
        Listings.Follow(Device.Local, KeepLocal);
        notifier.Start();
        var reopened = saved.Windows.ToList();
        if (reopened.Count == 0)
        {
            reopened.Add(new WindowState { Tools = saved.Tools.Copy() });
        }
        restoringWindows = true;
        try
        {
            foreach (var state in reopened) Open(state);
        }
        finally { restoringWindows = false; }
        CheckpointLayout();
        Commands.Changed += SyncHotKeys;
        SyncHotKeys();
        Updates.Start();
    }

    // SyncHotKeys registers the global shortcuts as set, on a workspace
    // window, and notes those the system or another app holds.
    void SyncHotKeys()
    {
        hotKeyHost = quitting ? null : windows.FirstOrDefault();
        var bound = Commands.Table.Keys.Where(Commands.IsGlobal)
            .Select(command => (Command: command, Keys: Commands.Bound(command)))
            .Where(entry => entry.Keys != null)
            .ToList();
        var failed = Native.SetHotKeys(hotKeyHost, bound.Select(entry => entry.Keys!.Value).ToArray(), index =>
            dispatcher.TryEnqueue(() => GlobalPressed(bound[index].Command)));
        Commands.GlobalFailed.Clear();
        foreach (var index in failed)
        {
            Commands.GlobalFailed.Add(bound[index].Command);
        }
    }

    // GlobalPressed brings the window used last to the front; 新建会话 starts
    // a conversation there, its composer taking the keyboard.
    void GlobalPressed(Command command)
    {
        if ((latest ?? windows.LastOrDefault()) is not { } window)
        {
            return;
        }
        if (window.AppWindow.Presenter is Microsoft.UI.Windowing.OverlappedPresenter { State: Microsoft.UI.Windowing.OverlappedPresenterState.Minimized } presenter)
        {
            presenter.Restore();
        }
        window.Activate();
        Native.Foreground(window);
        if (command == Command.GlobalNewConversation)
        {
            window.RunCommand(Command.NewConversation);
        }
        window.RunCommand(Command.FocusComposer);
    }

    public WorkspaceWindow Open(WindowState state, Tab? adopted = null)
    {
        var window = new WorkspaceWindow(this, state, adopted);
        windows.Add(window);
        latest ??= window;
        window.Activated += (_, e) =>
        {
            if (e.WindowActivationState != WindowActivationState.Deactivated)
            {
                latest = window;
                notifier.Returned();
            }
        };
        window.AppWindow.Closing += (_, e) =>
        {
            if (!MayClose(window))
            {
                e.Cancel = true;
            }
        };
        window.Closed += (_, _) => Closed(window);
        CheckpointLayout();
        window.Activate();
        return window;
    }

    // NewWindow opens a workspace with the latest tool layout.
    public WorkspaceWindow NewWindow(Device device) =>
        Open(new WindowState { Device = device.PeerId, Tools = saved.Tools.Copy() });

    // OpenConversationWindow opens a window of only the editor for a moved
    // tab or a conversation; its areas open again as the latest tools had them.
    public void OpenConversationWindow(Device device, Tab? tab, Target? target, Bounds? bounds)
    {
        var tools = saved.Tools.Copy();
        var open = Enum.GetValues<Area>().Where(area => !tools.Areas[area].Collapsed).ToList();
        foreach (var area in open)
        {
            tools.Areas[area].Collapsed = true;
        }
        tools.EditorOnly = open;
        // Its left area is the conversation's 关联 Agent rather than the list.
        tools.Tools[Tool.Linked] = new ToolState { Place = Place.Dock, Area = Area.Left };
        if (tools.Tools[Tool.List] is { Place: Place.Dock, Area: Area.Left } list)
        {
            list.Shown = false;
        }
        var editor = new PaneState();
        if (target != null)
        {
            editor.Tabs.Add(target.Save(target.Title));
        }
        Open(new WindowState { Device = device.PeerId, Bounds = bounds, Tools = tools, Conversation = true, Editor = editor }, tab);
    }

    // WindowAt is the workspace window at a point of the screen, if any.
    public WorkspaceWindow? WindowAt(Windows.Graphics.PointInt32 point) => windows.FirstOrDefault(window => window.Contains(point));

    void Closed(WorkspaceWindow window)
    {
        windows.Remove(window);
        if (latest == window)
        {
            latest = windows.LastOrDefault();
        }
        if (hotKeyHost == window)
        {
            SyncHotKeys();
        }
        if (windows.Count > 0)
        {
            Changed();
            return;
        }
        // The last window keeps its place in the saved layout, to reopen.
        if (!quitting)
        {
            quitting = true;
            var last = window.Save();
            store.Save(() => new SavedLayout { Tools = saved.Tools, Windows = [last] });
            store.Flush();
        }
        Updates.Stop();
        settings?.Close();
        problems?.Close();
        analytics?.Close();
        foreach (var history in archived.Values.ToList()) history.Close();
        library?.Close();
        Listings.Leave(Device.Local, KeepLocal);
        notifier.Stop();
        Core.Shutdown();
    }

    // Remember keeps a window's tool layout as the latest, which windows
    // without their own start from; “只显示编辑区” stays with the window.
    public void Remember(ToolLayout tools)
    {
        var kept = tools.Copy();
        if (kept.EditorOnly is { } collapsed)
        {
            foreach (var area in collapsed)
            {
                kept.Areas[area].Collapsed = false;
            }
            kept.EditorOnly = null;
        }
        saved.Tools.Tools = kept.Tools;
        saved.Tools.Areas = kept.Areas;
        Changed();
    }

    // Changed saves the layout a moment after a window's layout changed.
    public void Changed()
    {
        if (!quitting)
        {
            store.Save(() => new SavedLayout { Tools = saved.Tools, Windows = [.. windows.Select(window => window.Save())] });
        }
    }

    public bool CheckpointLayout()
    {
        if (quitting || restoringWindows) return false;
        Changed();
        return store.Flush();
    }

    // Deleted closes the tabs that show a deleted conversation.
    public void Deleted(Device device, string conversationID)
    {
        foreach (var window in windows.Where(window => window.Device == device).ToList())
        {
            window.Deleted(conversationID);
        }
    }

    // OpenSettings shows the settings window at a page, reusing an open one.
    public void OpenSettings(SettingsPage page)
    {
        if (settings == null)
        {
            settings = new SettingsWindow(Core, Hub, Commands, Updates, InstallUpdateAsync, OpenProblems, OpenLibrary, opened =>
            {
                // Opening a device shows it in the window used last.
                if (latest != null)
                {
                    latest.SwitchTo(opened);
                    latest.Activate();
                }
            });
            settings.Closed += (_, _) => settings = null;
        }
        settings.Show(page);
    }

    static void KeepLocal()
    {
    }

    async Task InstallUpdateAsync()
    {
        if (askingUpdate || quitting || !Updates.CanApply || settings is not { } host) return;
        askingUpdate = true;
        try
        {
            if (Library.Unsaved.Count > 0)
            {
                if (await host.ShowDialog(new ContentDialog
                {
                    Title = "请先保存资源库中的修改",
                    Content = Ui.Text("未保存：" + string.Join("、", Library.Unsaved) + "。保存后再退出并更新。"),
                    PrimaryButtonText = "打开资源库",
                    CloseButtonText = "稍后更新",
                    DefaultButton = ContentDialogButton.Primary,
                }) == ContentDialogResult.Primary) OpenLibrary();
                return;
            }
            var result = await host.ShowDialog(new ContentDialog
            {
                Title = $"退出并更新到 {Updates.Version}？",
                Content = Ui.Text("退出会保存窗口布局与输入草稿，并停止这台电脑上正在运行的 Agent。更新完成后会重新打开 Velune。请在合适的时机更新。"),
                PrimaryButtonText = "退出并更新",
                CloseButtonText = "稍后更新",
                DefaultButton = ContentDialogButton.Close,
            });
            if (result != ContentDialogResult.Primary || quitting || !ReferenceEquals(settings, host)
                || windows.Count == 0 || Library.Unsaved.Count > 0 || !Updates.CanApply) return;

            // Capture all workspaces before closing any. The ordinary last-window
            // path saves only that last window, whereas an update reopens them all.
            var draftsSaved = true;
            foreach (var window in windows)
            {
                if (!window.Editor.FlushDrafts()) draftsSaved = false;
            }
            if (!draftsSaved)
            {
                Updates.Fail(new IOException("输入草稿未能保存，窗口保持打开。请查看“问题”并重试。"));
                return;
            }
            var layout = new SavedLayout { Tools = saved.Tools, Windows = [.. windows.Select(window => window.Save())] };
            store.Save(() => layout);
            if (!store.Flush())
            {
                Updates.Fail(new IOException("工作区布局未能保存，窗口保持打开。请查看“问题”并重试。"));
                return;
            }
            if (!Updates.WaitForExitAndRestart()) return;
            quitting = true;
            foreach (var window in windows.ToArray()) window.Close();
        }
        finally
        {
            askingUpdate = false;
        }
    }

    // Flash asks for attention on the window used last.
    public void Flash()
    {
        if ((latest ?? windows.LastOrDefault()) is { } window)
        {
            Native.Flash(window);
        }
    }

    // InFront tells a workspace window is the one in front.
    public bool InFront => windows.Any(window => window.Foreground);

    public void Activate(AppActivationArguments activation)
    {
        if (quitting || (latest ?? windows.LastOrDefault()) is not { } window) { return; }
        window.Activate();
        if (activation is { Kind: ExtendedActivationKind.Protocol, Data: IProtocolActivatedEventArgs protocol } && protocol.Uri.Scheme == "agents")
        {
            window.OpenAgentUri(protocol.Uri.OriginalString, Device.Local);
        }
        else if (activation is { Kind: ExtendedActivationKind.AppNotification, Data: AppNotificationActivatedEventArgs notification })
        {
            notifier.Open(notification.Arguments);
        }
    }

    // Viewing tells a conversation shows in front, so it needs no notification.
    public bool Viewing(Device device, string conversationID) =>
        windows.Any(window => window.Foreground && window.Device == device && window.ShownID == conversationID);

    // OpenNotified shows a notification's conversation in the window used
    // last, on the notification's device.
    public void OpenNotified(Device device, Target target)
    {
        if ((latest ?? windows.LastOrDefault()) is not { } window)
        {
            return;
        }
        if (window.Device != device)
        {
            window.SwitchTo(device);
        }
        window.Open(target, Opening.NewTab);
        window.Activate();
        // A request waiting takes the keyboard, else the composer.
        window.FocusAttention(Listings.Of(device).Active.TryGetValue(target.ConversationID, out var active) && active.PendingInteractions > 0);
    }

    // OpenProblems shows the 问题 window, reusing an open one.
    public void OpenProblems()
    {
        if (problems == null)
        {
            problems = new ProblemsWindow();
            problems.Closed += (_, _) => problems = null;
        }
        problems.Activate();
    }

    // OpenLibrary shows the 资源库 window, reusing an open one.
    public void OpenLibrary()
    {
        if (library == null)
        {
            library = new LibraryWindow(Core);
            library.Closed += (_, _) => library = null;
        }
        library.Activate();
    }

    // RequestClose closes a workspace window, unless it is the last and the
    // user keeps the library's unsaved edits.
    public void RequestClose(WorkspaceWindow window)
    {
        if (MayClose(window))
        {
            window.Close();
        }
    }

    // MayClose tells whether a window can close now. Closing the last one
    // quits, so with unsaved library edits it asks first and closes the
    // window itself if the user discards them.
    bool MayClose(WorkspaceWindow window)
    {
        if (quitting || discardDrafts || windows.Count > 1 || Library.Unsaved.Count == 0)
        {
            return true;
        }
        AskQuit(window);
        return false;
    }

    async void AskQuit(WorkspaceWindow window)
    {
        var dialog = new ContentDialog
        {
            Title = "资源库中有未保存的修改",
            Content = Ui.Text("未保存：" + string.Join("、", Library.Unsaved) + "。退出后这些修改将丢失。"),
            PrimaryButtonText = "放弃修改并退出",
            SecondaryButtonText = "打开资源库",
            CloseButtonText = "取消",
            DefaultButton = ContentDialogButton.Secondary,
        };
        switch (await window.ShowDialog(dialog))
        {
            case ContentDialogResult.Primary:
                discardDrafts = true;
                window.Close();
                break;
            case ContentDialogResult.Secondary:
                OpenLibrary();
                break;
        }
    }

    public void OpenArchivedConversations(Device device)
    {
        if (!archived.TryGetValue(device, out var window))
        {
            window = new ArchivedConversationsWindow(this, device);
            archived[device] = window;
            window.Closed += (_, _) => archived.Remove(device);
        }
        window.Activate();
    }

    // OpenAnalytics shows the 分析 window, reusing an open one.
    public void OpenAnalytics()
    {
        if (analytics == null)
        {
            analytics = new AnalyticsWindow(Core, OpenProblems);
            analytics.Closed += (_, _) => analytics = null;
        }
        analytics.Activate();
    }

    void HubChanged()
    {
        if (!approving)
        {
            NextApproval();
        }
        settings?.HubChanged();
        foreach (var window in windows.ToList())
        {
            window.HubChanged();
        }
    }

    // NextApproval asks about the next pairing waiting for this PC's answer,
    // in the window used last.
    async void NextApproval()
    {
        var pairing = Hub.State?.IncomingPairings.FirstOrDefault(pairing =>
            pairing.Phase == PairingPhase.AwaitingApproval && !prompted.Contains(pairing.AttemptId));
        if (pairing == null || latest is not { } window)
        {
            return;
        }
        prompted.Add(pairing.AttemptId);
        approving = true;
        window.Activate();
        var allow = await AskApproval(window, pairing);
        _ = Task.Run(() =>
        {
            try
            {
                var endpoint = Core.Remote();
                if (allow)
                {
                    endpoint.ApprovePairing(pairing.AttemptId, pairing.PeerId);
                }
                else
                {
                    endpoint.RejectPairing(pairing.AttemptId, pairing.PeerId);
                }
            }
            catch (BindingException)
            {
                // The next state shows where the pairing stands.
            }
        });
        approving = false;
        NextApproval();
    }

    // AskApproval asks whether a device may control this PC. Both devices show
    // the same code; only the user here can let the other one in. Neither
    // answer is the default, so a stray Enter or Esc grants nothing.
    async Task<bool> AskApproval(WorkspaceWindow window, PairingStatus pairing)
    {
        var code = new TextBlock
        {
            Text = Hub.FormatCode(pairing.VerificationCode),
            FontFamily = Markdown.Mono(),
            FontSize = 30,
            HorizontalAlignment = HorizontalAlignment.Center,
            IsTextSelectionEnabled = true,
        };
        var dialog = new ContentDialog
        {
            Title = pairing.Permission == PairingPermission.TelemetryProfileRead ? $"“{pairing.Name}”请求读取遥测配置" : $"“{pairing.Name}”请求控制这台电脑",
            Content = new StackPanel
            {
                Spacing = 16,
                Children =
                {
                    new TextBlock { Text = pairing.Permission == PairingPermission.TelemetryProfileRead ? "确认两台设备显示相同的核对码。允许后，对方可以读取本机保存的遥测连接、认证和采样配置。" : "确认两台设备显示相同的核对码。允许后，对方可以查看和操作这台电脑上的会话。", TextWrapping = TextWrapping.Wrap },
                    code,
                },
            },
            PrimaryButtonText = "允许",
            SecondaryButtonText = "拒绝",
            DefaultButton = ContentDialogButton.None,
        };
        // The question stays until one of the buttons answers it.
        dialog.Closing += (_, e) => e.Cancel = e.Result == ContentDialogResult.None;
        // The code takes the dialog's focus, so no button is the default.
        dialog.Opened += (_, _) => code.Focus(FocusState.Programmatic);
        return await window.ShowDialog(dialog) == ContentDialogResult.Primary;
    }
}
