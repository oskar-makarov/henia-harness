# Henia's Linux eyes: a small AT-SPI helper, started by Henia and kept running. It reads one
# JSON command per line on stdin and writes one JSON answer per line on stdout. The agent's
# text reaches it only as data inside those commands, never as code. It needs python3 with
# GObject introspection and the AT-SPI typelib (Debian/Ubuntu: python3-gi gir1.2-atspi-2.0;
# Fedora: python3-gobject at-spi2-core; Arch: python-gobject at-spi2-core).
import json
import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

try:
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk  # noqa: E402
except (ValueError, ImportError):
    Gdk = None

SCREEN = Atspi.CoordType.SCREEN


def apps():
    desktop = Atspi.get_desktop(0)
    out = []
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app is None:
            continue
        try:
            windows = []
            for j in range(app.get_child_count()):
                w = app.get_child_at_index(j)
                if w is not None:
                    windows.append(w.get_name() or "")
            out.append({"index": i, "name": app.get_name() or "", "pid": app.get_process_id(), "windows": windows})
        except Exception:  # an app that went away while listed
            continue
    return out


def window(c):
    app = Atspi.get_desktop(0).get_child_at_index(int(c["app"]))
    if app is None or app.get_process_id() != int(c.get("pid", 0)):
        raise RuntimeError("The window is gone.")
    w = app.get_child_at_index(int(c.get("window", 0)))
    if w is None:
        raise RuntimeError("The window is gone.")
    return w


def extents(e):
    try:
        r = e.get_extents(SCREEN)
        return r.x, r.y, r.width, r.height
    except Exception:
        return None


def states(e):
    s = e.get_state_set()
    return {name: s.contains(getattr(Atspi.StateType, name.upper())) for name in
            ("visible", "showing", "enabled", "focused", "selected", "checked", "editable", "focusable", "sensitive")}


def actions(e):
    try:
        a = e.get_action_iface()
        if a is None:
            return []
        return [a.get_action_name(i) for i in range(a.get_n_actions())]
    except Exception:
        return []


def text_of(e):
    try:
        t = e.get_text_iface()
        if t is not None:
            return t.get_text(0, min(t.get_character_count(), 2000))
    except Exception:
        pass
    return ""


def tree(c):
    w = window(c)
    wx, wy, ww, wh = extents(w) or (0, 0, 0, 0)
    limit = int(c.get("max", 4000))
    nodes, cut = [], False
    stack = [(w, -1)]
    while stack:
        e, parent = stack.pop()
        if len(nodes) >= limit:
            cut = True
            break
        try:
            role = e.get_role_name() or ""
            st = states(e)
            n = {"parent": parent, "role": role, "name": e.get_name() or "", "description": e.get_description() or "",
                 "id": "", "actions": actions(e)}
            try:
                n["id"] = e.get_accessible_id() or ""
            except Exception:
                pass
            n.update(st)
            if role != "password text":
                n["text"] = text_of(e)
            box = extents(e)
            if box is not None:
                n["x"], n["y"], n["w"], n["h"] = box[0] - wx, box[1] - wy, box[2], box[3]
            index = len(nodes)
            nodes.append(n)
            kids = [e.get_child_at_index(k) for k in range(e.get_child_count())]
            for k in reversed(kids):
                if k is not None:
                    stack.append((k, index))
        except Exception:
            continue
    return {"window": {"x": wx, "y": wy, "w": ww, "h": wh, "title": w.get_name() or "",
                       "scale": scale()}, "nodes": nodes, "cut": cut}


def scale():
    try:
        return Gdk.Display.get_default().get_monitor(0).get_scale_factor() if Gdk else 1
    except Exception:
        return 1


def focused(w):
    """The element with the keyboard focus inside the window, or None."""
    stack = [w]
    while stack:
        e = stack.pop()
        try:
            if e.get_state_set().contains(Atspi.StateType.FOCUSED):
                return e
            stack.extend(x for x in (e.get_child_at_index(k) for k in range(e.get_child_count())) if x is not None)
        except Exception:
            continue
    return None


def ensure_active(w):
    """Input goes only to the window in front: AT-SPI sends it to whatever has the focus."""
    if not w.get_state_set().contains(Atspi.StateType.ACTIVE):
        comp = w.get_component_iface()
        if comp is not None:
            comp.grab_focus()
        if not w.get_state_set().contains(Atspi.StateType.ACTIVE):
            raise RuntimeError("The app's window is not in front: bring it forward, nothing was sent.")


def ensure_focus(w, typing):
    ensure_active(w)
    e = focused(w)
    if e is None:
        raise RuntimeError("Nothing in the app has the keyboard focus: click a field first, nothing was sent.")
    if typing and e.get_role_name() == "password text":
        raise RuntimeError("The focused field takes a password or a code: nothing was typed.")


