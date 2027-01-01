using System.Text.RegularExpressions;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;
using Windows.UI.Core;
using DispatcherQueuePriority = Microsoft.UI.Dispatching.DispatcherQueuePriority;

namespace Velune;

public sealed partial class ConversationView
{
    sealed record Completion(string Id, string Title, string? Detail, string? Shortcut, bool Enabled);
    List<Completion> completions = [];
    bool completingFiles;
    (Conversation Owner, string Runtime, string? Conversation, string? Directory)? fileCompletionTarget;
    DateTime filesRead;
    Task<string[]>? filesReading;
    int completionStart;
    string? dismissedCompletion;
    Control? firstAnswer;
    DateTime? interactionFocusRequested;
    readonly Dictionary<UIElement, DeliveredMessage> rowMessages = [];

    void AttachKeyboard()
    {
        Input.TextChanged += (_, _) => UpdateCompletion();
        Input.SelectionChanged += (_, _) => UpdateCompletion();
        Input.LostFocus += (_, _) => ShowCompletions([]);
        Unloaded += (_, _) => ShowCompletions([]);
        CompletionList.ItemClick += (_, e) =>
        {
            if (CompletionList.Items.IndexOf(e.ClickedItem) is var index and >= 0)
            {
                AcceptCompletion(index);
            }
        };
        InteractionCard.KeyDown += CardKey;
        Transcript.PreviewKeyDown += TranscriptKey;
        window.Shell.Commands.Changed += RenderComposer;
    }

