using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class RemoteNetworkSettings : UserControl
{
    readonly Core core;
    readonly Hub hub;
    readonly StackPanel panel = new() { Spacing = 10, MinWidth = 360, MaxWidth = 640 };
    readonly StackPanel relays = new() { Spacing = 8 };
    readonly TextBox relay = new() { Header = L10n.Text("添加中继"), PlaceholderText = "https://relay.example.com/" };
    readonly StackPanel credentials = new() { Spacing = 8 };
    readonly List<CredentialRow> entries = [];
    readonly TextBlock status = new() { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    readonly InfoBar failure = Ui.FailureBar();
    readonly Button addRelay;
    readonly Button toggleBuiltIn;
    readonly Button saveCredentials;
    readonly Button retry;
    readonly Button addCredential;
    NetworkState? loaded;
    internal bool Busy { get; private set; }

    internal RemoteNetworkSettings(Core core, Hub hub)
    {
        this.core = core;
        this.hub = hub;
        panel.Children.Add(Ui.Heading(L10n.Text("自动连接")));
        panel.Children.Add(Ui.Muted(L10n.Text("优先直连，需要时从已启用的中继中自动选择。设备身份和配对不受连接设置影响。")));
        panel.Children.Add(relays);
        addRelay = Button(L10n.Text("添加"), AddRelay);
        relay.TextChanged += (_, _) => UpdateButtons();
        panel.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { relay, addRelay } });
        toggleBuiltIn = Button(L10n.Text("停用 Velune 内置中继"), ToggleBuiltIn);
        panel.Children.Add(toggleBuiltIn);

        addCredential = Button(L10n.Text("添加访问资格"), () => { AddCredential("", false); UpdateButtons(); });
        saveCredentials = Button(L10n.Text("保存访问资格"), SaveCredentials);
        var advanced = new StackPanel { Spacing = 8 };
        advanced.Children.Add(Ui.Muted(L10n.Text("访问其它设备公布的受限中继时可能需要。令牌只发往指定地址，不随邀请发送。")));
        advanced.Children.Add(credentials);
        advanced.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { addCredential, saveCredentials } });
        panel.Children.Add(new Expander { Header = L10n.Text("诊断与高级设置"), Content = advanced });

        retry = Button(L10n.Text("重试已保存设置"), () => Run(async () =>
        {
            var state = await Task.Run(() => core.Remote().RetryNetwork());
            if (IsLoaded) Fill(state);
        }));
        panel.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { retry, Button(L10n.Text("重新读取"), Reload) } });
        panel.Children.Add(status);
        Content = new StackPanel { Spacing = 8, Children = { failure, new ScrollViewer { Content = panel, MaxHeight = 560 } } };
        Loaded += (_, _) =>
        {
            hub.Changed += Receive;
            if (loaded == null)
            {
                if (hub.State?.Network is { } network) Fill(network);
                else Reload();
            }
        };
        Unloaded += (_, args) =>
        {
            if (IsLoaded && !ReferenceEquals(args.OriginalSource, this)) return;
            hub.Changed -= Receive;
            foreach (var entry in entries) entry.Token.Password = "";
        };
        UpdateButtons();
    }

    static Button Button(string title, Action action)
    {
        var button = new Button { Content = title };
        button.Click += (_, _) => action();
        return button;
    }

    void Reload() => Run(async () =>
    {
        var state = await Task.Run(() => core.Remote().ReadNetworkState());
        if (IsLoaded) Fill(state);
    });

    void Fill(NetworkState state)
    {
        loaded = state;
        RenderRelays(state);
        foreach (var entry in entries) entry.Token.Password = "";
        entries.Clear(); credentials.Children.Clear();
        foreach (var entry in state.Saved?.Credentials ?? []) AddCredential(entry.Url, entry.Configured);
        Show(state); UpdateButtons();
    }

    void RenderRelays(NetworkState state)
    {
        relays.Children.Clear();
        foreach (var candidate in state.RelayCandidates)
        {
            var source = candidate.Source == RelayCandidateSource.BuiltIn ? L10n.Text("Velune 内置") : L10n.Text("用户添加");
            var detail = candidate.CredentialConfigured ? L10n.Text("{value}，令牌已保存", source) : source;
            var health = !candidate.Enabled ? L10n.Text("未启用") : candidate.Reachability switch
            {
                FacilityReachability.Connecting => L10n.Text("正在连接"),
                FacilityReachability.Reachable => L10n.Text("可达"),
                FacilityReachability.Unavailable => L10n.Text("无法连接"),
                FacilityReachability.AuthenticationDenied => L10n.Text("认证被拒绝"),
                _ => L10n.Text("已启用"),
            };
            var row = new StackPanel { Spacing = 2 };
            row.Children.Add(new TextBlock { Text = candidate.Url, TextTrimming = TextTrimming.CharacterEllipsis, IsTextSelectionEnabled = true });
            row.Children.Add(Ui.Muted(L10n.Text("{0}，{1}", detail, health)));
            if (candidate.Source == RelayCandidateSource.Added)
                row.Children.Add(Button(L10n.Text("移除中继"), () => RemoveRelay(candidate.Url)));
            relays.Children.Add(row);
        }
        toggleBuiltIn.Content = state.Saved?.Relay.BuiltIn == true ? L10n.Text("停用 Velune 内置中继") : L10n.Text("启用 Velune 内置中继");
    }

    RelayCredentialEdit[] KeepCredentials() => [.. (loaded?.Saved?.Credentials ?? [])
        .Where(entry => entry.Configured)
        .Select(entry => new RelayCredentialEdit(entry.Url, new CredentialEdit.Keep()))];

    void AddRelay() => Run(async () =>
    {
        var saved = loaded?.Saved ?? throw new InvalidOperationException(L10n.Text("连接设置尚未就绪"));
        var value = relay.Text.Trim();
        if (value.Length == 0) throw new InvalidOperationException(L10n.Text("请填写中继地址"));
        if (loaded!.RelayCandidates.Any(candidate => candidate.Url.TrimEnd('/') == value.TrimEnd('/')))
            throw new InvalidOperationException(L10n.Text("这台中继已经在列表中"));
        var next = new RelayConfig(BuiltIn: saved.Relay.BuiltIn, Urls: [.. saved.Relay.Urls, value]);
        var state = await Task.Run(() => core.Remote().ApplyRelaySettings(saved.Revision, next, KeepCredentials()));
        if (IsLoaded) { relay.Text = ""; Fill(state); }
    });

    void RemoveRelay(string url) => Run(async () =>
    {
        var saved = loaded?.Saved ?? throw new InvalidOperationException(L10n.Text("连接设置尚未就绪"));
        var next = new RelayConfig(BuiltIn: saved.Relay.BuiltIn, Urls: [.. saved.Relay.Urls.Where(value => value != url)]);
        var state = await Task.Run(() => core.Remote().ApplyRelaySettings(saved.Revision, next, KeepCredentials()));
        if (IsLoaded) Fill(state);
    });

    void ToggleBuiltIn() => Run(async () =>
    {
        var saved = loaded?.Saved ?? throw new InvalidOperationException(L10n.Text("连接设置尚未就绪"));
        var next = new RelayConfig(BuiltIn: !saved.Relay.BuiltIn, Urls: saved.Relay.Urls);
        var state = await Task.Run(() => core.Remote().ApplyRelaySettings(saved.Revision, next, KeepCredentials()));
        if (IsLoaded) Fill(state);
    });

    void AddCredential(string url, bool configured)
    {
        var entry = new CredentialRow(url, configured);
        entries.Add(entry); credentials.Children.Add(entry.Panel);
    }

    void SaveCredentials() => Run(async () =>
    {
        var saved = loaded?.Saved ?? throw new InvalidOperationException(L10n.Text("连接设置尚未就绪"));
        var edits = new List<RelayCredentialEdit>();
        foreach (var entry in entries)
        {
            var remove = entry.Remove.IsChecked == true;
            if (remove && !entry.Configured) continue;
            CredentialEdit edit = remove ? new CredentialEdit.Remove()
                : entry.Token.Password.Length > 0 ? new CredentialEdit.Set(entry.Token.Password)
                : entry.Configured ? new CredentialEdit.Keep()
                : throw new InvalidOperationException(L10n.Text("请填写新凭据的 Bearer 令牌，或移除该条目"));
            edits.Add(new RelayCredentialEdit(entry.Url.Text.Trim(), edit));
        }
        var state = await Task.Run(() => core.Remote().ApplyRelaySettings(saved.Revision, saved.Relay, [.. edits]));
        if (IsLoaded) Fill(state);
    });

    void Receive()
    {
        if (!IsLoaded || Busy || hub.State?.Network is not { } state) return;
        if (loaded == null) { Fill(state); return; }
        loaded = state;
        RenderRelays(state);
        Show(state);
        UpdateButtons();
    }

    async void Run(Func<Task> body)
    {
        if (!IsLoaded || Busy) return;
        Busy = true; IsEnabled = false; Ui.Show(failure, "");
        try { await body(); }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("本机连接设置"), problem);
            if (IsLoaded) Ui.Show(failure, Core.Describe(problem));
        }
        finally
        {
            Busy = false;
            if (IsLoaded) { IsEnabled = true; UpdateButtons(); }
        }
    }

    void UpdateButtons()
    {
        addRelay.IsEnabled = loaded != null && relay.Text.Trim().Length > 0;
        toggleBuiltIn.IsEnabled = loaded != null;
        saveCredentials.IsEnabled = loaded != null;
        retry.IsEnabled = loaded != null;
        addCredential.IsEnabled = entries.Count < 64;
    }

    void Show(NetworkState state)
    {
        status.Text = state.Phase switch
        {
            NetworkApplicationPhase.Unapplied => L10n.Text("自动连接，设置尚未应用"),
            NetworkApplicationPhase.Applying => L10n.Text("自动连接，正在应用设置"),
            NetworkApplicationPhase.Applied => L10n.Text("自动连接，设置已生效"),
            _ => L10n.Text("自动连接，设置已保存但应用失败") + (state.ErrorCode is { } code ? L10n.Text("（{value}）", code) : ""),
        };
    }

    sealed class CredentialRow
    {
        internal readonly StackPanel Panel = new() { Spacing = 6 };
        internal readonly TextBox Url;
        internal readonly PasswordBox Token;
        internal readonly CheckBox Remove = new() { Content = L10n.Text("移除此凭据") };
        internal readonly bool Configured;
        internal CredentialRow(string url, bool configured)
        {
            Configured = configured;
            Url = new TextBox { Header = L10n.Text("认证服务地址"), Text = url, IsReadOnly = configured, PlaceholderText = "https://relay.example.com/" };
            Token = new PasswordBox { Header = configured ? L10n.Text("新 Bearer 令牌（留空保持）") : L10n.Text("Bearer 令牌") };
            Remove.Checked += (_, _) => { Token.IsEnabled = false; Url.IsEnabled = false; };
            Remove.Unchecked += (_, _) => { Token.IsEnabled = true; Url.IsEnabled = true; };
            Panel.Children.Add(Url); Panel.Children.Add(Token); Panel.Children.Add(Remove);
        }
    }
}
