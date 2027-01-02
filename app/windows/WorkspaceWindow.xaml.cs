using System.Threading;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;

namespace Velune;

public sealed partial class WorkspaceWindow : Window
{
    internal Shell Shell { get; }
    internal Device Device { get; private set; }
    internal Editor Editor { get; private set; }
    internal ToolWindows Tools { get; }
    internal ConversationList List { get; }
    readonly OutlineTool outline = new();
    readonly LinkedAgentsTool linked;
    readonly Border composerHost = new();
    bool closed;
    WindowState? closedState;
    bool foreground = true;
    Bounds? bounds;
    readonly SemaphoreSlim dialogs = new(1, 1);

    internal Hub Hub => Shell.Hub;
    internal Commands Commands => Shell.Commands;
    internal bool IsClosed => closed;
    internal Listing Listing => Shell.Listings.Of(Device);

    internal WorkspaceWindow(Shell shell, WindowState state, Tab? adopted = null)
    {
        InitializeComponent();
        Shell = shell;
        Device = new Device(state.Device);
        IsConversationWindow = state.Conversation;

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Velune.ico"));
        if (MicaController.IsSupported())
        {
            SystemBackdrop = new MicaBackdrop();
        }
        else
        {
            Root.Style = Ui.Style("WindowBackgroundStyle");
        }
        PlaceWindow(state);

        List = new ConversationList(this);
        linked = new LinkedAgentsTool(this);
        Tools = new ToolWindows(this, state.Tools, Body, Center,
            new() { [Area.Left] = LeftArea, [Area.Right] = RightArea, [Area.Bottom] = BottomArea },
            LeftColumn, RightColumn, BottomRow,
            new() { [Tool.List] = List, [Tool.Outline] = outline, [Tool.Composer] = composerHost, [Tool.Linked] = linked });
        Editor = adopted != null ? new Editor(this, EditorHost, adopted) : new Editor(this, EditorHost, state.Editor, state.Focus);
        if (adopted != null)
        {
            Adopt(adopted);
        }
        Pinned = state.Pinned;
        Tools.Build();

        AppTitleBar.PaneToggleRequested += (_, _) => Tools.ToggleArea(Area.Left);
        AppTitleBar.BackRequested += (_, _) => Back(Editor.Focused.Selected, true);
        InstallCommands();
        Commands.Changed += InstallCommands;
        NewButton.Click += (_, _) => Run(Command.NewConversation);
        SettingsButton.Click += (_, _) => Shell.OpenSettings(SettingsPage.Keep);
        RightButtons.Children.Insert(0, new ProblemsButton(Shell.OpenProblems));
        DeviceMenu.Opening += (_, _) => FillDeviceMenu();
        MoreMenu.Opening += (_, _) => FillMoreMenu();
        LayoutMenu.Opening += (_, _) =>
        {
            LayoutMenu.Items.Clear();
            foreach (var item in Tools.LayoutItems())
            {
                LayoutMenu.Items.Add(item);
            }
        };
        Root.ActualThemeChanged += (_, _) => ShowMarks();
        Activated += (_, e) => SetForeground(e.WindowActivationState != WindowActivationState.Deactivated);
        AppWindow.Changed += (_, e) =>
        {
            if (!closed && (e.DidPositionChange || e.DidSizeChange || e.DidPresenterChange))
            {
                Track();
                Tools.OwnerMoved();
            }
        };
        Closed += (_, _) =>
        {
            closedState = Save();
            closed = true;
            Commands.Changed -= InstallCommands;
            Shell.Listings.Leave(Device, ListingChanged);
            Hub.SetActivity(Device, Device.Local, false);
            outline.Follow(null);
            linked.Follow(null);
            Tools.CloseAll();
            Editor.CloseAll();
        };

        ShowMarks();
        Shell.Listings.Follow(Device, ListingChanged);
        Hub.SetActivity(Device.Local, Device, true);
        foreach (var pane in Editor.Panes())
        {
            if (pane.Selected is { } tab)
            {
                Show(tab);
            }
        }
        FocusChanged();
    }

