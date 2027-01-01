using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.Windows.Storage.Pickers;

namespace Velune;

static partial class Native
{
    [LibraryImport("user32.dll")]
    private static partial uint GetDpiForWindow(nint window);

    [StructLayout(LayoutKind.Sequential)]
    struct Point
    {
        public int X;
        public int Y;
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetCursorPos(out Point point);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static unsafe partial bool SetWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nuint, nint> procedure, nuint id, nuint data);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static unsafe partial bool RemoveWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nuint, nint> procedure, nuint id);

    [LibraryImport("comctl32.dll")]
    private static partial nint DefSubclassProc(nint window, uint message, nint wParam, nint lParam);

    [LibraryImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    private static partial nint SetWindowLongPtr(nint window, int index, nint value);

    [StructLayout(LayoutKind.Sequential)]
    struct FlashInfo
    {
        public uint Size;
        public nint Window;
        public uint Flags;
        public uint Count;
        public uint Timeout;
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool FlashWindowEx(ref FlashInfo info);

    const uint FlashTrayUntilForeground = 0x2 | 0xC;

    const uint ExitSizeMove = 0x0232;
    const int OwnerIndex = -8;

    static readonly Dictionary<nint, Action> movedWindows = [];

    static nint Handle(Window window) => WinRT.Interop.WindowNative.GetWindowHandle(window);

    public static void Flash(Window window)
    {
        var info = new FlashInfo { Size = (uint)Marshal.SizeOf<FlashInfo>(), Window = Handle(window), Flags = FlashTrayUntilForeground };
        FlashWindowEx(ref info);
    }

    public static void SetOwner(Window window, Window owner) => SetWindowLongPtr(Handle(window), OwnerIndex, Handle(owner));

    public static unsafe void OnMoved(Window window, Action done)
    {
        var handle = Handle(window);
        movedWindows[handle] = done;
        SetWindowSubclass(handle, &Subclass, 1, 0);
    }

    public static unsafe void ForgetMoved(Window window)
    {
        var handle = Handle(window);
        if (movedWindows.Remove(handle))
        {
            RemoveWindowSubclass(handle, &Subclass, 1);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    static nint Subclass(nint window, uint message, nint wParam, nint lParam, nuint id, nuint data)
    {
        if (message == ExitSizeMove && movedWindows.TryGetValue(window, out var done))
        {
            done();
        }
        return DefSubclassProc(window, message, wParam, lParam);
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool RegisterHotKey(nint window, int id, uint modifiers, uint key);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UnregisterHotKey(nint window, int id);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetForegroundWindow(nint window);

    const uint HotKeyMessage = 0x0312;
    const uint NoRepeat = 0x4000;
    static nint hotKeyWindow;
    static int hotKeyCount;
    static Action<int>? hotKeyPressed;

    public static unsafe List<int> SetHotKeys(Window? window, IReadOnlyList<Shortcut> keys, Action<int> pressed)
    {
        if (hotKeyWindow != 0)
        {
            for (var i = 0; i < hotKeyCount; i++)
            {
                UnregisterHotKey(hotKeyWindow, i + 1);
            }
            RemoveWindowSubclass(hotKeyWindow, &HotKeySubclass, 2);
            hotKeyWindow = 0;
            hotKeyCount = 0;
        }
        var failed = new List<int>();
        if (window == null || keys.Count == 0)
        {
            return failed;
        }
        hotKeyPressed = pressed;
        hotKeyWindow = Handle(window);
        hotKeyCount = keys.Count;
        SetWindowSubclass(hotKeyWindow, &HotKeySubclass, 2, 0);
        for (var i = 0; i < keys.Count; i++)
        {
            var modifiers = keys[i].Modifiers;
            var flags = NoRepeat
                | (modifiers.HasFlag(Windows.System.VirtualKeyModifiers.Menu) ? 1u : 0)
                | (modifiers.HasFlag(Windows.System.VirtualKeyModifiers.Control) ? 2u : 0)
                | (modifiers.HasFlag(Windows.System.VirtualKeyModifiers.Shift) ? 4u : 0)
                | (modifiers.HasFlag(Windows.System.VirtualKeyModifiers.Windows) ? 8u : 0);
            if (!RegisterHotKey(hotKeyWindow, i + 1, flags, (uint)keys[i].Key))
            {
                failed.Add(i);
            }
        }
        return failed;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    static nint HotKeySubclass(nint window, uint message, nint wParam, nint lParam, nuint id, nuint data)
    {
        if (message == HotKeyMessage && wParam > 0)
        {
            hotKeyPressed?.Invoke((int)wParam - 1);
        }
        return DefSubclassProc(window, message, wParam, lParam);
    }

    public static void Foreground(Window window) => SetForegroundWindow(Handle(window));

    public static Windows.Graphics.PointInt32 Cursor() =>
        GetCursorPos(out var point) ? new(point.X, point.Y) : new(0, 0);

    public static double Scale(Window window) =>
        GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(window)) / 96.0;

    public static async Task<string?> PickFolder(Window window)
    {
        var picker = new FolderPicker(window.AppWindow.Id);
        return (await picker.PickSingleFolderAsync())?.Path;
    }

    public static async Task<string?> PickFile(Window window)
    {
        var picker = new FileOpenPicker(window.AppWindow.Id);
        picker.FileTypeFilter.Add("*");
        return (await picker.PickSingleFileAsync())?.Path;
    }

    public static async Task<string[]> PickFiles(Window window)
    {
        var picker = new FileOpenPicker(window.AppWindow.Id);
        picker.FileTypeFilter.Add("*");
        return [.. (await picker.PickMultipleFilesAsync()).Select(file => file.Path)];
    }
}
