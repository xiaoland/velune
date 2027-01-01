using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class AgentRuntimesPage : UserControl
{
    readonly Core core;
    readonly SettingsWindow window;
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single, IsDoubleTapEnabled = true, MaxHeight = 180 };
    readonly StackPanel detail = new() { Spacing = 8 };
    readonly InfoBar failure = Ui.FailureBar();
    readonly TextBlock status = Ui.Muted("");
    readonly Button add = Ui.IconButton("\uE710", L10n.Text("添加运行环境"));
    readonly Button refresh = Ui.IconButton("\uE72C", L10n.Text("刷新运行环境"));
    AgentRuntimeSummary[] runtimes = [];
    Device listedDevice = Device.Local;
    bool available;
    bool busy;
    int readVersion;

    internal AgentRuntimesPage(Core core, SettingsWindow window)
    {
        this.core = core;
        this.window = window;
        var tools = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { add, refresh } };
        var frame = new Border { Style = Ui.Style("CardStyle"), CornerRadius = new CornerRadius(8), Child = list };
        var panel = new StackPanel
        {
            Spacing = 12, Padding = new Thickness(24, 12, 24, 20),
            Children = { Ui.Text(L10n.Text("运行环境"), "SubtitleTextBlockStyle"), tools, status, failure, frame, detail },
        };
        Content = new ScrollViewer { Content = panel, HorizontalScrollMode = ScrollMode.Disabled };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(list, L10n.Text("运行环境列表"));
        add.Click += (_, _) => EditConnection(null);
        refresh.Click += (_, _) => Reload();
        list.SelectionChanged += (_, _) => RenderDetail();
        list.DoubleTapped += (_, _) => OpenSelected();
        list.KeyDown += (_, args) =>
        {
            if (args.Key == Windows.System.VirtualKey.Enter && Ready && Selected != null)
            {
                args.Handled = true;
                OpenSelected();
            }
        };
        Loaded += (_, _) => Reload();
        Unloaded += (_, _) => ++readVersion;
        RenderDetail();
    }

    bool VisibleOn(Device device) => !window.IsClosed && IsLoaded && device == window.ConfigurationDevice;
    bool Ready => available && !busy && VisibleOn(listedDevice) && window.CanConfigure(listedDevice);
    AgentRuntimeSummary? Selected => list.SelectedIndex is var index and >= 0 && index < runtimes.Length ? runtimes[index] : null;

    internal async void Reload()
    {
        if (VisibleOn(window.ConfigurationDevice))
            await Load(window.ConfigurationDevice);
    }

    async Task Load(Device device, string? selectId = null)
    {
        var version = ++readVersion;
        var sameDevice = listedDevice == device;
        var initialSelection = sameDevice ? Selected?.Id : null;
        listedDevice = device;
        available = false;
        ShowStatus(L10n.Text("正在读取运行环境…"));
        Ui.Show(failure, "");
        var allowed = window.CanConfigure(device);
        if (!sameDevice || !allowed) SetRows([], null);
        else RenderDetail();
        if (!allowed)
        {
            ShowStatus(L10n.Text("此执行设备不可用。"));
            return;
        }
        try
        {
            var rows = await core.Call(device, NativeOperation.ConfigurationRead, application => application.ListAgentRuntimes());
            if (version != readVersion || !VisibleOn(device)) return;
            available = true;
            ShowStatus("");
            var selected = Selected?.Id;
            SetRows(rows, selected == initialSelection ? selectId ?? selected : selected);
        }
        catch (Exception problem)
        {
            if (version == readVersion && VisibleOn(device))
            {
                ShowStatus("");
                ShowFailure(L10n.Text("读取运行环境"), problem);
            }
        }
    }

    void ShowStatus(string text)
    {
        status.Text = text;
        status.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    void SetRows(AgentRuntimeSummary[] rows, string? selectId)
    {
        list.Items.Clear();
        runtimes = rows;
        foreach (var runtime in runtimes)
        {
            var row = Ui.TwoLines(runtime.DisplayName(), $"{KindLabel(runtime.Kind)} · {LifecycleLabel(runtime.Health)}");
            row.Padding = new Thickness(4, 6, 4, 6);
            list.Items.Add(new ListViewItem { Content = row, ContextFlyout = Management(runtime) });
        }
        var index = Array.FindIndex(rows, runtime => runtime.Id == selectId);
        list.SelectedIndex = rows.Length > 0 ? Math.Max(0, index) : -1;
        list.Visibility = rows.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        RenderDetail();
    }

    void RenderDetail()
    {
        add.IsEnabled = Ready;
        refresh.IsEnabled = !busy;
        detail.Children.Clear();
        if (Selected is not { } runtime) return;

        var c = runtime.Capabilities;
        detail.Children.Add(Ui.Text(runtime.DisplayName(), "BodyStrongTextBlockStyle"));
        var actions = new StackPanel { Spacing = 8 };
        var manage = new Button { Content = L10n.Text("管理"), Flyout = Management(runtime), IsEnabled = Ready && runtime.Kind != RuntimeEnvironmentKind.CohubRuntime };
        var operations = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { manage } };
        if (c.ProbeEnvironment) operations.Children.Add(ActionButton(L10n.Text("检测"), () => Probe(runtime)));
        if (!runtime.BuiltIn && (c.StartEnvironment || c.StopEnvironment || c.RestartEnvironment))
        {
            var power = new MenuFlyout();
            if (c.StartEnvironment)
                power.Items.Add(Ui.MenuItem(L10n.Text("启动"), () => Control(runtime, RuntimeLifecycleAction.Start)));
            if (c.StopEnvironment)
                power.Items.Add(Ui.MenuItem(L10n.Text("停止"), () => Control(runtime, RuntimeLifecycleAction.Stop)));
            if (c.RestartEnvironment)
                power.Items.Add(Ui.MenuItem(L10n.Text("重启"), () => Control(runtime, RuntimeLifecycleAction.Restart)));
            operations.Children.Add(new Button { Content = L10n.Text("生命周期"), Flyout = power, IsEnabled = Ready });
        }
        actions.Children.Add(operations);
        if (busy) actions.Children.Add(Ui.Muted(L10n.Text("正在处理…")));
        detail.Children.Add(actions);
        switch (runtime.Auth)
        {
            case EnvironmentAuth.Configured:
                detail.Children.Add(Ui.Muted(L10n.Text("Bearer 凭据已配置")));
                break;
            case EnvironmentAuth.Missing:
                detail.Children.Add(Ui.Muted(L10n.Text("Bearer 凭据未配置")));
                break;
            case EnvironmentAuth.Unavailable value:
                var issue = Ui.Muted(L10n.Text("凭据不可用：{value}", L10n.Diagnostic(value.Cause.Message)));
                ToolTipService.SetToolTip(issue, $"{value.Cause.Phase} / {value.Cause.Code}");
                detail.Children.Add(issue);
                break;
        }
        if (runtime.Kind == RuntimeEnvironmentKind.CohubRuntime)
            detail.Children.Add(Ui.Muted(L10n.Text("Space 挂接的 Cohub 本地运行时。Velune 只观察它的在线状态和代理，在 Cohub 中管理。")));

        if (runtime.Health is { } health)
            detail.Children.Add(new Expander { Header = L10n.Text("探测结果"), IsExpanded = true, Content = Health(runtime.Kind, health) });
        detail.Children.Add(new Expander { Header = L10n.Text("环境能力"), Content = CapabilityDetails(c) });
    }

    void OpenSelected()
    {
        if (!Ready || Selected is not { } runtime || runtime.Kind == RuntimeEnvironmentKind.CohubRuntime) return;
        if (runtime.BuiltIn) EditGovernance(runtime);
        else EditConnection(runtime);
    }

    MenuFlyout Management(AgentRuntimeSummary runtime)
    {
        var menu = new MenuFlyout();
        void Add(string title, Action action)
        {
            menu.Items.Add(Ui.MenuItem(title, () =>
            {
                if (!Ready || !runtimes.Contains(runtime)) return;
                list.SelectedIndex = Array.IndexOf(runtimes, runtime);
                action();
            }));
        }
        if (runtime.Kind == RuntimeEnvironmentKind.CohubRuntime) return menu;
        if (runtime.BuiltIn)
        {
            Add(L10n.Text("查看环境配置…"), () => EditGovernance(runtime));
            return menu;
        }

        Add(L10n.Text("编辑连接…"), () => EditConnection(runtime));
        var c = runtime.Capabilities;
        if (c.SupportsProxy || c.SupportsTimezone || c.SupportsLocale || c.ResizeCompute)
            Add(L10n.Text("治理配置…"), () => EditGovernance(runtime));
        if (runtime.Kind == RuntimeEnvironmentKind.CloudflareSandbox)
        {
            Add(runtime.Auth is EnvironmentAuth.Missing ? L10n.Text("添加凭据…") : L10n.Text("更换凭据…"), () => EditCredential(runtime));
            if (runtime.Auth is EnvironmentAuth.Configured) Add(L10n.Text("清除凭据…"), () => ClearCredential(runtime));
        }
        Add(L10n.Text("删除…"), () => Delete(runtime));
        return menu;
    }

    Button ActionButton(string title, Action work)
    {
        var button = new Button { Content = title, IsEnabled = Ready };
        button.Click += (_, _) => work();
        return button;
    }

    async void Delete(AgentRuntimeSummary runtime)
    {
        if (!Ready || runtime.BuiltIn) return;
        var device = listedDevice;
        try
        {
            if (await Ui.Confirm(window, L10n.Text("删除运行环境？"), L10n.Text("将删除“{value}”的环境配置。仍被代理使用的环境无法删除。", runtime.Name), L10n.Text("删除")))
                await Apply(device, L10n.Text("删除运行环境"), app => app.DeleteAgentRuntime(runtime.Id));
        }
        catch (Exception problem)
        {
            if (VisibleOn(device)) ShowFailure(L10n.Text("删除运行环境"), problem);
        }
    }

    async void Control(AgentRuntimeSummary runtime, RuntimeLifecycleAction action)
    {
        if (!Ready) return;
        var device = listedDevice;
        var label = action switch
        {
            RuntimeLifecycleAction.Start => L10n.Text("启动"),
            RuntimeLifecycleAction.Stop => L10n.Text("停止"),
            _ => L10n.Text("重启"),
        };
        try
        {
            if (action == RuntimeLifecycleAction.Start
                || await Ui.Confirm(window, L10n.Text("{value}运行环境？", label), L10n.Text("“{value}”上的进程和会话可能中断。", runtime.Name), label))
                await Apply(device, L10n.Text("{value}运行环境", label), app => app.ControlAgentRuntime(runtime.Id, action), selectId: runtime.Id);
        }
        catch (Exception problem)
        {
            if (VisibleOn(device)) ShowFailure(L10n.Text("{value}运行环境", label), problem);
        }
    }

    async void Probe(AgentRuntimeSummary runtime) =>
        await Apply(listedDevice, L10n.Text("检测运行环境"), app => app.ProbeAgentRuntime(runtime.Id),
            selectId: runtime.Id, operation: NativeOperation.ConfigurationRead);

    async Task<bool> Apply(Device device, string source, Action<VeluneApplication> change,
        TextBlock? formError = null, string? selectId = null, bool privateRequest = false,
        NativeOperation operation = NativeOperation.ConfigurationWrite)
    {
        if (!Ready || !VisibleOn(device)) return false;
        var initialSelection = Selected?.Id;
        busy = true;
        RenderDetail();
        Ui.Show(failure, "");
        try
        {
            await core.Call(device, operation, change);
            if (VisibleOn(device))
                await Load(device, Selected?.Id == initialSelection ? selectId : null);
            return true;
        }
        catch (Exception problem)
        {
            if (VisibleOn(device))
            {
                if (privateRequest)
                {
                    var message = L10n.Text("{value}失败。请核对设备连接及 Sandbox 配置后重试。", source);
                    if (formError != null) Ui.Show(formError, message);
                    else Ui.Show(failure, message);
                }
                else
                {
                    if (formError != null) Ui.Show(formError, Core.Describe(problem));
                    ShowFailure(source, problem);
                }
            }
            return false;
        }
        finally
        {
            busy = false;
            if (VisibleOn(window.ConfigurationDevice)) RenderDetail();
        }
    }

    void ShowFailure(string source, Exception error)
    {
        Ui.Show(failure, Core.Describe(error));
        Problems.Report(source, error);
    }

    static string KindLabel(RuntimeEnvironmentKind kind) => kind switch
    {
        RuntimeEnvironmentKind.Local => L10n.Text("本机"),
        RuntimeEnvironmentKind.Ssh => "SSH",
        RuntimeEnvironmentKind.ClaudeCage => "Claude Cage",
        RuntimeEnvironmentKind.CloudflareSandbox => "Cloudflare Sandbox",
        RuntimeEnvironmentKind.CohubRuntime => L10n.Text("Cohub 运行时"),
        _ => L10n.Text("未知类型"),
    };

    static string LifecycleLabel(RuntimeHealth? health) => health?.LifecycleState switch
    {
        RuntimeLifecycleState.Running => L10n.Text("运行中"),
        RuntimeLifecycleState.Stopped => L10n.Text("已停止"),
        RuntimeLifecycleState.Hibernated => L10n.Text("已休眠"),
        RuntimeLifecycleState.Starting => L10n.Text("正在启动"),
        RuntimeLifecycleState.Stopping => L10n.Text("正在停止"),
        RuntimeLifecycleState.Unknown => L10n.Text("状态未知"),
        _ => L10n.Text("尚未探测"),
    };

    static StackPanel CapabilityDetails(RuntimeCapabilitiesSummary c)
    {
        static string Support(bool value) => value ? L10n.Text("支持") : L10n.Text("不支持");
        var loopback = c.EnvironmentToHostLoopback switch
        {
            EnvironmentToHostLoopback.Direct => L10n.Text("直连"),
            EnvironmentToHostLoopback.ReverseTunnel => L10n.Text("反向隧道"),
            _ => L10n.Text("不支持"),
        };
        return new StackPanel
        {
            Spacing = 6,
            Children =
            {
                Fact(L10n.Text("托管模式"), c.HostingMode == RuntimeHostingMode.OpenHost ? L10n.Text("开放宿主") : L10n.Text("托管云")),
                Fact(L10n.Text("工作区路径"), c.WorkspacePaths == WorkspacePaths.Host ? L10n.Text("宿主路径") : L10n.Text("远端 POSIX 路径")),
                Fact(L10n.Text("命令执行"), Support(c.ProcessExecution)),
                Fact(L10n.Text("文件访问"), Support(c.NativeFileAccess)),
                Fact(L10n.Text("交互式标准输入与输出"), Support(c.InteractiveStdio)),
                Fact(L10n.Text("环境访问宿主回环"), loopback),
                Fact(L10n.Text("宿主访问环境端口"), c.HostToEnvironmentPorts == HostToEnvironmentPorts.Direct ? L10n.Text("直连") : L10n.Text("不支持")),
                Fact(L10n.Text("观察外部活动"), Support(c.ExternalActivityObservation)),
                Fact(L10n.Text("网络代理"), Support(c.SupportsProxy)),
                Fact(L10n.Text("时区"), Support(c.SupportsTimezone)),
                Fact(L10n.Text("区域设置"), Support(c.SupportsLocale)),
                Fact(L10n.Text("调整计算规格"), Support(c.ResizeCompute)),
            },
        };
    }

    static StackPanel Health(RuntimeEnvironmentKind kind, RuntimeHealth health)
    {
        static string Check(RuntimeHealthCheck check) => check switch
        {
            RuntimeHealthCheck.Available => L10n.Text("可用"),
            RuntimeHealthCheck.Unavailable value => L10n.Text("不可用 · {value}", L10n.Diagnostic(value.Reason)),
            RuntimeHealthCheck.Unknown value => L10n.Text("未知 · {value}", L10n.Diagnostic(value.Reason)),
            RuntimeHealthCheck.Unsupported value => L10n.Text("不支持 · {value}", L10n.Diagnostic(value.Reason)),
            _ => L10n.Text("未知"),
        };
        var panel = new StackPanel
        {
            Spacing = 6,
            Children =
            {
                Fact(L10n.Text("连接"), Check(health.Connection)),
                Fact(L10n.Text("引导程序"), Check(health.Bootstrap)),
                Fact(L10n.Text("辅助资源"), Check(health.Resources)),
            },
        };
        if (kind == RuntimeEnvironmentKind.ClaudeCage)
        {
            panel.Children.Add(Fact("Cage Agent", Check(health.CageAgent)));
            if (health.CageStatus is { } cage)
            {
                panel.Children.Add(Fact(L10n.Text("Cage 就绪"), cage.Ready ? L10n.Text("是") : L10n.Text("否")));
                panel.Children.Add(Fact(L10n.Text("Cage 客机"), cage.VmRunning ? L10n.Text("运行中") : L10n.Text("已停止")));
                if (cage.NetworkOpen is { } open) panel.Children.Add(Fact(L10n.Text("Cage 网络"), open ? L10n.Text("开放") : L10n.Text("关闭")));
            }
        }
        if (health.ComputeProfile is { } compute)
        {
            if (compute.InstanceType is { } instance) panel.Children.Add(Fact(L10n.Text("实例类型"), instance));
            if (compute.CpuCores is { } cpu) panel.Children.Add(Fact(L10n.Text("CPU 核数"), cpu.ToString()));
            if (compute.MemoryMib is { } memory) panel.Children.Add(Fact(L10n.Text("内存"), $"{memory} MiB"));
            if (compute.DiskGib is { } disk) panel.Children.Add(Fact(L10n.Text("磁盘"), $"{disk} GiB"));
        }
        return panel;
    }

    static TextBlock Fact(string label, string value) => Ui.Text($"{label} · {value}");
}
