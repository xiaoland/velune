using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Velune;

sealed partial class ConversationList
{
    readonly DispatcherTimer searchTimer = new() { Interval = TimeSpan.FromMilliseconds(300) };
    ConversationSearch? search;

    void AttachBrowser()
    {
        searchTimer.Tick += (_, _) =>
        {
            searchTimer.Stop();
            Search();
        };
        searchBox.TextChanged += (_, e) =>
        {
            if (e.Reason == AutoSuggestionBoxTextChangeReason.UserInput)
            {
                searchTimer.Stop();
                searchTimer.Start();
            }
        };
        searchBox.QuerySubmitted += (_, _) =>
        {
            searchTimer.Stop();
            Search();
        };
        displayMenu.Opening += (_, _) => FillDisplayMenu();
        Unloaded += (_, _) => searchTimer.Stop();
    }

    bool Searching => search != null && searchBox.Text.Trim().Length > 0;

    (IReadOnlyList<ConversationGroup> Groups, IReadOnlyList<ListedConversation> Conversations) Shown() =>
        Searching
            ? (search!.Groups, search.Conversations.Where(listed => listed.Conversation.ParentConversationId == null).ToList())
            : (Listing.Groups, Listing.Conversations);

    public void ListChanged()
    {
        Render();
        if (Searching)
        {
            Search();
        }
    }