def walk(w, path):
    e = w
    for step in path:
        e = e.get_child_at_index(int(step))
        if e is None:
            raise RuntimeError("The element is gone: look again.")
    return e


def shot(c):
    """The window from the X11 root window; on Wayland Henia uses a screenshot tool."""
    w = window(c)
    x, y, width, height = extents(w) or (0, 0, 0, 0)
    if Gdk is None:
        raise RuntimeError("GDK is not available for the shot.")
    root = Gdk.get_default_root_window()
    pixbuf = Gdk.pixbuf_get_from_window(root, x, y, width, height)
    if pixbuf is None:
        raise RuntimeError("The display gave no pixels (Wayland?).")
    pixbuf.savev(c["path"], "png", [], [])
    return {"w": pixbuf.get_width(), "h": pixbuf.get_height(), "x": x, "y": y}


def dispatch(c):
    op = c.get("op")
    if op == "hello":
        return {"ok": True}
    if op == "apps":
        return apps()
    if op == "tree":
        return tree(c)
    if op == "frame":
        w = window(c)
        x, y, width, height = extents(w) or (0, 0, 0, 0)
        return {"x": x, "y": y, "w": width, "h": height, "title": w.get_name() or "", "scale": scale()}
    if op == "shot":
        return shot(c)
    if op == "press":
        e = walk(window(c), c.get("path", []))
        a = e.get_action_iface()
        names = actions(e)
        for want in ("click", "press", "activate", "toggle", "jump"):
            if want in names:
                a.do_action(names.index(want))
                return {"ok": True, "how": want}
        return {"ok": False}
    if op == "focus":
        e = walk(window(c), c.get("path", []))
        comp = e.get_component_iface()
        return {"ok": bool(comp and comp.grab_focus())}
    if op == "click":
        w = window(c)
        ensure_active(w)
        x, y, _, _ = extents(w) or (0, 0, 0, 0)
        kind = "b1d" if c.get("double") else "b1c"
        Atspi.generate_mouse_event(int(x + c["x"]), int(y + c["y"]), kind)
        return {"ok": True}
    if op == "drag":
        w = window(c)
        ensure_active(w)
        x, y, width, height = extents(w) or (0, 0, 0, 0)
        if not (0 <= c["x2"] < width and 0 <= c["y2"] < height):
            raise RuntimeError("The drag ends outside the app: nothing was sent.")
        Atspi.generate_mouse_event(int(x + c["x"]), int(y + c["y"]), "b1p")
        Atspi.generate_mouse_event(int(x + c["x2"]), int(y + c["y2"]), "abs")
        Atspi.generate_mouse_event(int(x + c["x2"]), int(y + c["y2"]), "b1r")
        return {"ok": True}
    if op == "scroll":
        w = window(c)
        ensure_active(w)
        x, y, _, _ = extents(w) or (0, 0, 0, 0)
        Atspi.generate_mouse_event(int(x + c["x"]), int(y + c["y"]), "abs")
        button = "b5c" if c.get("delta", 0) > 0 else "b4c"
        for _ in range(max(1, int(abs(c.get("delta", 0)) / 50))):
            Atspi.generate_mouse_event(int(x + c["x"]), int(y + c["y"]), button)
        return {"ok": True}
    if op == "type":
        ensure_focus(window(c), True)
        Atspi.generate_keyboard_event(0, c.get("text", ""), Atspi.KeySynthType.STRING)
        return {"ok": True}
    if op == "key":
        ensure_focus(window(c), False)
        mods = c.get("mods", [])
        for m in mods:
            Atspi.generate_keyboard_event(m, None, Atspi.KeySynthType.PRESS | Atspi.KeySynthType.SYM)
        Atspi.generate_keyboard_event(c["sym"], None, Atspi.KeySynthType.PRESSRELEASE | Atspi.KeySynthType.SYM)
        for m in reversed(mods):
            Atspi.generate_keyboard_event(m, None, Atspi.KeySynthType.RELEASE | Atspi.KeySynthType.SYM)
        return {"ok": True}
    if op == "secret":
        e = focused(window(c))
        return {"secret": bool(e is not None and e.get_role_name() == "password text")}
    raise RuntimeError("Unknown op.")


for line in sys.stdin:
    if not line.strip():
        continue
    try:
        result = dispatch(json.loads(line))
    except Exception as e:  # every failure goes back as an answer
        result = {"error": str(e)}
    sys.stdout.write(json.dumps(result) + "\n")
    sys.stdout.flush()
