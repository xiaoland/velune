using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using System.Security.Cryptography;
using System.Text;

namespace Velune;

public partial class App : Application
{
    Shell? shell;

    public App()
    {
        AppDomain.CurrentDomain.UnhandledException += (_, e) => Record(e.ExceptionObject);
        UnhandledException += (_, e) => Record(e.Exception);
        InitializeComponent();
    }

    static void Record(object failure)
    {
        try
        {
            var folder = Path.Combine(Path.GetTempPath(), "Velune");
            Directory.CreateDirectory(folder);
            File.AppendAllText(Path.Combine(folder, "crash.log"), $"{DateTimeOffset.Now:O}\n{failure}\n\n");
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    protected override async void OnLaunched(LaunchActivatedEventArgs args)
    {
        try
        {
            var dispatcher = Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread();
            var activation = AppInstance.GetCurrent().GetActivatedEventArgs();
            var home = Core.ApplicationHome();
            var normalized = Path.GetFullPath(home).TrimEnd(Path.DirectorySeparatorChar).ToUpperInvariant();
            var key = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(normalized)));
            var instance = AppInstance.FindOrRegisterForKey("velune-" + key);
            if (!instance.IsCurrent)
            {
                await instance.RedirectActivationToAsync(activation);
                Exit();
                return;
            }
            var pending = new Queue<AppActivationArguments>();
            instance.Activated += (_, incoming) => dispatcher.TryEnqueue(() =>
            {
                if (shell == null) pending.Enqueue(incoming); else Activate(incoming);
            });
            LanguagePreference.Load(home);
            var core = await Task.Run(Core.Open);
            shell = new Shell(core, dispatcher);
            shell.Start();
            if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("VELUNE_HOME")))
            {
                try { ActivationRegistrationManager.RegisterForProtocolActivation("agents", "", "Velune", Updates.LaunchPath()); }
                catch (Exception failure) { Problems.Report(L10n.Text("注册 xURL 地址"), failure); }
            }
            Activate(activation);
            while (pending.TryDequeue(out var incoming)) Activate(incoming);
        }
        catch (Exception failure)
        {
            var message = failure is BindingException binding ? Core.Describe(binding) : failure.Message;
            new FailureWindow(L10n.Text("Velune 无法启动：{value}", message)).Activate();
            return;
        }
    }

    void Activate(AppActivationArguments activation)
    {
        try { shell?.Activate(activation); }
        catch (Exception failure) { Problems.Report(L10n.Text("打开外部请求"), failure); }
    }
}
