using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace Velune;

enum Command
{
    NewConversation,
    NewTab,
    ReopenClosedTab,
    NewWindow,
    CloseTab,
    CloseWindow,
    SplitRight,
    SplitDown,
    PreviousPane,
    NextPane,
    PreviousTab,
    NextTab,
    Back,
    Forward,
    ToggleLeft,
    ToggleRight,
    ToggleBottom,
    EditorOnly,
    ShowList,
    ShowOutline,
    FocusComposer,
    ShowLinked,
    FindConversation,
    Rename,
    Settings,
    Problems,
    Analytics,
    Library,
    CompactContext,
    CommandPalette,
    OpenConversation,
    NextAttention,
    FocusTranscript,
    ShortcutHelp,
    Attach,
    ChooseRuntime,
    ChooseModel,
    ChooseEffort,
    ChoosePermission,
    Continue,
    Stop,
    GlobalShow,
    GlobalNewConversation,
    ArchivedConversations,
}

enum SendMode
{
    Enter,
    CtrlEnter,
}

readonly record struct Shortcut(VirtualKeyModifiers Modifiers, VirtualKey Key)
{
    public override string ToString()
    {
        var parts = new List<string>();
        if (Modifiers.HasFlag(VirtualKeyModifiers.Control))
        {
            parts.Add("Ctrl");
        }
        if (Modifiers.HasFlag(VirtualKeyModifiers.Menu))
        {
            parts.Add("Alt");
        }
        if (Modifiers.HasFlag(VirtualKeyModifiers.Shift))
        {
            parts.Add("Shift");
        }
        if (Modifiers.HasFlag(VirtualKeyModifiers.Windows))
        {
            parts.Add("Win");
        }
        parts.Add(Key switch
        {
            (VirtualKey)188 => ",",
            (VirtualKey)191 => "/",
            (VirtualKey)219 => "[",
            (VirtualKey)220 => "\\",
            (VirtualKey)221 => "]",
            VirtualKey.Left => "←",
            VirtualKey.Right => "→",
            >= VirtualKey.Number0 and <= VirtualKey.Number9 => ((int)Key - (int)VirtualKey.Number0).ToString(),
            _ => Key.ToString(),
        });
        return string.Join("+", parts);
    }
}

sealed class Commands
{
    const VirtualKeyModifiers Ctrl = VirtualKeyModifiers.Control;
    const VirtualKeyModifiers Shift = VirtualKeyModifiers.Shift;
    const VirtualKeyModifiers Alt = VirtualKeyModifiers.Menu;

