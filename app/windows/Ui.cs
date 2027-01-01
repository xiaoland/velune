using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace Velune;

static class Ui
{
    public static string DisplayTitle(this ConversationTitle title) =>
        title is ConversationTitle.Untitled ? L10n.Text("未命名会话") : title.DisplayText();

    public static string DisplayName(this AgentRuntimeSummary environment) =>
        environment is { BuiltIn: true, Kind: RuntimeEnvironmentKind.Local } ? L10n.Text("本机") : environment.Name;

    public static Style Style(string key) => (Style)Application.Current.Resources[key];

    public static void AddAgentChoices(IList<MenuFlyoutItemBase> items, Configuration configuration,
        IEnumerable<RuntimeInstance> agents, Func<RuntimeInstance, RadioMenuFlyoutItem> choice)
    {
        foreach (var group in agents.GroupBy(agent => configuration.Catalog.Environment(agent.Id)?.Id))
        {
            IList<MenuFlyoutItemBase> choices = items;
            if (configuration.Catalog.Environment(group.First().Id) is { } environment)
            {
                var location = new MenuFlyoutSubItem { Text = environment.DisplayName() };
                items.Add(location);
                choices = location.Items;
            }
            foreach (var agent in group)
                choices.Add(choice(agent));
        }
    }

