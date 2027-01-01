using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class LinkedAgentsTool : UserControl
{
    readonly WorkspaceWindow window;
    readonly StackPanel groups = new() { Spacing = 4, Padding = new Thickness(0, 4, 0, 8) };
    readonly TextBlock empty = new() { Style = Ui.Style("SecondaryTextStyle"), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(12, 8, 12, 8) };
    ConversationView? view;
    string shown = "";
    string? conversationID;
    bool completedExpanded;

    sealed record Linked(string ConversationID, string Title, string Detail);
    sealed record Group(string Title, List<Linked> Items, bool Completed = false);

    public LinkedAgentsTool(WorkspaceWindow window)
    {
        this.window = window;
        var root = new Grid();
        root.Children.Add(new ScrollViewer { Content = groups });
        root.Children.Add(empty);
        Content = root;
    }

    public void Follow(ConversationView? next)
    {
        if (view != next)
        {
            if (view != null)
            {
                view.Model.Changed -= Render;
                window.Shell.Listings.Leave(view.Model.Device, Render);
            }
            view = next;
            conversationID = null;
            completedExpanded = false;
            shown = "";
            if (view != null)
            {
                view.Model.Changed += Render;
                window.Shell.Listings.Follow(view.Model.Device, Render);
            }
        }
        Render();
    }

    public static bool Has(ConversationView? view) =>
        view?.Model is { } model && (model.ParentID != null || model.Snapshot is { SubAgents.Length: > 0 } or { Collaborators.Length: > 0 });

    List<Group> Groups()
    {
        var found = new List<Group>();
        if (view?.Model is not { } model)
        {
            return found;
        }
        var listing = window.Shell.Listings.Of(model.Device);
        var active = listing.Active;
        string State(string id, bool failed) =>
            active.TryGetValue(id, out var running) && running.PendingInteractions > 0 ? L10n.Text("等待处理")
            : running?.RunState == RunState.Running ? L10n.Text("运行中")
            : failed ? L10n.Text("失败")
            : L10n.Text("已结束");
        if (model.ParentID is { } parent)
        {
            var title = listing.Conversations.FirstOrDefault(listed => listed.Conversation.Id == parent)?.Conversation.Title.DisplayTitle() ?? L10n.Text("父会话");
            found.Add(new(L10n.Text("父会话"), [new Linked(parent, title, "")]));
        }
        if (model.Snapshot is { SubAgents.Length: > 0 } withSubAgents)
        {
            var running = new List<Linked>();
            var completed = new List<Linked>();
            foreach (var agent in withSubAgents.SubAgents)
            {
                var activity = active.GetValueOrDefault(agent.ConversationId);
                var waiting = activity is { PendingInteractions: > 0 };
                var working = activity?.RunState is RunState.Running or RunState.Stopping or RunState.Elsewhere;
                var detail = waiting ? L10n.Text("等待处理") : activity?.RunState == RunState.Stopping ? L10n.Text("正在停止")
                    : working ? L10n.Text("运行中") : agent.Failed ? L10n.Text("失败") : L10n.Text("已结束");
                var row = new Linked(agent.ConversationId, agent.Title.Length > 0 ? agent.Title : L10n.Text("子代理"), detail);
                (waiting || working ? running : completed).Add(row);
            }
            if (running.Count > 0) found.Add(new(L10n.Text("子代理"), running));
            if (completed.Count > 0) found.Add(new(L10n.Text("已结束的子代理（{value}）", completed.Count), completed, Completed: true));
        }
        if (model.Snapshot is { Collaborators.Length: > 0 } withCollaborators)
        {
            found.Add(new(L10n.Text("协作"), [.. withCollaborators.Collaborators.Select(collaborator =>
            {
                var direction = collaborator.Contacted && collaborator.ContactedBy ? L10n.Text("互相联系")
                    : collaborator.Contacted ? L10n.Text("联系了对方") : L10n.Text("对方联系了它");
                var detail = string.Join(" · ", new[] { collaborator.RuntimeName ?? "", direction, State(collaborator.ConversationId, false) }.Where(part => part.Length > 0));
                return new Linked(collaborator.ConversationId, collaborator.Title.Length > 0 ? collaborator.Title : L10n.Text("会话"), detail);
            })]));
        }
        return found;
    }

    public void Render()
    {
        if (window.IsClosed) return;
        var nextID = view?.Model.Snapshot?.Conversation.Id ?? view?.Model.Target.ConversationID;
        if (conversationID != nextID)
        {
            conversationID = nextID;
            completedExpanded = false;
            shown = "";
        }
        var found = Groups();
        empty.Text = view == null ? L10n.Text("没有打开的会话。") : L10n.Text("这个会话还没有关联的代理。");
        empty.Visibility = found.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        var key = string.Join("\n", found.SelectMany(group => group.Items.Select(item => group.Title + "|" + item.ConversationID + "|" + item.Title + "|" + item.Detail)));
        if (key == shown)
        {
            return;
        }
        shown = key;
        groups.Children.Clear();
        foreach (var group in found)
        {
            if (group.Completed)
            {
                var disclosure = new Expander
                {
                    Header = group.Title,
                    IsExpanded = completedExpanded,
                    Content = completedExpanded ? Rows(group.Items) : null,
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    HorizontalContentAlignment = HorizontalAlignment.Stretch,
                    Margin = new Thickness(12, 4, 12, 2),
                };
                disclosure.Expanding += (_, _) =>
                {
                    completedExpanded = true;
                    disclosure.Content ??= Rows(group.Items);
                };
                disclosure.Collapsed += (_, _) => completedExpanded = false;
                groups.Children.Add(disclosure);
                continue;
            }
            groups.Children.Add(new TextBlock { Text = group.Title, Style = Ui.Style("BodyStrongTextBlockStyle"), Margin = new Thickness(12, 8, 12, 2) });
            groups.Children.Add(Rows(group.Items));
        }
    }

    ListView Rows(List<Linked> items)
    {
        var list = new ListView { SelectionMode = ListViewSelectionMode.Single };
        foreach (var item in items)
        {
            var row = new ListViewItem { Tag = item.ConversationID, Content = Ui.TwoLines(item.Title, item.Detail) };
            ToolTipService.SetToolTip(row, item.Title);
            var id = item.ConversationID;
            row.DoubleTapped += (_, e) =>
            {
                e.Handled = true;
                window.OpenLinked(id);
            };
            var menu = new MenuFlyout();
            foreach (var (opening, name) in new[]
            {
                (LinkedConversationOpening.CurrentTab, L10n.Text("在当前标签页中打开")),
                (LinkedConversationOpening.NewTab, L10n.Text("在新标签页中打开")),
                (LinkedConversationOpening.Sheet, L10n.Text("在浮层中打开")),
                (LinkedConversationOpening.NewWindow, L10n.Text("在新窗口中打开")),
            })
            {
                menu.Items.Add(Ui.MenuItem(name, () => window.OpenLinked(id, opening)));
            }
            row.ContextFlyout = menu;
            list.Items.Add(row);
        }
        return list;
    }
}