    public static readonly IReadOnlyDictionary<Command, (string Name, string English, Shortcut? Default)> Table = new Dictionary<Command, (string, string, Shortcut?)>
    {
        [Command.NewConversation] = (L10n.Text("新建会话"), "New Conversation", new(Ctrl, VirtualKey.N)),
        [Command.NewTab] = (L10n.Text("新建标签页"), "New Tab", new(Ctrl, VirtualKey.T)),
        [Command.ReopenClosedTab] = (L10n.Text("重新打开关闭的标签页"), "Reopen Closed Tab", new(Ctrl | Shift, VirtualKey.T)),
        [Command.NewWindow] = (L10n.Text("新建窗口"), "New Window", new(Ctrl | Shift, VirtualKey.N)),
        [Command.CloseTab] = (L10n.Text("关闭标签页"), "Close Tab", new(Ctrl, VirtualKey.W)),
        [Command.CloseWindow] = (L10n.Text("关闭窗口"), "Close Window", new(Ctrl | Shift, VirtualKey.W)),
        [Command.SplitRight] = (L10n.Text("向右拆分"), "Split Right", new(Ctrl, (VirtualKey)220)),
        [Command.SplitDown] = (L10n.Text("向下拆分"), "Split Down", new(Ctrl | Shift, (VirtualKey)220)),
        [Command.PreviousPane] = (L10n.Text("上一个分屏"), "Previous Pane", new(Ctrl, (VirtualKey)219)),
        [Command.NextPane] = (L10n.Text("下一个分屏"), "Next Pane", new(Ctrl, (VirtualKey)221)),
        [Command.PreviousTab] = (L10n.Text("上一个标签页"), "Previous Tab", new(Ctrl | Shift, VirtualKey.Tab)),
        [Command.NextTab] = (L10n.Text("下一个标签页"), "Next Tab", new(Ctrl, VirtualKey.Tab)),
        [Command.Back] = (L10n.Text("后退"), "Back", new(Alt, VirtualKey.Left)),
        [Command.Forward] = (L10n.Text("前进"), "Forward", new(Alt, VirtualKey.Right)),
        [Command.ToggleLeft] = (L10n.Text("显示／隐藏左侧区域"), "Toggle Left Area", new(Ctrl, VirtualKey.B)),
        [Command.ToggleRight] = (L10n.Text("显示／隐藏右侧区域"), "Toggle Right Area", new(Ctrl | Alt, VirtualKey.B)),
        [Command.ToggleBottom] = (L10n.Text("显示／隐藏底部区域"), "Toggle Bottom Area", new(Ctrl, VirtualKey.J)),
        [Command.EditorOnly] = (L10n.Text("只显示编辑区"), "Editor Only", new(Ctrl | Shift, VirtualKey.E)),
        [Command.ShowList] = (L10n.Text("显示／隐藏会话列表"), "Toggle Conversation List", new(Ctrl, VirtualKey.Number1)),
        [Command.ShowOutline] = (L10n.Text("显示／隐藏会话大纲"), "Toggle Outline", new(Ctrl, VirtualKey.Number2)),
        [Command.FocusComposer] = (L10n.Text("转到输入区"), "Go to Composer", new(Ctrl, VirtualKey.Number3)),
        [Command.ShowLinked] = (L10n.Text("显示／隐藏关联代理"), "Toggle Linked Agents", new(Ctrl, VirtualKey.Number4)),
        [Command.FindConversation] = (L10n.Text("搜索会话"), "Find Conversation", new(Ctrl, VirtualKey.F)),
        [Command.Rename] = (L10n.Text("重命名会话"), "Rename Conversation", new(VirtualKeyModifiers.None, VirtualKey.F2)),
        [Command.Settings] = (L10n.Text("设置"), "Settings", new(Ctrl, (VirtualKey)188)),
        [Command.Problems] = (L10n.Text("问题"), "Problems", new(Ctrl | Shift, VirtualKey.M)),
        [Command.Analytics] = (L10n.Text("分析"), "Analytics", null),
        [Command.ArchivedConversations] = (L10n.Text("已归档会话"), "Archived Conversations", null),
        [Command.Library] = (L10n.Text("资源库"), "Resource Library", null),
        [Command.CommandPalette] = (L10n.Text("命令面板"), "Command Palette", new(Ctrl, VirtualKey.K)),
        [Command.OpenConversation] = (L10n.Text("打开会话…"), "Open Conversation", new(Ctrl, VirtualKey.P)),
        [Command.NextAttention] = (L10n.Text("转到待处理的会话"), "Go to Next Conversation Needing Attention", new(Ctrl | Shift, VirtualKey.A)),
        [Command.FocusTranscript] = (L10n.Text("转到消息"), "Go to Messages", new(Ctrl, VirtualKey.Number0)),
        [Command.ShortcutHelp] = (L10n.Text("快捷键速查"), "Keyboard Shortcuts", new(Ctrl, (VirtualKey)191)),
        [Command.Attach] = (L10n.Text("添加附件…"), "Attach Files", new(Ctrl, VirtualKey.O)),
        [Command.ChooseRuntime] = (L10n.Text("选择代理…"), "Choose Agent", new(Ctrl | Shift, VirtualKey.R)),
        [Command.ChooseModel] = (L10n.Text("选择模型…"), "Choose Model", new(Ctrl | Shift, VirtualKey.O)),
        [Command.ChooseEffort] = (L10n.Text("选择推理强度…"), "Choose Reasoning Effort", new(Ctrl | Shift, VirtualKey.I)),
        [Command.ChoosePermission] = (L10n.Text("选择权限模式…"), "Choose Permission Mode", new(Ctrl | Shift, VirtualKey.P)),
        [Command.Continue] = (L10n.Text("继续"), "Continue", null),
        [Command.Stop] = (L10n.Text("停止"), "Stop", null),
        [Command.GlobalShow] = (L10n.Text("显示 Velune（全局）"), "Show Velune (Global)", null),
        [Command.GlobalNewConversation] = (L10n.Text("新建会话（全局）"), "New Conversation (Global)", null),
        [Command.CompactContext] = (L10n.Text("压缩上下文"), "Compact Context", null),
    };

