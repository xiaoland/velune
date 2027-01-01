using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Velune;

enum SubagentModel { Parent, Native, Velune }

sealed class Pair
{
    public string Key = "";
    public string Value = "";
}

sealed class Draft
{
    const string SkillEntry = "SKILL.md";

    public string Id = "";
    public RuntimeResourceKind Kind;
    public string Name = "";
    public bool Dirty;
    public string Body = "";
    public TemplateSkillFile[] Files = [];
    public bool EntryExecutable;
    public bool Http;
    public string Command = "";
    public string Args = "";
    public string Cwd = "";
    public string Url = "";
    public string Pattern = "";
    public string ArgumentHint = "";
    public string HookEvent = "PreToolUse";
    public string HookMatcher = "";
    public string Timeout = "";
    public List<Pair> Env = [];
    public List<Pair> Headers = [];
    public string Description = "";
    public string Instructions = "";
    public SubagentModel Model;
    public string NativeModel = "";
    public string VeluneModel = "";
    public string Effort = "";
    public string Tools = "";
    public List<string> Skills = [];

    public static Draft New(RuntimeResourceKind kind) => new()
    {
        Kind = kind,
        Dirty = true,
        Name = kind == RuntimeResourceKind.UserInstructions ? L10n.Text("指令") : "",
        Body = kind == RuntimeResourceKind.Skills ? "---\nname: \ndescription: \n---\n\n" : "",
    };

    public static Draft From(ResourceTemplate template)
    {
        var draft = new Draft { Id = template.Id, Name = template.Name };
        switch (template.Content)
        {
            case ResourceTemplateContent.Instructions instructions:
                draft.Kind = RuntimeResourceKind.UserInstructions;
                draft.Body = instructions.Body;
                break;
            case ResourceTemplateContent.Skill skill:
                draft.Kind = RuntimeResourceKind.Skills;
                var entry = skill.Files.FirstOrDefault(file => file.Path == SkillEntry);
                draft.Body = entry != null ? Encoding.UTF8.GetString(entry.Bytes) : "";
                draft.EntryExecutable = entry?.Executable ?? false;
                draft.Files = [.. skill.Files.Where(file => file.Path != SkillEntry)];
                break;
            case ResourceTemplateContent.Mcp mcp:
                draft.Kind = RuntimeResourceKind.McpServers;
                draft.SetTransport(mcp.Transport);
                draft.Timeout = mcp.TimeoutSeconds?.ToString() ?? "";
                break;
            case ResourceTemplateContent.PathRule pathRuleItem:
                draft.Kind = RuntimeResourceKind.PathRules;
                draft.Pattern = pathRuleItem.Pattern;
                draft.Body = pathRuleItem.Body;
                break;
            case ResourceTemplateContent.OutputStyle outputStyleItem:
                draft.Kind = RuntimeResourceKind.OutputStyles;
                draft.Body = outputStyleItem.Body;
                break;
            case ResourceTemplateContent.CommandPolicy commandPolicyItem:
                draft.Kind = RuntimeResourceKind.CommandPolicies;
                draft.Body = commandPolicyItem.Body;
                break;
            case ResourceTemplateContent.Command commandItem:
                draft.Kind = RuntimeResourceKind.Commands;
                draft.Description = commandItem.Description;
                draft.ArgumentHint = commandItem.ArgumentHint ?? "";
                draft.Body = commandItem.Body;
                break;
            case ResourceTemplateContent.Hook hook:
                draft.Kind = RuntimeResourceKind.Hooks;
                draft.HookEvent = hook.Config.Event;
                draft.HookMatcher = hook.Config.Matcher ?? "";
                draft.Body = hook.Config.Command;
                draft.Timeout = hook.Config.TimeoutSeconds?.ToString() ?? "";
                break;
            case ResourceTemplateContent.Subagent agent:
                draft.Kind = RuntimeResourceKind.NativeAgentDefinitions;
                draft.Description = agent.Description;
                draft.Instructions = agent.InstructionsValue;
                draft.Model = agent.VeluneModel != null ? SubagentModel.Velune : agent.Model != null ? SubagentModel.Native : SubagentModel.Parent;
                draft.NativeModel = agent.Model ?? "";
                draft.VeluneModel = agent.VeluneModel ?? "";
                draft.Effort = agent.Effort ?? "";
                draft.Tools = string.Join(", ", agent.Tools);
                draft.Skills = [.. agent.Skills];
                break;
        }
        return draft;
    }

