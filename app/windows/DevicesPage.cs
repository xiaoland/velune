using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using QRCoder;
using Windows.ApplicationModel.DataTransfer;

namespace Velune;

sealed class DevicesPage : UserControl
{
    readonly Core core;
    readonly Hub hub;
    readonly SettingsWindow window;
    readonly Action<Device> open;
    readonly StackPanel panel = new() { Spacing = 8, Padding = new Thickness(24, 12, 24, 24), MaxWidth = 1000 };
    readonly InfoBar failure = Ui.FailureBar();
    readonly TextBox invite = new() { PlaceholderText = L10n.Text("粘贴另一台设备的邀请") };
    readonly Button connect = new() { Content = L10n.Text("连接") };
    readonly Border inviteCard;
    BindingRemoteInvitation? invitation;
    BitmapImage? code;
    bool copied;
    bool busy;
    readonly DispatcherTimer expiry = new();

    internal DevicesPage(Core core, Hub hub, SettingsWindow window, Action<Device> open)
    {
        this.core = core;
        this.hub = hub;
        this.window = window;
        this.open = open;
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(invite, L10n.Text("邀请"));
        invite.TextChanged += (_, _) => connect.IsEnabled = Ready;
        connect.Click += (_, _) => Connect();
        invite.KeyDown += (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter && Ready)
            {
                e.Handled = true;
                Connect();
            }
        };
        inviteCard = InviteCard();
        expiry.Tick += (_, _) => { expiry.Stop(); Render(); };
        Content = new ScrollViewer { Content = panel };
        Unloaded += (_, _) => expiry.Stop();
        Loaded += (_, _) => Render();
        Render();
    }

    internal void HubChanged()
    {
        if (invitation != null && (hub.State?.ControlIngress != true ||
            hub.State.IncomingPairings.Any(pairing => pairing.Phase == PairingPhase.AwaitingApproval)))
        {
            invitation = null;
        }
        Render();
    }

    bool Ready => !busy && hub.State != null && invite.Text.Trim().Length > 0;

    static bool Expired(ulong expiresAtUnixSeconds) => (ulong)DateTimeOffset.UtcNow.ToUnixTimeSeconds() > expiresAtUnixSeconds;

    async void Perform(string source, Action<VeluneRemoteEndpoint> work, Action? done = null)
    {
        if (busy)
        {
            return;
        }
        busy = true;
        Ui.Show(failure, "");
        Render();
        try
        {
            await Task.Run(() => work(core.Remote()));
            done?.Invoke();
        }
        catch (Exception problem)
        {
            Problems.Report(source, problem);
        }
        busy = false;
        Render();
    }

    async void CreateInvitation()
    {
        if (busy)
        {
            return;
        }
        busy = true;
        Ui.Show(failure, "");
        Render();
        try
        {
            var created = await Task.Run(() => core.Remote().CreateInvitation(300));
            var png = new PngByteQRCode(new QRCodeGenerator().CreateQrCode(created.Encoded, QRCodeGenerator.ECCLevel.M)).GetGraphic(4);
            var image = new BitmapImage();
            using (var stream = new MemoryStream(png))
            {
                await image.SetSourceAsync(stream.AsRandomAccessStream());
            }
            if (hub.State?.ControlIngress == true && !hub.State.IncomingPairings.Any(pairing => pairing.Phase == PairingPhase.AwaitingApproval))
                invitation = created;
            code = image;
            copied = false;
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("创建配对邀请"), problem);
        }
        busy = false;
        Render();
    }

    void Connect()
    {
        var encoded = invite.Text.Trim();
        if (encoded.Length == 0)
        {
            return;
        }
        try
        {
            VeluneBindingsMethods.DecodeRemoteOffer(encoded);
        }
        catch (BindingException problem)
        {
            Ui.Show(failure, Core.Describe(problem));
            return;
        }
        invite.Text = "";
        Perform(L10n.Text("连接设备"), endpoint => endpoint.BeginPairing(encoded));
    }

    void Forget(string peer, bool pending)
    {
        core.ForgetConnection(peer);
        Perform(pending ? L10n.Text("取消配对") : L10n.Text("移除设备"), endpoint =>
        {
            if (pending)
            {
                endpoint.CancelPairing(peer);
            }
            endpoint.ForgetDevice(peer);
        });
    }

    void Render()
    {
        if (invitation != null && Expired(invitation.ExpiresAtUnixSeconds))
        {
            invitation = null;
        }
        expiry.Stop();
        if (IsLoaded && invitation is { } pending)
        {
            var remaining = DateTimeOffset.FromUnixTimeSeconds((long)pending.ExpiresAtUnixSeconds + 1) - DateTimeOffset.UtcNow;
            expiry.Interval = remaining > TimeSpan.Zero ? remaining : TimeSpan.FromMilliseconds(1);
            expiry.Start();
        }
        var state = hub.State;
        var keep = invite.FocusState != FocusState.Unfocused;
        panel.Children.Clear();
        panel.Children.Add(Ui.Text(L10n.Text("设备"), "SubtitleTextBlockStyle"));
        Ui.Show(failure, failure.Message.Length > 0 ? failure.Message : hub.Failure);
        panel.Children.Add(failure);
        var network = new Button { Content = L10n.Text("连接设置…"), IsEnabled = state != null && !busy };
        network.Click += (_, _) => OpenNetworkSettings();
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("本机连接设置"), L10n.Text("中继服务器与访问凭据；保留设备身份和现有配对。"), wrap: true), network));
        ThisPC(state);
        Others(state);
        if (keep)
        {
            invite.Focus(FocusState.Programmatic);
        }
    }

    async void OpenNetworkSettings()
    {
        try
        {
            var editor = new RemoteNetworkSettings(core, hub);
            var dialog = new ContentDialog
            {
                Title = L10n.Text("本机连接设置"), Content = editor, CloseButtonText = L10n.Text("完成"),
                RequestedTheme = (window.Content as FrameworkElement)?.ActualTheme ?? ElementTheme.Default,
            };
            dialog.Closing += (_, args) => { if (editor.Busy) args.Cancel = true; };
            await window.ShowDialog(dialog);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("打开连接设置"), problem);
            Ui.Show(failure, Core.Describe(problem));
        }
    }

    internal static string TrustExplanation => L10n.Text("配对后，信任组内的设备完全互通：任意一台都可以查看和操作其他设备，也可以为彼此中转连接。");

    void ThisPC(RemoteServiceSnapshot? state)
    {
        panel.Children.Add(Ui.Heading(L10n.Text("这台电脑")));
        var ingress = new ToggleSwitch { IsOn = state?.ControlIngress ?? false, IsEnabled = state != null && !busy, OnContent = L10n.Text("开"), OffContent = L10n.Text("关") };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(ingress, L10n.Text("允许其他设备控制这台电脑"));
        ingress.Toggled += (_, _) =>
        {
            if (ingress.IsOn != (hub.State?.ControlIngress ?? false))
            {
                var enabled = ingress.IsOn;
                Perform(enabled ? L10n.Text("允许其他设备控制本机") : L10n.Text("停止允许其他设备控制本机"), endpoint => endpoint.SetControlIngress(enabled));
            }
        };
        panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("允许其他设备控制这台电脑"), L10n.Text("关闭后，其他设备无法控制本机，也无法与本机配对。"), wrap: true), ingress));
        panel.Children.Add(Ui.Card(new TextBlock { Text = L10n.Text("设备名称") }, Ui.Muted(hub.DeviceName(Device.Local))));
        if (invitation != null)
        {
            panel.Children.Add(InvitationCard(invitation));
        }
        else
        {
            var add = new Button { Content = L10n.Text("生成邀请"), IsEnabled = state?.ControlIngress == true && !busy };
            if (state?.ControlIngress == false) ToolTipService.SetToolTip(add, L10n.Text("关闭后，其他设备无法控制本机，也无法与本机配对。"));
            add.Click += (_, _) => CreateInvitation();
            panel.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("添加设备"), TrustExplanation, wrap: true), add));
        }
    }

    async void Revoke(DeviceMember member)
    {
        var dialog = new ContentDialog
        {
            Title = L10n.Text("在本机撤销对「{value}」的信任？", hub.TrustedName(member)),
            Content = Ui.Text(L10n.Text("这台设备将无法再控制本机。其他设备之间的信任关系不变。")),
            PrimaryButtonText = L10n.Text("撤销信任"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Close,
        };
        if (await window.ShowDialog(dialog) != ContentDialogResult.Primary || window.IsClosed) return;
        Perform(L10n.Text("在本机撤销信任"), endpoint =>
        {
            endpoint.RevokeControl(member.PeerId);
            core.ForgetConnection(member.PeerId);
        });
    }

    Border InvitationCard(BindingRemoteInvitation shown)
    {
        var body = new StackPanel { Spacing = 8 };
        body.Children.Add(new TextBlock { Text = L10n.Text("在另一台设备上扫描二维码，或复制邀请粘贴到那台设备。"), TextWrapping = TextWrapping.Wrap });
        body.Children.Add(Ui.Muted(L10n.Text("到期：") + DateTimeOffset.FromUnixTimeSeconds((long)shown.ExpiresAtUnixSeconds).ToLocalTime().ToString("HH:mm")));
        var copy = new Button { Content = copied ? L10n.Text("已复制") : L10n.Text("复制邀请") };
        copy.Click += (_, _) =>
        {
            var package = new DataPackage();
            package.SetText(shown.Encoded);
            Clipboard.SetContent(package);
            copied = true;
            Render();
        };
        var finish = new Button { Content = L10n.Text("完成") };
        finish.Click += (_, _) =>
        {
            invitation = null;
            Render();
        };
        body.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { copy, finish } });
        var row = new Grid { ColumnSpacing = 16 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        if (code != null)
        {
            row.Children.Add(new Border
            {
                Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.White),
                CornerRadius = new CornerRadius(4),
                Child = new Image { Source = code, Width = 180, Height = 180 },
            });
        }
        Grid.SetColumn(body, 1);
        row.Children.Add(body);
        return Ui.Card(row);
    }

    void Others(RemoteServiceSnapshot? state)
    {
        panel.Children.Add(Ui.Heading(L10n.Text("其他设备")));
        var members = (state?.Members ?? []).ToDictionary(member => member.PeerId);
        foreach (var contact in state?.Contacts ?? [])
        {
            var confirmed = contact.Confirmation is ContactConfirmation.Confirmed;
            members.Remove(contact.PeerId, out var member);
            var controls = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            if (confirmed && member != null)
            {
                var enabled = new ToggleSwitch { IsOn = !contact.Paused, IsEnabled = !busy, OnContent = L10n.Text("启用"), OffContent = L10n.Text("停用") };
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(enabled, L10n.Text("启用设备 {value}", contact.Name));
                enabled.Toggled += (_, _) =>
                {
                    if (enabled.IsOn != !contact.Paused)
                    {
                        var next = enabled.IsOn;
                        Perform(next ? L10n.Text("启用设备") : L10n.Text("停用设备"), endpoint => endpoint.SetDeviceEnabled(contact.PeerId, next));
                    }
                };
                controls.Children.Add(enabled);
                if (contact.HostsSessions && !contact.Paused)
                {
                    var openDevice = new Button { Content = L10n.Text("打开") };
                    openDevice.Click += (_, _) => open(new Device(contact.PeerId));
                    controls.Children.Add(openDevice);
                }
            }
            else
            {
                var remove = new Button { Content = confirmed ? L10n.Text("移除此设备") : L10n.Text("取消"), IsEnabled = !busy };
                remove.Click += (_, _) => Forget(contact.PeerId, !confirmed);
                controls.Children.Add(remove);
            }
            if (member != null) controls.Children.Add(RevokeButton(member));
            var status = confirmed && member == null ? L10n.Text("信任已撤销")
                : confirmed && !contact.HostsSessions && !contact.Paused ? L10n.Text("信任组")
                : ContactStatus(state!, contact.PeerId);
            if (RequestSummary(state!, contact.PeerId) is { } summary)
                status += "\n" + summary;
            var card = Ui.Card(Ui.TwoLines(member == null ? contact.Name : hub.TrustedName(member), status), controls);
            card.ContextFlyout = Ui.Menu(Ui.MenuItem(L10n.Text("移除此设备"), () => Forget(contact.PeerId, !confirmed)));
            panel.Children.Add(card);
        }
        foreach (var member in members.Values)
            panel.Children.Add(Ui.Card(Ui.TwoLines(hub.TrustedName(member), L10n.Text("信任组")), RevokeButton(member)));
        connect.IsEnabled = Ready;
        panel.Children.Add(inviteCard);
    }

    Button RevokeButton(DeviceMember member)
    {
        var button = new Button { Content = L10n.Text("撤销信任"), IsEnabled = !busy };
        button.Click += (_, _) => Revoke(member);
        return button;
    }

    Border InviteCard()
    {
        var row = new Grid { ColumnSpacing = 8 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(invite);
        Grid.SetColumn(connect, 1);
        row.Children.Add(connect);
        return Ui.Card(Ui.Field(row, L10n.Text("核对两端数字，并在发出邀请的设备上允许配对。") + "\n" + TrustExplanation + "\n"
            + L10n.Text("如果对方使用需要认证的中继，请先在本机“连接设置”添加对应访问令牌；邀请不包含中继令牌。")));
    }

    static string? RequestSummary(RemoteServiceSnapshot state, string peer)
    {
        var requests = state.Pending.Where(request => request.PeerId == peer).ToArray();
        var completed = requests.Count(request => request.Status == PendingStatus.Completed);
        var failed = requests.Count(request => request.Status == PendingStatus.BusinessFailed);
        var unresolved = requests.Length - completed - failed;
        List<string> parts = [];
        if (completed > 0) parts.Add(L10n.Text("恢复确认 {value} 项已完成", completed.ToString()));
        if (failed > 0) parts.Add(L10n.Text("恢复确认 {value} 项失败", failed.ToString()));
        if (unresolved > 0) parts.Add(L10n.Text("{value} 项待确认", unresolved.ToString()));
        return parts.Count == 0 ? null : string.Join(L10n.Text("，"), parts);
    }

    static string ContactStatus(RemoteServiceSnapshot state, string peer)
    {
        foreach (var pairing in state.OutgoingPairings.Where(pairing => pairing.PeerId == peer && pairing.Phase != PairingPhase.Granted))
        {
            return pairing.Phase switch
            {
                PairingPhase.Rejected => L10n.Text("对方已拒绝"),
                PairingPhase.Expired => L10n.Text("邀请已过期"),
                PairingPhase.Disconnected => L10n.Text("配对时连接中断"),
                _ => L10n.Text("等待对方允许，核对码 {value}", Hub.FormatCode(pairing.VerificationCode)),
            };
        }
        if (state.Contacts.FirstOrDefault(contact => contact.PeerId == peer)?.Paused == true)
        {
            return L10n.Text("已停用");
        }
        foreach (var controller in state.Controllers.Where(controller => controller.PeerId == peer))
        {
            switch (controller.Phase)
            {
                case ControllerPhase.Connected:
                    return L10n.Text("已连接");
                case ControllerPhase.Connecting or ControllerPhase.Discovering:
                    return L10n.Text("正在连接");
                case ControllerPhase.Recovering:
                    return L10n.Text("正在重新连接");
                case ControllerPhase.Blocked:
                    return controller.ErrorDetail is { } detail ? L10n.Diagnostic(detail) : L10n.Text("无法连接");
            }
        }
        return L10n.Text("未连接");
    }
}
