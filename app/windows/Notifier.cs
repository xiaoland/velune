using System.Security.Cryptography;
using System.Text;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppNotifications;
using Microsoft.Windows.AppNotifications.Builder;

namespace Velune;

sealed class Notifier(Shell shell, DispatcherQueue dispatcher)
{
    bool registered;
    readonly Dictionary<(Device, string), uint> pending = [];
    readonly HashSet<(Device, string)> endedAway = [];
    int wanting;
    IDisposable? quotaObservation;
    ulong quotaCursor;

    public void Start()
    {
        try
        {
            if (!AppNotificationManager.IsSupported())
            {
                return;
            }
            AppNotificationManager.Default.NotificationInvoked += (_, e) => dispatcher.TryEnqueue(() => Open(e.Arguments));
            try
            {
                AppNotificationManager.Default.Register("Velune", new Uri(Path.Combine(AppContext.BaseDirectory, "Assets", "Velune.ico")));
            }
            catch (ArgumentException)
            {
                AppNotificationManager.Default.Register();
            }
            registered = true;
            quotaObservation = shell.Core.Changes.Subscribe(Device.Local, _ => ReadQuotaAlerts(), topic: DataTopic.QuotaAlerts);
        }
        catch (Exception failure) when (failure is System.Runtime.InteropServices.COMException or InvalidOperationException or UnauthorizedAccessException)
        {
            Problems.Report(L10n.Text("启用系统通知"), failure);
        }
    }

    public void Stop()
    {
        quotaObservation?.Dispose();
        quotaObservation = null;
        if (registered)
        {
            registered = false;
            AppNotificationManager.Default.Unregister();
        }
    }

    public void Polled(Device device, Listing listing, FinishedTurn[] ended, bool first)
    {
        var waiting = new HashSet<string>();
        foreach (var active in listing.Active.Values)
        {
            var key = (device, active.ConversationId);
            if (active.PendingInteractions > 0)
            {
                waiting.Add(active.ConversationId);
            }
            pending.TryGetValue(key, out var before);
            if (active.PendingInteractions > before)
            {
                Notify(device, listing, active.ContextRuntimeId, active.ConversationId, L10n.Text("等待你的确认"));
            }
            pending[key] = active.PendingInteractions;
        }
        foreach (var key in pending.Keys.Where(key => key.Item1 == device && !waiting.Contains(key.Item2)).ToList())
        {
            pending.Remove(key);
        }
        if (!first)
        {
            foreach (var turn in ended.Where(turn => !turn.Silent))
            {
                var state = turn.Outcome switch
                {
                    TurnOutcome.Completed => L10n.Text("已完成"),
                    TurnOutcome.Failed => L10n.Text("失败"),
                    _ => null,
                };
                if (state == null)
                {
                    continue;
                }
                Notify(device, listing, turn.ContextRuntimeId, turn.ConversationId, state);
                if (!shell.InFront)
                {
                    endedAway.Add((device, turn.ConversationId));
                }
            }
        }
        Attend();
    }

    public void Returned()
    {
        endedAway.Clear();
        Attend();
    }

    void Notify(Device device, Listing listing, string runtimeID, string conversationID, string state)
    {
        if (!registered || shell.Viewing(device, conversationID))
        {
            return;
        }
        var title = listing.Conversations.FirstOrDefault(listed => listed.Conversation.Id == conversationID)?.Conversation.Title.DisplayTitle() is { Length: > 0 } named ? named : L10n.Text("会话");
        var where = device.IsLocal ? "" : L10n.Text("（{value}）", shell.Hub.DeviceName(device));
        var notification = new AppNotificationBuilder()
            .AddArgument("device", device.PeerId)
            .AddArgument("runtime", runtimeID)
            .AddArgument("conversation", conversationID)
            .AddArgument("title", title)
            .AddText(title)
            .AddText(state + where)
            .BuildNotification();
        notification.Tag = Tag(device, conversationID);
        notification.Group = "conversations";
        try
        {
            AppNotificationManager.Default.Show(notification);
        }
        catch (System.Runtime.InteropServices.COMException failure)
        {
            Problems.Report(L10n.Text("显示系统通知"), failure, device);
        }
    }

    async Task ReadQuotaAlerts()
    {
        if (!registered || quotaObservation == null) return;
        try
        {
            var since = quotaCursor;
            var (alerts, snapshot) = await Task.Run(() =>
            {
                var read = shell.Core.Local.QuotaAlerts(since);
                return (read, read.Alerts.Length > 0 ? shell.Core.Local.List() : null);
            });
            quotaCursor = alerts.Cursor;
            Problems.Recovered(Problems.Key("quota-alerts", Device.Local, ""));
            if (snapshot != null && registered && quotaObservation != null)
            {
                foreach (var alert in alerts.Alerts)
                {
                    NotifyQuota(alert, snapshot);
                }
            }
        }
        catch (Exception problem)
        {
            Problems.Failing(Problems.Key("quota-alerts", Device.Local, ""), L10n.Text("读取额度提醒"), problem);
        }
    }

    void NotifyQuota(QuotaAlert alert, ConfigurationSnapshot snapshot)
    {
        var provider = snapshot.Gateways.FirstOrDefault(gateway => gateway.Id == alert.GatewayId)?.Providers.FirstOrDefault(provider => provider.Id == alert.ProviderId);
        if (provider == null)
        {
            return;
        }
        var antigravity = provider.AuthenticationSource == ProviderAuthenticationSource.AntigravityCli;
        var window = alert.WindowId is { } id ? (antigravity ? Quota.AntigravityName(id) : Quota.Name(id)) : "";
        var detail = alert.Kind switch
        {
            QuotaAlertKind.CapReached => L10n.Text("{0}{1}，直到额度回到上限以内。", window, Quota.Ceiling(alert.MaxUsedPercent ?? 100, snapshot.UsageDisplay, true)),
            QuotaAlertKind.Exhausted => L10n.Text("{value}已用完；额外额度尚未完整查询，实际可用性以服务商响应为准。", window),
            _ => Quota.LimitedObservation,
        };
        var notification = new AppNotificationBuilder()
            .AddText(provider.Name)
            .AddText(antigravity ? L10n.Text("执行目标额度提醒：{value}", detail) : L10n.Text("额度提醒：{value}", detail))
            .BuildNotification();
        notification.Tag = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(alert.ProviderId + "\n" + alert.Kind + "\n" + alert.WindowId)))[..32];
        notification.Group = "quota";
        try
        {
            AppNotificationManager.Default.Show(notification);
        }
        catch (System.Runtime.InteropServices.COMException failure)
        {
            Problems.Report(L10n.Text("显示系统通知"), failure);
        }
    }

    public void Open(IDictionary<string, string> arguments)
    {
        if (arguments.TryGetValue("conversation", out var id) && arguments.TryGetValue("runtime", out var runtimeID))
        {
            var device = new Device(arguments.TryGetValue("device", out var peer) ? peer : "");
            shell.OpenNotified(device, new Target(runtimeID, id, arguments.TryGetValue("title", out var title) ? title : ""));
        }
    }

    void Attend()
    {
        var count = pending.Count(entry => entry.Value > 0) + endedAway.Count(key => !pending.ContainsKey(key));
        if (count > wanting && !shell.InFront)
        {
            shell.Flash();
        }
        wanting = count;
    }

    static string Tag(Device device, string conversationID) =>
        Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(device.PeerId + "\n" + conversationID)))[..32];
}
