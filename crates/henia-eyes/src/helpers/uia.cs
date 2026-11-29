// Henia's Windows eyes: a small UI Automation and window-capture helper, compiled once by
// Windows PowerShell (C# 5, .NET Framework) and kept running. It reads one JSON command per
// line on stdin and writes one JSON answer per line on stdout. The agent's text reaches it
// only as data inside those commands, never as code.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Automation;

public static class HeniaUia
{
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
    delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);

    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder sb, int max);
    [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr hwnd, uint cmd);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr hwnd, int index);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr hwnd, uint flags);
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint attach, uint to, bool on);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr hwnd, int attr, out RECT rect, int size);

    static readonly JavaScriptSerializer Json = new JavaScriptSerializer { MaxJsonLength = int.MaxValue, RecursionLimit = 512 };

    public static void Run()
    {
        // Per-monitor aware: boxes and shots are in the same physical pixels at any scaling.
        bool aware = SetProcessDpiAwarenessContext(new IntPtr(-4));
        var input = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false));
        var output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false));
        output.AutoFlush = true;
        string line;
        while ((line = input.ReadLine()) != null)
        {
            if (line.Trim().Length == 0) continue;
            object answer;
            try
            {
                var cmd = (Dictionary<string, object>)Json.DeserializeObject(line);
                answer = Dispatch(cmd, aware);
            }
            catch (Exception e)
            {
                var inner = e.InnerException ?? e;
                answer = new Dictionary<string, object> { { "error", inner.GetType().Name + ": " + inner.Message } };
            }
            output.WriteLine(Json.Serialize(answer));
        }
    }

    static string Str(Dictionary<string, object> c, string key) { object v; return c.TryGetValue(key, out v) && v != null ? v.ToString() : null; }
    static long Num(Dictionary<string, object> c, string key, long fallback) { object v; return c.TryGetValue(key, out v) && v != null ? Convert.ToInt64(v) : fallback; }
    static double Dbl(Dictionary<string, object> c, string key, double fallback) { object v; return c.TryGetValue(key, out v) && v != null ? Convert.ToDouble(v) : fallback; }
    static IntPtr Hwnd(Dictionary<string, object> c)
    {
        var h = new IntPtr(Num(c, "hwnd", 0));
        if (h == IntPtr.Zero || !IsWindow(h)) throw new InvalidOperationException("The window is gone.");
        return h;
    }

    static object Dispatch(Dictionary<string, object> c, bool aware)
    {
        switch (Str(c, "op"))
        {
            case "hello": return new Dictionary<string, object> { { "ok", true }, { "dpi_aware", aware } };
            case "windows": return Windows(Num(c, "pid", 0));
            case "frame": return Frame(Hwnd(c));
            case "tree": return Tree(Hwnd(c), (int)Num(c, "max", 4000));
            case "shot": return Shot(Hwnd(c), Str(c, "path"));
            case "resize": return Resize(Hwnd(c), (int)Num(c, "width", 0), (int)Num(c, "height", 0));
            case "restore": return Restore(Hwnd(c), c);
            case "invoke": return Invoke(Hwnd(c), Path(c));
            case "focus": return Focus(Hwnd(c), Path(c));
            case "click": return Click(Hwnd(c), (int)Num(c, "x", 0), (int)Num(c, "y", 0), Num(c, "double", 0) != 0);
            case "type": return TypeText(Hwnd(c), Str(c, "text") ?? "");
            case "key": return Key(Hwnd(c), (ushort)Num(c, "vk", 0), Mods(c));
            case "scroll": return Scroll(Hwnd(c), (int)Num(c, "x", 0), (int)Num(c, "y", 0), Dbl(c, "delta", 0));
            case "drag": return Drag(Hwnd(c), (int)Num(c, "x", 0), (int)Num(c, "y", 0), (int)Num(c, "x2", 0), (int)Num(c, "y2", 0), (int)Num(c, "ms", 300));
            case "secret": return Secret(Hwnd(c));
            case "system": return SystemInfo();
            case "close": PostMessage(Hwnd(c), 0x0010, IntPtr.Zero, IntPtr.Zero); return Ok();
            default: throw new ArgumentException("Unknown op.");
        }
    }

    static Dictionary<string, object> Ok() { return new Dictionary<string, object> { { "ok", true } }; }

    static int[] Path(Dictionary<string, object> c)
    {
        object v;
        if (!c.TryGetValue("path", out v) || v == null) return new int[0];
        var list = new List<int>();
        foreach (var x in (IEnumerable)v) list.Add(Convert.ToInt32(x));
        return list.ToArray();
    }

    static ushort[] Mods(Dictionary<string, object> c)
    {
        object v;
        var list = new List<ushort>();
        if (c.TryGetValue("mods", out v) && v != null) foreach (var x in (IEnumerable)v) list.Add(Convert.ToUInt16(x));
        return list.ToArray();
    }

    static string Title(IntPtr h)
    {
        int n = GetWindowTextLength(h);
        var sb = new StringBuilder(n + 1);
        GetWindowText(h, sb, sb.Capacity);
        return sb.ToString();
    }

    /// The visible part of a window: without the invisible resize borders of Windows 10/11.
    static RECT FrameRect(IntPtr h)
    {
        RECT r;
        if (DwmGetWindowAttribute(h, 9, out r, Marshal.SizeOf(typeof(RECT))) != 0) GetWindowRect(h, out r);
        return r;
    }

    static List<object> Windows(long onlyPid)
    {
        var list = new List<object>();
        EnumWindows(delegate (IntPtr h, IntPtr l)
        {
            if (!IsWindowVisible(h) || GetWindow(h, 4) != IntPtr.Zero) return true; // skip owned popups
            if ((GetWindowLong(h, -20) & 0x80) != 0) return true; // tool windows
            string title = Title(h);
            if (title.Length == 0) return true;
            uint pid;
            GetWindowThreadProcessId(h, out pid);
            if (onlyPid != 0 && pid != onlyPid) return true;
            string process = "";
            try { process = Process.GetProcessById((int)pid).ProcessName; } catch (Exception) { }
            RECT r = FrameRect(h);
            if (r.Right - r.Left < 2 || r.Bottom - r.Top < 2) return true;
            list.Add(new Dictionary<string, object> {
                { "hwnd", h.ToInt64() }, { "title", title }, { "pid", (long)pid }, { "process", process },
                { "x", r.Left }, { "y", r.Top }, { "w", r.Right - r.Left }, { "h", r.Bottom - r.Top },
                { "minimized", IsIconic(h) }, { "maximized", IsZoomed(h) }, { "foreground", GetForegroundWindow() == h } });
            return true;
        }, IntPtr.Zero);
        return list;
    }

    static Dictionary<string, object> Frame(IntPtr h)
    {
        RECT r = FrameRect(h);
        uint pid;
        GetWindowThreadProcessId(h, out pid);
        return new Dictionary<string, object> {
            { "title", Title(h) }, { "pid", (long)pid }, { "x", r.Left }, { "y", r.Top }, { "w", r.Right - r.Left }, { "h", r.Bottom - r.Top },
            { "dpi", (long)GetDpiForWindow(h) }, { "minimized", IsIconic(h) }, { "maximized", IsZoomed(h) } };
    }

    static readonly AutomationProperty[] Props = {
        AutomationElement.ControlTypeProperty, AutomationElement.NameProperty, AutomationElement.AutomationIdProperty,
        AutomationElement.ClassNameProperty, AutomationElement.FrameworkIdProperty, AutomationElement.BoundingRectangleProperty,
        AutomationElement.IsEnabledProperty, AutomationElement.HasKeyboardFocusProperty, AutomationElement.IsOffscreenProperty,
        AutomationElement.IsPasswordProperty, AutomationElement.IsKeyboardFocusableProperty,
        AutomationElement.IsInvokePatternAvailableProperty, AutomationElement.IsTogglePatternAvailableProperty,
        AutomationElement.IsSelectionItemPatternAvailableProperty, AutomationElement.IsExpandCollapsePatternAvailableProperty,
        AutomationElement.IsValuePatternAvailableProperty, AutomationElement.IsScrollPatternAvailableProperty,
        ValuePattern.ValueProperty, ValuePattern.IsReadOnlyProperty, TogglePattern.ToggleStateProperty,
        SelectionItemPattern.IsSelectedProperty, ScrollPattern.VerticallyScrollableProperty, ScrollPattern.HorizontallyScrollableProperty };

    static object Cached(AutomationElement e, AutomationProperty p)
    {
        object v = e.GetCachedPropertyValue(p, true);
        return v == AutomationElement.NotSupported ? null : v;
    }

    static Dictionary<string, object> Tree(IntPtr h, int max)
    {
        var cr = new CacheRequest();
        foreach (var p in Props) cr.Add(p);
        cr.TreeScope = TreeScope.Element | TreeScope.Descendants;
        cr.AutomationElementMode = AutomationElementMode.None;
        var watch = Stopwatch.StartNew();
        AutomationElement root = AutomationElement.FromHandle(h).GetUpdatedCache(cr);
        RECT f = FrameRect(h);
        var nodes = new List<object>();
        bool cut = false;
        var stack = new Stack<KeyValuePair<AutomationElement, int>>();
        stack.Push(new KeyValuePair<AutomationElement, int>(root, -1));
        while (stack.Count > 0)
        {
            var top = stack.Pop();
            if (nodes.Count >= max) { cut = true; break; }
            var e = top.Key;
            int index = nodes.Count;
            var n = new Dictionary<string, object>();
            n["parent"] = top.Value;
            var ct = (ControlType)Cached(e, AutomationElement.ControlTypeProperty);
            n["type"] = ct == null ? "" : ct.ProgrammaticName.Replace("ControlType.", "");
            n["name"] = Cached(e, AutomationElement.NameProperty) ?? "";
            n["id"] = Cached(e, AutomationElement.AutomationIdProperty) ?? "";
            n["class"] = Cached(e, AutomationElement.ClassNameProperty) ?? "";
            n["framework"] = Cached(e, AutomationElement.FrameworkIdProperty) ?? "";
            object rect = Cached(e, AutomationElement.BoundingRectangleProperty);
            if (rect is System.Windows.Rect && !((System.Windows.Rect)rect).IsEmpty)
            {
                var r = (System.Windows.Rect)rect;
                n["x"] = r.X - f.Left; n["y"] = r.Y - f.Top; n["w"] = r.Width; n["h"] = r.Height;
            }
            n["enabled"] = Cached(e, AutomationElement.IsEnabledProperty);
            n["focused"] = Cached(e, AutomationElement.HasKeyboardFocusProperty);
            n["offscreen"] = Cached(e, AutomationElement.IsOffscreenProperty);
            n["password"] = Cached(e, AutomationElement.IsPasswordProperty);
            n["focusable"] = Cached(e, AutomationElement.IsKeyboardFocusableProperty);
            n["invoke"] = Cached(e, AutomationElement.IsInvokePatternAvailableProperty);
            n["toggle"] = Cached(e, AutomationElement.IsTogglePatternAvailableProperty);
            n["select"] = Cached(e, AutomationElement.IsSelectionItemPatternAvailableProperty);
            n["expand"] = Cached(e, AutomationElement.IsExpandCollapsePatternAvailableProperty);
            n["scroll"] = Cached(e, AutomationElement.IsScrollPatternAvailableProperty);
            if (true.Equals(Cached(e, AutomationElement.IsValuePatternAvailableProperty)))
            {
                n["value"] = Cached(e, ValuePattern.ValueProperty);
                n["readonly"] = Cached(e, ValuePattern.IsReadOnlyProperty);
            }
            object toggled = Cached(e, TogglePattern.ToggleStateProperty);
            if (toggled != null) n["checked"] = toggled.ToString() == "On";
            object selected = Cached(e, SelectionItemPattern.IsSelectedProperty);
            if (selected != null) n["selected"] = selected;
            if (true.Equals(n["scroll"]))
                n["scrollable"] = true.Equals(Cached(e, ScrollPattern.VerticallyScrollableProperty)) || true.Equals(Cached(e, ScrollPattern.HorizontallyScrollableProperty));
            nodes.Add(n);
            var children = e.CachedChildren;
            for (int i = children.Count - 1; i >= 0; i--) stack.Push(new KeyValuePair<AutomationElement, int>(children[i], index));
        }
        return new Dictionary<string, object> {
            { "window", Frame(h) }, { "nodes", nodes }, { "cut", cut }, { "ms", watch.ElapsedMilliseconds } };
    }

    static Dictionary<string, object> Shot(IntPtr h, string path)
    {
        if (IsIconic(h)) { ShowWindow(h, 4); Thread.Sleep(300); } // SW_SHOWNOACTIVATE
        RECT w;
        GetWindowRect(h, out w);
        RECT f = FrameRect(h);
        int ww = w.Right - w.Left, wh = w.Bottom - w.Top;
        if (ww < 1 || wh < 1) throw new InvalidOperationException("The window has no size.");
        using (var full = new Bitmap(ww, wh, PixelFormat.Format32bppArgb))
        {
            using (var g = Graphics.FromImage(full))
            {
                IntPtr hdc = g.GetHdc();
                // PW_RENDERFULLCONTENT: WebView2, DirectX and layered windows render too.
                bool done = PrintWindow(h, hdc, 2);
                g.ReleaseHdc(hdc);
                if (!done) throw new InvalidOperationException("PrintWindow failed.");
            }
            int x = Math.Max(0, f.Left - w.Left), y = Math.Max(0, f.Top - w.Top);
            int cw = Math.Min(ww - x, f.Right - f.Left), ch = Math.Min(wh - y, f.Bottom - f.Top);
            using (var crop = full.Clone(new Rectangle(x, y, cw, ch), PixelFormat.Format24bppRgb))
                crop.Save(path, ImageFormat.Png);
            return new Dictionary<string, object> { { "w", cw }, { "h", ch }, { "x", f.Left }, { "y", f.Top } };
        }
    }

    static Dictionary<string, object> Resize(IntPtr h, int width, int height)
    {
        if (IsIconic(h) || IsZoomed(h)) { ShowWindow(h, 9); Thread.Sleep(200); } // SW_RESTORE
        RECT w, f;
        GetWindowRect(h, out w);
        f = FrameRect(h);
        int extraW = (w.Right - w.Left) - (f.Right - f.Left), extraH = (w.Bottom - w.Top) - (f.Bottom - f.Top);
        SetWindowPos(h, IntPtr.Zero, 0, 0, width + extraW, height + extraH, 0x0002 | 0x0004 | 0x0010); // NOMOVE NOZORDER NOACTIVATE
        Thread.Sleep(150);
        return Frame(h);
    }

    static Dictionary<string, object> Restore(IntPtr h, Dictionary<string, object> c)
    {
        if (Num(c, "maximized", 0) != 0) { ShowWindow(h, 3); return Frame(h); }
        if (IsIconic(h) || IsZoomed(h)) ShowWindow(h, 9);
        RECT w, f;
        GetWindowRect(h, out w);
        f = FrameRect(h);
        int extraW = (w.Right - w.Left) - (f.Right - f.Left), extraH = (w.Bottom - w.Top) - (f.Bottom - f.Top);
        int x = (int)Num(c, "x", f.Left) - (f.Left - w.Left), y = (int)Num(c, "y", f.Top) - (f.Top - w.Top);
        SetWindowPos(h, IntPtr.Zero, x, y, (int)Num(c, "width", 0) + extraW, (int)Num(c, "height", 0) + extraH, 0x0004 | 0x0010);
        return Frame(h);
    }

    static AutomationElement Walk(IntPtr h, int[] path)
    {
        var e = AutomationElement.FromHandle(h);
        var walker = TreeWalker.ControlViewWalker;
        foreach (int step in path)
        {
            var child = walker.GetFirstChild(e);
            for (int i = 0; i < step && child != null; i++) child = walker.GetNextSibling(child);
            if (child == null) throw new InvalidOperationException("The element is gone: look again.");
            e = child;
        }
        return e;
    }

    static object Pattern(AutomationElement e, AutomationPattern p)
    {
        object found;
        return e.TryGetCurrentPattern(p, out found) ? found : null;
    }

    /// Acts on an element through its own pattern, without the mouse. `how` says which one
    /// worked; nothing means the caller clicks with the mouse.
    static Dictionary<string, object> Invoke(IntPtr h, int[] path)
    {
        var e = Walk(h, path);
        string how = null;
        var invoke = Pattern(e, InvokePattern.Pattern) as InvokePattern;
        if (invoke != null) { invoke.Invoke(); how = "invoke"; }
        else
        {
            var toggle = Pattern(e, TogglePattern.Pattern) as TogglePattern;
            if (toggle != null) { toggle.Toggle(); how = "toggle"; }
            else
            {
                var item = Pattern(e, SelectionItemPattern.Pattern) as SelectionItemPattern;
                if (item != null) { item.Select(); how = "select"; }
                else
                {
                    var expand = Pattern(e, ExpandCollapsePattern.Pattern) as ExpandCollapsePattern;
                    if (expand != null)
                    {
                        if (expand.Current.ExpandCollapseState == ExpandCollapseState.Expanded) expand.Collapse(); else expand.Expand();
                        how = "expand";
                    }
                }
            }
        }
        return new Dictionary<string, object> { { "ok", how != null }, { "how", how } };
    }

    static Dictionary<string, object> Focus(IntPtr h, int[] path)
    {
        Front(h);
        Walk(h, path).SetFocus();
        return Ok();
    }

    /// Brings the window to the front for keyboard and mouse input. Windows lets a process
    /// take the foreground only right after its own input: a mouse move of nothing gives it
    /// that without a key (an Alt tap would open the app's menu keys), and joining the input
    /// of the window in front is the way left when that is not enough.
    static void Front(IntPtr h)
    {
        if (GetForegroundWindow() == h) return;
        if (IsIconic(h)) ShowWindow(h, 9);
        Send(new[] { Mouse(0x0001, 0, 0, 0) });
        SetForegroundWindow(h);
        if (GetForegroundWindow() != h)
        {
            uint ignored;
            uint front = GetWindowThreadProcessId(GetForegroundWindow(), out ignored);
            uint mine = GetCurrentThreadId();
            if (front != 0 && front != mine && AttachThreadInput(mine, front, true))
            {
                BringWindowToTop(h);
                SetForegroundWindow(h);
                AttachThreadInput(mine, front, false);
            }
        }
        Thread.Sleep(80);
    }

    static uint PidOf(IntPtr h) { uint pid; GetWindowThreadProcessId(h, out pid); return pid; }

    /// The window, or one of its own dialogs, is in front: else nothing is sent.
    static void Ensure(IntPtr h)
    {
        Front(h);
        IntPtr fg = GetForegroundWindow();
        if (fg != h && GetAncestor(fg, 3) != h && PidOf(fg) != PidOf(h))
            throw new InvalidOperationException("The app could not be brought to the front: nothing was sent.");
    }

    /// The point of the screen shows the app (not another window over it): else no click.
    static void EnsureAt(IntPtr h, int sx, int sy)
    {
        var p = new POINT { X = sx, Y = sy };
        IntPtr under = WindowFromPoint(p);
        if (under == IntPtr.Zero)
            throw new InvalidOperationException("No window is at that point: nothing was clicked.");
        IntPtr root = GetAncestor(under, 2);
        if (root != h && PidOf(under) != PidOf(h))
            throw new InvalidOperationException("Another window covers the app at that point: nothing was clicked.");
    }

    /// The keyboard focus is in the app and not in a password field: else nothing is typed.
    static void EnsureFocus(IntPtr h, bool typing)
    {
        // Whatever cannot be read counts as not allowed.
        AutomationElement e = null;
        try { e = AutomationElement.FocusedElement; } catch (Exception) { }
        if (e == null)
            throw new InvalidOperationException("Henia cannot tell where the keyboard focus is: nothing was sent.");
        int pid = 0;
        bool secret = true;
        try { pid = e.Current.ProcessId; secret = e.Current.IsPassword; }
        catch (Exception) { throw new InvalidOperationException("Henia cannot read the focused field: nothing was sent."); }
        if (pid != (int)PidOf(h) && !FocusWithin(e, h))
            throw new InvalidOperationException("The keyboard focus is in another app: nothing was sent.");
        if (typing && secret)
            throw new InvalidOperationException("The focused field takes a password or a code: nothing was typed.");
    }

    // Embedded WebView2 fields have their renderer's PID, but belong to the host HWND.
    static bool FocusWithin(AutomationElement element, IntPtr host)
    {
        try
        {
            for (int depth = 0; element != null && depth < 64; depth++)
            {
                IntPtr hwnd = new IntPtr(element.Current.NativeWindowHandle);
                if (hwnd != IntPtr.Zero && (hwnd == host || GetAncestor(hwnd, 2) == host))
                    return true;
                element = TreeWalker.RawViewWalker.GetParent(element);
            }
        }
        catch (Exception) { }
        return false;
    }

    static INPUT Kb(ushort vk, bool up) { var i = new INPUT { type = 1 }; i.u.ki.wVk = vk; i.u.ki.dwFlags = up ? 2u : 0u; return i; }
    static INPUT Uni(char ch, bool up) { var i = new INPUT { type = 1 }; i.u.ki.wScan = ch; i.u.ki.dwFlags = 4u | (up ? 2u : 0u); return i; }
    static INPUT Mouse(uint flags, int dx, int dy, uint data)
    {
        var i = new INPUT { type = 0 };
        i.u.mi.dx = dx; i.u.mi.dy = dy; i.u.mi.dwFlags = flags; i.u.mi.mouseData = data;
        return i;
    }
    static void Send(INPUT[] inputs) { SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT))); }

    static INPUT MoveTo(int x, int y)
    {
        int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
        int nx = (int)Math.Round((x - vx) * 65535.0 / Math.Max(1, vw - 1)), ny = (int)Math.Round((y - vy) * 65535.0 / Math.Max(1, vh - 1));
        return Mouse(0x0001 | 0x8000 | 0x4000, nx, ny, 0); // MOVE ABSOLUTE VIRTUALDESK
    }

    /// A click at a point of the window's shot. The user's pointer goes back where it was.
    static Dictionary<string, object> Click(IntPtr h, int x, int y, bool twice)
    {
        Ensure(h);
        RECT f = FrameRect(h);
        EnsureAt(h, f.Left + x, f.Top + y);
        POINT before;
        GetCursorPos(out before);
        var list = new List<INPUT> { MoveTo(f.Left + x, f.Top + y), Mouse(0x0002, 0, 0, 0), Mouse(0x0004, 0, 0, 0) };
        if (twice) { list.Add(Mouse(0x0002, 0, 0, 0)); list.Add(Mouse(0x0004, 0, 0, 0)); }
        Send(list.ToArray());
        Thread.Sleep(60);
        SetCursorPos(before.X, before.Y);
        return Ok();
    }

    static Dictionary<string, object> Drag(IntPtr h, int x, int y, int x2, int y2, int ms)
    {
        Ensure(h);
        RECT f = FrameRect(h);
        // Both ends inside the window and showing it.
        if (x2 < 0 || y2 < 0 || f.Left + x2 >= f.Right || f.Top + y2 >= f.Bottom)
            throw new InvalidOperationException("The drag ends outside the app: nothing was sent.");
        EnsureAt(h, f.Left + x, f.Top + y);
        EnsureAt(h, f.Left + x2, f.Top + y2);
        POINT before;
        GetCursorPos(out before);
        Send(new[] { MoveTo(f.Left + x, f.Top + y), Mouse(0x0002, 0, 0, 0) });
        int steps = Math.Max(4, ms / 16);
        for (int i = 1; i <= steps; i++)
        {
            Send(new[] { MoveTo(f.Left + x + (x2 - x) * i / steps, f.Top + y + (y2 - y) * i / steps) });
            Thread.Sleep(Math.Max(1, ms / steps));
        }
        Send(new[] { Mouse(0x0004, 0, 0, 0) });
        Thread.Sleep(60);
        SetCursorPos(before.X, before.Y);
        return Ok();
    }

    static Dictionary<string, object> TypeText(IntPtr h, string text)
    {
        Ensure(h);
        EnsureFocus(h, true);
        // One character at a time: a burst of characters in one call reaches some editors
        // (Notepad on Windows 11) garbled.
        foreach (char ch in text)
        {
            if (ch == '\r') continue;
            if (ch == '\n') Send(new[] { Kb(0x0D, false), Kb(0x0D, true) });
            else Send(new[] { Uni(ch, false), Uni(ch, true) });
            Thread.Sleep(4);
        }
        return Ok();
    }

    static Dictionary<string, object> Key(IntPtr h, ushort vk, ushort[] mods)
    {
        Ensure(h);
        EnsureFocus(h, false);
        var list = new List<INPUT>();
        foreach (var m in mods) list.Add(Kb(m, false));
        list.Add(Kb(vk, false)); list.Add(Kb(vk, true));
        for (int i = mods.Length - 1; i >= 0; i--) list.Add(Kb(mods[i], true));
        Send(list.ToArray());
        return Ok();
    }

    /// Scrolls what is under a point of the shot: through its scroll pattern when it has
    /// one, else with the wheel. Positive goes down.
    static Dictionary<string, object> Scroll(IntPtr h, int x, int y, double delta)
    {
        RECT f = FrameRect(h);
        var at = new System.Windows.Point(f.Left + x, f.Top + y);
        AutomationElement e = null;
        try { e = AutomationElement.FromPoint(at); } catch (Exception) { }
        var walker = TreeWalker.ControlViewWalker;
        int steps = Math.Max(1, (int)Math.Round(Math.Abs(delta) / 120.0));
        for (; e != null; e = walker.GetParent(e))
        {
            var scroll = Pattern(e, ScrollPattern.Pattern) as ScrollPattern;
            if (scroll != null && scroll.Current.VerticallyScrollable)
            {
                for (int i = 0; i < steps; i++) scroll.ScrollVertical(delta > 0 ? ScrollAmount.SmallIncrement : ScrollAmount.SmallDecrement);
                return new Dictionary<string, object> { { "ok", true }, { "how", "pattern" } };
            }
        }
        Ensure(h);
        EnsureAt(h, f.Left + x, f.Top + y);
        POINT before;
        GetCursorPos(out before);
        int wheel = (int)Math.Round(-delta / 100.0 * 120.0);
        Send(new[] { MoveTo(f.Left + x, f.Top + y), Mouse(0x0800, 0, 0, unchecked((uint)wheel)) });
        Thread.Sleep(60);
        SetCursorPos(before.X, before.Y);
        return new Dictionary<string, object> { { "ok", true }, { "how", "wheel" } };
    }

    /// The Windows build and whether apps are shown light, from the user's settings.
    static Dictionary<string, object> SystemInfo()
    {
        object build = null, light = null, product = null;
        try
        {
            using (var k = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion"))
                if (k != null) { build = k.GetValue("CurrentBuildNumber"); product = k.GetValue("ProductName"); }
            using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"))
                if (k != null) light = k.GetValue("AppsUseLightTheme");
        }
        catch (Exception) { }
        return new Dictionary<string, object> { { "build", build == null ? "" : build.ToString() }, { "product", product == null ? "" : product.ToString() }, { "light", light == null ? 1 : Convert.ToInt32(light) } };
    }

    static Dictionary<string, object> Secret(IntPtr h)
    {
        var e = AutomationElement.FocusedElement;
        bool secret = false;
        if (e != null)
        {
            try { secret = e.Current.IsPassword; } catch (Exception) { }
        }
        return new Dictionary<string, object> { { "secret", secret } };
    }
}
