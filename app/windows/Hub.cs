using System.Net.NetworkInformation;
using System.Threading;
using Microsoft.UI.Dispatching;

namespace Velune;

sealed class Hub(Core core, DispatcherQueue dispatcher)
{
    public Core Core { get; } = core;
    public RemoteServiceSnapshot? State { get; private set; }
    public string Failure { get; private set; } = "";
    public event Action? Changed;

    public void Start()
    {
        var thread = new Thread(Follow) { IsBackground = true, Name = "Velune remote state" };
        thread.Start();
    }

    void Follow()
    {
        VeluneRemoteEndpoint endpoint;
        VeluneRemoteStateObserver observer;
        try
        {
            endpoint = Core.OpenEndpoint();
            Apply(endpoint.ReadState());
            observer = endpoint.ObserveState();
        }
        catch (BindingException failure)
        {
            dispatcher.TryEnqueue(() =>
            {
                Failure = L10n.Text("远程控制服务无法启动：{value}", Core.Describe(failure));
                Problems.Report(L10n.Text("启动远程控制服务"), failure);
                Changed?.Invoke();
            });
            return;
        }
        void NetworkChanged(object? sender, EventArgs args) => endpoint.NetworkInterfacesChanged();
        NetworkChange.NetworkAddressChanged += NetworkChanged;
        try
        {
            while (true)
            {
                try { Apply(observer.NextChange()); }
                catch (BindingException.Diagnostic closed) when (closed.failureClass == FailureClass.Closed) { return; }
                catch (BindingException) { Thread.Sleep(1_000); }
            }
        }
        finally { NetworkChange.NetworkAddressChanged -= NetworkChanged; }
    }

    void Apply(RemoteServiceSnapshot state) => dispatcher.TryEnqueue(() =>
    {
        State = state;
        Changed?.Invoke();
    });

    public IEnumerable<DeviceContact> Devices() =>
        State?.Contacts.Where(contact => contact.HostsSessions && !contact.Paused && contact.Confirmation is ContactConfirmation.Confirmed) ?? [];

    public string TrustedName(DeviceMember member)
    {
        if (string.IsNullOrWhiteSpace(member.Name)) return member.PeerId;
        return State?.Members.Any(other => other.PeerId != member.PeerId && other.Name == member.Name) == true
            ? L10n.Text("{0}（{1}）", member.Name, member.PeerId[..Math.Min(8, member.PeerId.Length)])
            : member.Name;
    }

    public string DeviceName(Device device)
    {
        if (device.IsLocal)
        {
            return State?.Descriptor?.Name ?? Core.DeviceName();
        }
        return State?.Contacts.FirstOrDefault(contact => contact.PeerId == device.PeerId)?.Name ?? L10n.Text("设备");
    }

    public void SetActivity(Device previous, Device current, bool foreground)
    {
        VeluneRemoteEndpoint endpoint;
        try
        {
            endpoint = Core.Remote();
        }
        catch (BindingException)
        {
            return;
        }
        _ = Task.Run(() =>
        {
            try
            {
                if (!previous.IsLocal && previous != current)
                {
                    endpoint.SetControllerActivity(previous.PeerId, false, false);
                }
                if (!current.IsLocal)
                {
                    endpoint.SetControllerActivity(current.PeerId, true, foreground);
                }
            }
            catch (BindingException)
            {
            }
        });
    }

    public static string FormatCode(string? code) =>
        code is { Length: 8 } ? code[..4] + " " + code[4..] : code ?? "";
}
