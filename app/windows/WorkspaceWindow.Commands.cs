using System.Threading;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;

namespace Velune;

public sealed partial class WorkspaceWindow
{
    void FillDeviceMenu()
    {
        DeviceMenu.Items.Clear();
        void Add(string name, Device target)
        {
            var item = new RadioMenuFlyoutItem { Text = name, GroupName = "device", IsChecked = target == Device };
            item.Click += (_, _) => SwitchTo(target);
            DeviceMenu.Items.Add(item);
        }
        DeviceMenu.Items.Add(new MenuFlyoutItem { Text = L10n.Text("本机"), IsEnabled = false });
        Add(Hub.DeviceName(Device.Local), Device.Local);
        var contacts = Hub.Devices().ToArray();
        if (contacts.Length > 0)
            DeviceMenu.Items.Add(new MenuFlyoutItem { Text = L10n.Text("配对设备"), IsEnabled = false });
        foreach (var contact in contacts)
        {
            Add(contact.Name, new Device(contact.PeerId));
        }
        DeviceMenu.Items.Add(new MenuFlyoutSeparator());
        DeviceMenu.Items.Add(Ui.MenuItem(L10n.Text("添加设备…"), () => Shell.OpenSettings(SettingsPage.Devices)));
    }

    internal void FillTabMenu(MenuFlyout menu, Tab tab)
    {
        menu.Items.Clear();
        var pane = Editor.PaneOf(tab);
        if (pane == null)
        {
            return;
        }
        if (Listing.Conversations.FirstOrDefault(listed => !tab.Target.Unsent && listed.Conversation.Id == tab.Target.ConversationID) is { } listed)
        {
            var rename = Ui.MenuItem(L10n.Text("重命名…"), () => RenameTab(listed));
            rename.IsEnabled = listed.Conversation.CanRename;
            menu.Items.Add(rename);
        }
        var snapshot = tab.View?.Model.Snapshot;
        if (snapshot?.Conversation.Id != tab.Target.ConversationID) snapshot = null;
        menu.Items.Add(NativeConversationItem(tab.Target.RuntimeID, tab.Target.ConversationID,
            snapshot?.Conversation.ParentConversationId, snapshot?.ContextRuntimeId));
        menu.Items.Add(Ui.MenuItem(L10n.Text("关闭"), () => Editor.Close(tab, false)));
        var others = Ui.MenuItem(L10n.Text("关闭其他"), () => Editor.CloseOthers(tab));
        others.IsEnabled = Editor.Tabs().Skip(1).Any();
        menu.Items.Add(others);
        menu.Items.Add(new MenuFlyoutSeparator());
        if (pane.Count > 1)
        {
            menu.Items.Add(Ui.MenuItem(L10n.Text("移到右侧拆分"), () => Editor.MoveToSplit(tab, false)));
            menu.Items.Add(Ui.MenuItem(L10n.Text("移到下方拆分"), () => Editor.MoveToSplit(tab, true)));
        }
        else
        {
            menu.Items.Add(Ui.MenuItem(L10n.Text("向右拆分"), () => Editor.SplitWith(pane, false, new Tab(Target.Draft()))));
            menu.Items.Add(Ui.MenuItem(L10n.Text("向下拆分"), () => Editor.SplitWith(pane, true, new Tab(Target.Draft()))));
        }
        menu.Items.Add(Ui.MenuItem(L10n.Text("移到新窗口"), () => MoveToNewWindow(tab, null)));
        menu.Items.Add(new MenuFlyoutSeparator());
        var layout = new MenuFlyoutSubItem { Text = L10n.Text("布局") };
        foreach (var item in Tools.LayoutItems())
        {
            layout.Items.Add(item);
        }
        menu.Items.Add(layout);
    }

