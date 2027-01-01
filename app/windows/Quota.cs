namespace Velune;

static class Quota
{
    public static readonly string LimitedObservation = L10n.Text("额度观测显示受限；额外额度尚未完整查询，实际可用性以服务商响应为准。");
    public static string Name(string id)
    {
        if (id.StartsWith("window:") && long.TryParse(id["window:".Length..], out var seconds) && seconds > 0)
        {
            return seconds % 86400 == 0 ? L10n.Text("{value} 天窗口", seconds / 86400)
                : seconds % 3600 == 0 ? L10n.Text("{value} 小时窗口", seconds / 3600)
                : L10n.Text("{value} 分钟窗口", seconds / 60);
        }
        return id switch
        {
            "ark:session" => L10n.Text("会话额度"),
            "ark:weekly" => L10n.Text("每周额度"),
            "ark:monthly" => L10n.Text("每月额度"),
            "kimi:limit_5h" => L10n.Text("5 小时窗口"),
            "kimi:limit_7d" => L10n.Text("7 天窗口"),
            "kimi:limit_month_total" => L10n.Text("本月总额度"),
            "kimi:limit_month_code" => L10n.Text("本月编程额度"),
            "openrouter:keyLimit" => L10n.Text("Key 花费上限"),
            _ => id,
        };
    }

    public static string AntigravityName(string id) => id switch
    {
        "gemini-5h" => L10n.Text("Gemini · 5 小时"),
        "gemini-weekly" => L10n.Text("Gemini · 每周"),
        "3p-5h" => L10n.Text("第三方模型 · 5 小时"),
        "3p-weekly" => L10n.Text("第三方模型 · 每周"),
        "gemini-argon-wtu-weekly" => L10n.Text("Gemini Argon WTU · 每周"),
        _ => id,
    };

    public static string Detail(QuotaWindowObservation window, QuotaFreshness freshness, UsageDisplay usage, QuotaLimit? limit = null, bool limitReached = false)
    {
        var used = Math.Clamp(window.UsedPercent, 0, 100);
        var remaining = usage == UsageDisplay.Remaining;
        var parts = new List<string> { remaining ? L10n.Text("剩余 {value}%", (100 - used).ToString("0.#")) : L10n.Text("已用 {value}%", used.ToString("0.#")) };
        if (limit != null)
        {
            parts.Add(Ceiling(limit.MaxUsedPercent, usage, limitReached));
        }
        if (window.ResetAtMs is { } reset)
        {
            parts.Add(L10n.Text("重置于 {value}", Time(reset)));
        }
        if (Short(window, freshness) && window.Pace?.RunsOutAtMs is { } empty)
        {
            parts.Add(L10n.Text("按目前的平均速度约 {value} 用尽", Time(empty)));
        }
        if (window.ModelIds is { Length: > 0 } scoped)
        {
            parts.Add(L10n.Text("适用于 {value}", string.Join(L10n.Text("、"), scoped)));
        }
        if (freshness == QuotaFreshness.Stale || (window.ExpiresAtMs is long expiry && expiry < DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()))
        {
            parts.Add(L10n.Text("观测已过期"));
        }
        return string.Join(" · ", parts);
    }

    public static bool Short(QuotaWindowObservation window, QuotaFreshness freshness) =>
        freshness == QuotaFreshness.Fresh && window.Pace?.Status == QuotaPaceStatus.RunsOutBeforeReset;

    public static string Time(long ms) => DateTimeOffset.FromUnixTimeMilliseconds(ms).ToLocalTime().ToString(L10n.Text("M月d日 HH:mm"));

    public static string BalanceName(string id) => id == "openrouter:keyLimitRemaining" ? L10n.Text("Key 剩余额度") : L10n.Text("余额");

    public static string Amount(double amount, string unit) => amount.ToString("N2") + " " + unit;

    public static string Ceiling(byte limit, UsageDisplay usage, bool reached) => (usage, reached) switch
    {
        (UsageDisplay.Remaining, false) => L10n.Text("保留 {value}%", 100 - limit),
        (UsageDisplay.Remaining, true) => L10n.Text("剩余已不足保留的 {value}%，暂停新请求", 100 - limit),
        (_, false) => L10n.Text("上限 {value}%", limit),
        _ => L10n.Text("已达上限 {value}%，暂停新请求", limit),
    };

    public static string Balances(QuotaObservation status)
    {
        var amounts = status.Balances.Select(balance => L10n.Text("{0}：{1}", BalanceName(balance.Id), Amount(balance.Amount, balance.Unit))).ToList();
        if (amounts.Count == 0 && !status.Windows.Any() && status.Freshness == QuotaFreshness.Fresh)
        {
            return L10n.Text("提供商未报告额度上限或余额。");
        }
        return string.Join(" · ", amounts);
    }

    public static bool Applies(QuotaWindowObservation window, string modelID) =>
        window.ModelIds?.Contains(modelID) ?? true;

    public static bool HasModelMapping(QuotaWindowObservation window) =>
        window.ModelIds is { Length: > 0 };

    public static bool IsCurrent(QuotaWindowObservation window, long now) =>
        window.UsedPercent is >= 0 and <= 100
        && window.ObservedAtMs is { } observed && observed <= now
        && window.ExpiresAtMs is { } expires && expires > now
        && (window.ResetAtMs is not { } reset || reset > now);
}
