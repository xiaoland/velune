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
    readonly System.Collections.ObjectModel.ObservableCollection<UIElement> items = [];
    readonly Dictionary<string, (string Version, Grid Element)> rows = [];
    readonly Dictionary<string, WorkRow> workRows = [];
    (string Context, string Conversation, ulong Generation)? renderedTranscript;
    readonly HashSet<string> expanded = [];
    readonly Dictionary<string, (bool Running, bool Expanded)> unfolded = [];
    ScrollViewer? scroller;
    bool following = true;
    bool scrollingProgrammatically;
    bool scrolled;
    bool outlineFolded;
    (ConversationReference Reference, FrameworkElement Row, WorkRow? Work, string MessageId)? renderedRead;
    internal ConversationReference? DisplayedRead { get; private set; }

    void AttachTranscript()
    {
        Transcript.ItemsSource = items;
        Transcript.Loaded += (_, _) =>
        {
            if (scroller != null)
            {
                return;
            }
            scroller = Ui.Descendant<ScrollViewer>(Transcript);
            if (scroller != null)
            {
                scroller.ViewChanged += (_, e) =>
                {
                    if (!e.IsIntermediate && !Model.ReadingHistoryPage && !scrollingProgrammatically)
                    {
                        Follow(AtBottom());
                        LoadEarlierNearTop();
                    }
                    ObserveDisplayedRead();
                };
                ObserveDisplayedRead();
            }
        };
        BottomButton.Click += (_, _) => ScrollToEnd();
        HistoryPageButton.Click += async (_, _) => await LoadEarlierTranscript();
    }

    internal void RenderHistoryPageButton(Button button, bool automatic = false)
    {
        var needsAction = Model.RefreshHistoryRequired || Model.HistoryPageFailure != null;
        button.Visibility = Visible((Model.HasOlderHistory || Model.RefreshHistoryRequired)
            && (!automatic || needsAction || Model.ReadingHistoryPage));
        button.Content = Model.ReadingHistoryPage ? L10n.Text("正在读取历史…")
            : Model.RefreshHistoryRequired ? L10n.Text("刷新会话历史")
            : Model.HistoryPageFailure != null ? L10n.Text("重试加载更早的消息") : L10n.Text("加载更早的消息");
        button.IsEnabled = !Model.ReadingHistoryPage;
        ToolTipService.SetToolTip(button, Model.HistoryPageFailure);
    }

    void LoadEarlierNearTop()
    {
        if (scroller == null || scrollingProgrammatically || !Model.HasOlderHistory || Model.ReadingHistoryPage
            || Model.RefreshHistoryRequired || Model.HistoryPageFailure != null
            || scroller.VerticalOffset > scroller.ViewportHeight)
        {
            return;
        }
        _ = LoadEarlierTranscript(keepFollowing: AtBottom());
    }

    internal async Task LoadEarlierTranscript(bool keepFollowing = false)
    {
        var refresh = Model.RefreshHistoryRequired;
        if (!keepFollowing) Follow(false);
        var read = await (refresh ? Model.RefreshHistory() : Model.LoadOlderHistory());
        if (read && refresh && IsLoaded) ScrollToEnd();
    }

    bool AtBottom() => scroller == null || scroller.VerticalOffset >= scroller.ScrollableHeight - 8;

    void Follow(bool follow)
    {
        following = follow;
        if (Transcript.ItemsPanelRoot is ItemsStackPanel panel)
        {
            panel.ItemsUpdatingScrollMode = follow ? ItemsUpdatingScrollMode.KeepLastItemInView : ItemsUpdatingScrollMode.KeepItemsInView;
        }
        BottomButton.Visibility = Visible(!follow && items.Count > 0);
    }

    void ScrollToEnd()
    {
        Follow(true);
        if (items.Count == 0 || scrollingProgrammatically)
        {
            return;
        }
        scrollingProgrammatically = true;
        Transcript.ScrollIntoView(items[^1], ScrollIntoViewAlignment.Leading);
        if (!DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (IsLoaded && following && scroller != null)
            {
                Transcript.UpdateLayout();
                scroller.ChangeView(null, scroller.ScrollableHeight, null, true);
            }
            scrollingProgrammatically = false;
            ObserveDisplayedRead();
        })) scrollingProgrammatically = false;
    }

    (UIElement Item, double Top)? ReadHistoryAnchor()
    {
        if (scroller == null || Transcript.ItemsPanelRoot is not ItemsStackPanel { FirstVisibleIndex: >= 0 } panel ||
            panel.FirstVisibleIndex >= items.Count || Transcript.ContainerFromIndex(panel.FirstVisibleIndex) is not FrameworkElement { IsLoaded: true } container)
        {
            return null;
        }
        var top = container.TransformToVisual(scroller).TransformPoint(new Windows.Foundation.Point(0, 0)).Y;
        return (items[panel.FirstVisibleIndex], top);
    }

    void RestoreHistoryAnchor(UIElement item, double top)
    {
        Transcript.ScrollIntoView(item, ScrollIntoViewAlignment.Leading);
        if (!DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (IsLoaded && scroller != null && items.Contains(item) && !following)
            {
                Transcript.UpdateLayout();
                if (Transcript.ContainerFromItem(item) is FrameworkElement { IsLoaded: true } container)
                {
                    var moved = container.TransformToVisual(scroller).TransformPoint(new Windows.Foundation.Point(0, 0)).Y - top;
                    scroller.ChangeView(null, Math.Clamp(scroller.VerticalOffset + moved, 0, scroller.ScrollableHeight), null, true);
                }
            }
            scrollingProgrammatically = false;
        })) scrollingProgrammatically = false;
    }

    void RenderTranscript()
    {
        RenderHistoryPageButton(HistoryPageButton, automatic: true);
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            ObserveDisplayedRead();
            LoadEarlierNearTop();
        });
        var snapshot = Model.Snapshot;
        (string, string, ulong)? transcript = snapshot == null ? null :
            (snapshot.ContextRuntimeId, snapshot.Conversation.Id, snapshot.Cursor.Generation);
        var transcriptChanged = transcript != renderedTranscript;
        renderedTranscript = transcript;
        if (transcriptChanged) DisplayedRead = null;
        renderedRead = null;
        rowMessages.Clear();
        var wanted = new List<UIElement>();
        var shown = new HashSet<string>();
        void Add(string key, string version, Func<UIElement> build, bool listed = true)
        {
            shown.Add(key);
            if (!rows.TryGetValue(key, out var row) || transcriptChanged || row.Version != version)
            {
                var element = row.Element ?? new Grid();
                var content = build();
                element.Children.Clear();
                element.Children.Add(content);
                row = (version, element);
                rows[key] = row;
            }
            if (listed)
            {
                wanted.Add(row.Element);
            }
        }
        if (snapshot != null)
        {
            var messages = Messages();
            var turns = snapshot.TranscriptTurns.ToDictionary(turn => turn.Id);
            var turnOfUser = snapshot.TranscriptTurns.ToDictionary(turn => turn.UserMessageId);
            var segments = snapshot.TranscriptTurns.SelectMany(turn => turn.Segments).ToDictionary(segment => segment.Id);
            var replies = segments.Values.Select(segment => segment.Reply).OfType<TranscriptBlockRange>()
                .ToDictionary(reply => reply.Id);
            var read = ConversationRead.Reference(snapshot.Conversation, markingRead: true);
            var latestMessage = read.DisplayedContentVersion?.MessageId ?? (read.DisplayedActivityUnixMs is not null || read.NativeReadState is not null ? snapshot.MessageIds.LastOrDefault() : null);
            foreach (var item in snapshot.TranscriptItems)
            {
                switch (item)
                {
                    case TranscriptItem.Message entry when messages.TryGetValue(entry.MessageId, out var message):
                        var copies = replies.TryGetValue(entry.Id, out var reply);
                        var from = (int)(reply?.Start ?? 0);
                        var to = reply == null ? message.Blocks.Length : Math.Min((int)reply.End, message.Blocks.Length);
                        var user = message.Role == MessageRole.User;
                        Add(entry.Id, Version(message, from) + "/" + to + "/" + copies,
                            () => Row(message, from, to, entry.Id, user || copies), !outlineFolded || user);
                        rowMessages[rows[entry.Id].Element] = message;
                        if ((!outlineFolded || user) && message.Id == latestMessage)
                        {
                            renderedRead = (read, rows[entry.Id].Element, null, message.Id);
                        }
                        if (user && turnOfUser.TryGetValue(message.Id, out var turn) && turn.Segments.All(part => part.WorkSteps.Length == 0)
                            && (turn.Settings != null || turn.Usage != null || turn.DurationMs != null))
                        {
                            Add("turn:" + turn.Id, TurnVersion(turn), () => TurnRow(turn), !outlineFolded);
                        }
                        break;
                    case TranscriptItem.Work work when turns.TryGetValue(work.TurnId, out var worked)
                        && segments.TryGetValue(work.SegmentId, out var segment):
                        shown.Add("work:" + segment.Id);
                        if (!workRows.TryGetValue(segment.Id, out var workRow))
                        {
                            workRow = new WorkRow(this);
                            workRows[segment.Id] = workRow;
                        }
                        workRow.Update(worked, segment, messages, transcriptChanged);
                        if (!outlineFolded)
                        {
                            wanted.Add(workRow.Element);
                            if (renderedRead == null && latestMessage != null && workRow.ReadRow(latestMessage) is { } step)
                            {
                                renderedRead = (read, step, workRow, latestMessage);
                            }
                        }
                        break;
                }
            }
        }
        if (Model.Sending is { } sending)
        {
            Add("sending", (Model.Accepted ? "1" : "0") + sending, () => SendingRow(sending, Model.Accepted));
        }
        var showingCompaction = Model.Messages.Any(message => !message.Completed
            && message.Blocks.Any(block => block is DeliveredBlock.ContextCompaction));
        if (Model.Working && !outlineFolded && !showingCompaction)
        {
            var status = Status();
            Add("status:" + status, "", () => StatusRow(status));
        }
        foreach (var gone in rows.Keys.Where(key => !shown.Contains(key)).ToList())
        {
            rows.Remove(gone);
        }
        foreach (var gone in workRows.Keys.Where(id => !shown.Contains("work:" + id)).ToList())
        {
            workRows.Remove(gone);
            unfolded.Remove(gone);
        }
        var anchor = !following && !transcriptChanged && items.Count > 0 && wanted.IndexOf(items[0]) > 0
            ? ReadHistoryAnchor() : null;
        if (anchor != null) scrollingProgrammatically = true;
        Ui.Reconcile(items, wanted);
        if (anchor is { } previous)
        {
            RestoreHistoryAnchor(previous.Item, previous.Top);
        }
        else if (!scrolled && items.Count > 0)
        {
            scrolled = true;
            ScrollToEnd();
        }
        else if (following && !outlineFolded)
        {
            ScrollToEnd();
        }
        else
        {
            BottomButton.Visibility = Visible(!following && items.Count > 0);
        }
    }

    void ObserveDisplayedRead()
    {
        if (renderedRead is not { } presented || presented.Reference == DisplayedRead
            || scroller is not { IsLoaded: true } scroll || presented.Row is not { IsLoaded: true } row
            || (presented.Work != null && presented.Work.ReadRow(presented.MessageId) != row) || row.XamlRoot != scroll.XamlRoot
            || row.ActualWidth <= 0 || row.ActualHeight <= 0) return;
        var frame = row.TransformToVisual(scroll).TransformBounds(new Windows.Foundation.Rect(0, 0, row.ActualWidth, row.ActualHeight));
        if (frame.Left >= scroll.ViewportWidth || frame.Right <= 0 || frame.Top >= scroll.ViewportHeight || frame.Bottom <= 0) return;
        DisplayedRead = presented.Reference;
        window.NoteSeen();
    }

    Dictionary<string, DeliveredMessage> Messages()
    {
        var messages = new Dictionary<string, DeliveredMessage>(Model.Messages.Count);
        foreach (var message in Model.Messages)
        {
            messages[message.Id] = Model.Payloads.TryGetValue(message.Id, out var loaded) ? loaded : message;
        }
        return messages;
    }

    string Version(DeliveredMessage message, int from) =>
        $"{message.Stamp}/{Model.Payloads.ContainsKey(message.Id)}/{from}";

    static string TurnVersion(TranscriptTurn turn) =>
        $"{turn.DurationMs}/{turn.IsRunning}/{turn.Settings}/{turn.Usage}";

    static UIElement SendingRow(string text, bool accepted)
    {
        var panel = new StackPanel { Spacing = 4, HorizontalAlignment = HorizontalAlignment.Right, MaxWidth = 560 };
        panel.Children.Add(new Border
        {
            HorizontalAlignment = HorizontalAlignment.Right,
            Padding = new Thickness(12, 8, 12, 8),
            CornerRadius = new CornerRadius(8),
            Style = Ui.Style("CardStyle"),
            Child = new TextBlock { Text = text, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap },
        });
        if (!accepted)
        {
            var mark = Muted(L10n.Text("发送中"));
            mark.HorizontalAlignment = HorizontalAlignment.Right;
            panel.Children.Add(mark);
        }
        return panel;
    }

    string Status()
    {
        var segment = Model.Snapshot?.TranscriptTurns.LastOrDefault(turn => turn.IsRunning)?
            .Segments.LastOrDefault(part => part.IsRunning);
        if (segment == null)
        {
            return L10n.Text("正在运行");
        }
        var messages = Messages();
        var ids = segment.WorkMessageIds.ToList();
        if (segment.Reply?.MessageId is { } last && !ids.Contains(last))
        {
            ids.Add(last);
        }
        foreach (var id in Enumerable.Reverse(ids))
        {
            if (!messages.TryGetValue(id, out var message))
            {
                continue;
            }
            foreach (var block in Enumerable.Reverse(message.Blocks))
            {
                switch (block)
                {
                    case DeliveredBlock.Tool { State: VeluneFfi.Conversation.ToolState.Running or VeluneFfi.Conversation.ToolState.Pending } tool:
                        return ToolTitle(tool.Title);
                    case DeliveredBlock.Reasoning { Summary: var summary } when summary.Trim().Length > 0:
                        return summary.Trim();
                    case DeliveredBlock.Text:
                        return L10n.Text("正在回复");
                }
            }
        }
        return L10n.Text("正在运行");
    }

    static UIElement StatusRow(string status) => Column(new StackPanel
    {
        Orientation = Orientation.Horizontal,
        Spacing = 8,
        Children =
        {
            new ProgressRing { IsActive = true, Width = 16, Height = 16 },
            new TextBlock { Text = status, Style = Ui.Style("SecondaryTextStyle"), TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center },
        },
    });

    UIElement TurnRow(TranscriptTurn turn)
    {
        var info = new TurnInfo(this, turn);
        var row = new Grid { MinHeight = 32 };
        if (turn.DurationMs is { } ms)
        {
            row.Children.Add(new TextBlock { Text = L10n.Text("用时 {value}", Duration(ms)), VerticalAlignment = VerticalAlignment.Center });
        }
        info.Panel.HorizontalAlignment = HorizontalAlignment.Right;
        row.Children.Add(info.Panel);
        var card = new Border { Padding = new Thickness(16, 0, 8, 0), CornerRadius = new CornerRadius(4), Style = Ui.Style("CardStyle"), Child = row };
        info.Hover(card);
        return Column(card);
    }

    static string Duration(ulong ms)
    {
        var seconds = (long)(ms / 1000);
        return seconds switch
        {
            < 60 => L10n.Text("{value} 秒", seconds),
            < 3600 => L10n.Text("{0} 分 {1} 秒", seconds / 60, seconds % 60),
            _ => L10n.Text("{0} 小时 {1} 分", seconds / 3600, seconds % 3600 / 60),
        };
    }

    sealed class WorkRow
    {
        readonly ConversationView view;
        readonly Expander expander;
        readonly TextBlock label = new() { VerticalAlignment = VerticalAlignment.Center };
        readonly ProgressRing progress = new() { Width = 16, Height = 16 };
        readonly StackPanel members = new() { Spacing = 8 };
        readonly Dictionary<string, (string Version, UIElement Element)> rendered = [];
        readonly TurnInfo info;
        TranscriptSegment segment = null!;
        Dictionary<string, DeliveredMessage> messages = [];
        bool applying;

        public UIElement Element { get; }

        public WorkRow(ConversationView view)
        {
            this.view = view;
            info = new TurnInfo(view, null);
            expander = new Expander
            {
                Header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { progress, label } },
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = members,
            };
            expander.Expanding += (_, _) =>
            {
                if (!applying)
                {
                    view.unfolded[segment.Id] = (segment.IsRunning, true);
                    view.DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, view.RenderTranscript);
                }
                Fill();
            };
            expander.Collapsed += (_, _) =>
            {
                if (!applying)
                {
                    view.unfolded[segment.Id] = (segment.IsRunning, false);
                    view.DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, view.RenderTranscript);
                }
            };
            info.Panel.HorizontalAlignment = HorizontalAlignment.Right;
            info.Panel.VerticalAlignment = VerticalAlignment.Top;
            info.Panel.Margin = new Thickness(0, 8, 48, 0);
            var row = new Grid { Children = { expander, info.Panel } };
            info.Hover(row);
            Element = Column(row);
        }

        public void Toggle() => expander.IsExpanded = !expander.IsExpanded;

        IEnumerable<TranscriptBlockRange> Ranges()
        {
            foreach (var step in segment.WorkSteps)
            {
                switch (step)
                {
                    case TranscriptWorkStep.Blocks blocks:
                        yield return blocks.Range;
                        break;
                    case TranscriptWorkStep.ToolGroup tools:
                        foreach (var call in tools.Group.Calls) yield return call;
                        break;
                }
            }
        }

        public FrameworkElement? ReadRow(string id)
        {
            if (!segment.WorkMessageIds.Contains(id)) return null;
            if (!expander.IsExpanded) return label;
            var range = Ranges().LastOrDefault(part => part.MessageId == id);
            return range != null && rendered.TryGetValue(range.Id, out var row) ? row.Element as FrameworkElement : null;
        }

        public void Update(TranscriptTurn turn, TranscriptSegment segment, Dictionary<string, DeliveredMessage> messages, bool transcriptChanged)
        {
            this.segment = segment;
            this.messages = messages;
            if (transcriptChanged)
            {
                rendered.Clear();
                members.Children.Clear();
            }
            label.Text = segment.ShowsTurnDetails && turn.DurationMs is { } ms ? L10n.Text("用时 {value}", Duration(ms)) : L10n.Text("工作过程");
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(expander, label.Text);
            progress.IsActive = segment.IsRunning;
            progress.Visibility = Visible(segment.IsRunning);
            if (segment.ShowsTurnDetails) info.Update(turn);
            else info.Panel.Visibility = Visibility.Collapsed;
            var open = view.unfolded.TryGetValue(segment.Id, out var choice) && choice.Running == segment.IsRunning ? choice.Expanded : segment.IsRunning;
            if (expander.IsExpanded != open)
            {
                applying = true;
                expander.IsExpanded = open;
                applying = false;
            }
            if (open)
            {
                Fill();
            }
        }

        void Fill()
        {
            var wanted = new List<UIElement>();
            var ids = new HashSet<string>();
            foreach (var range in Ranges())
            {
                if (!messages.TryGetValue(range.MessageId, out var message))
                {
                    continue;
                }
                var id = range.Id;
                var from = (int)range.Start;
                var to = Math.Min((int)range.End, message.Blocks.Length);
                var version = view.Version(message, from) + "/" + to;
                ids.Add(id);
                if (!rendered.TryGetValue(id, out var known) || known.Version != version)
                {
                    known = (version, view.Message(message, from, to));
                    rendered[id] = known;
                }
                wanted.Add(known.Element);
            }
            foreach (var gone in rendered.Keys.Where(id => !ids.Contains(id)).ToList())
            {
                rendered.Remove(gone);
            }
            Ui.Reconcile(members.Children, wanted);
        }
    }

    sealed class TurnInfo
    {
        readonly ConversationView view;
        readonly TextBlock summary = new() { VerticalAlignment = VerticalAlignment.Center, Visibility = Visibility.Collapsed };
        readonly Button button;
        TranscriptTurn? turn;

        public StackPanel Panel { get; }

        public TurnInfo(ConversationView view, TranscriptTurn? turn)
        {
            this.view = view;
            summary.Style = Ui.Style("SecondaryTextStyle");
            summary.FontSize = 12;
            button = new Button
            {
                Padding = new Thickness(6),
                Background = null,
                BorderThickness = new Thickness(0),
                Content = new FontIcon { Glyph = "\uE946", FontSize = 14 },
            };
            ToolTipService.SetToolTip(button, L10n.Text("本轮配置"));
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, L10n.Text("本轮配置"));
            var flyout = new Flyout();
            flyout.Opening += (_, _) => flyout.Content = this.turn is { } shown ? view.TurnDetails(shown) : null;
            button.Flyout = flyout;
            Panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4, Children = { summary, button } };
            if (turn != null)
            {
                Update(turn);
            }
        }

        public void Update(TranscriptTurn turn)
        {
            this.turn = turn;
            var settings = turn.Settings;
            var parts = new[] { view.RuntimeName(settings?.RuntimeId), settings?.Model }.Where(part => !string.IsNullOrEmpty(part));
            summary.Text = string.Join(" · ", parts);
            Panel.Visibility = Visible(settings != null || turn.Usage != null);
        }

        public void Hover(UIElement row)
        {
            row.PointerEntered += (_, _) => summary.Visibility = Visible(summary.Text.Length > 0);
            row.PointerExited += (_, _) => summary.Visibility = Visibility.Collapsed;
        }
    }

    string? RuntimeName(string? id) =>
        id == null ? null : Model.Configuration.Runtime(id)?.Name ?? id;

    UIElement TurnDetails(TranscriptTurn turn)
    {
        var grid = new Grid { ColumnSpacing = 16, RowSpacing = 6, MinWidth = 260 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        void Line(string name, string? value)
        {
            if (string.IsNullOrEmpty(value))
            {
                return;
            }
            var row = grid.RowDefinitions.Count;
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            var label = new TextBlock { Text = name, Style = Ui.Style("SecondaryTextStyle") };
            var text = new TextBlock { Text = value, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
            Grid.SetRow(label, row);
            Grid.SetRow(text, row);
            Grid.SetColumn(text, 1);
            grid.Children.Add(label);
            grid.Children.Add(text);
        }
        var settings = turn.Settings;
        var runtimeID = settings?.RuntimeId ?? Model.Snapshot?.ContextRuntimeId;
        Line(L10n.Text("代理"), RuntimeName(settings?.RuntimeId));
        Line(L10n.Text("模型"), settings?.Model);
        var effort = settings?.Effort;
        Line(L10n.Text("推理强度"), string.IsNullOrWhiteSpace(effort) ? L10n.Text("未记录") : effort);
        if (settings?.PermissionMode is { } mode)
        {
            var known = runtimeID == null ? null : Model.Configuration.RuntimeType(runtimeID)?.PermissionModes.FirstOrDefault(candidate => candidate.Id == mode);
            Line(L10n.Text("权限"), known != null ? L10n.Text(known.Label) : mode);
        }
        if (turn.Usage is { } usage)
        {
            static string Count(ulong? tokens) => tokens is { } count ? TokenCount.Format(count) : L10n.Text("未记录");
            Line(L10n.Text("输入 token"), Count(usage.InputTokens));
            Line(L10n.Text("缓存读取"), Count(usage.CacheReadTokens));
            Line(L10n.Text("缓存写入"), Count(usage.CacheWriteTokens));
            Line(L10n.Text("输出 token"), Count(usage.OutputTokens));
            Line(L10n.Text("推理 token"), usage.ReasoningTokens is { } reasoning ? TokenCount.Format(reasoning) : L10n.Text("未单独记录"));
            if (usage.ContextTokens is { } context)
            {
                Line(L10n.Text("结束时上下文"), usage.ContextWindow is { } window && window > 0
                    ? L10n.Text("{0} / {1}（{2}%）", context.ToString("N0"), window.ToString("N0"), (context * 100.0 / window).ToString("0"))
                    : $"{context:N0}");
            }
        }
        if (turn.DurationMs is { } ms)
        {
            Line(L10n.Text("用时"), Duration(ms));
        }
        return new StackPanel
        {
            Spacing = 12,
            Children = { new TextBlock { Text = L10n.Text("本轮配置"), Style = Ui.Style("BodyStrongTextBlockStyle") }, grid },
        };
    }
}
