using System.Threading;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Velune;

sealed class HarnessImportAccount
{
    readonly Core core;
    readonly Device device;
    readonly string id;
    readonly CancellationToken lifetime;
    readonly bool existing;
    readonly TextBlock status = Ui.Text("");
    readonly TextBlock error = Ui.Error();
    readonly StackPanel verification = new() { Spacing = 6 };
    readonly Button start = new() { Content = L10n.Text("登录 Cohub"), Style = Ui.Style("AccentButtonStyle") };
    readonly Button check = new() { Content = L10n.Text("重新检查") };
    readonly Button cancel = new() { Content = L10n.Text("取消授权"), Visibility = Visibility.Collapsed };
    CancellationTokenSource? login;

    internal FrameworkElement Element { get; }
    internal bool Authenticated { get; private set; }
    internal event Action? Changed;

    internal HarnessImportAccount(Core core, Device device, string id, string name, CancellationToken lifetime, bool existing)
    {
        this.core = core;
        this.device = device;
        this.id = id;
        this.lifetime = lifetime;
        this.existing = existing;
        status.Text = L10n.Text("正在检查登录状态…");
        start.Visibility = check.Visibility = Visibility.Collapsed;
        Element = Ui.Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Ui.Text(name),
                new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { status, cancel } },
                verification, error,
                new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { start, check } },
            },
        });
        start.Click += async (_, _) => await Login();
        check.Click += async (_, _) => await Inspect();
        cancel.Click += (_, _) => login?.Cancel();
    }

    internal async void Load() => await Inspect();

    async Task Inspect()
    {
        start.Visibility = check.Visibility = Visibility.Collapsed;
        status.Text = L10n.Text("正在检查登录状态…");
        status.Visibility = Visibility.Visible;
        Ui.Show(error, "");
        try
        {
            var account = await core.Call(device, NativeOperation.Read, app => app.InspectRuntimeAuthentication(id));
            if (lifetime.IsCancellationRequested) return;
            Authenticated = account.Authenticated;
            status.Text = account.Authenticated ? account.AccountLabel ?? account.UserId ?? L10n.Text("已登录") : "";
            status.Visibility = account.Authenticated ? Visibility.Visible : Visibility.Collapsed;
            start.Content = account.Authenticated ? L10n.Text("重新登录") : L10n.Text("登录 Cohub");
            start.Visibility = !account.Authenticated || existing ? Visibility.Visible : Visibility.Collapsed;
            check.Visibility = existing ? Visibility.Visible : Visibility.Collapsed;
            Changed?.Invoke();
        }
        catch (Exception problem)
        {
            if (!lifetime.IsCancellationRequested)
            {
                status.Text = L10n.Text("无法检查登录状态");
                start.Visibility = check.Visibility = Visibility.Visible;
                Ui.Show(error, Core.Describe(problem));
                Problems.Report(L10n.Text("检查 Cohub 登录状态"), problem, device);
            }
        }
    }

    async Task Login()
    {
        using var attempt = CancellationTokenSource.CreateLinkedTokenSource(lifetime);
        login = attempt;
        var token = attempt.Token;
        status.Text = L10n.Text("正在发起授权…");
        status.Visibility = Visibility.Visible;
        start.Visibility = check.Visibility = Visibility.Collapsed;
        cancel.Visibility = Visibility.Visible;
        Ui.Show(error, "");
        bool completed = false, opened = false;
        try
        {
            var progress = await core.Call(device, NativeOperation.Write, app => app.StartRuntimeAuthentication(id));
            while (true)
            {
                token.ThrowIfCancellationRequested();
                if (progress.Completed) break;
                var url = ShowProgress(progress);
                if (!opened && url != null)
                {
                    opened = true;
                    try { await Windows.System.Launcher.LaunchUriAsync(url); }
                    catch (Exception problem) { Problems.Report(L10n.Text("打开 Cohub 验证页面"), problem, device); }
                }
                await Task.Delay(TimeSpan.FromSeconds(Math.Max(1, (double)(progress.PollIntervalSeconds ?? 1))), token);
                progress = await core.Call(device, NativeOperation.Read, app => app.PollRuntimeAuthentication(id));
            }
            completed = true;
            if (progress.Authenticated)
            {
                verification.Children.Clear();
                cancel.Visibility = Visibility.Collapsed;
                await Inspect();
            }
            else
            {
                status.Text = L10n.Text("未登录");
                Ui.Show(error, L10n.Diagnostic(progress.Message ?? L10n.Text("登录未完成。")));
            }
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested)
        {
            if (!lifetime.IsCancellationRequested) status.Text = L10n.Text("登录已取消");
        }
        catch (Exception problem)
        {
            if (!lifetime.IsCancellationRequested)
            {
                status.Text = "";
                Ui.Show(error, Core.Describe(problem));
                Problems.Report(L10n.Text("登录 Cohub"), problem, device);
            }
        }
        finally
        {
            if (!completed)
            {
                try { await core.Call(device, NativeOperation.Write, app => app.CancelRuntimeAuthentication(id)); }
                catch (Exception problem) { Problems.Report(L10n.Text("取消 Cohub 登录"), problem, device); }
            }
            login = null;
            if (!lifetime.IsCancellationRequested)
            {
                verification.Children.Clear();
                cancel.Visibility = Visibility.Collapsed;
                if (!Authenticated)
                {
                    start.Visibility = Visibility.Visible;
                    check.Visibility = error.Visibility;
                }
            }
        }
    }

    Uri? ShowProgress(RuntimeAuthenticationProgress progress)
    {
        verification.Children.Clear();
        if (progress.UserCode is { Length: > 0 } code)
        {
            var value = Ui.Text(code);
            value.IsTextSelectionEnabled = true;
            var copy = new Button { Content = L10n.Text("复制验证码") };
            copy.Click += (_, _) =>
            {
                try
                {
                    var data = new DataPackage();
                    data.SetText(code);
                    Clipboard.SetContent(data);
                }
                catch (Exception problem) { Ui.Show(error, Core.Describe(problem)); }
            };
            verification.Children.Add(Ui.Labeled(L10n.Text("设备验证码"), new StackPanel
            {
                Orientation = Orientation.Horizontal, Spacing = 8, Children = { value, copy },
            }));
        }
        var url = new[] { progress.VerificationUriComplete, progress.VerificationUri }
            .Select(text => Uri.TryCreate(text, UriKind.Absolute, out var uri) && uri.Scheme is ("http" or "https") ? uri : null)
            .FirstOrDefault(uri => uri != null);
        if (url != null) verification.Children.Add(new HyperlinkButton { Content = L10n.Text("打开验证页面"), NavigateUri = url });
        status.Text = url == null ? L10n.Text("正在获取授权信息…") : L10n.Text("请在浏览器中完成授权");
        return url;
    }
}
