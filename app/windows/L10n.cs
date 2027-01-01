using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.UI.Xaml.Markup;

namespace Velune;

static class L10n
{
    static readonly string systemLanguage = SystemLanguage(CultureInfo.CurrentUICulture);
    static readonly Dictionary<string, string> translations;
    static readonly Regex slot = new(@"\{(value|[0-9]+)\}", RegexOptions.CultureInvariant);
    const string DiagnosticPrefix = "@diagnostic:";
    static readonly (string[] Parts, string Template, bool PermissionLabels)[] patterns;

    // Initialize on first use, after App has read this instance's preference.
    static L10n()
    {
        translations = Load(LanguagePreference.AtLaunch ?? systemLanguage);
        patterns = translations.Keys
            .Where(key => key.StartsWith(DiagnosticPrefix, StringComparison.Ordinal))
            .OrderByDescending(key => key.Length)
            .Select(key => (Regex.Split(key[DiagnosticPrefix.Length..], @"\{[0-9]+\}"), translations[key],
                key == "@diagnostic:代理「{0}」不支持所选权限「{1}」。可用权限为「{2}」（代理地址：{3}，请求：{4}，允许：{5}）"))
            .ToArray();
    }

    internal static bool RestartNeeded =>
        (LanguagePreference.Selected ?? systemLanguage) != (LanguagePreference.AtLaunch ?? systemLanguage);

    static string SystemLanguage(CultureInfo culture) => culture.Name switch
    {
        "zh-TW" or "zh-HK" or "zh-MO" or "zh-Hant" => LanguagePreference.Traditional,
        _ when culture.Name.StartsWith("zh-Hant-", StringComparison.OrdinalIgnoreCase) => LanguagePreference.Traditional,
        _ when culture.TwoLetterISOLanguageName == "zh" => LanguagePreference.Simplified,
        _ => LanguagePreference.English,
    };

    static Dictionary<string, string> Load(string language)
    {
        if (language == LanguagePreference.Simplified) return [];
        using var stream = typeof(L10n).Assembly.GetManifestResourceStream($"Velune-{language}.json");
        return stream == null ? [] : JsonSerializer.Deserialize<Dictionary<string, string>>(stream) ?? [];
    }

    internal static string Text(string source) => translations.GetValueOrDefault(source, source);

    internal static string Text(string source, params object?[] values) => Format(Text(source), values);

    static string Format(string template, IReadOnlyList<object?> values) => slot.Replace(template, match =>
    {
        var index = int.TryParse(match.Groups[1].Value, out var number) ? number : 0;
        return index < values.Count ? values[index]?.ToString() ?? "" : match.Value;
    });

    // Match only complete diagnostics. Names and IDs are left as provided by the core.
    internal static string Diagnostic(string message)
    {
        if (translations.TryGetValue(message, out var exact)) return exact;
        foreach (var (parts, template, permissionLabels) in patterns)
        {
            if (!message.StartsWith(parts[0], StringComparison.Ordinal) ||
                !message.EndsWith(parts[^1], StringComparison.Ordinal)) continue;
            int start = parts[0].Length, end = message.Length - parts[^1].Length;
            var values = new List<string>();
            for (int i = 1; i < parts.Length - 1; i++)
            {
                int next = message.IndexOf(parts[i], start, StringComparison.Ordinal);
                if (next < 0) break;
                values.Add(message[start..next]);
                start = next + parts[i].Length;
            }
            if (values.Count != parts.Length - 2 || start > end) continue;
            values.Add(message[start..end]);
            if (permissionLabels)
            {
                values[1] = Text(values[1]);
                var separator = (LanguagePreference.AtLaunch ?? systemLanguage) == LanguagePreference.English ? ", " : "、";
                values[2] = string.Join(separator, values[2].Split('、').Select(label => Text(label)));
            }
            return Format(template, values);
        }
        return message;
    }
}

public sealed class TranslateExtension : MarkupExtension
{
    public string Source { get; set; } = "";
    protected override object ProvideValue() => L10n.Text(Source);
}
