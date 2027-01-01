using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.UI.Dispatching;

namespace Velune;


enum Area { Left, Right, Bottom }

enum Tool { List, Outline, Composer, Linked }

enum Place { Dock, Floating, Window, Button, InPane }

sealed record Bounds(int X, int Y, int Width, int Height);

sealed class ToolState
{
    public Place Place { get; set; }
    public Area Area { get; set; }
    public bool Shown { get; set; } = true;
    public double Share { get; set; } = 1;
    public Bounds? Bounds { get; set; }
}

sealed class AreaState
{
    public double Size { get; set; }
    public bool Collapsed { get; set; }
}

sealed class ToolLayout
{
    public const double SideSize = 280;
    public const double BottomSize = 200;

    public Dictionary<Tool, ToolState> Tools { get; set; } = [];
    public Dictionary<Area, AreaState> Areas { get; set; } = [];
    public List<Area>? EditorOnly { get; set; }

    public static ToolLayout Default() => new()
    {
        Tools = new()
        {
            [Tool.List] = new ToolState { Place = Place.Dock, Area = Area.Left },
            [Tool.Outline] = new ToolState { Place = Place.Button, Area = Area.Right },
            [Tool.Composer] = new ToolState { Place = Place.InPane, Area = Area.Bottom },
            [Tool.Linked] = new ToolState { Place = Place.Button, Area = Area.Right },
        },
        Areas = new()
        {
            [Area.Left] = new AreaState { Size = SideSize },
            [Area.Right] = new AreaState { Size = SideSize, Collapsed = true },
            [Area.Bottom] = new AreaState { Size = BottomSize, Collapsed = true },
        },
    };

    public ToolLayout Complete()
    {
        var defaults = Default();
        foreach (var (tool, state) in defaults.Tools)
        {
            Tools.TryAdd(tool, state);
        }
        foreach (var (area, state) in defaults.Areas)
        {
            Areas.TryAdd(area, state);
        }
        return this;
    }

    public ToolLayout Copy() => JsonSerializer.Deserialize<ToolLayout>(JsonSerializer.Serialize(this, LayoutStore.Options), LayoutStore.Options)!.Complete();

    public static Tool Usual(Area area) => area switch
    {
        Area.Left => Tool.List,
        Area.Right => Tool.Outline,
        _ => Tool.Composer,
    };

    public bool Docked(Tool tool, Area area) => Tools[tool] is { Place: Place.Dock, Shown: true } state && state.Area == area;

    public bool Visible(Tool tool) => Tools[tool] is { Place: Place.Dock, Shown: true } state && !Areas[state.Area].Collapsed;

    public List<Tool> InArea(Area area) => [.. Enum.GetValues<Tool>().Where(tool => Docked(tool, area))];
}

sealed record TabState(string RuntimeId, string ConversationId, string Title,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] Guid? DraftId = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Project = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? DraftDirectory = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? DraftDirectoryEnvironment = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? DraftDirectoryRuntime = null)
{
    public Target Restore() => ConversationId.Length == 0
        ? Target.Draft(RuntimeId, DraftId) with {
            Project = Project, DraftDirectory = DraftDirectory, DraftDirectoryEnvironment = DraftDirectoryEnvironment,
            DraftDirectoryRuntime = DraftDirectoryRuntime,
        } : new Target(RuntimeId, ConversationId, Title);
}

[JsonPolymorphic(TypeDiscriminatorPropertyName = "kind")]
[JsonDerivedType(typeof(PaneState), "pane")]
[JsonDerivedType(typeof(SplitState), "split")]
abstract class EditorState;

sealed class PaneState : EditorState
{
    public List<TabState> Tabs { get; set; } = [];
    public int Selected { get; set; }
}

sealed class SplitState : EditorState
{
    public bool Vertical { get; set; }
    public List<EditorState> Children { get; set; } = [];
    public List<double> Ratios { get; set; } = [];
}

sealed class WindowState
{
    public string Device { get; set; } = "";
    public Bounds? Bounds { get; set; }
    public bool Maximized { get; set; }
    public bool Pinned { get; set; }
    public EditorState Editor { get; set; } = new PaneState();
    public int Focus { get; set; }
    public ToolLayout Tools { get; set; } = ToolLayout.Default();
    public bool Conversation { get; set; }
}

sealed class SavedLayout
{
    public const int CurrentSchema = 1;
    public int Schema { get; set; } = CurrentSchema;
    public ToolLayout Tools { get; set; } = ToolLayout.Default();
    public List<WindowState> Windows { get; set; } = [];

