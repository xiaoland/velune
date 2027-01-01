using System.Security.Cryptography;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Velune;

public readonly record struct Device(string PeerId)
{
    public static readonly Device Local = new("");
    public bool IsLocal => PeerId.Length == 0;
}

sealed class Core
{
    public string Home { get; }
    public string Resources { get; }
    public VeluneApplication Local { get; }
    public ClientTelemetry Telemetry { get; }
    public DeviceChangeFeeds Changes { get; }
    readonly string view;
    readonly object gate = new();
    VeluneRemoteEndpoint? endpoint;
    readonly Dictionary<string, VeluneApplication> connections = [];

    Core(string home, string resources, VeluneApplication local, ClientTelemetry telemetry)
    {
        Home = home;
        Resources = resources;
        Local = local;
        Telemetry = telemetry;
        Changes = new DeviceChangeFeeds(this);
        view = "windows-" + Convert.ToHexStringLower(RandomNumberGenerator.GetBytes(16));
    }

    public static Core Open()
    {
        var home = ApplicationHome();
        var resources = Path.Combine(AppContext.BaseDirectory, "resources");
        if (!Directory.Exists(resources))
        {
            throw new InvalidOperationException(L10n.Text("缺少运行时资源目录：{value}", resources));
        }
        var telemetry = new ClientTelemetry(home);
        telemetry.Start();
        try
        {
            var local = VeluneApplication.OpenWithTelemetry(new BindingOptions(home, resources), telemetry.Binding);
            return new Core(home, resources, local, telemetry);
        }
        catch { telemetry.Shutdown(); throw; }
    }

    internal static string ApplicationHome()
    {
        var configured = Environment.GetEnvironmentVariable("VELUNE_HOME");
        if (!string.IsNullOrEmpty(configured))
        {
            if (!Path.IsPathFullyQualified(configured))
            {
                throw new InvalidOperationException(L10n.Text("VELUNE_HOME 必须使用绝对目录路径；留空可使用默认目录。"));
            }
            return configured;
        }
        var profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        if (string.IsNullOrEmpty(profile))
        {
            throw new InvalidOperationException(L10n.Text("找不到用户目录"));
        }
        return Path.Combine(profile, ".velune");
    }

    public static string DeviceName()
    {
        var name = Environment.GetEnvironmentVariable("COMPUTERNAME")?.Trim();
        return string.IsNullOrEmpty(name) ? Environment.MachineName : name;
    }

    public VeluneRemoteEndpoint OpenEndpoint()
    {
        lock (gate)
        {
            if (endpoint != null)
            {
                return endpoint;
            }
            var directory = Path.Combine(Home, "remote");
            Directory.CreateDirectory(directory);
            endpoint = VeluneRemoteEndpoint.OpenWithTelemetry(new BindingRemoteOptions(
                IdentityFile: Path.Combine(directory, "device-identity"),
                StateFile: Path.Combine(directory, "remote-state.json"),
                DeviceName: DeviceName(),
                Relay: new RelayConfig(BuiltIn: true, Urls: []),
                Discovery: new DiscoveryConfig.DevelopmentPublic(),
                PathPolicy: PathPolicy.Automatic,
                BindAddresses: [],
                RequestTimeoutMs: 30_000), Local, Telemetry.Binding);
            return endpoint;
        }
    }

    public VeluneRemoteEndpoint Remote()
    {
        lock (gate)
        {
            return endpoint ?? throw new InvalidOperationException(L10n.Text("远程控制服务不可用"));
        }
    }

    public VeluneApplication Application(Device device)
    {
        if (device.IsLocal)
        {
            return Local;
        }
        lock (gate)
        {
            if (connections.TryGetValue(device.PeerId, out var known))
            {
                return known;
            }
        }
        var connection = Remote().Connect(device.PeerId, view);
        lock (gate)
        {
            if (connections.TryGetValue(device.PeerId, out var existing))
            {
                connection.Dispose();
                return existing;
            }
            connections[device.PeerId] = connection;
            return connection;
        }
    }
    public Task<T> Call<T>(Device device, NativeOperation operation, Func<VeluneApplication, T> body) => Telemetry.Operation(operation, carrier => Task.Run(() =>
    {
        using var view = Application(device).WithTraceContext(carrier);
        return body(view);
    }));

    public Task Call(Device device, NativeOperation operation, Action<VeluneApplication> body) => Call(device, operation, application => { body(application); return true; });

    public void ForgetConnection(string peer)
    {
        lock (gate)
        {
            connections.Remove(peer);
        }
    }

    public void Shutdown()
    {
        VeluneApplication[] open;
        VeluneRemoteEndpoint? remote;
        lock (gate)
        {
            open = [.. connections.Values];
            connections.Clear();
            remote = endpoint;
        }
        foreach (var connection in open)
        {
            Try(connection.Shutdown);
        }
        if (remote != null)
        {
            Try(remote.Shutdown);
        }
        Try(Local.Shutdown);
        Try(Telemetry.Shutdown);

        static void Try(Action shutdown)
        {
            try { shutdown(); } catch (BindingException) { }
        }
    }

    public static string Describe(Exception failure) => failure switch
    {
        BindingException.Diagnostic { failureClass: FailureClass.Closed } => L10n.Text("连接已关闭"),
        BindingException.Diagnostic diagnostic when diagnostic.operationId.Length > 0 =>
            L10n.Text("{0}（诊断编号：{1}）", L10n.Diagnostic(diagnostic.detail), diagnostic.operationId),
        BindingException.Diagnostic diagnostic => L10n.Diagnostic(diagnostic.detail),
        _ => failure.Message,
    };

    public static SvgImageSource Brand(string master, bool dark)
    {
        var source = new SvgImageSource();
        var path = Path.Combine(AppContext.BaseDirectory, "Assets", "Brand", $"velune-{master}-{(dark ? "dark" : "graphite")}.svg");
        if (File.Exists(path))
        {
            _ = source.SetSourceAsync(new MemoryStream(File.ReadAllBytes(path)).AsRandomAccessStream());
        }
        return source;
    }
}
