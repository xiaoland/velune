using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.AppLifecycle;
using Microsoft.Windows.AppNotifications;
using Windows.ApplicationModel.Activation;

namespace Velune;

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
    WorkspaceWindow? latest;
    SettingsWindow? settings;
    ProblemsWindow? problems;
    AnalyticsWindow? analytics;
    readonly Dictionary<Device, ArchivedConversationsWindow> archived = [];
    LibraryWindow? library;
    bool discardDrafts;
    bool restoringWindows;
    readonly Notifier notifier;
    readonly DispatcherQueue dispatcher;
    WorkspaceWindow? hotKeyHost;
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

    public void Start()
    {
        Hub.Start();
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

    public WorkspaceWindow NewWindow(Device device) =>
        Open(new WindowState { Device = device.PeerId, Tools = saved.Tools.Copy() });

    public void OpenConversationWindow(Device device, Tab? tab, Target? target, Bounds? bounds)
    {
        var tools = saved.Tools.Copy();
        var open = Enum.GetValues<Area>().Where(area => !tools.Areas[area].Collapsed).ToList();
        foreach (var area in open)
        {
            tools.Areas[area].Collapsed = true;
        }
        tools.EditorOnly = open;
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

    public void Deleted(Device device, string conversationID)
    {
        foreach (var window in windows.Where(window => window.Device == device).ToList())
        {
            window.Deleted(conversationID);
        }
    }

    public void OpenSettings(SettingsPage page, Device? target = null)
    {
        if (settings == null)
        {
            settings = new SettingsWindow(Core, Hub, Commands, Updates, InstallUpdateAsync, OpenProblems, OpenLibrary, opened =>
            {
                if (latest != null)
                {
                    latest.SwitchTo(opened);
                    latest.Activate();
                }
            });
            settings.Closed += (_, _) => settings = null;
        }
        settings.Show(page, target);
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
                    Title = L10n.Text("请先保存资源库中的修改"),
                    Content = Ui.Text(L10n.Text("未保存：{value}。保存后再退出并更新。", string.Join(L10n.Text("、"), Library.Unsaved))),
                    PrimaryButtonText = L10n.Text("打开资源库"),
                    CloseButtonText = L10n.Text("稍后更新"),
                    DefaultButton = ContentDialogButton.Primary,
                }) == ContentDialogResult.Primary) OpenLibrary();
                return;
            }
            var result = await host.ShowDialog(new ContentDialog
            {
                Title = L10n.Text("退出并更新到 {value}？", Updates.Version),
                Content = Ui.Text(L10n.Text("退出会保存窗口布局与输入草稿，并停止这台电脑上正在运行的代理。更新完成后会重新打开 Velune。请在合适的时机更新。")),
                PrimaryButtonText = L10n.Text("退出并更新"),
                CloseButtonText = L10n.Text("稍后更新"),
                DefaultButton = ContentDialogButton.Close,
            });
            if (result != ContentDialogResult.Primary || quitting || !ReferenceEquals(settings, host)
                || windows.Count == 0 || Library.Unsaved.Count > 0 || !Updates.CanApply) return;

            var draftsSaved = true;
            foreach (var window in windows)
            {
                if (!window.Editor.FlushDrafts()) draftsSaved = false;
            }
            if (!draftsSaved)
            {
                Updates.Fail(new IOException(L10n.Text("输入草稿未能保存，窗口保持打开。请查看“问题”并重试。")));
                return;
            }
            var layout = new SavedLayout { Tools = saved.Tools, Windows = [.. windows.Select(window => window.Save())] };
            store.Save(() => layout);
            if (!store.Flush())
            {
                Updates.Fail(new IOException(L10n.Text("工作区布局未能保存，窗口保持打开。请查看“问题”并重试。")));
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

    public void Flash()
    {
        if ((latest ?? windows.LastOrDefault()) is { } window)
        {
            Native.Flash(window);
        }
    }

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

    public bool Viewing(Device device, string conversationID) =>
        windows.Any(window => window.Foreground && window.Device == device && window.ShownID == conversationID);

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
        window.FocusAttention(Listings.Of(device).Active.TryGetValue(target.ConversationID, out var active) && active.PendingInteractions > 0);
    }

    public void OpenProblems()
    {
        if (problems == null)
        {
            problems = new ProblemsWindow(Hub);
            problems.Closed += (_, _) => problems = null;
        }
        problems.Activate();
    }

    public void OpenLibrary()
    {
        if (library == null)
        {
            library = new LibraryWindow(Core);
            library.Closed += (_, _) => library = null;
        }
        library.Activate();
    }

    public void RequestClose(WorkspaceWindow window)
    {
        if (MayClose(window))
        {
            window.Close();
        }
    }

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
            Title = L10n.Text("资源库中有未保存的修改"),
            Content = Ui.Text(L10n.Text("未保存：{value}。退出后这些修改将丢失。", string.Join(L10n.Text("、"), Library.Unsaved))),
            PrimaryButtonText = L10n.Text("放弃修改并退出"),
            SecondaryButtonText = L10n.Text("打开资源库"),
            CloseButtonText = L10n.Text("取消"),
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
            catch (BindingException error)
            {
                Problems.Report(L10n.Text("配对设备"), error);
            }
        });
        approving = false;
        NextApproval();
    }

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
            Title = L10n.Text("「{value}」请求配对", pairing.Name),
            Content = new StackPanel
            {
                Spacing = 16,
                Children =
                {
                    new TextBlock { Text = L10n.Text("确认两台设备显示相同的核对码。") + "\n" + DevicesPage.TrustExplanation, TextWrapping = TextWrapping.Wrap },
                    code,
                },
            },
            PrimaryButtonText = L10n.Text("允许"),
            SecondaryButtonText = L10n.Text("拒绝"),
            DefaultButton = ContentDialogButton.None,
        };
        dialog.Closing += (_, e) => e.Cancel = e.Result == ContentDialogResult.None;
        dialog.Opened += (_, _) => code.Focus(FocusState.Programmatic);
        return await window.ShowDialog(dialog) == ContentDialogResult.Primary;
    }
}