    static readonly IReadOnlyDictionary<Command, string[]> Keywords = new Dictionary<Command, string[]>
    {
        [Command.NewConversation] = ["chat", "session"],
        [Command.OpenConversation] = ["quick open", "switch conversation", "切换会话"],
        [Command.FindConversation] = ["search", "filter", "搜索"],
        [Command.Stop] = ["cancel", "interrupt", "abort", "force end", "中断", "取消"],
        [Command.Continue] = ["resume", "retry", "重试"],
        [Command.Attach] = ["attachment", "upload", "file", "image", "文件", "图片"],
        [Command.ChooseRuntime] = ["switch runtime", "agent", "harness", "切换代理"],
        [Command.ChooseModel] = ["switch model", "llm", "切换模型"],
        [Command.ChooseEffort] = ["reasoning", "thinking", "切换推理强度", "思考"],
        [Command.ChoosePermission] = ["approval", "sandbox", "切换权限", "审批"],
        [Command.NextAttention] = ["pending", "waiting", "approval", "unread", "待处理", "未读"],
        [Command.SplitRight] = ["pane", "分屏"],
        [Command.SplitDown] = ["pane", "分屏"],
        [Command.NextPane] = ["split", "分屏"],
        [Command.PreviousPane] = ["split", "分屏"],
        [Command.CommandPalette] = ["commands"],
        [Command.FocusTranscript] = ["transcript", "消息列表"],
        [Command.ShowList] = ["sidebar", "侧栏"],
        [Command.FocusComposer] = ["input", "prompt", "输入框"],
        [Command.ShowLinked] = ["subagent", "子代理"],
        [Command.EditorOnly] = ["zen", "maximize", "专注"],
        [Command.Problems] = ["errors", "diagnostics", "issues", "错误"],
        [Command.ShortcutHelp] = ["keys", "keybindings", "cheat sheet", "help", "快捷键"],
        [Command.Settings] = ["preferences", "options", "选项"],
        [Command.Analytics] = ["usage", "tokens", "用量"],
        [Command.Library] = ["skills", "mcp", "instructions", "技能"],
    };

    public static readonly (string Name, Command Command)[] Slash =
    [
        ("model", Command.ChooseModel),
        ("effort", Command.ChooseEffort),
        ("permission", Command.ChoosePermission),
        ("runtime", Command.ChooseRuntime),
        ("new", Command.NewConversation),
        ("continue", Command.Continue),
        ("stop", Command.Stop),
        ("attach", Command.Attach),
        ("open", Command.OpenConversation),
        ("find", Command.FindConversation),
        ("commands", Command.CommandPalette),
        ("keys", Command.ShortcutHelp),
    ];

    public static string[] SearchTerms(Command command) =>
        [Table[command].English, .. Keywords.GetValueOrDefault(command, []), .. Slash.Where(entry => entry.Command == command).Select(entry => entry.Name)];

    public static bool IsGlobal(Command command) => command is Command.GlobalShow or Command.GlobalNewConversation;

    sealed record Keys(int Modifiers, int Key);

    sealed class Saved
    {
        public int Schema { get; set; } = 1;
        public Dictionary<Command, Keys?> Shortcuts { get; set; } = [];
        public SendMode? SendMode { get; set; }
    }

    readonly string path;
    readonly Dictionary<Command, Shortcut?> changed = [];
    bool canWrite = true;

    public SendMode SendMode { get; private set; } = SendMode.Enter;

    public HashSet<Command> GlobalFailed { get; } = [];

    public event Action? Changed;

    public Commands(string home)
    {
        path = Path.Combine(home, "windows-shortcuts.json");
        if (!File.Exists(path)) return;
        try
        {
            using var document = JsonDocument.Parse(File.ReadAllText(path));
            if (document.RootElement.Deserialize<Saved>(LayoutStore.Options) is { Schema: 1 } saved
                && LayoutStore.HasOnlyKnownKeys(document.RootElement, JsonSerializer.SerializeToElement(saved, LayoutStore.Options)))
            {
                SendMode = saved.SendMode ?? SendMode.Enter;
                foreach (var (command, keys) in saved.Shortcuts.Where(entry => Table.ContainsKey(entry.Key)))
                {
                    changed[command] = keys is { } set ? new Shortcut((VirtualKeyModifiers)set.Modifiers, (VirtualKey)set.Key) : null;
                }
            }
            else canWrite = false;
        }
        catch (Exception failure) when (failure is IOException or UnauthorizedAccessException or JsonException or NotSupportedException)
        {
            canWrite = false;
        }
    }