    static bool Down(VirtualKey key) => InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);

    static bool Plain => !Down(VirtualKey.Control) && !Down(VirtualKey.Shift) && !Down(VirtualKey.Menu);

    static int? Digit(VirtualKey key) => key switch
    {
        >= VirtualKey.Number1 and <= VirtualKey.Number9 => key - VirtualKey.Number0,
        >= VirtualKey.NumberPad1 and <= VirtualKey.NumberPad9 => key - VirtualKey.NumberPad0,
        _ => null,
    };

    internal bool Composing => ComposerPanel.Visibility == Visibility.Visible;

    void InputKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (CompletionKey(e.Key) || ComposerKey(e.Key))
        {
            e.Handled = true;
        }
    }

    bool ComposerKey(VirtualKey key)
    {
        if (composing)
        {
            return false;
        }
        var control = Down(VirtualKey.Control);
        var shift = Down(VirtualKey.Shift);
        var alt = Down(VirtualKey.Menu);
        var plain = !control && !shift && !alt;
        switch (key)
        {
            case VirtualKey.Enter when !alt:
                if (window.Shell.Commands.SendMode == SendMode.Enter)
                {
                    if (plain)
                    {
                        Send();
                        return true;
                    }
                    if (control)
                    {
                        Steer();
                        return true;
                    }
                    return false;
                }
                if (control)
                {
                    if (shift)
                    {
                        Steer();
                    }
                    else
                    {
                        Send();
                    }
                    return true;
                }
                return false;
            case VirtualKey.Up when alt && !control && !shift:
                return TakeLastQueued();
            case VirtualKey.Escape when plain && Model.CanCancel && !Model.Busy:
                Model.Stop();
                return true;
        }
        return false;
    }

    internal bool HasQueued => Model.FollowUp?.Queue is { Length: > 0 };

    internal bool TakeLastQueued() => Model.FollowUp?.Queue is { Length: > 0 } queue && OpenQueuedEdit(queue[^1].Id);

    internal async void Attach()
    {
        if (!Model.DraftEditable) return;
        foreach (var path in await Native.PickFiles(window))
        {
            await AttachFile(path);
        }
        FocusInput();
    }

    internal async void ContinueTurn()
    {
        ScrollToEnd();
        await Model.Continue();
    }

    void UpdateCompletion()
    {
        var text = Input.Text;
        if (composing || Input.SelectionLength > 0 || text == dismissedCompletion)
        {
            ShowCompletions([]);
            return;
        }
        if (text.StartsWith('/') && !text.Any(char.IsWhiteSpace))
        {
            var query = text[1..].ToLowerInvariant();
            var commands = window.Shell.Commands;
            completingFiles = false;
            completionStart = 0;
            var matched = query.Length == 0 ? Commands.Slash.ToList() : Commands.Slash
                .Select((entry, index) => (Entry: entry, Index: index,
                    Score: FuzzyMatch.Score(query, (string?[])[entry.Name, window.CommandTitle(entry.Command), .. Commands.SearchTerms(entry.Command)])))
                .Where(match => match.Score != null)
                .OrderByDescending(match => match.Score).ThenBy(match => match.Index)
                .Select(match => match.Entry).ToList();
            ShowCompletions([.. matched.Select(entry =>
                new Completion(entry.Name, "/" + entry.Name, window.CommandTitle(entry.Command), commands.Shortcut(entry.Command), window.CanRun(entry.Command)))]);
            return;
        }
        var caret = Math.Min(Input.SelectionStart, text.Length);
        var start = caret;
        while (start > 0 && !char.IsWhiteSpace(text[start - 1]))
        {
            start--;
        }
        if (start >= caret || text[start] != '@' || Model.FileCompletionTarget() is not { } target)
        {
            ShowCompletions([]);
            return;
        }
        completingFiles = true;
        completionStart = start;
        var key = (Model, target.Runtime, target.Conversation, target.Directory);
        if (fileCompletionTarget != key || filesReading == null || DateTime.UtcNow - filesRead > TimeSpan.FromMinutes(1))
        {
            fileCompletionTarget = key;
            filesRead = DateTime.UtcNow;
            filesReading = Model.CompleteAgentFiles(target);
            _ = filesReading.ContinueWith(_ => DispatcherQueue.TryEnqueue(UpdateCompletion), TaskScheduler.Default);
        }
        ShowCompletions(filesReading.Status switch
        {
            TaskStatus.RanToCompletion => [.. WorkingFiles.Rank(filesReading.Result, text[(start + 1)..caret])
                .Select(path => new Completion(path, Path.GetFileName(path), Path.GetDirectoryName(path), null, true))],
            TaskStatus.Faulted => [new Completion("", L10n.Text("文件建议不可用"), Core.Describe(filesReading.Exception!.GetBaseException()), null, false)],
            _ => [new Completion("", L10n.Text("正在读取工作目录…"), null, null, false)],
        });
    }

    void ShowCompletions(List<Completion> wanted)
    {
        if (wanted.SequenceEqual(completions))
        {
            return;
        }
        var chosen = completions.ElementAtOrDefault(CompletionList.SelectedIndex)?.Id;
        completions = wanted;
        CompletionList.Items.Clear();
        foreach (var completion in wanted)
        {
            CompletionList.Items.Add(CompletionRow(completion));
        }
        CompletionCard.Width = Input.ActualWidth;
        CompletionPopup.IsOpen = wanted.Count > 0;
        if (wanted.Count > 0)
        {
            CompletionList.SelectedIndex = Math.Max(wanted.FindIndex(completion => completion.Id == chosen), 0);
        }
    }

    static Grid CompletionRow(Completion completion)
    {
        var row = new Grid { ColumnSpacing = 8, Opacity = completion.Enabled ? 1 : 0.5 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var text = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        text.Children.Add(new TextBlock { Text = completion.Title, TextTrimming = TextTrimming.CharacterEllipsis });
        if (completion.Detail is { Length: > 0 } detail)
        {
            text.Children.Add(new TextBlock { Text = detail, Style = Ui.Style("SecondaryTextStyle"), TextTrimming = TextTrimming.CharacterEllipsis });
        }
        row.Children.Add(text);
        if (completion.Shortcut is { Length: > 0 } shortcut)
        {
            var keys = new TextBlock { Text = shortcut, Style = Ui.Style("SecondaryTextStyle") };
            Grid.SetColumn(keys, 1);
            row.Children.Add(keys);
        }
        return row;
    }

    bool CompletionKey(VirtualKey key)
    {
        if (completions.Count == 0 || composing || !Plain)
        {
            return false;
        }
        switch (key)
        {
            case VirtualKey.Up or VirtualKey.Down:
                CompletionList.SelectedIndex = (CompletionList.SelectedIndex + (key == VirtualKey.Up ? -1 : 1) + completions.Count) % completions.Count;
                CompletionList.ScrollIntoView(CompletionList.SelectedItem);
                return true;
            case VirtualKey.Enter or VirtualKey.Tab:
                AcceptCompletion(CompletionList.SelectedIndex);
                return true;
            case VirtualKey.Escape:
                dismissedCompletion = Input.Text;
                ShowCompletions([]);
                return true;
        }
        return false;
    }

    void AcceptCompletion(int index)
    {
        if (completions.ElementAtOrDefault(index) is not { Enabled: true } completion)
        {
            return;
        }
        if (!completingFiles)
        {
            var command = Commands.Slash.First(entry => entry.Name == completion.Id).Command;
            SetInput("");
            ShowCompletions([]);
            window.RunCommand(command);
            return;
        }
        var text = Input.Text;
        var caret = Math.Min(Input.SelectionStart, text.Length);
        var insert = completion.Id + " ";
        Input.Text = text[..completionStart] + insert + text[caret..];
        Input.SelectionStart = completionStart + insert.Length;
    }

    internal List<PaletteItem> ChoiceItems(PaletteMode mode)
    {
        var items = new List<PaletteItem>();
        void Add(string id, string title, bool chosen, Action choose, string? detail = null, string[]? aliases = null) =>
            items.Add(new PaletteItem(id, title, _ =>
            {
                choose();
                FocusInput();
            }, detail, Checked: chosen, Aliases: aliases));
        string[] unchosenAliases = ["default", "none"];
        switch (mode)
        {
            case PaletteMode.Runtime:
                foreach (var runtime in Model.ExecutionAgents)
                {
                    var environment = Model.Configuration.Catalog.Environment(runtime.Id);
                    Add(runtime.Id, runtime.Name, runtime.Id == Model.Next, () => Model.ChooseRuntime(runtime.Id),
                        detail: environment?.Name, aliases: [runtime.TypeId.ToDisplayString()]);
                }
                break;
            case PaletteMode.Model:
                var shownModel = Model.NextTurn.Model;
                if (shownModel == null)
                    Add("", L10n.Text("代理默认"), true, () => { }, aliases: unchosenAliases);
                var index = 0;
                foreach (var model in Model.NextTurn.Models.OrderBy(model => model.Selection is ModelSelection.Managed))
                {
                    var modelId = model.Selection is ModelSelection.Native native ? native.ModelId : model.ProviderModelId;
                    Add(index++ + ":" + model.Name, model.Name, Equals(model.Selection, shownModel),
                        () => Model.Choose(new TurnChoiceChange.Model(model.Selection)), model.Selection is ModelSelection.Managed ? L10n.Text("Velune 提供商") : null,
                        modelId is null ? null : [modelId]);
                }
                break;
            case PaletteMode.Effort:
                var effort = Model.NextTurn.EffectiveEffort;
                foreach (var level in Model.NextTurn.Efforts)
                {
                    Add(level, level, effort == level, () => Model.Choose(new TurnChoiceChange.Effort(level)));
                }
                break;
            case PaletteMode.Permission:
                var permission = Model.NextTurn.PermissionMode;
                if (permission == null)
                    Add("", L10n.Text("代理默认"), true, () => { }, aliases: unchosenAliases);
                foreach (var option in Model.NextTurn.PermissionModes)
                {
                    Add(option.Id, L10n.Text(option.Label), permission?.Id == option.Id, () => Model.Choose(new TurnChoiceChange.PermissionMode(option.Id)), L10n.Text(option.Detail), [option.Id]);
                }
                break;
        }
        return items;
    }

    void CardKey(object sender, KeyRoutedEventArgs e)
    {
        if (Model.Interaction is not { } interaction || Model.Busy)
        {
            return;
        }
        var control = Down(VirtualKey.Control);
        var others = Down(VirtualKey.Shift) || Down(VirtualKey.Menu);
        if (e.Key == VirtualKey.Back && control && !others && FocusManager.GetFocusedElement(XamlRoot) is not (TextBox or PasswordBox))
        {
            e.Handled = true;
            Answer(interaction.Id, new RuntimeInteractionReply.Cancel());
        }
        else if (e.Key == VirtualKey.Escape && !control && !others)
        {
            e.Handled = true;
            FocusInput();
        }
        else if (interaction.Kind is InteractionKind.Approval { Mode: ApprovalMode.Standard } approval && !control && !others
            && Digit(e.Key) is { } digit && digit <= Math.Min(approval.Options.Length, 9))
        {
            e.Handled = true;
            Answer(interaction.Id, new RuntimeInteractionReply.Decision(approval.Options[digit - 1].Id));
        }
    }

    void Answer(string interactionID, RuntimeInteractionReply reply)
    {
        var inCard = FocusWithin(InteractionCard);
        Model.Reply(interactionID, reply);
        if (inCard)
        {
            FocusInput();
        }
    }

    bool FocusWithin(DependencyObject root)
    {
        for (var element = XamlRoot == null ? null : FocusManager.GetFocusedElement(XamlRoot) as DependencyObject; element != null; element = VisualTreeHelper.GetParent(element))
        {
            if (element == root)
            {
                return true;
            }
        }
        return false;
    }

    void MoveFocusOn()
    {
        if (XamlRoot?.Content is { } content)
        {
            FocusManager.TryMoveFocus(FocusNavigationDirection.Next, new FindNextElementOptions { SearchRoot = content });
        }
    }

    internal void FocusInteraction() => firstAnswer?.Focus(FocusState.Keyboard);

    internal void FocusInteractionWhenShown()
    {
        if (Model.Interaction != null && firstAnswer != null)
        {
            FocusInteraction();
        }
        else
        {
            interactionFocusRequested = DateTime.UtcNow;
        }
    }

    void TakeInteractionFocusRequest()
    {
        if (interactionFocusRequested is { } at)
        {
            interactionFocusRequested = null;
            if (DateTime.UtcNow - at < TimeSpan.FromSeconds(5))
            {
                DispatcherQueue.TryEnqueue(FocusInteraction);
            }
        }
    }

    internal void FocusTranscript()
    {
        if (items.Count > 0)
        {
            FocusRow(items.Count - 1);
        }
    }

    void FocusRow(int index)
    {
        Transcript.ScrollIntoView(items[index]);
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (index < items.Count && Transcript.ContainerFromIndex(index) is Control row)
            {
                row.Focus(FocusState.Keyboard);
            }
        });
    }

    void TranscriptKey(object sender, KeyRoutedEventArgs e)
    {
        if (e.OriginalSource is not ListViewItem { Content: UIElement row })
        {
            return;
        }
        var index = items.IndexOf(row);
        if (index < 0)
        {
            return;
        }
        var control = Down(VirtualKey.Control);
        var shift = Down(VirtualKey.Shift);
        var alt = Down(VirtualKey.Menu);
        var plain = !control && !shift && !alt;
        rowMessages.TryGetValue(row, out var message);
        switch (e.Key)
        {
            case VirtualKey.Enter or VirtualKey.Space when plain && workRows.Values.FirstOrDefault(work => work.Element == row) is { } work:
                e.Handled = true;
                work.Toggle();
                break;
            case VirtualKey.Up or VirtualKey.Down when alt && !control && !shift:
                e.Handled = true;
                var step = e.Key == VirtualKey.Up ? -1 : 1;
                for (var i = index + step; i >= 0 && i < items.Count; i += step)
                {
                    if (rowMessages.TryGetValue(items[i], out var other) && other.Role == MessageRole.User)
                    {
                        FocusRow(i);
                        break;
                    }
                }
                break;
            case VirtualKey.C when control && !alt && message != null:
                e.Handled = true;
                var text = MessageText(message);
                if (shift)
                {
                    var blocks = Regex.Matches(text, "```[^\\n]*\\n([\\s\\S]*?)```");
                    if (blocks.Count == 0)
                    {
                        break;
                    }
                    text = blocks[^1].Groups[1].Value;
                }
                var data = new DataPackage();
                data.SetText(text);
                Clipboard.SetContent(data);
                break;
            case VirtualKey.E when plain && message is { Role: MessageRole.User } && CanRequestEdit(message.Id):
                e.Handled = true;
                EditMessage(message.Id);
                break;
        }
    }
}

static class WorkingFiles
{
    public static IEnumerable<string> Rank(IEnumerable<string> files, string query)
    {
        if (query.Length == 0)
        {
            return files.Take(50);
        }
        return files
            .Select(path => (Path: path, Score: FuzzyMatch.Score(query, new[] { Path.GetFileName(path), path })))
            .Where(entry => entry.Score != null)
            .OrderByDescending(entry => entry.Score).ThenBy(entry => entry.Path.Length)
            .Take(50)
            .Select(entry => entry.Path);
    }

}
