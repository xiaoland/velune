using System.Threading;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Velune;

enum SettingsPage { General, Providers, Routes, Environments, Runtimes, Devices, Telemetry, Keep }

public sealed partial class SettingsWindow : Window
{
    readonly GeneralPage general;
    readonly ProvidersPage providers;
    readonly RoutesPage routes;
    readonly AgentRuntimesPage environments;
    readonly RuntimesPage runtimes;
    readonly DevicesPage devices;
    readonly TelemetryPage telemetry;
    readonly SemaphoreSlim dialogs = new(1, 1);
    readonly Hub hub;
    (Device Device, string Name, bool Available)[] configurationTargets = [];
    bool updatingTargets;
    internal Device ConfigurationDevice { get; private set; } = Device.Local;
    internal bool IsClosed { get; private set; }

    internal SettingsWindow(Core core, Hub hub, Commands commands, Updates updates, Func<Task> installUpdate, Action openProblems, Action openLibrary, Action<Device> open)
    {
        InitializeComponent();
        this.hub = hub;
        SettingsTitleBar.RightHeader = new ProblemsButton(openProblems) { Margin = new Thickness(0, 0, 4, 0) };
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(SettingsTitleBar);
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Velune.ico"));
        if (MicaController.IsSupported())
        {
            SystemBackdrop = new MicaBackdrop();
        }
        else
        {
            Root.Style = Ui.Style("WindowBackgroundStyle");
        }
        WorkspaceWindow.Size(this, 820, 640, 600, 440);
        ShowMark();
        Root.ActualThemeChanged += (_, _) => ShowMark();

        general = new GeneralPage(core, commands, this, updates, installUpdate);
        providers = new ProvidersPage(core, this);
        routes = new RoutesPage(core, this, EditProvider);
        environments = new AgentRuntimesPage(core, this);
        runtimes = new RuntimesPage(core, this, openLibrary);
        runtimes.Loaded += (_, _) => runtimes.Reload();
        devices = new DevicesPage(core, hub, this, open);
        telemetry = new TelemetryPage(core, hub, this);
        Closed += (_, _) =>
        {
            IsClosed = true;
            telemetry.Stop();
        };
        ConfigurationTarget.SelectionChanged += (_, _) =>
        {
            var index = ConfigurationTarget.SelectedIndex;
            if (!updatingTargets && index >= 0 && index < configurationTargets.Length)
            {
                SelectConfigurationDevice(configurationTargets[index].Device);
                RefreshConfigurationTargets();
            }
        };
        RefreshConfigurationTargets();
        Navigation.SelectionChanged += (_, e) =>
        {
            var tag = e.SelectedItemContainer?.Tag as string;
            ConfigurationTarget.Visibility = tag is "environments" or "runtimes" ? Visibility.Visible : Visibility.Collapsed;
            Page.Content = tag switch
            {
                "general" => general,
                "providers" => providers,
                "routes" => routes,
                "environments" => environments,
                "runtimes" => runtimes,
                "telemetry" => telemetry,
                _ => devices,
            };
            if (ReferenceEquals(Page.Content, routes))
            {
                routes.Reload();
            }
            else if (ReferenceEquals(Page.Content, providers))
            {
                providers.Reload();
            }
        };
        Navigation.SelectedItem = Navigation.MenuItems[0];
    }

    void ShowMark()
    {
        TitleIcon.ImageSource = Core.Brand("small", Root.ActualTheme == ElementTheme.Dark);
    }

    internal void Show(SettingsPage page, Device? target = null)
    {
        if ((page is SettingsPage.Environments or SettingsPage.Runtimes) && target is { } device)
        {
            SelectConfigurationDevice(device);
            RefreshConfigurationTargets();
        }
        if (page != SettingsPage.Keep)
        {
            Navigation.SelectedItem = Navigation.MenuItems[(int)page];
        }
        Activate();
    }

    void EditProvider(string providerID)
    {
        Navigation.SelectedItem = Navigation.MenuItems[(int)SettingsPage.Providers];
        providers.EditProvider(providerID);
    }

    internal void HubChanged()
    {
        if (IsClosed) return;
        devices.HubChanged();
        telemetry.HubChanged();
        var available = configurationTargets.Any(target => target.Device == ConfigurationDevice && target.Available);
        RefreshConfigurationTargets();
        if (available != CanConfigure(ConfigurationDevice)) ReloadConfigurationPage();
    }

    void RefreshConfigurationTargets()
    {
        (Device Device, string Name, bool Available)[] targets =
            [(Device.Local, L10n.Text("此电脑"), true), .. hub.Devices().Select(contact => (new Device(contact.PeerId), contact.Name, true))];
        if (!targets.Any(target => target.Device == ConfigurationDevice))
            targets = [.. targets, (ConfigurationDevice, hub.DeviceName(ConfigurationDevice) + L10n.Text("（不可用）"), false)];
        var index = Array.FindIndex(targets, target => target.Device == ConfigurationDevice);
        updatingTargets = true;
        if (!targets.SequenceEqual(configurationTargets))
        {
            configurationTargets = targets;
            ConfigurationTarget.ItemsSource = targets.Select(target => target.Name).ToArray();
        }
        ConfigurationTarget.SelectedIndex = index;
        updatingTargets = false;
    }

    internal bool CanConfigure(Device device) => device.IsLocal || hub.Devices().Any(contact => contact.PeerId == device.PeerId);

    void SelectConfigurationDevice(Device device)
    {
        if (ConfigurationDevice == device) return;
        ConfigurationDevice = device;
        ReloadConfigurationPage();
    }

    void ReloadConfigurationPage()
    {
        if (ReferenceEquals(Page.Content, environments)) environments.Reload();
        if (ReferenceEquals(Page.Content, runtimes)) runtimes.Reload();
    }

    internal async Task<ContentDialogResult> ShowDialog(ContentDialog dialog)
    {
        await dialogs.WaitAsync();
        try
        {
            if (IsClosed || Root.XamlRoot is null) return ContentDialogResult.None;
            dialog.XamlRoot = Root.XamlRoot;
            return await dialog.ShowAsync();
        }
        finally
        {
            dialogs.Release();
        }
    }
}
