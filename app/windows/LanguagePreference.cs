using System.Text.Json;

namespace Velune;

static class LanguagePreference
{
    internal const string Simplified = "zh-Hans";
    internal const string Traditional = "zh-Hant-TW";
    internal const string English = "en";

    // Null means follow the system. The open windows keep the launch language.
    internal static string? AtLaunch { get; private set; }
    internal static string? Selected { get; private set; }

    static string FilePath(string home) => Path.Combine(home, "windows-language.json");

    internal static void Load(string home)
    {
        try
        {
            var language = JsonSerializer.Deserialize<string>(File.ReadAllText(FilePath(home)));
            if (language is Simplified or Traditional or English)
                AtLaunch = Selected = language;
        }
        catch (Exception failure) when (failure is FileNotFoundException or DirectoryNotFoundException)
        {
            // No override has been saved for this instance.
        }
        catch (Exception failure) when (failure is IOException or UnauthorizedAccessException or JsonException)
        {
            Problems.Report(L10n.Text("读取通用设置"), failure);
        }
    }

    internal static void Save(string home, string? language)
    {
        var path = FilePath(home);
        if (language == null)
        {
            File.Delete(path);
        }
        else
        {
            Directory.CreateDirectory(home);
            var temporary = path + ".tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(language));
            File.Move(temporary, path, true);
        }
        Selected = language;
    }
}
