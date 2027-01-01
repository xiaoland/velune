using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class RuntimesPage : UserControl
{
    const string DefaultGateway = "default";

    readonly Core core;
    readonly SettingsWindow window;
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single, IsDoubleTapEnabled = true };
    readonly InfoBar failure = Ui.FailureBar();
    readonly Button add = Ui.IconButton("\uE710", L10n.Text("添加代理实例"));
    readonly Button remove = Ui.IconButton("\uE738", L10n.Text("删除代理"));
    readonly Button import = new() { Content = L10n.Text("导入向导…") };
    readonly Button edit = new() { Content = L10n.Text("编辑…") };
    readonly InfoBar offer = new() { Severity = InfoBarSeverity.Informational, IsClosable = true };
    RuntimeInstance[] instances = [];
    int reads;
    bool listed;
    RuntimeTypeDescriptor[] kinds = [];
    bool busy;
    bool ready;
    IReadOnlyDictionary<string, HarnessExecutableHealth>? executableHealth;
    Device? listedDevice;
    HarnessCatalog catalog = HarnessCatalog.Empty;

    internal RuntimesPage(Core core, SettingsWindow window, Action openLibrary)
    {
        this.core = core;
        this.window = window;
        var library = new Button { Content = L10n.Text("打开资源库") };
        library.Click += (_, _) =>
        {
            offer.IsOpen = false;
            openLibrary();
        };
        offer.ActionButton = library;
        add.Click += async (_, _) => await Edit(null);
        remove.Click += (_, _) => Delete();
        import.Click += (_, _) => Import();
        edit.Click += async (_, _) => await Edit(Chosen());
        list.SelectionChanged += (_, _) => ShowActions();
        list.DoubleTapped += async (_, _) => await Edit(Chosen());
        list.KeyDown += async (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter && Chosen() != null)
            {
                e.Handled = true;
                await Edit(Chosen());
            }
        };
        Content = Ui.ListPage(L10n.Text("代理"), new StackPanel { Spacing = 8, Children = { failure, offer } }, list, new[] { add, import, remove }, new[] { edit });
        ShowActions();
        Unloaded += (_, _) => reads++;
    }

    RuntimeInstance? Chosen() => list.SelectedIndex is var index and >= 0 && index < instances.Length ? instances[index] : null;

    void ShowActions()
    {
        add.IsEnabled = ready && !busy && Addable().Any();
        remove.IsEnabled = ready && Chosen() != null && !busy;
        import.IsEnabled = ready && !busy;
        edit.IsEnabled = ready && Chosen() != null && !busy;
    }

    internal async void Reload()
    {
        if (window.IsClosed || !IsLoaded) return;
        var device = window.ConfigurationDevice;
        var read = ++reads;
        if (listedDevice != device)
        {
            executableHealth = null;
            listedDevice = device;
            listed = false;
            ready = false;
            catalog = HarnessCatalog.Empty;
            kinds = [];
            SetInstances([]);
            listed = false;
            offer.IsOpen = false;
            Ui.Show(failure, "");
        }
        if (!window.CanConfigure(device))
        {
            ready = false;
            SetInstances([]);
            Ui.Show(failure, L10n.Text("此执行设备不可用。"));
            return;
        }
        ready = false;
        ShowActions();
        try
        {
            var (loadedCatalog, health) = await core.Call(device, NativeOperation.ConfigurationRead, application =>
            {
                var loaded = HarnessCatalog.Read(application);
                return (loaded, application.ReadHarnessExecutableHealth());
            });
            if (read != reads || window.IsClosed) return;
            executableHealth = health;
            kinds = loadedCatalog.Types;
            catalog = loadedCatalog;
            ready = true;
            SetInstances(catalog.Instances());
            Ui.Show(failure, "");
        }
        catch (Exception problem)
        {
            if (read != reads || window.IsClosed) return;
            Ui.Show(failure, Core.Describe(problem));
            Problems.Report(L10n.Text("读取代理"), problem, device);
        }
    }

    void SetInstances(RuntimeInstance[] shown)
    {
        var selected = Chosen()?.Id;
        var added = listed ? shown.Where(runtime => !instances.Any(known => known.Id == runtime.Id)).ToList() : [];
        listed = true;
        instances = shown;
        if (added.Count > 0 && window.ConfigurationDevice.IsLocal)
        {
            Offer(added);
        }
        list.Items.Clear();
        foreach (var runtime in instances)
        {
            var row = Ui.TwoLines(runtime.Name, Summary(runtime));
            row.Padding = new Thickness(4, 6, 4, 6);
            var item = new ListViewItem { Content = row };
            item.ContextFlyout = Ui.Menu(
                Ui.MenuItem(L10n.Text("编辑…"), async () => await Edit(runtime)),
                Ui.MenuItem(runtime.Enabled ? L10n.Text("停用") : L10n.Text("启用"), () => Upsert(runtime with { Enabled = !runtime.Enabled })),
                Ui.MenuItem(L10n.Text("删除…"), () =>
                {
                    list.SelectedItem = item;
                    Delete();
                }));
            list.Items.Add(item);
        }
        list.SelectedIndex = Array.FindIndex(instances, runtime => runtime.Id == selected) is var index and >= 0
            ? index
            : Math.Min(list.SelectedIndex, instances.Length - 1);
        Ui.Placeholder(list, window.ConfigurationDevice.IsLocal
            ? L10n.Text("还没有代理。用＋手动添加，或通过导入向导设置。")
            : L10n.Text("还没有代理。用＋手动添加。"));
        ShowActions();
    }

    string Summary(RuntimeInstance runtime)
    {
        var parts = new List<string> { Kind(runtime.TypeId)?.Name ?? runtime.TypeId.ToDisplayString() };
        var environment = catalog.Environment(runtime.Id);
        if (environment != null) parts.Add(environment.DisplayName());
        else parts.Add(L10n.Text("需要选择运行环境"));
        if (!runtime.Enabled)
        {
            parts.Add(L10n.Text("已停用"));
        }
        if (executableHealth?.GetValueOrDefault(runtime.Id) is HarnessExecutableHealth.Unavailable unavailable)
            parts.Add(L10n.Text(unavailable.Message));
        return string.Join(" · ", parts);
    }

    async void Offer(List<RuntimeInstance> added)
    {
        try
        {
            var count = (await Task.Run(core.Local.ListResourceTemplates)).Length;
            if (!window.IsClosed && window.ConfigurationDevice.IsLocal && count > 0)
            {
                offer.Message = L10n.Text("资源库中有 {0} 份资源，可以启用于“{1}”。", count, string.Join(L10n.Text("、"), added.Select(runtime => runtime.Name)));
                offer.IsOpen = true;
            }
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取资源库"), problem);
        }
    }

    RuntimeTypeDescriptor? Kind(RuntimeKind id) => kinds.FirstOrDefault(kind => kind.Id == id);

    IEnumerable<RuntimeTypeDescriptor> Addable() => kinds;

    async Task<bool> Write(Device device, string source, Func<VeluneApplication, RuntimeUpdate> work, TextBlock? shownIn = null)
    {
        if (window.IsClosed || busy) return false;
        if (!window.CanConfigure(device))
        {
            var message = L10n.Text("此执行设备不可用。");
            if (shownIn != null) Ui.Show(shownIn, message);
            else Ui.Show(failure, message);
            return false;
        }
        busy = true;
        ShowActions();
        try
        {
            await core.Call(device, NativeOperation.ConfigurationWrite, work);
            if (window.ConfigurationDevice == device) Reload();
            return true;
        }
        catch (Exception problem)
        {
            if (!window.IsClosed)
            {
                if (shownIn != null) Ui.Show(shownIn, Core.Describe(problem));
                else if (window.ConfigurationDevice == device) Ui.Show(failure, Core.Describe(problem));
            }
            Problems.Report(source, problem, device);
            return false;
        }
        finally
        {
            busy = false;
            if (!window.IsClosed) ShowActions();
        }
    }

    static RuntimeUpdate SaveHarness(VeluneApplication application, RuntimeInstance runtime,
        AgentHarnessBindingSummary.Bound binding, AcpLaunch? launch = null) =>
        application.UpsertAgentHarness(new AgentHarnessInput(runtime.Id, runtime.Name, runtime.Enabled,
            runtime.TypeId, runtime.GatewayId, binding.RuntimeId, binding.Home, runtime.Settings, launch));

    async void Upsert(RuntimeInstance runtime)
    {
        if (!ready || busy) return;
        var device = window.ConfigurationDevice;
        var binding = catalog.Binding(runtime.Id);
        if (binding == null)
        {
            Ui.Show(failure, L10n.Text("请先编辑代理并选择运行环境。"));
            return;
        }
        await Write(device, L10n.Text("保存代理「{value}」", runtime.Name), application => SaveHarness(application, runtime, binding));
    }

    async void Delete()
    {
        if (!ready || Chosen() is not { } runtime || busy) return;
        var device = window.ConfigurationDevice;
        if (await Ui.Confirm(window, L10n.Text("删除代理？"), L10n.Text("原生会话、资源和配置文件仍保存在执行环境中。"), L10n.Text("删除")))
        {
            await Write(device, L10n.Text("删除代理「{value}」", runtime.Name), application => application.DeleteAgentHarness(runtime.Id));
        }
    }

    async Task Edit(RuntimeInstance? existing, string? environmentId = null, Action<RuntimeInstance>? saved = null)
    {
        if (!ready || busy) return;
        var device = window.ConfigurationDevice;
        var openedCatalog = catalog;
        var addable = Addable().ToList();
        var kind = existing != null ? Kind(existing.TypeId)
            : addable.FirstOrDefault();
        if (kind == null)
        {
            Ui.Show(failure, existing == null ? "" : L10n.Text("这个代理的类型已不受支持"));
            return;
        }
        if (await ReadExtras(device, openedCatalog, existing, kind) is not { } extras
            || window.ConfigurationDevice != device)
        {
            return;
        }
        var home = new HomeSection(window, device, openedCatalog, extras, environmentId);
        var launch = new LaunchSection(extras.Launch);
        var starts = new StartsSection(core, device, existing, kind, extras.Start);
        var startsDrafts = new Dictionary<RuntimeKind, StartsSection> { [kind.Id] = starts };
        var settingsDrafts = new Dictionary<RuntimeKind, Dictionary<string, string>>();
        var agent = new StackPanel();
        if (existing != null && kind.AgentInfo)
        {
            agent.Children.Add(AgentInfo(device, existing));
        }
        var panel = new StackPanel { Spacing = 16, MinWidth = 440 };
        var name = new TextBox { Header = L10n.Text("实例名称"), Text = existing?.Name ?? kind.Name };
        var enabled = new ToggleSwitch { Header = L10n.Text("启用此代理"), IsOn = existing?.Enabled ?? true };
        var fields = new StackPanel { Spacing = 12 };
        var formError = Ui.Error();
        var values = new Dictionary<string, Func<string>>();
        var errors = new Dictionary<string, TextBlock>();
        var views = new Dictionary<string, FrameworkElement>();
        var browseButtons = new List<Button>();
        void ShowDirectory()
        {
            foreach (var browse in browseButtons)
            {
                browse.Visibility = home.UsesLocalPaths ? Visibility.Visible : Visibility.Collapsed;
            }
            if (views.TryGetValue(RuntimeDirectoryKey, out var directory))
            {
                directory.Visibility = home.Managed ? Visibility.Collapsed : Visibility.Visible;
            }
        }
        Dictionary<string, string> ReadSettings(bool normalize)
        {
            var saved = settingsDrafts.GetValueOrDefault(kind.Id);
            var result = new Dictionary<string, string>(saved ?? []);
            foreach (var field in kind.Fields)
            {
                var raw = values[field.Key]();
                var value = normalize ? raw.Trim() : raw;
                if (!normalize || value.Length > 0)
                {
                    result[field.Key] = value;
                }
                else
                {
                    result.Remove(field.Key);
                }
            }
            return result;
        }
        void ShowFields(RuntimeTypeDescriptor shown)
        {
            kind = shown;
            fields.Children.Clear();
            values.Clear();
            errors.Clear();
            views.Clear();
            browseButtons.Clear();
            launch.Element.Visibility = shown.LaunchOptions ? Visibility.Visible : Visibility.Collapsed;
            if (shown.Fields.Length > 0)
            {
                fields.Children.Add(Ui.Text(L10n.Text("实例配置"), "BodyStrongTextBlockStyle"));
            }
            agent.Visibility = existing?.TypeId == shown.Id && shown.AgentInfo ? Visibility.Visible : Visibility.Collapsed;
            if (!settingsDrafts.TryGetValue(shown.Id, out var source))
            {
                var seed = existing?.TypeId == shown.Id ? existing : null;
                source = new Dictionary<string, string>(seed?.Settings ?? []);
                settingsDrafts[shown.Id] = source;
            }
            foreach (var field in shown.Fields)
            {
                var value = source.GetValueOrDefault(field.Key) ?? field.Value;
                errors[field.Key] = Ui.Error();
                var view = Ui.Field(FieldControl(field, value, values, browseButtons, device, existing?.TypeId == shown.Id ? existing : null),
                    L10n.Text(field.Help ?? ""), errors[field.Key]);
                views[field.Key] = view;
                fields.Children.Add(view);
            }
            ShowDirectory();
        }
        home.Changed += ShowDirectory;
        panel.Children.Add(name);
        var enabledField = Ui.Field(enabled, L10n.Text("启用后可读取历史并创建和执行任务。"));
        if (environmentId == null) panel.Children.Add(enabledField);
        var type = new ComboBox { Header = L10n.Text("类型"), HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (var candidate in addable)
        {
            type.Items.Add(candidate.Name);
        }
        type.SelectedIndex = addable.IndexOf(kind);
        type.SelectionChanged += (_, _) =>
        {
            if (type.SelectedIndex < 0 || type.SelectedIndex >= addable.Count)
            {
                return;
            }
            settingsDrafts[kind.Id] = ReadSettings(false);
            ShowFields(addable[type.SelectedIndex]);
            if (existing == null)
            {
                name.Text = kind.Name;
            }
            var at = panel.Children.IndexOf(starts.Element);
            if (!startsDrafts.TryGetValue(kind.Id, out var next))
            {
                next = new StartsSection(core, device, null, kind, null);
                startsDrafts[kind.Id] = next;
            }
            starts = next;
            if (at >= 0)
            {
                panel.Children[at] = starts.Element;
            }
        };
        panel.Children.Add(type);
        ShowFields(kind);
        if (environmentId == null) panel.Children.Add(home.Element);
        panel.Children.Add(fields);
        panel.Children.Add(launch.Element);
        if (environmentId != null)
        {
            panel.Children.Add(home.Element);
            panel.Children.Add(enabledField);
        }
        panel.Children.Add(agent);
        panel.Children.Add(starts.Element);
        panel.Children.Add(formError);

        var dialog = new ContentDialog
        {
            Title = environmentId != null ? L10n.Text("手动配置代理") : existing == null ? L10n.Text("添加代理") : L10n.Text("编辑代理"),
            Content = new ScrollViewer { Content = panel, Padding = new Thickness(0, 0, 16, 0), MaxHeight = 480 },
            PrimaryButtonText = L10n.Text("保存"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Primary,
        };
        dialog.Resources["ContentDialogMaxWidth"] = 560.0;
        dialog.PrimaryButtonClick += async (_, e) =>
        {
            var deferral = e.GetDeferral();
            var invalidField = false;
            foreach (var field in kind.Fields)
            {
                var value = values[field.Key]().Trim();
                var message = "";
                if (enabled.IsOn && !(field.Key == RuntimeDirectoryKey && home.Managed))
                {
                    if (field.Required && value.Length == 0)
                    {
                        message = L10n.Text("请填写“{value}”", L10n.Text(field.Label));
                    }
                    else if (value.Length > 0 && field.Kind is (SettingKind.FilePath or SettingKind.DirectoryPath)
                        && !(value == "search" && field.ExecutableDiscovery != null && executableHealth != null)
                        && !home.IsValidPath(value))
                    {
                        message = L10n.Text("请填写执行机器上的绝对路径");
                    }
                }
                Ui.Show(errors[field.Key], message);
                invalidField |= message.Length > 0;
            }
            var policy = home.Read();
            var launched = kind.LaunchOptions ? launch.Read() : null;
            if (invalidField || policy == null || (kind.LaunchOptions && launched == null))
            {
                e.Cancel = true;
                deferral.Complete();
                return;
            }
            var started = starts.Read();
            var settings = ReadSettings(true);
            var shownName = name.Text.Trim();
            var runtime = existing == null
                ? new RuntimeInstance(Guid.NewGuid().ToString(), shownName.Length > 0 ? shownName : kind.Name, kind.Id, DefaultGateway, settings, enabled.IsOn)
                : existing with { Enabled = enabled.IsOn, Name = shownName.Length > 0 ? shownName : kind.Name, TypeId = kind.Id, Settings = settings };
            try
            {
                runtime = VeluneBindingsMethods.RuntimeWithNewConversationChoice(runtime, started);
                var binding = new AgentHarnessBindingSummary.Bound(home.RuntimeId!, policy);
                e.Cancel = !await Write(device, L10n.Text("保存代理「{value}」", runtime.Name),
                    application => SaveHarness(application, runtime, binding, launched), formError);
                if (!e.Cancel) saved?.Invoke(runtime);
            }
            catch (Exception problem)
            {
                Ui.Show(formError, Core.Describe(problem));
                e.Cancel = true;
            }
            finally
            {
                deferral.Complete();
            }
        };
        if (existing is { Enabled: true } && kind.RuntimeAuthentication)
            dialog.SecondaryButtonText = L10n.Text("账号登录…");
        if (await window.ShowDialog(dialog) == ContentDialogResult.Secondary && existing != null && !window.IsClosed)
        {
            var environment = openedCatalog.Environments.FirstOrDefault(runtime => runtime.Id == extras.Binding?.RuntimeId);
            await ShowImportSetup(device, environment?.Name ?? "", [(existing.Id, existing.Name, existing.TypeId, existing.Enabled)], existing: true);
        }
    }

    FrameworkElement FieldControl(SettingField field, string value, Dictionary<string, Func<string>> values, List<Button> browseButtons, Device device, RuntimeInstance? existing)
    {
        if (field.Kind == SettingKind.Choice)
        {
            var choice = new ComboBox { Header = L10n.Text(field.Label), HorizontalAlignment = HorizontalAlignment.Stretch, PlaceholderText = L10n.Text("选择") };
            foreach (var option in field.Options)
            {
                choice.Items.Add(L10n.Text(option.Label));
            }
            choice.SelectedIndex = Array.FindIndex(field.Options, option => option.Id == value);
            values[field.Key] = () => choice.SelectedIndex >= 0 ? field.Options[choice.SelectedIndex].Id : "";
            return choice;
        }
        var input = new TextBox { Header = L10n.Text(field.Label), Text = value };
        values[field.Key] = () => input.Text;
        if (field.Kind is not (SettingKind.FilePath or SettingKind.DirectoryPath))
        {
            return input;
        }
        var row = new Grid { ColumnSpacing = 8 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var browse = new Button { Content = L10n.Text("浏览…"), VerticalAlignment = VerticalAlignment.Bottom };
        browseButtons.Add(browse);
        browse.Click += async (_, _) =>
        {
            try
            {
                var path = field.Kind == SettingKind.DirectoryPath ? await Native.PickFolder(window) : await Native.PickFile(window);
                if (path != null) input.Text = path;
            }
            catch (Exception problem)
            {
                Problems.Report(L10n.Text("选择文件路径"), problem);
            }
        };
        Grid.SetColumn(browse, 1);
        row.Children.Add(input);
        row.Children.Add(browse);
        if (field.ExecutableDiscovery == null || executableHealth == null) return row;

        var mode = new ComboBox { Header = L10n.Text(field.Label) };
        mode.Items.Add(L10n.Text("固定路径"));
        mode.Items.Add(L10n.Text("跟随搜索"));
        mode.SelectedIndex = value == "search" ? 1 : 0;
        input.Text = value == "search" ? "" : value;
        row.Visibility = mode.SelectedIndex == 0 ? Visibility.Visible : Visibility.Collapsed;
        mode.SelectionChanged += (_, _) => row.Visibility = mode.SelectedIndex == 0 ? Visibility.Visible : Visibility.Collapsed;
        values[field.Key] = () => mode.SelectedIndex == 1 ? "search" : input.Text;
        var panel = new StackPanel { Spacing = 4, Children = { mode, row } };
        if (existing is null) return panel;

        var detect = new Button { Content = L10n.Text("重新检测") };
        var results = new StackPanel { Spacing = 4 };
        var error = Ui.Error();
        panel.Children.Add(detect);
        panel.Children.Add(results);
        panel.Children.Add(error);
        detect.Click += async (_, _) =>
        {
            detect.IsEnabled = false;
            results.Children.Clear();
            Ui.Show(error, "");
            try
            {
                var role = field.Key == "binary" ? ExecutableField.Binary : ExecutableField.NodeBinary;
                var candidates = await core.Call(device, NativeOperation.ConfigurationRead,
                    application => application.RedetectRuntimeExecutable(existing, role));
                if (candidates.Length == 0) results.Children.Add(Ui.Muted(L10n.Text("未找到候选程序")));
                foreach (var candidate in candidates)
                {
                    var apply = new Button { Content = L10n.Text("应用此路径"), IsEnabled = candidate.Supported };
                    apply.Click += (_, _) =>
                    {
                        mode.SelectedIndex = 0;
                        input.Text = candidate.Path;
                        results.Children.Clear();
                    };
                    results.Children.Add(Ui.TwoLines(candidate.Path, candidate.Version ?? ""));
                    results.Children.Add(apply);
                }
            }
            catch (Exception problem) { Ui.Show(error, Core.Describe(problem)); }
            finally { detect.IsEnabled = true; }
        };
        return panel;
    }

}