    async void Search()
    {
        var text = searchBox.Text.Trim();
        if (text.Length == 0)
        {
            search = null;
            Render();
            return;
        }
        var target = Device;
        try
        {
            var found = await window.Shell.Core.Call(target, NativeOperation.ConversationRead, application => application.SearchConversations(text));
            if (target == Device && searchBox.Text.Trim() == text)
            {
                search = found;
                Render();
            }
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("搜索会话"), failure, target);
        }
    }

    void ClearSearch()
    {
        searchBox.Text = "";
        search = null;
    }

    void Change(string source, NativeOperation operation, Func<VeluneApplication, ConfigurationSnapshot> work) => Listings.Change(Device, source, operation, work);

    void SavePreferences(ConversationBrowserPreferences preferences)
    {
        Listing.Preferences = preferences;
        Change(L10n.Text("更改会话列表的显示"), NativeOperation.ConfigurationWrite, application => application.SetConversationBrowserPreferences(preferences));
    }

    void Organize(List<ListedConversation> chosen, ConversationOrganizationChange change)
    {
        var references = chosen.Select(listed => ConversationRead.Reference(listed.Conversation, change is ConversationOrganizationChange.MarkRead)).ToArray();
        Listings.Manage(Device, L10n.Text("整理会话"), application => ConversationManagementFeedback.From(application.OrganizeConversations(references, change)));
    }

    static MenuFlyoutItem MenuItem(string text, Action chosen, bool enabled = true)
    {
        var item = new MenuFlyoutItem { Text = text, IsEnabled = enabled };
        item.Click += (_, _) => chosen();
        return item;
    }

    static RadioMenuFlyoutItem Radio(string group, string text, bool chosen, Action choose)
    {
        var item = new RadioMenuFlyoutItem { Text = text, GroupName = group, IsChecked = chosen };
        item.Click += (_, _) => choose();
        return item;
    }

    static MenuFlyoutItem MenuHeading(string text) => new() { Text = text, IsEnabled = false };

    void FillDisplayMenu()
    {
        displayMenu.Items.Clear();
        if (Listing.Preferences is { } preferences)
        {
            FillBrowsing(preferences);
            displayMenu.Items.Add(new MenuFlyoutSeparator());
        }
        displayMenu.Items.Add(MenuItem(L10n.Text("重新读取"), window.Reread));
        displayMenu.Items.Add(new MenuFlyoutSeparator());
        displayMenu.Items.Add(window.Tools.PlaceMenu(Tool.List, L10n.Text("布局")));
    }

    void FillBrowsing(ConversationBrowserPreferences preferences)
    {
        displayMenu.Items.Add(MenuHeading(L10n.Text("分组")));
        foreach (var (grouping, name) in new[] { (ConversationBrowserGrouping.None, L10n.Text("不分组")), (ConversationBrowserGrouping.Runtime, L10n.Text("按代理")), (ConversationBrowserGrouping.Project, L10n.Text("按项目")), (ConversationBrowserGrouping.Status, L10n.Text("状态")) })
        {
            displayMenu.Items.Add(Radio("grouping", name, preferences.Grouping == grouping, () => SavePreferences(preferences with { Grouping = grouping })));
        }
        if (preferences.Grouping is ConversationBrowserGrouping.Project or ConversationBrowserGrouping.Runtime)
        {
            displayMenu.Items.Add(new MenuFlyoutSeparator());
            displayMenu.Items.Add(MenuHeading(L10n.Text("组排序")));
            displayMenu.Items.Add(Radio("groupSort", L10n.Text("创建时间"), preferences.GroupSort == ConversationGroupSort.Activity,
                () => SavePreferences(preferences with { GroupSort = ConversationGroupSort.Activity })));
            displayMenu.Items.Add(Radio("groupSort", L10n.Text("手动"), preferences.GroupSort == ConversationGroupSort.Manual,
                () => SetManualOrder(GroupOrder())));
        }
        displayMenu.Items.Add(new MenuFlyoutSeparator());
        var initiators = new MenuFlyoutSubItem { Text = L10n.Text("发起者") };
        foreach (var (value, label) in new[] { (ConversationInitiatorFilter.Human, L10n.Text("我发起的")), (ConversationInitiatorFilter.All, L10n.Text("全部")),
                     (ConversationInitiatorFilter.Agent, L10n.Text("代理发起的")), (ConversationInitiatorFilter.Automation, L10n.Text("自动化")) })
        {
            initiators.Items.Add(Radio("initiatorFilter", label, (preferences.Initiator ?? ConversationInitiatorFilter.Human) == value,
                () => SavePreferences(preferences with { Initiator = value == ConversationInitiatorFilter.Human ? null : value })));
        }
        displayMenu.Items.Add(initiators);
        var runtimes = new MenuFlyoutSubItem { Text = L10n.Text("代理：") + (preferences.RuntimeId is { } runtimeID ? Listing.Configuration.Runtime(runtimeID)?.Name ?? L10n.Text("已移除") : L10n.Text("全部")) };
        runtimes.Items.Add(Radio("runtimeFilter", L10n.Text("全部"), preferences.RuntimeId == null, () => SavePreferences(preferences with { RuntimeId = null })));
        Ui.AddAgentChoices(runtimes.Items, Listing.Configuration, Listing.Configuration.Runtimes, runtime =>
            Radio("runtimeFilter", runtime.Name, preferences.RuntimeId == runtime.Id, () => SavePreferences(preferences with { RuntimeId = runtime.Id })));
        displayMenu.Items.Add(runtimes);
        var shownProject = preferences.Project switch
        {
            ConversationBrowserProject.Unspecified => L10n.Text("无项目"),
            ConversationBrowserProject.Path { PathValue: var path } => ProjectName(path),
            _ => L10n.Text("全部"),
        };
        var projects = new MenuFlyoutSubItem { Text = L10n.Text("项目：") + shownProject };
        projects.Items.Add(Radio("projectFilter", L10n.Text("全部"), preferences.Project is ConversationBrowserProject.All,
            () => SavePreferences(preferences with { Project = new ConversationBrowserProject.All() })));
        projects.Items.Add(Radio("projectFilter", L10n.Text("无项目"), preferences.Project is ConversationBrowserProject.Unspecified,
            () => SavePreferences(preferences with { Project = new ConversationBrowserProject.Unspecified() })));
        foreach (var project in Listing.Projects)
        {
            var path = project.Path;
            projects.Items.Add(Radio("projectFilter", ProjectName(path), preferences.Project is ConversationBrowserProject.Path { } chosen && chosen.PathValue == path,
                () => SavePreferences(preferences with { Project = new ConversationBrowserProject.Path(path) })));
        }
        displayMenu.Items.Add(projects);
        if (preferences.RuntimeId != null || preferences.Project is not ConversationBrowserProject.All ||
            (preferences.Initiator ?? ConversationInitiatorFilter.Human) != ConversationInitiatorFilter.Human)
        {
            displayMenu.Items.Add(MenuItem(L10n.Text("清除筛选"), () => SavePreferences(preferences with
            {
                RuntimeId = null, Project = new ConversationBrowserProject.All(), Initiator = null,
            })));
        }
        if (Listing.Projects.Length > 0)
        {
            var editProjects = new MenuFlyoutSubItem { Text = L10n.Text("编辑项目") };
            foreach (var project in Listing.Projects)
            {
                var path = project.Path;
                editProjects.Items.Add(MenuItem(ProjectName(path), () => EditProject(path)));
            }
            displayMenu.Items.Add(editProjects);
        }

        displayMenu.Items.Add(new MenuFlyoutSeparator());
        displayMenu.Items.Add(MenuItem(L10n.Text("已归档会话…"), () => window.Shell.OpenArchivedConversations(Device)));
    }

    string ProjectName(string path) =>
        Listing.Projects.FirstOrDefault(project => project.Path == path)?.Name is { Length: > 0 } name ? name : Listing.LastPart(path);

    List<ConversationGroupKey> GroupOrder() =>
        [.. Listing.Groups.Select(group => group.Key).Where(key => key is ConversationGroupKey.Runtime or ConversationGroupKey.Project)];

    void SetManualOrder(List<ConversationGroupKey> order)
    {
        if (Listing.Preferences is not { } preferences)
        {
            return;
        }
        var grouping = preferences.Grouping;
        var others = preferences.GroupOrder.Where(key => grouping == ConversationBrowserGrouping.Runtime
            ? key is not ConversationGroupKey.Runtime
            : key is not ConversationGroupKey.Project);
        SavePreferences(preferences with { GroupSort = ConversationGroupSort.Manual, GroupOrder = [.. others, .. order] });
    }

    void MoveGroup(ConversationGroupKey key, int to)
    {
        var order = GroupOrder();
        var at = order.FindIndex(shown => Listing.GroupID(shown) == Listing.GroupID(key));
        if (at < 0)
        {
            return;
        }
        order.RemoveAt(at);
        order.Insert(Math.Clamp(to, 0, order.Count), key);
        SetManualOrder(order);
    }

    void FillGroupMenu(MenuFlyout menu, string id)
    {
        menu.Items.Clear();
        var group = Shown().Groups.FirstOrDefault(group => "group:" + Listing.GroupID(group.Key) == id);
        if (group == null)
        {
            return;
        }
        if (group.Key is ConversationGroupKey.Project project)
            menu.Items.Add(MenuItem(L10n.Text("新建会话"), () => window.NewConversationInGroup(project.Path, null)));
        else if (group.Key is ConversationGroupKey.Runtime runtime)
            menu.Items.Add(MenuItem(L10n.Text("新建会话"), () => window.NewConversationInGroup(null, runtime.RuntimeId)));
        if (group.Key is ConversationGroupKey.Project { Path: { } path })
        {
            menu.Items.Add(MenuItem(L10n.Text("编辑项目…"), () => EditProject(path)));
        }
        if (!Searching && group.Key is (ConversationGroupKey.Runtime or ConversationGroupKey.Project))
        {
            var order = GroupOrder();
            var at = order.FindIndex(shown => Listing.GroupID(shown) == Listing.GroupID(group.Key));
            if (menu.Items.Count > 0)
            {
                menu.Items.Add(new MenuFlyoutSeparator());
            }
            menu.Items.Add(MenuItem(L10n.Text("上移"), () => MoveGroup(group.Key, at - 1), at > 0));
            menu.Items.Add(MenuItem(L10n.Text("下移"), () => MoveGroup(group.Key, at + 1), at >= 0 && at < order.Count - 1));
            menu.Items.Add(MenuItem(L10n.Text("移到最前"), () => MoveGroup(group.Key, 0), at > 0));
            menu.Items.Add(MenuItem(L10n.Text("移到最后"), () => MoveGroup(group.Key, order.Count), at >= 0 && at < order.Count - 1));
        }
        if (menu.Items.Count == 0)
        {
            menu.Items.Add(MenuHeading(group.Key is ConversationGroupKey.Pinned ? L10n.Text("置顶的会话总在最前") : L10n.Text("此分组使用固定顺序")));
        }
    }

    void FillConversationMenu(MenuFlyout menu, string id)
    {
        menu.Items.Clear();
        if (Listed(id) is not { } clicked)
        {
            return;
        }
        var chosen = Chosen();
        if (!chosen.Any(listed => listed.Conversation.Id == id))
        {
            chosen = [clicked];
        }
        if (chosen is [var one])
        {
            var target = Target(one);
            menu.Items.Add(MenuItem(L10n.Text("在新标签页中打开"), () => window.Open(target, Opening.NewTab)));
            menu.Items.Add(MenuItem(L10n.Text("在右侧拆分中打开"), () => window.Open(target, Opening.SplitRight)));
            menu.Items.Add(MenuItem(L10n.Text("在下方拆分中打开"), () => window.Open(target, Opening.SplitDown)));
            menu.Items.Add(MenuItem(L10n.Text("在新窗口中打开"), () => window.Shell.OpenConversationWindow(Device, null, target, null)));
            menu.Items.Add(window.NativeConversationItem(one.Conversation.RuntimeId, one.Conversation.Id,
                one.Conversation.ParentConversationId));
            menu.Items.Add(new MenuFlyoutSeparator());
            if (Device.IsLocal && one.Conversation.ParentConversationId is null)
                menu.Items.Add(MenuItem(L10n.Text("分享到 ChatGPT…"), () => ShareWithChatGPT(one.Conversation)));
            var rename = MenuItem(L10n.Text("重命名…"), () => Rename(one), one.Conversation.CanRename);
            rename.KeyboardAcceleratorTextOverride = "F2";
            menu.Items.Add(rename);
            menu.Items.Add(new MenuFlyoutSeparator());
        }
        else
        {
            menu.Items.Add(MenuHeading(L10n.Text("已选择 {value} 个会话", chosen.Count)));
        }
        var pinned = chosen.All(listed => listed.Pinned);
        menu.Items.Add(MenuItem(pinned ? L10n.Text("取消置顶") : L10n.Text("置顶"), () => Organize(chosen, pinned
            ? new ConversationOrganizationChange.Unpin()
            : new ConversationOrganizationChange.Pin())));
        var unread = chosen.Any(listed => listed.Unread);
        menu.Items.Add(MenuItem(unread ? L10n.Text("标为已读") : L10n.Text("标为未读"), () => Organize(chosen, unread
            ? new ConversationOrganizationChange.MarkRead()
            : new ConversationOrganizationChange.MarkUnread())));
        var move = new MenuFlyoutSubItem { Text = L10n.Text("移到项目") };
        foreach (var project in Listing.Projects)
        {
            var path = project.Path;
            move.Items.Add(Radio("move:" + id, ProjectName(path), chosen.All(listed => listed.Project == path),
                () => Organize(chosen, new ConversationOrganizationChange.MoveToProject(path))));
        }
        if (chosen.Any(listed => listed.Moved))
        {
            move.Items.Add(new MenuFlyoutSeparator());
            move.Items.Add(MenuItem(L10n.Text("回到工作目录所在的项目"), () => Organize(chosen, new ConversationOrganizationChange.MoveToProject(null))));
        }
        if (move.Items.Count == 0)
        {
            move.Items.Add(MenuHeading(L10n.Text("还没有项目")));
        }
        menu.Items.Add(move);
        var archived = chosen.All(listed => listed.Archived);
        menu.Items.Add(MenuItem(archived ? L10n.Text("取消归档") : L10n.Text("归档"), () => Organize(chosen, archived
            ? new ConversationOrganizationChange.Unarchive()
            : new ConversationOrganizationChange.Archive())));
        if (chosen is [var single])
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            var copy = new MenuFlyoutSubItem { Text = L10n.Text("拷贝") };
            copy.Items.Add(MenuItem(L10n.Text("会话 ID"), () => Copy(single.Conversation.Id)));
            copy.Items.Add(MenuItem(L10n.Text("Velune 链接"), () => Copy($"velune://conversation?runtime={Uri.EscapeDataString(single.Conversation.RuntimeId)}&id={Uri.EscapeDataString(single.Conversation.Id)}")));
            if (single.AgentsUri is { } uri)
            {
                copy.Items.Add(MenuItem("xURL", () => Copy(uri)));
            }
            menu.Items.Add(copy);
        }
        if (chosen.All(listed => listed.Conversation.CanDelete))
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            menu.Items.Add(MenuItem(L10n.Text("删除…"), () => Delete(chosen)));
        }
    }

    static string lastChatGPTGateway = "";

    async void ShareWithChatGPT(ConversationSummary conversation)
    {
        try
        {
            var gateway = new TextBox { Header = L10n.Text("网关公钥"), Text = lastChatGPTGateway };
            var read = new CheckBox { Content = L10n.Text("读取近期消息和运行状态"), IsChecked = true };
            var send = new CheckBox { Content = L10n.Text("发送消息") };
            var stop = new CheckBox { Content = L10n.Text("停止指定轮次") };
            var content = new StackPanel { Spacing = 8 };
            content.Children.Add(new TextBlock
            {
                Text = L10n.Text("共享「{value}」将替换该网关在本机已有的共享。", conversation.Title),
                TextWrapping = TextWrapping.Wrap
            });
            content.Children.Add(gateway);
            content.Children.Add(read);
            content.Children.Add(send);
            content.Children.Add(stop);
            var dialog = new ContentDialog
            {
                Title = L10n.Text("分享到 ChatGPT"),
                Content = content,
                PrimaryButtonText = L10n.Text("共享"),
                SecondaryButtonText = L10n.Text("撤销该网关的共享"),
                CloseButtonText = L10n.Text("取消"),
                IsPrimaryButtonEnabled = !string.IsNullOrWhiteSpace(gateway.Text),
                IsSecondaryButtonEnabled = !string.IsNullOrWhiteSpace(gateway.Text),
            };
            void Update()
            {
                dialog.IsSecondaryButtonEnabled = !string.IsNullOrWhiteSpace(gateway.Text);
                dialog.IsPrimaryButtonEnabled = dialog.IsSecondaryButtonEnabled &&
                    (read.IsChecked == true || send.IsChecked == true || stop.IsChecked == true);
            }
            gateway.TextChanged += (_, _) => Update();
            foreach (var action in new[] { read, send, stop })
            {
                action.Checked += (_, _) => Update();
                action.Unchecked += (_, _) => Update();
            }
            var choice = await window.ShowDialog(dialog);
            if (choice == ContentDialogResult.None)
                return;
            var key = gateway.Text.Trim();
            var allow = new BindingSessionShare(conversation.RuntimeId, conversation.Id,
                read.IsChecked == true, send.IsChecked == true, stop.IsChecked == true);
            var core = window.Shell.Core;
            await Task.Run(() =>
            {
                var endpoint = core.Remote();
                if (choice == ContentDialogResult.Secondary)
                    endpoint.RevokeGatewaySessionShare(key);
                else
                    endpoint.ShareSessionsWithGateway(key, [allow], endpoint.ReadMcpGateway().Revision);
            });
            lastChatGPTGateway = key;
        }
        catch (Exception error)
        {
            if (XamlRoot is null)
                return;
            try
            {
                await window.ShowDialog(new ContentDialog
                {
                    Title = L10n.Text("无法更新会话共享"),
                    Content = Core.Describe(error),
                    CloseButtonText = L10n.Text("关闭"),
                });
            }
            catch (Exception) { }
        }
    }

    static void Copy(string text)
    {
        var data = new DataPackage();
        data.SetText(text);
        Clipboard.SetContent(data);
    }

    async void Delete(List<ListedConversation> chosen)
    {
        var dialog = new ContentDialog
        {
            Title = chosen.Count == 1 ? L10n.Text("删除会话？") : L10n.Text("删除 {value} 个会话？", chosen.Count.ToString()),
            Content = Ui.Text(chosen.Count == 1
                ? L10n.Text("「{value}」将从它的代理中删除，无法撤销。", chosen[0].Conversation.Title.DisplayTitle())
                : L10n.Text("所选会话将从各自的代理中删除，无法撤销。")),
            PrimaryButtonText = L10n.Text("删除"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Close,
        };
        if (await window.ShowDialog(dialog) != ContentDialogResult.Primary)
        {
            return;
        }
        foreach (var listed in chosen)
        {
            var runtimeID = listed.Conversation.RuntimeId;
            var id = listed.Conversation.Id;
            Listings.Manage(Device, L10n.Text("删除会话"), application => ConversationManagementFeedback.From(application.DeleteConversation(runtimeID, id)),
                () => window.Shell.Deleted(Device, id));
        }
    }
}