    internal MenuFlyoutItem NativeConversationItem(string runtimeId, string conversationId, string? parentId,
        string? contextRuntimeId = null)
    {
        var title = L10n.Text("打开原生会话");
        var device = Device;
        var sourceRuntimeId = conversationId.StartsWith("logical:", StringComparison.Ordinal) ? contextRuntimeId : runtimeId;
        var reason = conversationId.Length == 0 ? L10n.Text("会话保存后即可打开原生会话。")
            : !device.IsLocal ? L10n.Text("请在此会话所属的设备上打开。")
            : parentId != null ? L10n.Text("请在父会话中查看此子代理。")
            : sourceRuntimeId != null ? NativeRuntimeDisabledReason(device, sourceRuntimeId)
            : null;
        return reason is { } blocked
            ? Ui.DisabledMenuItem(title, blocked)
            : Ui.MenuItem(title, () => OpenNativeConversation(device, runtimeId, conversationId));
    }

    string? NativeRuntimeDisabledReason(Device device, string runtimeId)
    {
        var configuration = Listing.Configuration;
        if (configuration.Runtime(runtimeId) is not { } runtime)
            return L10n.Text("暂时找不到此会话的代理。");
        if (runtime.TypeId == RuntimeKind.Cohub)
            return null;
        if (configuration.Catalog.Environment(runtimeId) == null)
            return L10n.Text("暂时无法确定此会话的运行环境。");
        if (!configuration.Catalog.UsesLocalPaths(device, runtimeId))
            return L10n.Text("请在此会话的运行环境中打开原生界面。");
        if (runtime.TypeId == RuntimeKind.Acp &&
            (!runtime.Settings.TryGetValue("nativeViewArgs", out var args) || string.IsNullOrWhiteSpace(args)))
            return L10n.Text("请先在代理设置中配置原生查看参数。");
        return null;
    }

    async void OpenNativeConversation(Device device, string runtimeId, string conversationId)
    {
        try
        {
            var address = await Shell.Core.Call(device, NativeOperation.ConversationRead,
                application => application.OpenNativeConversation(runtimeId, conversationId));
            if (address != null)
            {
                using var browser = System.Diagnostics.Process.Start(
                    new System.Diagnostics.ProcessStartInfo(address) { UseShellExecute = true });
            }
        }
        catch (Exception error)
        {
            Problems.Report(L10n.Text("打开原生会话"), error);
        }
    }

