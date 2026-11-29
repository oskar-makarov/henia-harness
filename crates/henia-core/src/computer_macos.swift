import ApplicationServices
import CoreGraphics
import Foundation
import ImageIO

func fail(_ message: String) -> Never {
    fputs(message + "\n", stderr)
    exit(1)
}

let data = FileHandle.standardInput.readDataToEndOfFile()
guard let input = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
      let action = input["action"] as? String,
      let path = input["path"] as? String else {
    fail("The Computer Use request is invalid.")
}

func number(_ key: String) -> Int? { input[key] as? Int }
func point() -> CGPoint? {
    guard let x = number("x"), let y = number("y") else { return nil }
    let bounds = CGDisplayBounds(CGMainDisplayID())
    let scaleX = CGFloat(CGDisplayPixelsWide(CGMainDisplayID())) / bounds.width
    let scaleY = CGFloat(CGDisplayPixelsHigh(CGMainDisplayID())) / bounds.height
    return CGPoint(x: bounds.origin.x + CGFloat(x) / scaleX, y: bounds.origin.y + CGFloat(y) / scaleY)
}
func postMouse(_ type: CGEventType, at point: CGPoint, click: Int64 = 1) {
    guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left) else {
        fail("macOS could not create a mouse event.")
    }
    event.setIntegerValueField(.mouseEventClickState, value: click)
    event.post(tap: .cghidEventTap)
}
func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
        fail("macOS could not create a keyboard event.")
    }
    event.flags = flags
    event.post(tap: .cghidEventTap)
}
func typeText(_ text: String) {
    var chunks: [[UInt16]] = []
    var chunk: [UInt16] = []
    for scalar in text.unicodeScalars {
        let units = Array(String(scalar).utf16)
        if chunk.count + units.count > 20 {
            chunks.append(chunk)
            chunk = []
        }
        chunk.append(contentsOf: units)
    }
    if !chunk.isEmpty { chunks.append(chunk) }
    for chunk in chunks {
        guard let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
              let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) else {
            fail("macOS could not create a keyboard event.")
        }
        chunk.withUnsafeBufferPointer { buffer in
            down.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
            up.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
        }
        down.post(tap: .cghidEventTap)
        up.post(tap: .cghidEventTap)
    }
}

guard CGPreflightScreenCaptureAccess() else {
    fail("Screen Recording permission is required. Enable it for Henia in System Settings > Privacy & Security > Screen & System Audio Recording.")
}

let characterKeys: [String: CGKeyCode] = [
    "a": 0, "b": 11, "c": 8, "d": 2, "e": 14, "f": 3, "g": 5,
    "h": 4, "i": 34, "j": 38, "k": 40, "l": 37, "m": 46,
    "n": 45, "o": 31, "p": 35, "q": 12, "r": 15, "s": 1,
    "t": 17, "u": 32, "v": 9, "w": 13, "x": 7, "y": 16, "z": 6,
    "0": 29, "1": 18, "2": 19, "3": 20, "4": 21,
    "5": 23, "6": 22, "7": 26, "8": 28, "9": 25
]

if action != "screenshot" {
    guard AXIsProcessTrusted() else {
        fail("Accessibility permission is required. Enable it for Henia in System Settings > Privacy & Security > Accessibility.")
    }
    switch action {
    case "click", "double_click":
        guard let at = point() else { fail("Coordinates x and y are required.") }
        let clicks: Int64 = action == "click" ? 1 : 2
        for click in 1...clicks {
            postMouse(.leftMouseDown, at: at, click: click)
            postMouse(.leftMouseUp, at: at, click: click)
        }
    case "scroll":
        guard let at = point() else { fail("Coordinates x and y are required.") }
        guard let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(number("delta") ?? -3), wheel2: 0, wheel3: 0) else {
            fail("macOS could not create a scroll event.")
        }
        event.location = at
        event.post(tap: .cghidEventTap)
    case "type":
        guard let text = input["text"] as? String else { fail("Text is required.") }
        typeText(text)
    case "key":
        guard let key = input["key"] as? String else { fail("A key is required.") }
        let parts = key.split(separator: "+").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }
        guard let main = parts.last, !main.isEmpty else { fail("A key is required.") }
        var flags: CGEventFlags = []
        for modifier in parts.dropLast() {
            switch modifier {
            case "ctrl", "control": flags.insert(.maskControl)
            case "shift": flags.insert(.maskShift)
            case "alt", "option": flags.insert(.maskAlternate)
            case "cmd", "command", "meta": flags.insert(.maskCommand)
            default: fail("Unknown modifier.")
            }
        }
        let names: [String: CGKeyCode] = [
            "enter": 36, "return": 36, "tab": 48, "escape": 53, "esc": 53,
            "backspace": 51, "delete": 117, "del": 117, "up": 126, "arrowup": 126,
            "down": 125, "arrowdown": 125, "left": 123, "arrowleft": 123,
            "right": 124, "arrowright": 124, "home": 115, "end": 119,
            "pageup": 116, "pagedown": 121, "space": 49,
            "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97,
            "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111
        ]
        if let code = names[main] {
            postKey(code, down: true, flags: flags)
            postKey(code, down: false, flags: flags)
        } else if let code = characterKeys[main] {
            postKey(code, down: true, flags: flags)
            postKey(code, down: false, flags: flags)
        } else if main.count == 1 {
            guard let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
                  let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) else {
                fail("macOS could not create a keyboard event.")
            }
            let units = Array(main.utf16)
            units.withUnsafeBufferPointer { buffer in
                down.flags = flags
                up.flags = flags
                down.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
                up.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
            }
            down.post(tap: .cghidEventTap)
            up.post(tap: .cghidEventTap)
        } else {
            fail("Unknown key.")
        }
    default:
        fail("Unknown action.")
    }
    Thread.sleep(forTimeInterval: 0.3)
}

let capture = Process()
capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
capture.arguments = ["-x", "-D1", path]
do { try capture.run() } catch { fail("macOS could not start screencapture.") }
capture.waitUntilExit()
guard capture.terminationStatus == 0 else { fail("macOS could not capture the main display.") }
guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil),
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
    fail("macOS could not read the screenshot PNG.")
}
print("\(image.width) \(image.height)")
