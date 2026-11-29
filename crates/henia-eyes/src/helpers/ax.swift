// Henia's macOS eyes: a small Accessibility (AXUIElement) and input helper, compiled once with
// `xcrun swiftc` into Henia's data folder and kept running. It reads one JSON command per line
// on stdin and writes one JSON answer per line on stdout. The agent's text reaches it only as
// data inside those commands, never as code. It needs the Accessibility permission (System
// Settings > Privacy & Security > Accessibility) for Henia; the window shot is taken by
// `screencapture`, which needs Screen Recording.
import AppKit
import ApplicationServices
import Foundation

func answer(_ value: Any) {
    let data = (try? JSONSerialization.data(withJSONObject: value, options: [])) ?? Data("{\"error\":\"unencodable\"}".utf8)
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data("\n".utf8))
}

func attr(_ e: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    let err = AXUIElementCopyAttributeValue(e, name as CFString, &value)
    return err == .success ? value : nil
}

func str(_ e: AXUIElement, _ name: String) -> String {
    if let s = attr(e, name) as? String { return s }
    if let n = attr(e, name) as? NSNumber { return n.stringValue }
    return ""
}

func bool(_ e: AXUIElement, _ name: String) -> Bool? {
    (attr(e, name) as? NSNumber)?.boolValue
}

func point(_ e: AXUIElement) -> CGPoint? {
    guard let v = attr(e, kAXPositionAttribute as String) else { return nil }
    var p = CGPoint.zero
    return AXValueGetValue(v as! AXValue, .cgPoint, &p) ? p : nil
}

func size(_ e: AXUIElement) -> CGSize? {
    guard let v = attr(e, kAXSizeAttribute as String) else { return nil }
    var s = CGSize.zero
    return AXValueGetValue(v as! AXValue, .cgSize, &s) ? s : nil
}

func children(_ e: AXUIElement) -> [AXUIElement] {
    (attr(e, kAXChildrenAttribute as String) as? [AXUIElement]) ?? []
}

func actions(_ e: AXUIElement) -> [String] {
    var names: CFArray?
    return AXUIElementCopyActionNames(e, &names) == .success ? ((names as? [String]) ?? []) : []
}

func windowsOf(_ pid: pid_t) -> [AXUIElement] {
    let app = AXUIElementCreateApplication(pid)
    return (attr(app, kAXWindowsAttribute as String) as? [AXUIElement]) ?? []
}

/// The CoreGraphics number of a window, for `screencapture -l`: the on-screen window of
/// the process with the same frame.
func windowNumber(pid: pid_t, frame: CGRect) -> Int? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else { return nil }
    var best: (Int, CGFloat)?
    for w in list {
        guard (w[kCGWindowOwnerPID as String] as? Int).map({ pid_t($0) }) == pid,
              let n = w[kCGWindowNumber as String] as? Int,
              let b = w[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
        let r = CGRect(x: b["X"] ?? 0, y: b["Y"] ?? 0, width: b["Width"] ?? 0, height: b["Height"] ?? 0)
        let d = abs(r.minX - frame.minX) + abs(r.minY - frame.minY) + abs(r.width - frame.width) + abs(r.height - frame.height)
        if best == nil || d < best!.1 { best = (n, d) }
    }
    return best?.0
}

func window(_ c: [String: Any]) throws -> (AXUIElement, pid_t) {
    guard let pid = (c["pid"] as? NSNumber)?.int32Value else { throw Failure("No process.") }
    let list = windowsOf(pid)
    let index = (c["window"] as? NSNumber)?.intValue ?? 0
    guard index < list.count else { throw Failure("The window is gone.") }
    return (list[index], pid)
}

struct Failure: Error { let text: String; init(_ t: String) { text = t } }

func frameOf(_ w: AXUIElement) -> CGRect {
    CGRect(origin: point(w) ?? .zero, size: size(w) ?? .zero)
}

func apps() -> [[String: Any]] {
    var out: [[String: Any]] = []
    for app in NSWorkspace.shared.runningApplications where app.activationPolicy == .regular {
        let pid = app.processIdentifier
        let titles = windowsOf(pid).map { str($0, kAXTitleAttribute as String) }
        out.append(["pid": Int(pid), "name": app.localizedName ?? "", "bundle": app.bundleIdentifier ?? "",
                    "path": app.bundleURL?.path ?? app.executableURL?.path ?? "", "windows": titles,
                    "active": app.isActive])
    }
    return out
}