    async void RenameTab(ListedConversation listed)
    {
        var input = new TextBox { Text = listed.Conversation.Title.DisplayTitle() };
        var dialog = new ContentDialog
        {
            Title = L10n.Text("重命名会话"),
            Content = input,
            PrimaryButtonText = L10n.Text("重命名"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Primary,
        };
        input.Loaded += (_, _) => input.SelectAll();
        if (await ShowDialog(dialog) == ContentDialogResult.Primary && input.Text.Trim() is { Length: > 0 } title && title != listed.Conversation.Title.DisplayTitle())
        {
            SaveTitle(listed, title);
        }
    }

    void Run(Command command)
    {
        var tab = Editor.Focused.Selected;
        switch (command)
        {
            case Command.NewConversation:
                if (tab is not { Target.Unsent: true })
                {
                    Editor.NewTab(Editor.Focused, null);
                }
                break;
            case Command.NewTab:
                Editor.NewTab(Editor.Focused, null);
                break;
            case Command.ReopenClosedTab:
                Editor.ReopenClosed();
                break;
            case Command.NewWindow:
                Shell.NewWindow(Device);
                break;
            case Command.CloseWindow:
                Shell.RequestClose(this);
                break;
            case Command.CloseTab:
                if (tab != null)
                {
                    Editor.Close(tab, true);
                }
                break;
            case Command.SplitRight or Command.SplitDown:
                var vertical = command == Command.SplitDown;
                if (tab != null && Editor.Focused.Count > 1)
                {
                    Editor.MoveToSplit(tab, vertical);
                }
                else
                {
                    Editor.SplitWith(Editor.Focused, vertical, new Tab(Target.Draft()));
                }
                break;
            case Command.PreviousPane:
                Editor.StepPane(-1);
                break;
            case Command.NextPane:
                Editor.StepPane(1);
                break;
            case Command.PreviousTab:
                Editor.StepTab(-1);
                break;
            case Command.NextTab:
                Editor.StepTab(1);
                break;
            case Command.Back:
                Back(tab, true);
                break;
            case Command.Forward:
                Back(tab, false);
                break;
            case Command.ToggleLeft:
                Tools.ToggleArea(Area.Left);
                break;
            case Command.ToggleRight:
                Tools.ToggleArea(Area.Right);
                break;
            case Command.ToggleBottom:
                Tools.ToggleArea(Area.Bottom);
                break;
            case Command.EditorOnly:
                Tools.ToggleEditorOnly();
                break;
            case Command.ShowList:
                Tools.ToggleTool(Tool.List);
                break;
            case Command.ShowOutline:
                Tools.ToggleTool(Tool.Outline);
                break;
            case Command.Problems:
                Shell.OpenProblems();
                break;
            case Command.ArchivedConversations:
                Shell.OpenArchivedConversations(Device);
                break;
            case Command.Analytics:
                Shell.OpenAnalytics();
                break;
            case Command.Library:
                Shell.OpenLibrary();
                break;
            case Command.ShowLinked:
                Tools.ToggleTool(Tool.Linked);
                break;
            case Command.FocusComposer:
                FocusComposer();
                break;
            case Command.FindConversation:
                if (!Tools.Layout.Visible(Tool.List))
                {
                    Tools.SetShown(Tool.List, true);
                }
                List.FocusSearch();
                break;
            case Command.Rename:
                List.RenameShown();
                break;
            case Command.CompactContext:
                if (FocusedView?.Model is { CanCompact: true } conversation)
                {
                    _ = conversation.Compact();
                }
                break;
            case Command.Settings:
                Shell.OpenSettings(SettingsPage.Keep);
                break;
            case Command.CommandPalette:
                ShowPalette(PaletteMode.Commands);
                break;
            case Command.OpenConversation:
                ShowPalette(PaletteMode.Conversations);
                break;
            case Command.ChooseRuntime or Command.ChooseModel or Command.ChooseEffort or Command.ChoosePermission when CanRun(command):
                ShowPalette(command switch
                {
                    Command.ChooseRuntime => PaletteMode.Runtime,
                    Command.ChooseModel => PaletteMode.Model,
                    Command.ChooseEffort => PaletteMode.Effort,
                    _ => PaletteMode.Permission,
                });
                break;
            case Command.NextAttention:
                GoToNextAttention();
                break;
            case Command.FocusTranscript:
                FocusedView?.FocusTranscript();
                break;
            case Command.ShortcutHelp:
                ShowShortcutHelp();
                break;
            case Command.Attach when CanRun(command):
                FocusedView?.Attach();
                break;
            case Command.Continue when CanRun(command):
                FocusedView?.ContinueTurn();
                break;
            case Command.Stop when CanRun(command):
                FocusedView?.Model.Stop();
                break;
        }
    }

    void FillMoreMenu()
    {
        MoreMenu.Items.Clear();
        if (FocusedView?.Model is { } conversation && conversation.FollowUp?.ControlHandoff is { } handoff)
        {
            var item = handoff switch
            {
                ControlHandoff.CanRelease => Ui.MenuItem(L10n.Text("释放会话控制权"), () => conversation.SetConversationHandoff(true)),
                ControlHandoff.Released => Ui.MenuItem(L10n.Text("恢复 Velune 执行"), () => conversation.SetConversationHandoff(false)),
                _ => Ui.MenuItem(L10n.Text("取消交接"), () => conversation.SetConversationHandoff(false)),
            };
            item.IsEnabled = !conversation.Busy;
            MoreMenu.Items.Add(item);
            MoreMenu.Items.Add(new MenuFlyoutSeparator());
        }
        foreach (var (command, name) in new[] { (Command.CompactContext, L10n.Text("压缩上下文")), (Command.Library, L10n.Text("资源库…")), (Command.Analytics, L10n.Text("分析…")), (Command.ArchivedConversations, L10n.Text("已归档会话…")), (Command.Problems, L10n.Text("问题…")) })
        {
            var item = Ui.MenuItem(name, () => Run(command));
            item.IsEnabled = command != Command.CompactContext || FocusedView?.Model.CanCompact == true;
            if (Commands.Bound(command) is { } keys)
            {
                item.KeyboardAcceleratorTextOverride = keys.ToString();
            }
            MoreMenu.Items.Add(item);
        }
    }
}
