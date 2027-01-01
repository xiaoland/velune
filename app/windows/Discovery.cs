namespace Velune;

static class Discovery
{
    public static List<string> Installed(string family, string command) => CommandCandidates(family, command);

    static List<string> SearchPath()
    {
        var directories = (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator).ToList();
        foreach (var (variable, relative) in new[] { ("LOCALAPPDATA", "pnpm"), ("APPDATA", "npm"), ("LOCALAPPDATA", @"Programs\OpenAI\Codex\bin") })
        {
            if (Environment.GetEnvironmentVariable(variable) is { Length: > 0 } root)
            {
                directories.Add(Path.Combine(root, relative));
            }
        }
        return [.. directories.Where(Path.IsPathFullyQualified).Distinct()];
    }

    static bool IsShLauncher(string path)
    {
        try
        {
            using var file = File.OpenRead(path);
            var start = new byte[9];
            return file.Read(start) == start.Length && System.Text.Encoding.ASCII.GetString(start) == "#!/bin/sh";
        }
        catch (IOException)
        {
            return false;
        }
        catch (UnauthorizedAccessException)
        {
            return false;
        }
    }

    static List<string> CommandCandidates(string family, string command)
    {
        var found = new List<string>();
        foreach (var directory in SearchPath())
        {
            var chosen = family == "pi"
                ? new[] { Path.Combine(directory, command) }.FirstOrDefault(launcher => File.Exists(launcher) && IsShLauncher(launcher))
                : new[] { command + ".exe", command + ".cmd" }.Select(name => Path.Combine(directory, name)).FirstOrDefault(File.Exists);
            if (chosen != null && !found.Contains(chosen))
            {
                found.Add(chosen);
            }
        }
        return found;
    }

}
