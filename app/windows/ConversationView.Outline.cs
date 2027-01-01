using System.Diagnostics;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;

namespace Velune;

public sealed partial class ConversationView
{
    internal bool HasOutline => Model.Snapshot is { TranscriptOutline.Length: > 0 } || Model.HasOlderHistory;

    internal bool OutlineFolded => outlineFolded;

    internal void OutlineClicked(FrameworkElement button)
    {
        if (Model.Configuration.Outline == OutlinePresentation.InPlace)
        {
            SetOutlineFolded(!outlineFolded, null);
            return;
        }
        window.ShowOutlineButtons();
        ShowOutline(button);
    }

    internal List<(string Id, string Text)> OutlineEntries()
    {
        var messages = Messages();
        return [.. (Model.Snapshot?.TranscriptOutline ?? []).Select(entry =>
            (entry.Id, messages.TryGetValue(entry.MessageId, out var message) ? FirstLine(message) : ""))];
    }

    internal void GoToEntry(string id)
    {
        if (outlineFolded)
        {
            SetOutlineFolded(false, id);
            return;
        }
        if (Model.Working && Model.Snapshot?.TranscriptOutline is { Length: > 0 } entries && id == entries[^1].Id)
        {
            ScrollToEnd();
            return;
        }
        GoTo(id);
    }

    void SetOutlineFolded(bool folded, string? at)
    {
        var anchor = at ?? VisibleUserMessage();
        outlineFolded = folded;
        window.ShowOutlineButtons();
        RenderTranscript();
        if (anchor != null)
        {
            GoTo(anchor);
        }
    }

    string? VisibleUserMessage()
    {
        if (scroller == null || Model.Snapshot is not { } snapshot)
        {
            return null;
        }
        string? found = null;
        foreach (var entry in snapshot.TranscriptOutline)
        {
            if (!rows.TryGetValue(entry.Id, out var row) || !row.Element.IsLoaded || !items.Contains(row.Element))
            {
                continue;
            }
            var top = row.Element.TransformToVisual(scroller).TransformPoint(new Windows.Foundation.Point(0, 0)).Y;
            if (top > scroller.ViewportHeight / 2)
            {
                break;
            }
            found = entry.Id;
        }
        return found;
    }

    void GoTo(string id)
    {
        if (!rows.TryGetValue(id, out var row) || !items.Contains(row.Element))
        {
            return;
        }
        Follow(false);
        Transcript.ScrollIntoView(row.Element, ScrollIntoViewAlignment.Leading);
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (IsLoaded && items.Contains(row.Element))
            {
                Transcript.ScrollIntoView(row.Element, ScrollIntoViewAlignment.Leading);
            }
        });
    }

    void ShowOutline(FrameworkElement button)
    {
        var list = new ListView { SelectionMode = ListViewSelectionMode.Single, MaxHeight = 420, Width = 360 };
        var older = new Button();
        var empty = Muted(L10n.Text("还没有用户消息。"));
        var go = new Button { Content = L10n.Text("前往"), IsEnabled = false, HorizontalAlignment = HorizontalAlignment.Right };
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(older);
        panel.Children.Add(empty);
        panel.Children.Add(list);
        panel.Children.Add(go);
        var flyout = new Flyout { Content = panel, Placement = FlyoutPlacementMode.BottomEdgeAlignedRight };
        void Fill()
        {
            var selected = (list.SelectedItem as ListViewItem)?.Tag as string;
            list.Items.Clear();
            foreach (var (id, title) in OutlineEntries())
            {
                var item = new ListViewItem
                {
                    Tag = id,
                    Content = new TextBlock { Text = title, TextTrimming = TextTrimming.CharacterEllipsis },
                };
                list.Items.Add(item);
                if (id == selected) list.SelectedItem = item;
            }
            empty.Visibility = Visible(list.Items.Count == 0 && !Model.HasOlderHistory);
            list.Visibility = Visible(list.Items.Count > 0);
            RenderHistoryPageButton(older);
        }
        void Go()
        {
            if (list.SelectedItem is not ListViewItem { Tag: string id })
            {
                return;
            }
            flyout.Hide();
            GoToEntry(id);
        }
        list.SelectionChanged += (_, _) => go.IsEnabled = list.SelectedItem != null;
        list.DoubleTapped += (_, _) => Go();
        go.Click += (_, _) => Go();
        older.Click += async (_, _) =>
        {
            var loading = LoadEarlierTranscript();
            RenderHistoryPageButton(older);
            await loading;
            Fill();
        };
        Fill();
        flyout.ShowAt(button);
        if (list.Items.Count > 0)
        {
            list.SelectedIndex = list.Items.Count - 1;
            list.ScrollIntoView(list.Items[^1]);
        }
    }

    static string FirstLine(DeliveredMessage message)
    {
        foreach (var block in message.Blocks)
        {
            if (block is DeliveredBlock.Text text && text.TextValue.Trim().Length > 0)
            {
                return text.TextValue.Trim().Split('\n')[0].Trim();
            }
        }
        return message.Blocks.Any(block => block is DeliveredBlock.Image) ? L10n.Text("［图片］") : L10n.Text("［附件］");
    }
}