    public Shortcut? Bound(Command command) => changed.TryGetValue(command, out var shortcut) ? shortcut : Table[command].Default;

    public bool IsChanged(Command command) => changed.ContainsKey(command);

    public void SetSendMode(SendMode mode)
    {
        SendMode = mode;
        Write();
    }

    public string SendKey => SendMode == SendMode.Enter ? "Enter" : "Ctrl+Enter";
    public string SteerKey => SendMode == SendMode.Enter ? "Ctrl+Enter" : "Ctrl+Shift+Enter";
    public string NewLineKey => SendMode == SendMode.Enter ? "Shift+Enter" : "Enter";

    public string Shortcut(Command command) => Bound(command)?.ToString() ?? "";

    public string? Bind(Command command, Shortcut? shortcut)
    {
        if (shortcut is { } keys)
        {
            var modified = keys.Modifiers.HasFlag(VirtualKeyModifiers.Control) || keys.Modifiers.HasFlag(VirtualKeyModifiers.Menu);
            if (!modified && keys.Key is not (>= VirtualKey.F1 and <= VirtualKey.F12))
            {
                return L10n.Text("需要带 Ctrl 或 Alt，或使用 F1–F12。");
            }
            if (Reserved(keys) is { } owner)
            {
                return L10n.Text("{0} 已用于{1}。", keys, owner);
            }
            if (Table.Keys.Where(other => other != command && Bound(other) == keys).Select(other => (Command?)other).FirstOrDefault() is { } taken)
            {
                return L10n.Text("{0} 已用于“{1}”。", keys, Table[taken].Name);
            }
        }
        if (shortcut == Table[command].Default)
        {
            changed.Remove(command);
        }
        else
        {
            changed[command] = shortcut;
        }
        Write();
        return null;
    }

    static string? Reserved(Shortcut keys)
    {
        const VirtualKeyModifiers control = VirtualKeyModifiers.Control;
        return (keys.Modifiers, keys.Key) switch
        {
            (control, VirtualKey.Enter) => L10n.Text("输入框的发送与插入本轮"),
            (control | VirtualKeyModifiers.Shift, VirtualKey.Enter) => L10n.Text("输入框的插入本轮"),
            (VirtualKeyModifiers.Menu, VirtualKey.Up) => L10n.Text("输入框的编辑最后一条排队消息"),
            (control, VirtualKey.Back) => L10n.Text("审批卡片的取消请求与文字编辑"),
            (control, VirtualKey.C or VirtualKey.V or VirtualKey.X or VirtualKey.A or VirtualKey.Z or VirtualKey.Y) => L10n.Text("文字编辑"),
            (VirtualKeyModifiers.Menu, VirtualKey.F4) => L10n.Text("Windows 关闭窗口"),
            (control, VirtualKey.F4) => L10n.Text("标签栏关闭标签"),
            _ => null,
        };
    }

    public void Reset(Command command)
    {
        changed.Remove(command);
        Write();
    }

    public void ResetAll()
    {
        changed.Clear();
        Write();
    }

    void Write()
    {
        if (!canWrite) return;
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            var saved = new Saved
            {
                Shortcuts = changed.ToDictionary(entry => entry.Key, entry => entry.Value is { } keys ? new Keys((int)keys.Modifiers, (int)keys.Key) : null),
                SendMode = SendMode == SendMode.Enter ? null : SendMode,
            };
            var temporary = path + ".tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(saved, LayoutStore.Options));
            File.Move(temporary, path, true);
        }
        catch (Exception failure) when (failure is IOException or UnauthorizedAccessException)
        {
        }
        Changed?.Invoke();
    }

    public void Install(UIElement root, Action<Command> run)
    {
        root.KeyboardAcceleratorPlacementMode = KeyboardAcceleratorPlacementMode.Hidden;
        root.KeyboardAccelerators.Clear();
        foreach (var command in Table.Keys.Where(command => !IsGlobal(command)))
        {
            if (Bound(command) is not { } keys)
            {
                continue;
            }
            var accelerator = new KeyboardAccelerator { Key = keys.Key, Modifiers = keys.Modifiers };
            accelerator.Invoked += (_, e) =>
            {
                e.Handled = true;
                run(command);
            };
            root.KeyboardAccelerators.Add(accelerator);
        }
    }
}
