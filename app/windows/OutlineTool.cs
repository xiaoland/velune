using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class OutlineTool : UserControl
{
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single, IsItemClickEnabled = true };
    readonly TextBlock empty = new() { Style = Ui.Style("SecondaryTextStyle"), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(12, 8, 12, 8) };
    readonly Button older = new() { Margin = new Thickness(12, 8, 12, 8), Visibility = Visibility.Collapsed };
    ConversationView? view;
    List<(string Id, string Text)> shown = [];

    public OutlineTool()
    {
        var root = new Grid();
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        root.Children.Add(older);
        Grid.SetRow(list, 1);
        Grid.SetRow(empty, 1);
        root.Children.Add(list);
        root.Children.Add(empty);
        Content = root;
        list.ItemClick += (_, e) =>
        {
            if (e.ClickedItem is ListViewItem { Tag: string id })
            {
                view?.GoToEntry(id);
            }
        };
        older.Click += async (_, _) =>
        {
            if (view != null) await view.LoadEarlierTranscript();
        };
    }

    public void Follow(ConversationView? next)
    {
        if (view == next)
        {
            Render();
            return;
        }
        if (view != null)
        {
            view.Model.Changed -= Render;
        }
        view = next;
        if (view != null)
        {
            view.Model.Changed += Render;
        }
        shown = [];
        Render();
    }

    public void Render()
    {
        var entries = view?.OutlineEntries() ?? [];
        if (view != null) view.RenderHistoryPageButton(older);
        else older.Visibility = Visibility.Collapsed;
        empty.Text = view == null ? L10n.Text("没有打开的会话。") : L10n.Text("还没有用户消息。");
        empty.Visibility = entries.Count == 0 && view?.Model.HasOlderHistory != true ? Visibility.Visible : Visibility.Collapsed;
        if (entries.SequenceEqual(shown))
        {
            return;
        }
        shown = entries;
        list.Items.Clear();
        foreach (var (id, text) in entries)
        {
            var item = new ListViewItem
            {
                Tag = id,
                Content = new TextBlock { Text = text, TextTrimming = TextTrimming.CharacterEllipsis },
            };
            ToolTipService.SetToolTip(item, text);
            list.Items.Add(item);
        }
    }
}