func tree(_ c: [String: Any]) throws -> [String: Any] {
    let (w, pid) = try window(c)
    let frame = frameOf(w)
    let max = (c["max"] as? NSNumber)?.intValue ?? 4000
    var nodes: [[String: Any]] = []
    var cut = false
    var stack: [(AXUIElement, Int)] = [(w, -1)]
    while let (e, parent) = stack.popLast() {
        if nodes.count >= max { cut = true; break }
        var n: [String: Any] = ["parent": parent]
        n["role"] = str(e, kAXRoleAttribute as String)
        n["subrole"] = str(e, kAXSubroleAttribute as String)
        n["title"] = str(e, kAXTitleAttribute as String)
        n["description"] = str(e, kAXDescriptionAttribute as String)
        n["help"] = str(e, kAXHelpAttribute as String)
        n["identifier"] = str(e, "AXIdentifier")
        let secure = (n["subrole"] as? String) == "AXSecureTextField"
        if !secure { n["value"] = str(e, kAXValueAttribute as String) }
        if let p = point(e), let s = size(e) {
            n["x"] = p.x - frame.minX; n["y"] = p.y - frame.minY; n["w"] = s.width; n["h"] = s.height
        }
        n["enabled"] = bool(e, kAXEnabledAttribute as String) ?? true
        n["focused"] = bool(e, kAXFocusedAttribute as String) ?? false
        n["selected"] = bool(e, kAXSelectedAttribute as String) ?? false
        n["actions"] = actions(e)
        let index = nodes.count
        nodes.append(n)
        for child in children(e).reversed() { stack.append((child, index)) }
    }
    return ["window": ["x": frame.minX, "y": frame.minY, "w": frame.width, "h": frame.height,
                       "title": str(w, kAXTitleAttribute as String),
                       "number": windowNumber(pid: pid, frame: frame) ?? 0,
                       "scale": NSScreen.main?.backingScaleFactor ?? 2],
            "nodes": nodes, "cut": cut]
}

func walk(_ w: AXUIElement, _ path: [Int]) throws -> AXUIElement {
    var e = w
    for step in path {
        let list = children(e)
        guard step < list.count else { throw Failure("The element is gone: look again.") }
        e = list[step]
    }
    return e
}

func front(_ pid: pid_t) {
    NSRunningApplication(processIdentifier: pid)?.activate(options: [])
    usleep(120_000)
}

/// Input goes only to the app in front: else nothing is sent.
func ensureFront(_ pid: pid_t) throws {
    front(pid)
    if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
        throw Failure("The app could not be brought to the front: nothing was sent.")
    }
}

/// The keyboard focus is in the app, and not in a password field when typing.
func ensureFocus(_ pid: pid_t, typing: Bool) throws {
    // Whatever cannot be read counts as not allowed.
    var focused: AnyObject?
    guard AXUIElementCopyAttributeValue(AXUIElementCreateApplication(pid), kAXFocusedUIElementAttribute as CFString, &focused) == .success,
          let e = focused else { throw Failure("Henia cannot tell where the keyboard focus is: nothing was sent.") }
    if typing && str(e as! AXUIElement, kAXSubroleAttribute as String) == "AXSecureTextField" {
        throw Failure("The focused field takes a password or a code: nothing was typed.")
    }
}

/// The point shows the app, not another window over it.
func ensureAt(_ pid: pid_t, _ p: CGPoint) throws {
    var hit: AXUIElement?
    guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(p.x), Float(p.y), &hit) == .success,
          let e = hit else { throw Failure("Henia cannot tell what is at that point: nothing was clicked.") }
    var owner: pid_t = 0
    if AXUIElementGetPid(e, &owner) != .success || owner != pid {
        throw Failure("Another window covers the app at that point: nothing was clicked.")
    }
}

func post(_ event: CGEvent?) { event?.post(tap: .cghidEventTap); usleep(8_000) }

func click(at p: CGPoint, twice: Bool) {
    let before = CGEvent(source: nil)?.location
    post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left))
    for i in 1...(twice ? 2 : 1) {
        let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p, mouseButton: .left)
        down?.setIntegerValueField(.mouseEventClickState, value: Int64(i))
        post(down)
        let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p, mouseButton: .left)
        up?.setIntegerValueField(.mouseEventClickState, value: Int64(i))
        post(up)
    }
    if let b = before { CGWarpMouseCursorPosition(b) }
}