    void InstallCommands()
    {
        Commands.Install(Root, Run);
        string Tip(string name, Command command) => Commands.Shortcut(command) is { Length: > 0 } keys ? L10n.Text("{0}（{1}）", name, keys) : name;
        ToolTipService.SetToolTip(NewButton, Tip(L10n.Text("新会话"), Command.NewConversation));
        ToolTipService.SetToolTip(SettingsButton, Tip(L10n.Text("设置"), Command.Settings));
    }

    internal static void Size(Window window, int width, int height, int minWidth, int minHeight)
    {
        var scale = Native.Scale(window);
        window.AppWindow.Resize(new SizeInt32((int)(width * scale), (int)(height * scale)));
        if (window.AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.PreferredMinimumWidth = (int)(minWidth * scale);
            presenter.PreferredMinimumHeight = (int)(minHeight * scale);
        }
    }

    void PlaceWindow(WindowState state)
    {
        Size(this, 1180, 780, 720, 480);
        if (state.Bounds is { } saved)
        {
            var area = DisplayArea.GetFromRect(new RectInt32(saved.X, saved.Y, saved.Width, saved.Height), DisplayAreaFallback.None);
            if (area != null)
            {
                AppWindow.MoveAndResize(new RectInt32(saved.X, saved.Y, saved.Width, saved.Height));
                bounds = saved;
            }
        }
        if (state.Maximized && AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.Maximize();
        }
    }

