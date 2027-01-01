using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class TelemetryPage : UserControl
{
    readonly Core core;
    readonly Hub hub;
    readonly SettingsWindow window;
    readonly Fields local = new();
    readonly Fields target = new();
    readonly TextBlock status = Ui.Muted("");
    readonly TextBlock feedback = Ui.Text("");
    readonly TextBlock stale = Ui.Muted("");
    ulong currentRevision;
    readonly InfoBar failure = Ui.FailureBar();
    readonly ComboBox devices = new() { PlaceholderText = L10n.Text("选择设备"), MinWidth = 180 };
    readonly StackPanel remote = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    readonly TextBlock remoteStatus = Ui.Muted("");
    readonly InfoBar remoteFailure = Ui.FailureBar();
    readonly Button saveTarget;
    readonly Button copy;
    (string Peer, string Name)[] members = [];
    VeluneTelemetryStatusObserver? observation;
    string? peer;
    bool updatingMembers;
    bool visible;
    bool busy;
    int display;

    internal TelemetryPage(Core core, Hub hub, SettingsWindow window)
    {
        this.core = core; this.hub = hub; this.window = window;
        var panel = new StackPanel { Spacing = 8, Padding = new Thickness(24), MaxWidth = 900 };
        panel.Children.Add(Ui.Text(L10n.Text("本机遥测"), "SubtitleTextBlockStyle"));
        panel.Children.Add(stale);
        panel.Children.Add(local.Panel);
        local.Panel.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children =
        {
            Button(L10n.Text("保存"), () => SaveLocal(null)),
            Button(L10n.Text("发送测试事件"), Test),
        }});
        panel.Children.Add(status);
        panel.Children.Add(feedback);
        panel.Children.Add(failure);
        panel.Children.Add(Button(L10n.Text("重新载入"), Load));
        panel.Children.Add(Ui.Heading(L10n.Text("其他设备")));
        panel.Children.Add(devices);
        devices.SelectionChanged += (_, _) =>
        {
            if (updatingMembers) return;
            Select(devices.SelectedIndex < 0 ? null : members[devices.SelectedIndex].Peer);
        };
        panel.Children.Add(remote);
        copy = Button(L10n.Text("复制到本机（含认证，保留本机开关）"), () => SaveLocal(peer));
        target.Panel.Children.Insert(0, copy);
        target.Panel.Children.Insert(1, Button(L10n.Text("推送本机已保存的设置…"), () => Write(true)));
        saveTarget = Button("", () => Write(false));
        target.Panel.Children.Add(saveTarget);
        remote.Children.Add(target.Panel);
        remote.Children.Add(remoteStatus);
        remote.Children.Add(remoteFailure);
        remote.Children.Add(Button(L10n.Text("重新载入"), ReadTarget));
        Content = new ScrollViewer { Content = panel };
        Loaded += (_, _) =>
        {
            visible = true;
            HubChanged();
            observation = core.Telemetry.Binding.ObserveStatus();
            _ = FollowStatus(observation);
            Load();
        };
        Unloaded += (_, _) => Stop();
    }

    internal void Stop()
    {
        visible = false;
        display++;
        busy = false;
        observation?.Cancel();
        observation = null;
        local.Fill(null);
        Select(null);
    }

    internal void HubChanged()
    {
        if (!visible) return;
        var paused = hub.State?.Contacts.Where(contact => contact.Paused).Select(contact => contact.PeerId).ToHashSet() ?? [];
        var next = hub.State?.Members.Where(member => !paused.Contains(member.PeerId))
            .Select(member => (Peer: member.PeerId, Name: hub.TrustedName(member))).ToArray() ?? [];
        updatingMembers = true;
        if (!members.SequenceEqual(next))
        {
            members = next;
            devices.ItemsSource = members.Select(member => member.Name).ToArray();
        }
        devices.PlaceholderText = members.Length == 0 ? L10n.Text("没有可用的信任组设备") : L10n.Text("选择设备");
        devices.IsEnabled = members.Length > 0;
        devices.SelectedIndex = Array.FindIndex(members, member => member.Peer == peer);
        updatingMembers = false;
        if (devices.SelectedIndex < 0) Select(null);
        else saveTarget.Content = L10n.Text("保存到「{value}」…", members[devices.SelectedIndex].Name);
    }

    void Select(string? id)
    {
        peer = id;
        target.Fill(null);
        remoteStatus.Text = "";
        Ui.Show(remoteFailure, "");
        remote.Visibility = id == null ? Visibility.Collapsed : Visibility.Visible;
        if (id != null)
        {
            saveTarget.Content = L10n.Text("保存到「{value}」…", members[devices.SelectedIndex].Name);
            ReadTarget();
        }
    }

    static Button Button(string name, Action action)
    {
        var button = new Button { Content = name };
        button.Click += (_, _) => action();
        return button;
    }

    void Load() => Run(null, () => Task.Run(core.Telemetry.Binding.SavedSettings), FillLocal);

    void FillLocal(TelemetrySettings state)
    {
        local.Fill(state);
        ShowStale();
        copy.IsEnabled = true;
        if (!state.Applied) feedback.Text = L10n.Text("已保存，尚未应用");
    }

    void SaveLocal(string? source)
    {
        if (local.Revision is not { } revision) return;
        Run(null, () =>
        {
            var profile = source == null ? local.Profile() : null;
            var preference = local.Preference;
            return Task.Run(() =>
            {
                if (source != null)
                {
                    profile = core.Remote().ReadTelemetrySettings(source).Profile
                        ?? throw new InvalidOperationException(L10n.Text("来源设备尚未保存遥测配置"));
                    preference = core.Telemetry.Binding.SavedSettings().Preference;
                }
                ulong committed;
                try
                {
                    core.Telemetry.Save(revision, preference, profile);
                    committed = revision + 1;
                }
                catch (ClientTelemetry.ActivationFailed error) { committed = error.Revision; }
                var current = core.Telemetry.Binding.SavedSettings();
                if (current.Revision != committed) throw new InvalidOperationException(L10n.Text("本机设置已更改，请重新载入后再编辑。"));
                return current;
            });
        }, state =>
        {
            FillLocal(state);
            if (source != null && state.Applied)
                feedback.Text = Uri.TryCreate(state.Profile?.Endpoint, UriKind.Absolute, out var uri) && uri.IsLoopback
                    ? L10n.Text("已复制；来源地址为回环地址，请调整并测试") : L10n.Text("已复制到本机");
        });
    }

    void Test() => Run(null, () =>
    {
        var profile = local.Profile() ?? throw new InvalidOperationException(L10n.Text("请填写遥测地址"));
        return Task.Run(() => core.Telemetry.Binding.SendTest(profile));
    }, result => feedback.Text = L10n.Text("追踪：{0}；日志：{1}；指标：{2}", TestText(result.Traces), TestText(result.Logs), TestText(result.Metrics)));

    void ReadTarget()
    {
        if (peer is not { } id) return;
        Run(id, () => Task.Run(() => core.Remote().ReadTelemetrySettings(id)), FillTarget);
    }

    void FillTarget(TelemetrySettings state)
    {
        target.Fill(state);
        copy.IsEnabled = local.Revision != null;
        remoteStatus.Text = state.Applied ? L10n.Text("已应用配置（修订号 {value}）", state.Revision.ToString()) : L10n.Text("已保存，尚未应用");
    }

    void Write(bool fromLocal)
    {
        if (peer is not { } id || target.Revision is not { } revision) return;
        var name = members[devices.SelectedIndex].Name;
        var ticket = display;
        Run<TelemetrySettings?>(id, async () =>
        {
            var saved = fromLocal ? await Task.Run(core.Telemetry.Binding.SavedSettings) : null;
            if (!Current(ticket, id)) return null;
            var choice = saved?.Preference ?? target.Preference;
            var profile = saved == null ? target.Profile()
                : saved.Profile ?? throw new InvalidOperationException(L10n.Text("本机尚未保存遥测配置"));
            var setting = choice switch
            {
                TelemetryPreference.On => L10n.Text("开"),
                TelemetryPreference.Off => L10n.Text("关"),
                _ => L10n.Text("未设置"),
            };
            var message = fromLocal
                ? L10n.Text("将用本机已保存的地址、采样率和认证覆盖目标配置，遥测开关将设为「{value}」。", setting)
                : profile == null
                    ? L10n.Text("将清除目标设备的地址和认证，遥测开关将设为「{value}」。", setting)
                    : L10n.Text("将保存目标设备的地址、采样率和认证，遥测开关将设为「{value}」。", setting);
            if (profile != null)
            {
                var auth = profile.Headers.Count == 0 ? L10n.Text("未配置认证") : L10n.Text("已配置认证");
                message += "\n" + profile.Endpoint + "\n" + L10n.Text("新链路采样率")
                    + $" {profile.SampleRatio * 100:0}%" + L10n.Text("，") + auth;
            }
            var dialog = new ContentDialog
            {
                Title = L10n.Text("更新「{value}」的遥测设置？", name),
                Content = Ui.Text(message),
                PrimaryButtonText = L10n.Text("确认更新"),
                CloseButtonText = L10n.Text("取消"),
                DefaultButton = ContentDialogButton.Close,
            };
            if (await window.ShowDialog(dialog) != ContentDialogResult.Primary || !Current(ticket, id)) return null;
            return await Task.Run(() => core.Remote().UpdateTelemetrySettings(id, revision, choice, profile));
        }, result => { if (result != null) FillTarget(result); });
    }

    bool Current(int ticket, string? id) => visible && ticket == display && (id == null || id == peer);

    async void Run<T>(string? id, Func<Task<T>> action, Action<T> apply)
    {
        if (busy || !visible) return;
        var ticket = display;
        busy = true;
        IsEnabled = false;
        var error = id == null ? failure : remoteFailure;
        Ui.Show(error, "");
        if (id == null) feedback.Text = "";
        try
        {
            var result = await action();
            if (Current(ticket, id)) apply(result);
        }
        catch (Exception problem) { if (Current(ticket, id)) Ui.Show(error, Core.Describe(problem)); }
        finally
        {
            if (display == ticket) { busy = false; IsEnabled = true; }
        }
    }

    async Task FollowStatus(VeluneTelemetryStatusObserver observer)
    {
        try
        {
            while (ReferenceEquals(observer, observation))
            {
                var state = await Task.Run(observer.NextChange);
                if (ReferenceEquals(observer, observation)) Show(state);
            }
        }
        catch (BindingException.Diagnostic closed) when (closed.failureClass == FailureClass.Closed) { }
        catch (Exception problem)
        {
            if (ReferenceEquals(observer, observation)) Ui.Show(failure, Core.Describe(problem));
        }
        finally { observer.Dispose(); }
    }
    void ShowStale()
    {
        stale.Visibility = local.Revision < currentRevision ? Visibility.Visible : Visibility.Collapsed;
        stale.Text = L10n.Text("本机设置已更改，请重新载入后再编辑。");
    }

    void Show(TelemetrySnapshot state)
    {
        currentRevision = state.Revision;
        ShowStale();
        status.Text = state.Status == "development_configuration_unavailable" ? L10n.Text("开发启动配置不可用，遥测未接入")
            : !state.ConfigurationAvailable ? L10n.Text("配置无法读取，遥测未启用；原文件已保留")
            : !state.Applied ? L10n.Text("已保存，尚未应用")
            : state.RustActiveRevision == null ? L10n.Text("已关闭")
            : (state.DevelopmentOverride ? L10n.Text("开发启动配置：") : "")
                + L10n.Text("已应用配置（修订号 {value}）", state.Revision.ToString())
                + $"\nRust: {Health(state.RustExport)}\nWindows: {Health(state.NativeExport)}";
    }
    static string Health(TelemetryExportHealth health) => health.LastTransportResult switch { "rpc_completed" => L10n.Text("最近 RPC 完成"), null => L10n.Text("尚无回执"), _ => L10n.Text("最近导出失败") };
    static string TestText(string result) => result switch { "accepted" => L10n.Text("接收端已接受"), "partially_rejected" => L10n.Text("部分拒绝"), "unauthenticated" or "permission_denied" => L10n.Text("认证被拒绝"), "timeout" => L10n.Text("超时"), "unavailable" => L10n.Text("无法连接"), _ => L10n.Text("被拒绝") };

    sealed class Fields
    {
        internal StackPanel Panel { get; } = new() { Spacing = 8, Visibility = Visibility.Collapsed };
        readonly ComboBox preference = new() { Items = { L10n.Text("未设置"), L10n.Text("关"), L10n.Text("开") } };
        readonly TextBox endpoint = new() { PlaceholderText = "http://localhost:4317" };
        readonly Slider ratio = new() { Minimum = 0, Maximum = 100, StepFrequency = 1, Value = 100, MinWidth = 160 };
        readonly StackPanel headers = new() { Spacing = 8 };
        readonly List<(TextBox Name, PasswordBox Value)> metadata = [];
        internal ulong? Revision { get; private set; }
        static readonly TelemetryPreference[] choices = [TelemetryPreference.Unset, TelemetryPreference.Off, TelemetryPreference.On];
        internal TelemetryPreference Preference => choices[preference.SelectedIndex];

        internal Fields()
        {
            Panel.Children.Add(Ui.Card(Ui.Text(L10n.Text("启用")), preference));
            Panel.Children.Add(Ui.Card(Ui.Text(L10n.Text("OTLP/gRPC 地址")), endpoint));
            Panel.Children.Add(Ui.Card(Ui.Text(L10n.Text("新链路采样率（%）")), ratio));
            Panel.Children.Add(headers);
            Panel.Children.Add(Button(L10n.Text("添加认证字段"), () => { if (metadata.Count < 16) AddHeader("authorization", ""); }));
        }

        internal void Fill(TelemetrySettings? state)
        {
            Revision = state?.Revision;
            preference.SelectedIndex = Array.IndexOf(choices, state?.Preference ?? TelemetryPreference.Unset);
            endpoint.Text = state?.Profile?.Endpoint ?? "";
            ratio.Value = (state?.Profile?.SampleRatio ?? 1) * 100;
            metadata.Clear();
            headers.Children.Clear();
            foreach (var (key, value) in state?.Profile?.Headers ?? []) AddHeader(key, value);
            Panel.Visibility = state == null ? Visibility.Collapsed : Visibility.Visible;
        }

        void AddHeader(string name, string value)
        {
            var key = new TextBox { Text = name, PlaceholderText = L10n.Text("Metadata 名称"), MinWidth = 140 };
            var secret = new PasswordBox { Password = value, PlaceholderText = L10n.Text("值"), MinWidth = 180 };
            var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            row.Children.Add(key);
            row.Children.Add(secret);
            row.Children.Add(Button(L10n.Text("移除"), () => { metadata.Remove((key, secret)); headers.Children.Remove(row); }));
            metadata.Add((key, secret));
            headers.Children.Add(row);
        }

        internal TelemetryProfile? Profile()
        {
            if (endpoint.Text.Trim().Length == 0)
            {
                if (Preference == TelemetryPreference.On || metadata.Count > 0) throw new InvalidOperationException(L10n.Text("请填写遥测地址"));
                return null;
            }
            var values = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var (key, secret) in metadata)
                if (!values.TryAdd(key.Text, secret.Password)) throw new InvalidOperationException(L10n.Text("认证字段名称不能重复"));
            return new TelemetryProfile(endpoint.Text.Trim(), values, ratio.Value / 100);
        }
    }
}
