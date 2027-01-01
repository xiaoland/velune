using System.Globalization;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class AgentRuntimesPage
{
    static readonly RuntimeEnvironmentKind[] EditableKinds =
        [RuntimeEnvironmentKind.Ssh, RuntimeEnvironmentKind.ClaudeCage, RuntimeEnvironmentKind.CloudflareSandbox];

    static readonly RuntimeEnvironmentSettings EmptySettings = new(null, null, null, null);

    async Task<AgentRuntimeView?> ReadForEdit(Device device, AgentRuntimeSummary runtime)
    {
        busy = true;
        RenderDetail();
        try
        {
            var view = await core.Call(device, NativeOperation.ConfigurationRead, app => app.ReadAgentRuntime(runtime.Id));
            return VisibleOn(device) && Selected?.Id == runtime.Id ? view : null;
        }
        catch (Exception problem)
        {
            if (VisibleOn(device)) ShowFailure(L10n.Text("读取运行环境配置"), problem);
            return null;
        }
        finally
        {
            busy = false;
            if (VisibleOn(window.ConfigurationDevice)) RenderDetail();
        }
    }

    async void EditConnection(AgentRuntimeSummary? summary)
    {
        if (!Ready || summary?.BuiltIn == true) return;
        var device = listedDevice;
        var runtime = summary == null ? null : (await ReadForEdit(device, summary))?.Runtime;
        if (!VisibleOn(device) || (summary != null && runtime == null)) return;
        try
        {
            var id = runtime?.Id ?? Guid.NewGuid().ToString();
            var name = Input(L10n.Text("名称"), runtime?.Name);
            var kind = new ComboBox
            {
                Header = L10n.Text("类型"),
                ItemsSource = EditableKinds.Select(KindLabel).ToArray(),
                SelectedIndex = summary == null ? 0 : Array.IndexOf(EditableKinds, summary.Kind),
                IsEnabled = runtime == null,
            };

            var binary = Input(L10n.Text("SSH 程序"), "ssh");
            var destination = Input(L10n.Text("SSH 目标"), hint: L10n.Text("user@host 或 SSH 别名"));
            var port = Input(L10n.Text("端口"), hint: L10n.Text("沿用 SSH 配置"));
            var home = Input(L10n.Text("托管 HOME 根目录"), hint: L10n.Text("远端绝对路径，可选"));
            var resources = Input(L10n.Text("辅助资源目录"), hint: L10n.Text("远端绝对路径，可选"));
            var cageBinary = Input(L10n.Text("Cage 程序"), hint: L10n.Text("可选"));
            var profile = Input(L10n.Text("配置或实例"), hint: L10n.Text("可选"));
            var loopback = new CheckBox { Content = L10n.Text("允许反向隧道访问宿主回环") };
            var endpoint = Input(L10n.Text("Worker 端点"));
            var sandbox = Input("Sandbox ID");
            void LoadSsh(string sshBinary, string sshDestination, ushort? sshPort, string? sshHome, string? sshResources)
            {
                binary.Text = sshBinary;
                destination.Text = sshDestination;
                port.Text = sshPort?.ToString(CultureInfo.InvariantCulture) ?? "";
                home.Text = sshHome ?? "";
                resources.Text = sshResources ?? "";
            }
            bool localCage = runtime?.Spec is RuntimeEnvironmentSpec.ClaudeCageLocal;
            switch (runtime?.Spec)
            {
                case RuntimeEnvironmentSpec.Ssh value:
                    LoadSsh(value.Binary, value.Destination, value.Port, value.ManagedHomeRoot, value.RemoteResourcesDirectory);
                    break;
                case RuntimeEnvironmentSpec.ClaudeCageLocal value:
                    cageBinary.Text = value.CageBinary;
                    home.Text = value.ManagedHomeRoot ?? "";
                    resources.Text = value.RemoteResourcesDirectory ?? "";
                    break;
                case RuntimeEnvironmentSpec.ClaudeCage value:
                    LoadSsh(value.Binary, value.Destination, value.Port, value.ManagedHomeRoot, value.RemoteResourcesDirectory);
                    cageBinary.Text = value.CageBinary ?? "";
                    profile.Text = value.ProfileOrInstance ?? "";
                    loopback.IsChecked = value.AllowHostLoopbackTunnel;
                    break;
                case RuntimeEnvironmentSpec.CloudflareSandbox value:
                    endpoint.Text = value.EndpointUrl;
                    sandbox.Text = value.SandboxId;
                    home.Text = value.ManagedHomeRoot ?? "";
                    resources.Text = value.RemoteResourcesDirectory ?? "";
                    break;
            }

            var sshFields = new StackPanel { Spacing = 8, Children = { binary, destination, port } };
            var cageFields = new StackPanel { Spacing = 8, Children = { cageBinary } };
            if (!localCage)
            {
                cageFields.Children.Add(profile);
                cageFields.Children.Add(loopback);
            }
            var sandboxFields = new StackPanel { Spacing = 8, Children = { endpoint, sandbox } };
            RuntimeEnvironmentKind ChosenKind() => EditableKinds[Math.Max(0, kind.SelectedIndex)];
            void ShowKind()
            {
                var selected = ChosenKind();
                sshFields.Visibility = localCage || selected == RuntimeEnvironmentKind.CloudflareSandbox ? Visibility.Collapsed : Visibility.Visible;
                cageFields.Visibility = selected == RuntimeEnvironmentKind.ClaudeCage ? Visibility.Visible : Visibility.Collapsed;
                sandboxFields.Visibility = selected == RuntimeEnvironmentKind.CloudflareSandbox ? Visibility.Visible : Visibility.Collapsed;
            }

            kind.SelectionChanged += (_, _) => ShowKind();
            ShowKind();
            var panel = new StackPanel { Spacing = 12, Children = { name, kind, sshFields, cageFields, sandboxFields, home, resources } };
            var error = Ui.Error();
            await ShowEditor(device, runtime == null ? L10n.Text("添加运行环境") : L10n.Text("编辑运行环境"), L10n.Text("保存"), panel, error, () =>
            {
                var selected = ChosenKind();
                var homePath = Optional(home);
                var resourcesPath = Optional(resources);
                RuntimeEnvironmentSpec spec = selected switch
                {
                    RuntimeEnvironmentKind.Ssh => new RuntimeEnvironmentSpec.Ssh(binary.Text.Trim(), destination.Text.Trim(),
                        ReadPort(port), homePath, resourcesPath),
                    RuntimeEnvironmentKind.ClaudeCage when localCage => new RuntimeEnvironmentSpec.ClaudeCageLocal(cageBinary.Text.Trim(), homePath, resourcesPath),
                    RuntimeEnvironmentKind.ClaudeCage => new RuntimeEnvironmentSpec.ClaudeCage(binary.Text.Trim(), destination.Text.Trim(),
                        ReadPort(port), homePath, resourcesPath, Optional(cageBinary), Optional(profile), loopback.IsChecked == true),
                    RuntimeEnvironmentKind.CloudflareSandbox => new RuntimeEnvironmentSpec.CloudflareSandbox(endpoint.Text.Trim(), sandbox.Text.Trim(), homePath, resourcesPath),
                    _ => throw new InvalidOperationException(L10n.Text("请选择运行环境类型。")),
                };
                var saved = new AgentRuntime(id, name.Text.Trim(), spec, runtime?.EnvironmentSettings ?? EmptySettings, false);
                return Apply(device, L10n.Text("保存运行环境"), app => app.UpsertAgentRuntime(saved), error, id);
            });
        }
        catch (Exception problem)
        {
            if (VisibleOn(device)) ShowFailure(L10n.Text("编辑运行环境"), problem);
        }
    }

    async void EditGovernance(AgentRuntimeSummary summary)
    {
        if (!Ready) return;
        var device = listedDevice;
        var view = await ReadForEdit(device, summary);
        if (view == null || !VisibleOn(device)) return;
        var runtime = view.Runtime;
        try
        {
            var current = runtime.EnvironmentSettings;
            var capabilities = summary.Capabilities;
            var panel = new StackPanel { Spacing = 12 };
            var reconciliation = view.ConfigurationReconciliation;
            if (reconciliation == RuntimeConfigurationReconciliation.Pending)
                panel.Children.Add(Ui.Text(L10n.Text("宿主有一份待生效的 Cloudflare 配置。")));
            else if (reconciliation == RuntimeConfigurationReconciliation.Superseded)
                panel.Children.Add(Ui.Text(L10n.Text("目标已重绑或配置已更新，旧的待生效配置已作废。")));
            TextBox Field(string title, string? value)
            {
                var field = Input(title, value, L10n.Text("环境默认值"));
                field.IsReadOnly = summary.BuiltIn;
                panel.Children.Add(field);
                return field;
            }
            var timezone = capabilities.SupportsTimezone ? Field(L10n.Text("时区"), current.Timezone) : null;
            var locale = capabilities.SupportsLocale ? Field(L10n.Text("区域设置"), current.Locale) : null;
            var http = capabilities.SupportsProxy ? Field("HTTP_PROXY", current.Proxy?.HttpProxy) : null;
            var https = capabilities.SupportsProxy ? Field("HTTPS_PROXY", current.Proxy?.HttpsProxy) : null;
            var all = capabilities.SupportsProxy ? Field("ALL_PROXY", current.Proxy?.AllProxy) : null;
            var no = capabilities.SupportsProxy ? Field("NO_PROXY", current.Proxy?.NoProxy) : null;
            var instance = capabilities.ResizeCompute ? Field(L10n.Text("实例类型"), current.ComputeProfile?.InstanceType) : null;
            var cpu = capabilities.ResizeCompute ? Field(L10n.Text("CPU 核数"), current.ComputeProfile?.CpuCores?.ToString(CultureInfo.InvariantCulture)) : null;
            var memory = capabilities.ResizeCompute ? Field(L10n.Text("内存（MiB）"), current.ComputeProfile?.MemoryMib?.ToString(CultureInfo.InvariantCulture)) : null;
            var disk = capabilities.ResizeCompute ? Field(L10n.Text("磁盘（GiB）"), current.ComputeProfile?.DiskGib?.ToString(CultureInfo.InvariantCulture)) : null;
            if (summary.BuiltIn)
            {
                await window.ShowDialog(new ContentDialog
                {
                    Title = L10n.Text("查看环境配置"),
                    Content = EditorScroll(panel),
                    CloseButtonText = L10n.Text("关闭"),
                    DefaultButton = ContentDialogButton.Close,
                });
                return;
            }
            var error = Ui.Error();
            await ShowEditor(device, L10n.Text("治理配置"), L10n.Text("应用环境配置"), panel, error, () =>
            {
                var proxy = new RuntimeProxySettings(Optional(http), Optional(https), Optional(all), Optional(no));
                var compute = new RuntimeComputeProfile(Optional(instance), ReadPositive(cpu), ReadPositive(memory), ReadPositive(disk));
                var settings = current with
                {
                    Timezone = capabilities.SupportsTimezone ? Optional(timezone) : current.Timezone,
                    Locale = capabilities.SupportsLocale ? Optional(locale) : current.Locale,
                    Proxy = !capabilities.SupportsProxy ? current.Proxy
                        : proxy == new RuntimeProxySettings(null, null, null, null) ? null : proxy,
                    ComputeProfile = !capabilities.ResizeCompute ? current.ComputeProfile
                        : compute == new RuntimeComputeProfile(null, null, null, null) ? null : compute,
                };
                return Apply(device, L10n.Text("应用环境配置"), app => app.ConfigureAgentRuntime(runtime.Id, settings), error, runtime.Id);
            }, reconcile: reconciliation == RuntimeConfigurationReconciliation.Pending
                ? () => Apply(device, L10n.Text("重新应用待生效配置"),
                    app => app.ReconcileAgentRuntimeConfiguration(runtime.Id), error, runtime.Id)
                : null);
        }
        catch (Exception problem)
        {
            if (VisibleOn(device)) ShowFailure(L10n.Text("治理配置"), problem);
        }
    }

    async void EditCredential(AgentRuntimeSummary runtime)
    {
        if (!Ready) return;
        var device = listedDevice;
        var password = new PasswordBox { Header = L10n.Text("Bearer 凭据"), PasswordRevealMode = PasswordRevealMode.Hidden };
        var panel = Ui.Field(password, L10n.Text("凭据由执行设备私有保存，并绑定当前 Worker 端点和 Sandbox ID。"));
        var error = Ui.Error();
        try
        {
            await ShowEditor(device, runtime.Auth is EnvironmentAuth.Missing ? L10n.Text("添加凭据") : L10n.Text("更换凭据"), L10n.Text("保存"), panel, error, () =>
            {
                var token = password.Password;
                if (string.IsNullOrWhiteSpace(token))
                {
                    Ui.Show(error, L10n.Text("请输入 Bearer 凭据。"));
                    return Task.FromResult(false);
                }
                return Apply(device, L10n.Text("保存凭据"), app => app.SetAgentRuntimeCredential(runtime.Id, token), error, runtime.Id, privateRequest: true);
            }, privateForm: true);
        }
        catch (Exception)
        {
            if (VisibleOn(device)) Ui.Show(failure, L10n.Text("无法打开凭据编辑器。"));
        }
        finally
        {
            if (!window.IsClosed) password.Password = "";
        }
    }

    async void ClearCredential(AgentRuntimeSummary runtime)
    {
        if (!Ready) return;
        var device = listedDevice;
        try
        {
            if (await Ui.Confirm(window, L10n.Text("清除 Bearer 凭据？"), L10n.Text("将从执行设备清除“{value}”的凭据。", runtime.Name), L10n.Text("清除")))
                await Apply(device, L10n.Text("清除凭据"), app => app.ClearAgentRuntimeCredential(runtime.Id), selectId: runtime.Id, privateRequest: true);
        }
        catch (Exception)
        {
            if (VisibleOn(device)) Ui.Show(failure, L10n.Text("无法清除凭据。请重试。"));
        }
    }

    async Task ShowEditor(Device device, string title, string save, StackPanel panel, TextBlock error,
        Func<Task<bool>> persist, bool privateForm = false, Func<Task<bool>>? reconcile = null)
    {
        panel.Children.Add(error);
        var dialog = new ContentDialog
        {
            Title = title,
            Content = EditorScroll(panel),
            PrimaryButtonText = save,
            SecondaryButtonText = reconcile == null ? "" : L10n.Text("重新应用待生效配置"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Primary,
        };
        async Task Run(ContentDialogButtonClickEventArgs args, Func<Task<bool>> change)
        {
            var deferral = args.GetDeferral();
            args.Cancel = true;
            dialog.IsPrimaryButtonEnabled = false;
            dialog.IsSecondaryButtonEnabled = false;
            panel.IsHitTestVisible = false;
            Ui.Show(error, "");
            try
            {
                if (VisibleOn(device) && window.CanConfigure(device))
                    args.Cancel = !await change();
                else if (!window.IsClosed)
                    Ui.Show(error, L10n.Text("执行设备已变更或不可用，请关闭后重试。"));
            }
            catch (Exception problem)
            {
                if (!window.IsClosed)
                    Ui.Show(error, privateForm ? L10n.Text("无法保存凭据。") : Core.Describe(problem));
            }
            finally
            {
                if (!window.IsClosed)
                {
                    dialog.IsPrimaryButtonEnabled = true;
                    dialog.IsSecondaryButtonEnabled = reconcile != null;
                    panel.IsHitTestVisible = true;
                }
                deferral.Complete();
            }
        }
        dialog.PrimaryButtonClick += async (_, args) => await Run(args, persist);
        if (reconcile != null)
            dialog.SecondaryButtonClick += async (_, args) => await Run(args, reconcile);
        await window.ShowDialog(dialog);
    }

    static ScrollViewer EditorScroll(StackPanel panel) => new()
    {
        Content = panel,
        MaxHeight = 450,
        Padding = new Thickness(0, 0, 8, 0),
        HorizontalScrollMode = ScrollMode.Disabled,
    };

    static TextBox Input(string label, string? value = null, string? hint = null) => new()
    {
        Header = label,
        Text = value ?? "",
        PlaceholderText = hint ?? "",
    };

    static string? Optional(TextBox? field) => field?.Text.Trim() is { Length: > 0 } value ? value : null;

    static ushort? ReadPort(TextBox field)
    {
        if (Optional(field) is not { } value) return null;
        if (ushort.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var number) && number > 0)
            return number;
        throw new ArgumentException(L10n.Text("SSH 端口必须是 1 至 65535 的整数。"));
    }

    static uint? ReadPositive(TextBox? field)
    {
        if (Optional(field) is not { } value) return null;
        if (uint.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var number) && number > 0)
            return number;
        throw new ArgumentException(L10n.Text("{value}必须是 1 至 4294967295 的整数。", field!.Header));
    }
}
