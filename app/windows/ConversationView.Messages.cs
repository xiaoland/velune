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
    UIElement Row(DeliveredMessage message, int from, int to, string id, bool copies)
    {
        var element = Message(message, from, to);
        if (message.Role == MessageRole.User)
        {
            element.Tapped += (_, _) =>
            {
                if (outlineFolded)
                {
                    SetOutlineFolded(false, id);
                }
            };
        }
        return copies ? WithCopy(element, CopiedText(message, from, to), message.Role is MessageRole.User or MessageRole.Client) : element;
    }

    static string CopiedText(DeliveredMessage message, int from, int to) =>
        string.Join("\n\n", message.Blocks.Skip(from).Take(to - from).Select(block => block switch
        {
            DeliveredBlock.Text text => text.TextValue,
            DeliveredBlock.Notice notice => notice.TextValue,
            _ => null,
        }).OfType<string>()).Trim();

    static UIElement WithCopy(UIElement content, string text, bool trailing)
    {
        if (text.Length == 0)
        {
            return content;
        }
        var icon = new FontIcon { Glyph = "\uE8C8", FontSize = 12 };
        var copy = new Button
        {
            Content = icon,
            Style = Ui.Style("MessageActionButtonStyle"),
            Opacity = 0,
            IsTabStop = false,
            HorizontalAlignment = trailing ? HorizontalAlignment.Right : HorizontalAlignment.Left,
            Margin = trailing ? new Thickness(0, 2, -5, 0) : new Thickness(-5, 2, 0, 0),
        };
        ToolTipService.SetToolTip(copy, L10n.Text("复制消息"));
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(copy, L10n.Text("复制消息"));
        copy.Click += async (_, _) =>
        {
            try
            {
                var package = new DataPackage();
                package.SetText(text);
                Clipboard.SetContent(package);
            }
            catch (Exception)
            {
                return;
            }
            icon.Glyph = "\uE73E";
            await Task.Delay(2000);
            icon.Glyph = "\uE8C8";
        };
        var row = new Grid { Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent) };
        row.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        row.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        row.Children.Add(content);
        Grid.SetRow(copy, 1);
        row.Children.Add(copy);
        row.PointerEntered += (_, _) => copy.Opacity = 1;
        row.PointerExited += (_, _) => copy.Opacity = 0;
        return row;
    }

    UIElement Message(DeliveredMessage message, int from, int to)
    {
        if (message.Role is MessageRole.User or MessageRole.Client)
        {
            return UserMessage(message);
        }
        var blocks = new StackPanel { Spacing = message.Role == MessageRole.Assistant ? 8 : 4 };
        for (var position = from; position < to; position++)
        {
            if (Block(message, position, message.Blocks[position]) is { } block)
            {
                blocks.Children.Add(block);
            }
        }
        return Column(blocks);
    }

    static Grid Column(UIElement content)
    {
        var column = new Grid();
        column.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star), MaxWidth = 820 });
        column.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0, GridUnitType.Auto) });
        column.Children.Add(content);
        return column;
    }

    UIElement UserMessage(DeliveredMessage message)
    {
        var panel = new StackPanel { Spacing = 6, HorizontalAlignment = HorizontalAlignment.Right, MaxWidth = 560 };
        var attached = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, HorizontalAlignment = HorizontalAlignment.Right };
        var files = new List<UIElement>();
        var bubble = new StackPanel { Spacing = 8 };
        for (var position = 0; position < message.Blocks.Length; position++)
        {
            switch (message.Blocks[position])
            {
                case DeliveredBlock.Image:
                    attached.Children.Add(Thumbnail(message, position));
                    break;
                case DeliveredBlock.File file:
                    files.Add(FileChip(message, position, file.Path));
                    break;
                case DeliveredBlock.AgentSender sender:
                    var source = new HyperlinkButton { Content = L10n.Text("来自 {0} 会话「{1}」", sender.RuntimeName, sender.Title), Padding = new Thickness(0), FontSize = 12 };
                    source.Click += (_, _) => window.OpenLinked(sender.ConversationId);
                    bubble.Children.Insert(0, source);
                    break;
                case DeliveredBlock.Text text:
                    bubble.Children.Add(new TextBlock { Text = text.TextValue, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap });
                    break;
                case DeliveredBlock.Notice notice:
                    bubble.Children.Add(Muted(L10n.Diagnostic(notice.TextValue)));
                    break;
            }
        }
        foreach (var file in files)
        {
            attached.Children.Add(file);
        }
        if (attached.Children.Count > 0)
        {
            panel.Children.Add(attached);
        }
        if (bubble.Children.Count > 0)
        {
            panel.Children.Add(new Border
            {
                HorizontalAlignment = HorizontalAlignment.Right,
                Padding = new Thickness(12, 8, 12, 8),
                CornerRadius = new CornerRadius(8),
                Style = Ui.Style("CardStyle"),
                Child = bubble,
            });
        }
        var menu = new MenuFlyout();
        menu.Opening += (_, _) => FillMessageMenu(menu, message);
        panel.ContextFlyout = menu;
        return panel;
    }

    UIElement? Block(DeliveredMessage message, int position, DeliveredBlock block)
    {
        var key = $"{message.Id}/{position}";
        switch (block)
        {
            case DeliveredBlock.Text text:
                return Markdown.View(text.TextValue, link => OpenLink(message, link));
            case DeliveredBlock.Notice notice:
                var centered = Muted(L10n.Diagnostic(notice.TextValue));
                centered.HorizontalAlignment = HorizontalAlignment.Center;
                centered.TextAlignment = TextAlignment.Center;
                return centered;
            case DeliveredBlock.RuntimeFailure failure:
                return Muted(L10n.Diagnostic(failure.Detail));
            case DeliveredBlock.ContextCompaction compaction:
                var (compactionStatus, compactionDetail) = ContextCompactionParts(compaction.TextValue);
                if (compactionDetail != null)
                {
                    return Disclosure(message.Id, key, L10n.Diagnostic(compactionStatus), new MessagePayload.Inline(compactionDetail), openLink: link => OpenLink(message, link));
                }
                var status = Muted(L10n.Diagnostic(compaction.TextValue));
                status.HorizontalAlignment = HorizontalAlignment.Center;
                status.TextAlignment = TextAlignment.Center;
                return status;
            case DeliveredBlock.Reasoning reasoning:
                var summary = reasoning.Summary.Trim();
                if (summary.Length == 0)
                {
                    return null;
                }
                var empty = reasoning.TextValue is MessagePayload.Inline { Text: var thought } && thought.Trim().Length == 0;
                return empty ? Muted(summary) : Disclosure(message.Id, key, summary, reasoning.TextValue);
            case DeliveredBlock.Tool tool:
                var suffix = tool.State switch
                {
                    VeluneFfi.Conversation.ToolState.Pending => " · " + L10n.Text("等待"),
                    VeluneFfi.Conversation.ToolState.Running => " · " + L10n.Text("运行中"),
                    VeluneFfi.Conversation.ToolState.Failed => " · " + L10n.Text("失败"),
                    _ => "",
                };
                var disclosure = Disclosure(message.Id, key, ToolTitle(tool.Title) + suffix, tool.Output);
                if (tool.LinkedConversationId is not { } linked)
                {
                    return disclosure;
                }
                var open = new HyperlinkButton { Content = L10n.Text("打开会话"), Padding = new Thickness(0), FontSize = 13 };
                open.Click += (_, _) => window.OpenLinked(linked);
                return new StackPanel { Spacing = 2, Children = { disclosure, open } };
            case DeliveredBlock.Image:
                return Thumbnail(message, position);
            case DeliveredBlock.File file:
                return FileChip(message, position, file.Path);
            case DeliveredBlock.AgentSender sender:
                return Muted(L10n.Text("来自 {0} 会话「{1}」", sender.RuntimeName, sender.Title));
            default:
                return null;
        }
    }

    static TextBlock Muted(string text) => new()
    {
        Text = text,
        FontSize = 13,
        IsTextSelectionEnabled = true,
        TextWrapping = TextWrapping.Wrap,
        Style = Ui.Style("SecondaryTextStyle"),
    };

    // Commands and tool names are supplied by the agent, except for these runtime captions.
    static string ToolTitle(string title) => title switch
    {
        "工具" or "工具操作" or "命令执行" or "文件修改" or "工具调用" or "任务通知" or "工具结果" => L10n.Text(title),
        _ when title.StartsWith("本地命令：", StringComparison.Ordinal) => L10n.Diagnostic(title),
        _ => title,
    };

    static (string Status, string? Detail) ContextCompactionParts(string text)
    {
        var newline = text.IndexOf('\n');
        if (newline < 0) return (text, null);
        var detail = text[(newline + 1)..].TrimStart('\r', '\n');
        return string.IsNullOrWhiteSpace(detail) ? (text, null) : (text[..newline].TrimEnd('\r'), detail);
    }

    UIElement Disclosure(string messageID, string key, string title, MessagePayload? payload, Action<string>? openLink = null)
    {
        if (payload == null)
        {
            return Muted(title);
        }
        var expander = new Expander
        {
            Header = new TextBlock
            {
                Text = title, FontSize = 13,
                TextWrapping = openLink != null ? TextWrapping.Wrap : TextWrapping.NoWrap,
                TextTrimming = openLink != null ? TextTrimming.None : TextTrimming.CharacterEllipsis,
            },
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            IsExpanded = expanded.Contains(key),
            Content = payload switch
            {
                MessagePayload.Inline inline => openLink != null ? Markdown.View(inline.Text, openLink) : Markdown.Code(inline.Text, 12),
                _ => new ProgressRing { IsActive = true, Width = 20, Height = 20 },
            },
        };
        if (expander.IsExpanded && payload is MessagePayload.Deferred)
        {
            expander.Loaded += (_, _) => Model.LoadPayload(messageID);
        }
        expander.Expanding += (_, _) =>
        {
            expanded.Add(key);
            if (payload is MessagePayload.Deferred)
            {
                Model.LoadPayload(messageID);
            }
        };
        expander.Collapsed += (_, _) => expanded.Remove(key);
        return expander;
    }

    UIElement Thumbnail(DeliveredMessage message, int block)
    {
        var image = new Image { Height = 72, MaxWidth = 160, Stretch = Microsoft.UI.Xaml.Media.Stretch.Uniform };
        var frame = new Button
        {
            Padding = new Thickness(2),
            MinWidth = 72,
            MinHeight = 72,
            Content = new ProgressRing { IsActive = true, Width = 20, Height = 20 },
        };
        ToolTipService.SetToolTip(frame, L10n.Text("图片"));
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(frame, L10n.Text("图片"));
        AttachmentContent? content = null;
        frame.Loaded += async (_, _) =>
        {
            if (content != null)
            {
                return;
            }
            try
            {
                content = await Model.ReadAttachment(message, block);
                var bitmap = new BitmapImage { DecodePixelHeight = 144 };
                using var stream = new MemoryStream(content.Bytes).AsRandomAccessStream();
                await bitmap.SetSourceAsync(stream);
                image.Source = bitmap;
                frame.Content = image;
            }
            catch (Exception failure)
            {
                frame.Content = Muted(L10n.Text("［图片］"));
                ToolTipService.SetToolTip(frame, Core.Describe(failure));
            }
        };
        frame.Click += (_, _) => OpenMessageFile(message, new TranscriptFileSource.Attachment((uint)block), L10n.Text("图片"));
        return frame;
    }

    UIElement FileChip(DeliveredMessage message, int block, string path)
    {
        var chip = new Button
        {
            Content = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 6,
                Children =
                {
                    new FontIcon { Glyph = "\uE8A5", FontSize = 14 },
                    new TextBlock { Text = Listing.LastPart(path), TextTrimming = TextTrimming.CharacterEllipsis, MaxWidth = 220 },
                },
            },
        };
        ToolTipService.SetToolTip(chip, path);
        chip.Click += (_, _) => OpenMessageFile(message, new TranscriptFileSource.Attachment((uint)block), path);
        return chip;
    }

    void OpenLink(DeliveredMessage message, string link)
    {
        if (Uri.TryCreate(link, UriKind.Absolute, out var agentUri) && agentUri.Scheme == "agents")
        {
            window.OpenAgentUri(link, Model.Device);
            return;
        }
        if (Uri.TryCreate(link, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" or "mailto")
        {
            Launch(uri.AbsoluteUri, link);
            return;
        }
        if (Uri.TryCreate(link, UriKind.Absolute, out var cohub)
            && cohub.Scheme == "cohub" && cohub.Host == "spaces"
            && Model.Snapshot?.Conversation.Id is { } conversation && conversation.IndexOf(':') is var separator && separator > 0)
        {
            var parts = cohub.AbsolutePath.Split('/', StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length == 3 && parts[1] == "sessions")
            {
                window.OpenLinked($"{conversation[..separator]}:{parts[0]}/{parts[2]}");
                return;
            }
        }
        OpenMessageFile(message, new TranscriptFileSource.Link(link), link);
    }

    async void OpenMessageFile(DeliveredMessage message, TranscriptFileSource source, string label)
    {
        try
        {
            Launch(await Model.OpenTranscriptFile(message, source), label);
        }
        catch (Exception failure)
        {
            CantOpen(Core.Describe(failure), label);
        }
    }

    void Launch(string target, string? link = null)
    {
        try
        {
            Process.Start(new ProcessStartInfo(target) { UseShellExecute = true });
        }
        catch (Exception failure)
        {
            CantOpen(L10n.Text("无法打开：{value}", failure.Message), link ?? target);
        }
    }

    async void CantOpen(string title, string link)
    {
        var text = new TextBox { Text = link, IsReadOnly = true, TextWrapping = TextWrapping.Wrap };
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            Title = title,
            Content = text,
            PrimaryButtonText = L10n.Text("复制"),
            CloseButtonText = L10n.Text("关闭"),
            DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary)
        {
            var package = new DataPackage();
            package.SetText(link);
            Clipboard.SetContent(package);
        }
    }
}
