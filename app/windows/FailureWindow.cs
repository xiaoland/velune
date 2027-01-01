using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class FailureWindow : Window
{
    public FailureWindow(string message)
    {
        Title = "Velune";
        Content = new Grid
        {
            Padding = new Thickness(24),
            Style = Ui.Style("WindowBackgroundStyle"),
            Children =
            {
                new TextBlock
                {
                    Text = message,
                    IsTextSelectionEnabled = true,
                    TextWrapping = TextWrapping.Wrap,
                    VerticalAlignment = VerticalAlignment.Center,
                    HorizontalAlignment = HorizontalAlignment.Center,
                },
            },
        };
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Velune.ico"));
        WorkspaceWindow.Size(this, 560, 240, 400, 200);
    }
}