    void Track()
    {
        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Restored })
        {
            bounds = new Bounds(AppWindow.Position.X, AppWindow.Position.Y, AppWindow.Size.Width, AppWindow.Size.Height);
        }
        LayoutChanged();
    }

    internal WindowState Save() => closedState ?? new WindowState
    {
        Device = Device.PeerId,
        Bounds = bounds,
        Maximized = AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Maximized },
        Pinned = Pinned,
        Editor = Editor.Save(),
        Focus = Editor.FocusIndex,
        Tools = Tools.Layout.Copy(),
        Conversation = IsConversationWindow,
    };

    internal bool Pinned
    {
        get => AppWindow.Presenter is OverlappedPresenter { IsAlwaysOnTop: true };
        set
        {
            if (AppWindow.Presenter is OverlappedPresenter presenter && presenter.IsAlwaysOnTop != value)
            {
                presenter.IsAlwaysOnTop = value;
                LayoutChanged();
            }
        }
    }

    internal void LayoutChanged()
    {
        if (!closed)
        {
            Shell.Changed();
        }
    }

    internal void ToolsChanged()
    {
        if (closed)
        {
            return;
        }
        if (!IsConversationWindow)
        {
            Shell.Remember(Tools.Layout);
        }
        LayoutChanged();
        ShowOutlineButtons();
    }

    void ShowMarks()
    {
        TitleIcon.ImageSource = Core.Brand("small", Root.ActualTheme == ElementTheme.Dark);
    }

    void SetForeground(bool active)
    {
        if (closed)
        {
            return;
        }
        foreground = active;
        Hub.SetActivity(Device, Device, active);
        NoteSeen();
    }

    internal void HubChanged()
    {
        if (closed)
        {
            return;
        }
        if (!Device.IsLocal && Hub.State != null && !Hub.Devices().Any(contact => contact.PeerId == Device.PeerId))
        {
            SwitchTo(Device.Local);
        }
        Render();
        List.Render();
    }

    void ListingChanged()
    {
        if (closed)
        {
            return;
        }
        var configuration = Listing.Configuration;
        foreach (var tab in Editor.Tabs())
        {
            if (tab.View is { } view)
            {
                view.Model.Configuration = configuration;
                view.Model.ObserveActivity(Listing.Active.GetValueOrDefault(view.Model.Target.ConversationID));
            }
        }
        List.ListChanged();
        NoteSeen();
        Render();
    }

    internal async Task<ContentDialogResult> ShowDialog(ContentDialog dialog)
    {
        await dialogs.WaitAsync();
        try
        {
            dialog.XamlRoot = Root.XamlRoot;
            return await dialog.ShowAsync();
        }
        finally
        {
            dialogs.Release();
        }
    }

    internal Task<string?> PickFolder() => Native.PickFolder(this);

    internal void EditProject(string path) => List.EditProject(path);

    internal void OpenSettings(SettingsPage page) => Shell.OpenSettings(page, Device);

    internal bool Foreground => foreground && !closed;

    internal string? ShownID => Editor.Focused.Selected?.Target is { Unsent: false } target ? target.ConversationID : null;

    ConversationView? FocusedView => Editor.Focused.Selected?.View;

    internal void Show(Tab tab)
    {
        if (tab.View == null)
        {
            var view = new ConversationView(new Conversation(Shell.Core, Device, tab.Target, Listing.Configuration,
                Listing.Active.GetValueOrDefault(tab.Target.ConversationID)), this);
            tab.View = view;
            tab.Host.Child = view;
            Follow(tab);
            PlaceComposers();
        }
        TabChanged(tab);
    }

    void Follow(Tab tab)
    {
        if (tab.View is not { } view)
        {
            return;
        }
        void Changed() => TabChanged(tab);
        view.Model.Changed += Changed;
        tab.Unfollow = () => view.Model.Changed -= Changed;
    }

    void TabChanged(Tab tab)
    {
        if (closed)
        {
            return;
        }
        if (tab.View is { } view)
        {
            tab.Target = view.Model.Target;
            if (!tab.Target.Unsent && view.Model.HasHandedOffDraftCache && view.Model.FlushComposerCache() && Shell.CheckpointLayout())
                view.Model.RetireHandedOffDraftCache();
        }
        var title = tab.Title;
        tab.Item.Header = title;
        ToolTipService.SetToolTip(tab.Item, title);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(tab.Item, title);
        var model = tab.View?.Model;
        var state = model?.Interaction != null ? "\uE7BA" : model?.Working == true ? "\uE895" : "";
        if (state != tab.State)
        {
            tab.State = state;
            tab.Item.IconSource = state.Length > 0 ? new FontIconSource { Glyph = state } : null;
        }
        if (tab == Editor.Focused.Selected)
        {
            Render();
            ShowOutlineButtons();
        }
    }

    void Render()
    {
        if (closed)
        {
            return;
        }
        var deviceName = Hub.DeviceName(Device);
        DeviceButton.Content = deviceName;
        var title = Editor.Focused.Selected?.Title;
        Title = title == null ? $"Velune — {deviceName}" : $"{title} — {deviceName} — Velune";
        AppTitleBar.IsBackButtonVisible = Editor.Focused.Selected is { Back.Count: > 0 };
        NewButton.IsEnabled = Listing.Configuration.Runtimes.Count > 0;
    }

    internal void FocusChanged()
    {
        if (closed)
        {
            return;
        }
        outline.Follow(FocusedView);
        linked.Follow(FocusedView);
        PlaceComposers();
        List.ShowSelection();
        ShowOutlineButtons();
        NoteSeen();
        Render();
    }

    internal void ShowOutlineButtons()
    {
        var button = Tools.Layout.Tools[Tool.Outline].Place == Place.Button;
        var linkedButton = Tools.Layout.Tools[Tool.Linked].Place == Place.Button;
        foreach (var pane in Editor.Panes())
        {
            pane.OutlineButton.Visibility = button ? Visibility.Visible : Visibility.Collapsed;
            var view = pane.Selected?.View;
            pane.LinkedButton.Visibility = linkedButton && LinkedAgentsTool.Has(view) ? Visibility.Visible : Visibility.Collapsed;
            pane.OutlineButton.IsEnabled = view?.HasOutline == true;
            pane.OutlineButton.IsChecked = view?.OutlineFolded == true;
        }
    }

    internal void PlaceComposers()
    {
        var inPane = Tools.Layout.Tools[Tool.Composer].Place == Place.InPane;
        composerHost.Child = null;
        foreach (var tab in Editor.Tabs())
        {
            tab.View?.ComposerInPane(inPane);
        }
        if (!inPane && FocusedView is { } view)
        {
            composerHost.Child = view.ComposerArea;
        }
    }

    string? readVisitId;
    long readVisitStarted = System.Diagnostics.Stopwatch.GetTimestamp();
    ConversationReference? attemptedRead;

    internal void NoteSeen()
    {
        var id = ShownID;
        if (readVisitId != id)
        {
            readVisitId = id;
            readVisitStarted = System.Diagnostics.Stopwatch.GetTimestamp();
            attemptedRead = null;
        }
        if (closed || !foreground || id is null || Shell.Listings.MarkingRead(Device, id)
            || FocusedView?.DisplayedRead is not { } observed || observed.ConversationId != id
            || FocusedView?.Model.Snapshot?.Conversation is not { } body
            || observed != ConversationRead.Reference(body, markingRead: true)
            || attemptedRead == observed) return;
        attemptedRead = observed;
        Shell.Listings.MarkRead(Device, observed, (ulong)System.Diagnostics.Stopwatch.GetElapsedTime(readVisitStarted).TotalMilliseconds);
    }

    internal void OpenDraftOnDevice(Device device, string text)
    {
        var destination = Shell.NewWindow(device);
        if (text.Length > 0)
        {
            var draft = destination.FocusedView ?? throw new InvalidOperationException(L10n.Text("新窗口没有打开草稿"));
            draft.SetInput(text);
        }
    }

    internal void NewConversationInGroup(string? project, string? runtime)
    {
        if (FocusedView?.Model is { Target.Unsent: true } draft)
        {
            draft.SelectProject(project);
            if (runtime != null) draft.ChooseRuntime(runtime);
            Shell.Changed();
            FocusedView?.FocusInput();
            return;
        }
        Open(Target.Draft() with { Project = project, RuntimeID = runtime ?? "" }, Opening.NewTab);
    }

    internal void Open(Target target, Opening how)
    {
        if (!target.Unsent && Editor.Find(target.ConversationID) is { } shown)
        {
            Editor.Select(shown);
            return;
        }
        switch (how)
        {
            case Opening.NewTab:
                Editor.NewTab(Editor.Focused, target);
                break;
            case Opening.SplitRight or Opening.SplitDown:
                Editor.SplitWith(Editor.Focused, how == Opening.SplitDown, new Tab(target));
                break;
            default:
                if (Editor.Focused.Selected is { } tab)
                {
                    Navigate(tab, target, true);
                }
                else
                {
                    Editor.NewTab(Editor.Focused, target);
                }
                break;
        }
    }

    void Navigate(Tab tab, Target target, bool remember)
    {
        if (remember && !tab.Target.Unsent)
        {
            tab.Back.Push(tab.Target);
            tab.Forward.Clear();
        }
        tab.Unfollow?.Invoke();
        tab.Unfollow = null;
        tab.View?.Close();
        tab.View = null;
        tab.Host.Child = null;
        tab.Target = target;
        Show(tab);
        FocusChanged();
        LayoutChanged();
    }

    void Back(Tab? tab, bool back)
    {
        if (tab == null || (back ? tab.Back : tab.Forward).Count == 0)
        {
            return;
        }
        var target = (back ? tab.Back : tab.Forward).Pop();
        if (!tab.Target.Unsent)
        {
            (back ? tab.Forward : tab.Back).Push(tab.Target);
        }
        Navigate(tab, target, false);
    }

    internal void ShowLinked(Pane pane)
    {
        if (pane.Selected?.View is not { } view || !LinkedAgentsTool.Has(view))
        {
            return;
        }
        var shown = new LinkedAgentsTool(this) { Width = 320, MaxHeight = 420 };
        shown.Follow(view);
        var flyout = new Flyout { Content = shown, Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight };
        flyout.Closed += (_, _) => shown.Follow(null);
        flyout.ShowAt(pane.LinkedButton);
    }

    internal async void OpenLinked(string conversationID, LinkedConversationOpening? how = null)
    {
        var target = Device;
        ListedConversation? found;
        try
        {
            found = await Shell.Core.Call(target, NativeOperation.ConversationRead, application => application.FindConversation(conversationID));
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("打开关联会话"), failure, target);
            return;
        }
        if (closed || target != Device)
        {
            return;
        }
        if (found == null)
        {
            Problems.Report(L10n.Text("打开关联会话"), L10n.Text("这台设备上找不到该会话。"), target);
            return;
        }
        var linked = new Target(found.Conversation.RuntimeId, found.Conversation.Id, found.Conversation.Title.DisplayTitle());
        switch (how ?? Listing.Configuration.LinkedOpening)
        {
            case LinkedConversationOpening.CurrentTab:
                Open(linked, Opening.CurrentTab);
                break;
            case LinkedConversationOpening.NewWindow when Editor.Find(linked.ConversationID) == null:
                Shell.OpenConversationWindow(Device, null, linked, null);
                break;
            case LinkedConversationOpening.Sheet when Editor.Find(linked.ConversationID) == null:
                ShowSheet(linked);
                break;
            default:
                Open(linked, Opening.NewTab);
                break;
        }
    }

    async void ShowSheet(Target target)
    {
        var view = new ConversationView(new Conversation(Shell.Core, Device, target, Listing.Configuration,
            Listing.Active.GetValueOrDefault(target.ConversationID)), this)
        {
            Width = Math.Max(Root.ActualWidth * 0.8, 480),
            Height = Math.Max(Root.ActualHeight * 0.75, 360),
        };
        var dialog = new ContentDialog
        {
            Title = target.Title,
            Content = view,
            PrimaryButtonText = L10n.Text("转到标签页"),
            SecondaryButtonText = L10n.Text("在新窗口中打开"),
            CloseButtonText = L10n.Text("关闭"),
            DefaultButton = ContentDialogButton.None,
        };
        dialog.Resources["ContentDialogMaxWidth"] = 4000.0;
        dialog.Resources["ContentDialogMaxHeight"] = 4000.0;
        var result = await ShowDialog(dialog);
        dialog.Content = null;
        if (closed || result == ContentDialogResult.None)
        {
            view.Close();
            return;
        }
        view.Width = double.NaN;
        view.Height = double.NaN;
        var tab = new Tab(view.Model.Target) { View = view };
        tab.Host.Child = view;
        if (result == ContentDialogResult.Secondary)
        {
            Shell.OpenConversationWindow(Device, tab, null, null);
            return;
        }
        Follow(tab);
        var pane = Editor.Focused;
        Editor.Insert(pane, tab, pane.Selected is { } selected ? pane.View.TabItems.IndexOf(selected.Item) + 1 : pane.Count);
    }

    internal void SaveTitle(ListedConversation listed, string title)
    {
        Shell.Listings.Manage(Device, L10n.Text("重命名会话"), application => ConversationManagementFeedback.From(
            application.RenameConversation(listed.Conversation.RuntimeId, listed.Conversation.Id, title)), () =>
        {
            var conversations = Listing.Conversations;
            var at = conversations.FindIndex(row => row.Conversation.Id == listed.Conversation.Id);
            if (at >= 0)
            {
                var row = conversations[at];
                conversations[at] = row with { Conversation = row.Conversation with { Title = new ConversationTitle.Native(title) } };
            }
        });
    }

    internal void Reread()
    {
        Shell.Listings.Reread(Device);
        foreach (var tab in Editor.Tabs())
        {
            tab.View?.Model.Load();
        }
    }

    internal void Deleted(string conversationID)
    {
        if (Editor.Find(conversationID) is { } tab)
        {
            Editor.Close(tab, false);
        }
    }

    internal void SwitchTo(Device next)
    {
        if (next == Device || closed)
        {
            return;
        }
        Hub.SetActivity(Device, next, foreground);
        Shell.Listings.Leave(Device, ListingChanged);
        Editor.CloseAll();
        Device = next;
        Editor = new Editor(this, EditorHost, new PaneState(), 0);
        Shell.Listings.Follow(Device, ListingChanged);
        List.DeviceChanged();
        foreach (var pane in Editor.Panes())
        {
            if (pane.Selected is { } tab)
            {
                Show(tab);
            }
        }
        FocusChanged();
        LayoutChanged();
    }

    void FocusComposer()
    {
        var state = Tools.Layout.Tools[Tool.Composer];
        if (state.Place == Place.Dock && !Tools.Layout.Visible(Tool.Composer))
        {
            Tools.SetShown(Tool.Composer, true);
        }
        FocusedView?.FocusInput();
    }
}