    void SetTransport(TemplateMcpTransport transport)
    {
        switch (transport)
        {
            case TemplateMcpTransport.Stdio stdio:
                Http = false;
                Command = stdio.Command;
                Args = string.Join("\n", stdio.Args);
                Cwd = stdio.Cwd ?? "";
                Env = [.. stdio.Env.OrderBy(entry => entry.Key).Select(entry => new Pair { Key = entry.Key, Value = entry.Value })];
                break;
            case TemplateMcpTransport.Http http:
                Http = true;
                Url = http.Url;
                Headers = [.. http.Headers.OrderBy(entry => entry.Key).Select(entry => new Pair { Key = entry.Key, Value = entry.Value })];
                break;
        }
    }

    public Draft Copy()
    {
        var copy = (Draft)MemberwiseClone();
        copy.Id = "";
        copy.Dirty = true;
        copy.Name = Kind == RuntimeResourceKind.UserInstructions ? L10n.Text("{value} 副本", Name) : Name + "-copy";
        copy.Env = [.. Env.Select(pair => new Pair { Key = pair.Key, Value = pair.Value })];
        copy.Headers = [.. Headers.Select(pair => new Pair { Key = pair.Key, Value = pair.Value })];
        copy.Skills = [.. Skills];
        return copy;
    }