    public static Grid Chrome(Window window, string title)
    {
        window.Title = title;
        window.ExtendsContentIntoTitleBar = true;
        window.AppWindow.TitleBar.PreferredHeightOption = Microsoft.UI.Windowing.TitleBarHeightOption.Tall;
        window.AppWindow.SetIcon(System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "Velune.ico"));
        var root = new Grid();
        if (Microsoft.UI.Composition.SystemBackdrops.MicaController.IsSupported())
        {
            window.SystemBackdrop = new MicaBackdrop();
        }
        else
        {
            root.Style = Style("WindowBackgroundStyle");
        }
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var titleBar = new TitleBar { Title = title, Height = 48 };
        root.Children.Add(titleBar);
        window.SetTitleBar(titleBar);
        window.Content = root;
        return root;
    }

    public static void Row(Grid grid, FrameworkElement element, GridLength height)
    {
        grid.RowDefinitions.Add(new RowDefinition { Height = height });
        Grid.SetRow(element, grid.RowDefinitions.Count - 1);
        grid.Children.Add(element);
    }

    public static Border Divided(UIElement content) => new()
    {
        BorderThickness = new Thickness(0, 1, 0, 0),
        Style = Style("DividedStyle"),
        Child = content,
    };

    public static TextBlock Text(string text, string style = "BodyTextBlockStyle") => new()
    {
        Text = text,
        Style = Style(style),
        TextWrapping = TextWrapping.Wrap,
    };

    public static TextBlock Muted(string text)
    {
        return Text(text, "MutedTextStyle");
    }

    public static TextBlock Error() => new()
    {
        Style = Style("ErrorTextStyle"),
        TextWrapping = TextWrapping.Wrap,
        Visibility = Visibility.Collapsed,
    };

    public static void Show(TextBlock error, string message)
    {
        error.Text = message;
        error.Visibility = message.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    public static StackPanel Field(FrameworkElement control, string description = "", TextBlock? error = null)
    {
        var field = new StackPanel { Spacing = 4 };
        field.Children.Add(control);
        if (description.Length > 0)
        {
            field.Children.Add(Muted(description));
        }
        if (error != null)
        {
            field.Children.Add(error);
        }
        return field;
    }

    public static StackPanel Labeled(string label, FrameworkElement control)
    {
        var labeled = new StackPanel { Spacing = 4 };
        labeled.Children.Add(new TextBlock { Text = label });
        labeled.Children.Add(control);
        return labeled;
    }

    public static Border Card(FrameworkElement body, FrameworkElement? trailing = null)
    {
        var row = new Grid { ColumnSpacing = 16 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        body.VerticalAlignment = VerticalAlignment.Center;
        row.Children.Add(body);
        if (trailing != null)
        {
            trailing.VerticalAlignment = VerticalAlignment.Center;
            Grid.SetColumn(trailing, 1);
            row.Children.Add(trailing);
        }
        return new Border
        {
            Padding = new Thickness(16, 12, 16, 12),
            MinHeight = 64,
            CornerRadius = new CornerRadius(4),
            Style = Style("CardStyle"),
            Child = row,
        };
    }

    public static StackPanel TwoLines(string title, string detail, bool wrap = false)
    {
        var lines = new StackPanel { Spacing = 2 };
        lines.Children.Add(new TextBlock { Text = title, TextTrimming = TextTrimming.CharacterEllipsis });
        if (detail.Length > 0)
        {
            var muted = Muted(detail);
            if (!wrap)
            {
                muted.TextWrapping = TextWrapping.NoWrap;
                muted.TextTrimming = TextTrimming.CharacterEllipsis;
            }
            lines.Children.Add(muted);
        }
        return lines;
    }

    public static TextBlock Heading(string text)
    {
        var heading = Text(text, "BodyStrongTextBlockStyle");
        heading.Margin = new Thickness(0, 16, 0, 4);
        return heading;
    }

    public static Button IconButton(string glyph, string label)
    {
        var button = new Button { Content = new FontIcon { Glyph = glyph, FontSize = 14 }, Padding = new Thickness(8, 6, 8, 6) };
        ToolTipService.SetToolTip(button, label);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, label);
        return button;
    }

    public static MenuFlyoutItem MenuItem(string text, Action chosen)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) => chosen();
        return item;
    }

    public static MenuFlyoutItem DisabledMenuItem(string text, string reason)
    {
        var item = new MenuFlyoutItem { Text = text, IsEnabled = false };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetHelpText(item, reason);
        var tip = new ToolTip { Content = reason, Placement = PlacementMode.Right, PlacementTarget = item };
        var timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(650) };
        MenuFlyoutPresenter? presenter = null;
        timer.Tick += (_, _) =>
        {
            timer.Stop();
            tip.IsOpen = true;
        };

        void Hide()
        {
            timer.Stop();
            tip.IsOpen = false;
        }

        PointerEventHandler update = (_, args) =>
        {
            var point = args.GetCurrentPoint(item).Position;
            if (point.X < 0 || point.Y < 0 || point.X >= item.ActualWidth || point.Y >= item.ActualHeight)
                Hide();
            else if (!timer.IsEnabled && !tip.IsOpen)
                timer.Start();
        };
        PointerEventHandler exit = (_, _) => Hide();
        item.Loaded += (_, _) =>
        {
            for (var parent = VisualTreeHelper.GetParent(item); parent != null; parent = VisualTreeHelper.GetParent(parent))
            {
                if (parent is MenuFlyoutPresenter found)
                {
                    presenter = found;
                    tip.XamlRoot = item.XamlRoot;
                    found.AddHandler(UIElement.PointerMovedEvent, update, true);
                    found.PointerEntered += update;
                    found.PointerExited += exit;
                    break;
                }
            }
        };
        item.Unloaded += (_, _) =>
        {
            Hide();
            if (presenter is { } found)
            {
                found.RemoveHandler(UIElement.PointerMovedEvent, update);
                found.PointerEntered -= update;
                found.PointerExited -= exit;
                presenter = null;
            }
        };
        return item;
    }

    public static Grid ListPage(string title, FrameworkElement? notice, ListView list, IEnumerable<UIElement> leading, IEnumerable<UIElement> trailing)
    {
        var page = new Grid { Padding = new Thickness(24, 12, 24, 20), RowSpacing = 12 };
        page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        page.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        page.Children.Add(Text(title, "SubtitleTextBlockStyle"));
        if (notice != null)
        {
            Grid.SetRow(notice, 1);
            page.Children.Add(notice);
        }
        var frame = new Border
        {
            CornerRadius = new CornerRadius(8),
            Style = Style("CardStyle"),
            Padding = new Thickness(0, 4, 0, 4),
            Child = list,
        };
        Grid.SetRow(frame, 2);
        page.Children.Add(frame);
        var actions = new Grid();
        actions.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        actions.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var left = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4 };
        foreach (var element in leading)
        {
            left.Children.Add(element);
        }
        var right = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4 };
        foreach (var element in trailing)
        {
            right.Children.Add(element);
        }
        Grid.SetColumn(right, 1);
        actions.Children.Add(left);
        actions.Children.Add(right);
        Grid.SetRow(actions, 3);
        page.Children.Add(actions);
        return page;
    }

    public static InfoBar FailureBar() => new() { Severity = InfoBarSeverity.Error, IsClosable = true };

    public static void Show(InfoBar bar, string failure)
    {
        bar.Message = failure;
        bar.IsOpen = failure.Length > 0;
    }

    public static async Task<bool> Confirm(SettingsWindow window, string title, string message, string action)
    {
        var dialog = new ContentDialog
        {
            Title = title,
            Content = Text(message),
            PrimaryButtonText = action,
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Close,
        };
        return await window.ShowDialog(dialog) == ContentDialogResult.Primary;
    }

    public static void Placeholder(ListView list, string text)
    {
        list.Header = list.Items.Count == 0 ? new TextBlock
        {
            Text = text,
            Margin = new Thickness(16, 12, 16, 12),
            Style = Style("SecondaryTextStyle"),
            TextWrapping = TextWrapping.Wrap,
        } : null;
    }

    public static FlyoutBase? Menu(params MenuFlyoutItemBase[] items)
    {
        var menu = new MenuFlyout();
        foreach (var item in items)
        {
            menu.Items.Add(item);
        }
        return menu;
    }

    public static void Reconcile<T>(IList<T> items, List<T> wanted) where T : class
    {
        for (var i = 0; i < wanted.Count; i++)
        {
            if (i < items.Count && ReferenceEquals(items[i], wanted[i]))
            {
                continue;
            }
            var at = items.IndexOf(wanted[i]);
            if (at > i)
            {
                items.RemoveAt(at);
            }
            if (i < items.Count)
            {
                items.Insert(i, wanted[i]);
            }
            else
            {
                items.Add(wanted[i]);
            }
        }
        while (items.Count > wanted.Count)
        {
            items.RemoveAt(items.Count - 1);
        }
    }

    public static T? Descendant<T>(DependencyObject root) where T : DependencyObject
    {
        for (var i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is T found)
            {
                return found;
            }
            if (Descendant<T>(child) is { } deeper)
            {
                return deeper;
            }
        }
        return null;
    }
}