    public bool AssignDraftIdentities()
    {
        var panes = Windows.SelectMany(window => Panes(window.Editor).Select(pane => (window.Device, Pane: pane))).ToList();
        var recovered = panes.Where(entry => entry.Pane.Tabs.Any(tab => tab.DraftId == Guid.Empty))
            .Select(entry => entry.Device).ToHashSet(StringComparer.Ordinal);
        var changed = false;
        foreach (var (device, pane) in panes)
        {
            for (var index = 0; index < pane.Tabs.Count; index++)
            {
                var tab = pane.Tabs[index];
                if (tab.ConversationId.Length != 0 || tab.DraftId.HasValue) continue;
                pane.Tabs[index] = tab with { DraftId = recovered.Add(device) ? Guid.Empty : Guid.NewGuid() };
                changed = true;
            }
        }
        return changed;
    }

    static IEnumerable<PaneState> Panes(EditorState node) => node switch
    {
        PaneState pane => [pane],
        SplitState split => split.Children.SelectMany(Panes),
        _ => [],
    };
}

sealed class LayoutStore(string home, DispatcherQueue dispatcher)
{
    public static readonly JsonSerializerOptions Options = new()
    {
        WriteIndented = true,
        Converters = { new JsonStringEnumConverter(JsonNamingPolicy.CamelCase) },
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    public static bool HasOnlyKnownKeys(JsonElement source, JsonElement current)
    {
        if (source.ValueKind == JsonValueKind.Object && current.ValueKind == JsonValueKind.Object)
        {
            foreach (var property in source.EnumerateObject())
            {
                if (!current.TryGetProperty(property.Name, out var known) || !HasOnlyKnownKeys(property.Value, known)) return false;
            }
        }
        else if (source.ValueKind == JsonValueKind.Array && current.ValueKind == JsonValueKind.Array)
        {
            var left = source.EnumerateArray().ToArray();
            var right = current.EnumerateArray().ToArray();
            if (left.Length != right.Length) return false;
            for (var index = 0; index < left.Length; index++)
            {
                if (!HasOnlyKnownKeys(left[index], right[index])) return false;
            }
        }
        return true;
    }

    readonly string path = Path.Combine(home, "windows-layout.json");
    DispatcherQueueTimer? timer;
    bool canWrite = true;

    public SavedLayout Read()
    {
        if (!File.Exists(path)) return new SavedLayout();
        try
        {
            using var document = JsonDocument.Parse(File.ReadAllText(path));
            var saved = document.RootElement.Deserialize<SavedLayout>(Options);
            if (saved is { Schema: SavedLayout.CurrentSchema }
                && HasOnlyKnownKeys(document.RootElement, JsonSerializer.SerializeToElement(saved, Options)))
            {
                saved.Tools.Complete();
                foreach (var window in saved.Windows)
                {
                    window.Tools.Complete();
                }
                if (saved.AssignDraftIdentities())
                {
                    var backup = path + ".pre-draft-identity";
                    if (!File.Exists(backup)) File.Copy(path, backup);
                    Write(saved);
                }
                return saved;
            }
            canWrite = false;
        }
        catch (Exception failure) when (failure is IOException or UnauthorizedAccessException or JsonException or NotSupportedException)
        {
            canWrite = false;
        }
        return new SavedLayout();
    }

    public void Save(Func<SavedLayout> layout)
    {
        if (!canWrite) return;
        if (timer == null)
        {
            timer = dispatcher.CreateTimer();
            timer.Interval = TimeSpan.FromSeconds(1);
            timer.IsRepeating = false;
            timer.Tick += (_, _) => Flush();
        }
        pending = layout;
        timer.Stop();
        timer.Start();
    }

    Func<SavedLayout>? pending;

    public bool Flush()
    {
        if (!canWrite)
        {
            Problems.Report(L10n.Text("保存窗口布局"), new InvalidOperationException(L10n.Text("窗口布局文件无法识别，原文件已保留，请先恢复布局。")));
            return false;
        }
        if (pending is not { } layout)
        {
            return true;
        }
        try
        {
            Write(layout());
            pending = null;
            return true;
        }
        catch (Exception failure) when (failure is IOException or UnauthorizedAccessException or JsonException or NotSupportedException)
        {
            Problems.Report(L10n.Text("保存窗口布局"), failure);
            return false;
        }
    }

    void Write(SavedLayout layout)
    {
        Directory.CreateDirectory(home);
        var temporary = path + ".tmp";
        File.WriteAllText(temporary, JsonSerializer.Serialize(layout, Options));
        File.Move(temporary, path, true);
    }
}