func dispatch(_ c: [String: Any]) throws -> Any {
    switch c["op"] as? String ?? "" {
    case "hello":
        let prompt = (c["prompt"] as? NSNumber)?.boolValue ?? false
        let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: prompt] as CFDictionary
        return ["ok": true, "trusted": AXIsProcessTrustedWithOptions(options)]
    case "apps":
        return apps()
    case "tree":
        return try tree(c)
    case "frame":
        let (w, pid) = try window(c)
        let f = frameOf(w)
        return ["x": f.minX, "y": f.minY, "w": f.width, "h": f.height, "title": str(w, kAXTitleAttribute as String),
                "number": windowNumber(pid: pid, frame: f) ?? 0, "scale": NSScreen.main?.backingScaleFactor ?? 2]
    case "resize":
        let (w, _) = try window(c)
        var s = CGSize(width: (c["width"] as? NSNumber)?.doubleValue ?? 800, height: (c["height"] as? NSNumber)?.doubleValue ?? 600)
        if let v = AXValueCreate(.cgSize, &s) { AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, v) }
        if let x = (c["x"] as? NSNumber)?.doubleValue, let y = (c["y"] as? NSNumber)?.doubleValue {
            var p = CGPoint(x: x, y: y)
            if let v = AXValueCreate(.cgPoint, &p) { AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, v) }
        }
        let f = frameOf(w)
        return ["x": f.minX, "y": f.minY, "w": f.width, "h": f.height]
    case "press":
        let (w, _) = try window(c)
        let e = try walk(w, (c["path"] as? [NSNumber] ?? []).map { $0.intValue })
        let names = actions(e)
        for name in [kAXPressAction as String, kAXConfirmAction as String, kAXPickAction as String] where names.contains(name) {
            if AXUIElementPerformAction(e, name as CFString) == .success { return ["ok": true, "how": name] }
        }
        return ["ok": false]
    case "click":
        let (w, pid) = try window(c)
        let f = frameOf(w)
        try ensureFront(pid)
        let at = CGPoint(x: f.minX + ((c["x"] as? NSNumber)?.doubleValue ?? 0), y: f.minY + ((c["y"] as? NSNumber)?.doubleValue ?? 0))
        try ensureAt(pid, at)
        click(at: at, twice: (c["double"] as? NSNumber)?.boolValue ?? false)
        return ["ok": true]
    case "drag":
        let (w, pid) = try window(c)
        let f = frameOf(w)
        try ensureFront(pid)
        let num = { (k: String) in (c[k] as? NSNumber)?.doubleValue ?? 0 }
        let a = CGPoint(x: f.minX + num("x"), y: f.minY + num("y")), b = CGPoint(x: f.minX + num("x2"), y: f.minY + num("y2"))
        guard f.contains(b) else { throw Failure("The drag ends outside the app: nothing was sent.") }
        try ensureAt(pid, a)
        try ensureAt(pid, b)
        let ms = max(50, (c["ms"] as? NSNumber)?.intValue ?? 300), steps = max(4, ms / 16)
        post(CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: a, mouseButton: .left))
        for i in 1...steps {
            let t = CGFloat(i) / CGFloat(steps)
            post(CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t), mouseButton: .left))
            usleep(UInt32(ms * 1000 / steps))
        }
        post(CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: b, mouseButton: .left))
        return ["ok": true]
    case "type":
        let (_, pid) = try window(c)
        try ensureFront(pid)
        try ensureFocus(pid, typing: true)
        for ch in (c["text"] as? String ?? "").utf16 {
            var unit = ch
            let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)
            down?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &unit)
            post(down)
            let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false)
            up?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &unit)
            post(up)
        }
        return ["ok": true]
    case "key":
        let (_, pid) = try window(c)
        try ensureFront(pid)
        try ensureFocus(pid, typing: false)
        let code = CGKeyCode((c["code"] as? NSNumber)?.intValue ?? 0)
        var flags = CGEventFlags()
        for m in (c["mods"] as? [String] ?? []) {
            switch m {
            case "ctrl": flags.insert(.maskControl)
            case "shift": flags.insert(.maskShift)
            case "alt": flags.insert(.maskAlternate)
            default: flags.insert(.maskCommand)
            }
        }
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
            e?.flags = flags
            post(e)
        }
        return ["ok": true]
    case "scroll":
        let (w, pid) = try window(c)
        let f = frameOf(w)
        try ensureFront(pid)
        let p = CGPoint(x: f.minX + ((c["x"] as? NSNumber)?.doubleValue ?? 0), y: f.minY + ((c["y"] as? NSNumber)?.doubleValue ?? 0))
        try ensureAt(pid, p)
        post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left))
        let delta = Int32(-((c["delta"] as? NSNumber)?.doubleValue ?? 0))
        post(CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: delta, wheel2: 0, wheel3: 0))
        return ["ok": true]
    case "secret":
        let system = AXUIElementCreateSystemWide()
        var focused: AnyObject?
        guard AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
              let e = focused else { return ["secret": false] }
        return ["secret": str(e as! AXUIElement, kAXSubroleAttribute as String) == "AXSecureTextField"]
    case "close":
        let (w, _) = try window(c)
        if let button = attr(w, kAXCloseButtonAttribute as String) {
            AXUIElementPerformAction(button as! AXUIElement, kAXPressAction as CFString)
        }
        return ["ok": true]
    default:
        throw Failure("Unknown op.")
    }
}

while let line = readLine(strippingNewline: true) {
    if line.trimmingCharacters(in: .whitespaces).isEmpty { continue }
    do {
        guard let data = line.data(using: .utf8),
              let c = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw Failure("Not JSON.") }
        answer(try dispatch(c))
    } catch let f as Failure {
        answer(["error": f.text])
    } catch {
        answer(["error": "\(error)"])
    }
}