    public ResourceTemplate Template() => new(Id, Name.Trim(), Kind switch
    {
        RuntimeResourceKind.UserInstructions => new ResourceTemplateContent.Instructions(Body),
        RuntimeResourceKind.Skills => new ResourceTemplateContent.Skill(
            [new TemplateSkillFile(SkillEntry, Encoding.UTF8.GetBytes(Body), EntryExecutable), .. Files]),
        RuntimeResourceKind.McpServers => new ResourceTemplateContent.Mcp(Transport(), TimeoutSeconds()),
        RuntimeResourceKind.PathRules => new ResourceTemplateContent.PathRule(Pattern, Body),
        RuntimeResourceKind.OutputStyles => new ResourceTemplateContent.OutputStyle(Body),
        RuntimeResourceKind.CommandPolicies => new ResourceTemplateContent.CommandPolicy(Body),
        RuntimeResourceKind.Commands => new ResourceTemplateContent.Command(Description, ArgumentHint.Length == 0 ? null : ArgumentHint, Body),
        RuntimeResourceKind.Hooks => new ResourceTemplateContent.Hook(new CommandHook(
            HookEvent, VeluneBindingsMethods.ResourceHookUsesMatcher(HookEvent) && HookMatcher.Length > 0 ? HookMatcher : null,
            Body, TimeoutSeconds())),
        _ => new ResourceTemplateContent.Subagent(
            Description,
            Instructions,
            Model == SubagentModel.Native ? Required(NativeModel, L10n.Text("原生模型 ID")) : null,
            Model == SubagentModel.Velune ? Required(VeluneModel, L10n.Text("Velune 模型")) : null,
            [.. Tools.Split([',', '，', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)],
            Effort.Length > 0 ? Effort : null,
            [.. Skills]),
    });

    static string Required(string value, string what) =>
        value.Trim() is { Length: > 0 } given ? given : throw new FormatException(L10n.Text("请填写{value}。", what));

    TemplateMcpTransport Transport() => Http
        ? new TemplateMcpTransport.Http(Required(Url, "URL"), Map(Headers, L10n.Text("请求头")))
        : new TemplateMcpTransport.Stdio(
            Required(Command, L10n.Text("命令")),
            [.. Args.Split('\n').Select(arg => arg.TrimEnd('\r')).Where(arg => arg.Length > 0)],
            Map(Env, L10n.Text("环境变量")),
            Cwd.Trim().Length > 0 ? Cwd.Trim() : null);

    static Dictionary<string, string> Map(List<Pair> pairs, string what)
    {
        var map = new Dictionary<string, string>();
        foreach (var pair in pairs.Where(pair => pair.Key.Trim().Length > 0 || pair.Value.Length > 0))
        {
            var key = pair.Key.Trim();
            if (key.Length == 0)
            {
                throw new FormatException(L10n.Text("{value}的名称不能为空。", what));
            }
            if (!map.TryAdd(key, pair.Value))
            {
                throw new FormatException(L10n.Text("{0}“{1}”重复。", what, key));
            }
        }
        return map;
    }

    uint? TimeoutSeconds() => Timeout.Trim() switch
    {
        "" => null,
        var text when uint.TryParse(text, out var seconds) && seconds > 0 => seconds,
        _ => throw new FormatException(L10n.Text("超时须为正整数秒。")),
    };

    public string McpJson()
    {
        var server = new JsonObject();
        if (Http)
        {
            server["type"] = "http";
            server["url"] = Url;
            server["headers"] = Object(Headers);
        }
        else
        {
            server["command"] = Command;
            server["args"] = new JsonArray([.. Args.Split('\n').Select(arg => arg.TrimEnd('\r')).Where(arg => arg.Length > 0).Select(arg => (JsonNode?)JsonValue.Create(arg))]);
            server["env"] = Object(Env);
            if (Cwd.Trim().Length > 0)
            {
                server["cwd"] = Cwd.Trim();
            }
        }
        return server.ToJsonString(new JsonSerializerOptions { WriteIndented = true, Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping });

        static JsonObject Object(List<Pair> pairs)
        {
            var map = new JsonObject();
            foreach (var pair in pairs.Where(pair => pair.Key.Trim().Length > 0))
            {
                map[pair.Key.Trim()] = pair.Value;
            }
            return map;
        }
    }

    public (string? Error, string[] Ignored) ReadMcpJson(string text)
    {
        JsonObject? server;
        string? name = null;
        try
        {
            server = JsonNode.Parse(text) as JsonObject;
        }
        catch (JsonException failure)
        {
            return (L10n.Text("JSON 无法解析：{value}", failure.Message), []);
        }
        if (server?["mcpServers"] is JsonObject servers)
        {
            server = servers;
        }
        if (server != null && !server.ContainsKey("command") && !server.ContainsKey("url") && server.Count == 1 && server.First().Value is JsonObject only)
        {
            name = server.First().Key;
            server = only;
        }
        if (server == null)
        {
            return (L10n.Text("需要一个 MCP 服务器的 JSON 对象。"), []);
        }
        try
        {
            var ignored = new List<string>();
            if (server["url"] is JsonNode url)
            {
                Http = true;
                Url = url.GetValue<string>();
                Headers = Pairs(server["headers"]);
                ignored.AddRange(server.Select(entry => entry.Key).Where(key => key is not ("url" or "headers" or "type")));
            }
            else if (server["command"] is JsonNode command)
            {
                Http = false;
                Command = command.GetValue<string>();
                Args = string.Join("\n", (server["args"] as JsonArray ?? []).Select(arg => arg!.GetValue<string>()));
                Env = Pairs(server["env"]);
                Cwd = server["cwd"]?.GetValue<string>() ?? "";
                ignored.AddRange(server.Select(entry => entry.Key).Where(key => key is not ("command" or "args" or "env" or "cwd" or "type")));
            }
            else
            {
                return (L10n.Text("缺少 command 或 url。"), []);
            }
            if (name != null && Name.Trim().Length == 0)
            {
                Name = name;
            }
            return (null, [.. ignored]);
        }
        catch (Exception failure) when (failure is InvalidOperationException or FormatException)
        {
            return (L10n.Text("字段的类型不对：{value}", failure.Message), []);
        }

        static List<Pair> Pairs(JsonNode? node) =>
            node is JsonObject map ? [.. map.Select(entry => new Pair { Key = entry.Key, Value = entry.Value?.GetValue<string>() ?? "" })] : [];
    }
}

static class Library
{
    public static readonly Dictionary<string, Draft> Drafts = [];
    static int created;

    public static string Add(Draft draft)
    {
        var key = draft.Id.Length > 0 ? draft.Id : "new " + ++created;
        Drafts[key] = draft;
        return key;
    }

    public static IReadOnlyList<string> Unsaved => Drafts.Values.Where(draft => draft.Dirty)
        .Select(draft => draft.Name.Trim() is { Length: > 0 } name ? name : L10n.Text("未命名")).ToArray();
}
