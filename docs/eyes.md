# Eyes: seeing and using the app being built

The agent's tools `app_open`, `app_view`, `app_act` and `ui_check` (and the same tools for
CLI agents over the MCP bridge as `henia_app_*` and `henia_ui_check`) work on any app,
whatever runs it, through one driver interface. A web page and a phone app give the same
feed cards, the same outline and the same layout report.

| Target | Driver | Tree | Shot | Input | Logs |
| --- | --- | --- | --- | --- | --- |
| Web page, dev server | `WebDriver` (henia-core, `app_eyes.rs`) | DOM outline | DevTools | DevTools | none yet |
| Tauri (WebView2), Electron | `WebDriver` on a DevTools port | DOM outline | DevTools | DevTools | the app's output on failure |
| Android device or emulator | `AndroidDriver` | `uiautomator dump` | `screencap` | `input` | `logcat --pid` |
| iOS simulator (macOS) | `IosDriver` | `idb ui describe-all` | `simctl io screenshot` | `idb ui` | `simctl spawn log show` |
| macOS app | `MacDriver` | Accessibility (AXUIElement) | `screencapture -l` | AX actions, CGEvent | `log show --process` |
| Windows app | `WindowsDriver` | UI Automation | `PrintWindow` | UIA patterns, SendInput | none |
| Linux app | `LinuxDriver` | AT-SPI | X11 display, or grim, gnome-screenshot, spectacle | AT-SPI actions and events | none |
| Flutter (debug) on any of them | `FlutterDriver` over the platform's | Widget Inspector + one `evaluate` | the platform's | the platform's | the platform's |

The code lives in `crates/henia-eyes` (everything native) and `crates/henia-core/src/app_eyes.rs`
(the web driver and the open app). `henia-eyes` has only pure Rust dependencies and no
`unsafe`: platform calls go through the platform's own tools or a small helper that Henia
writes into its data folder (`<data>/eyes/<platform>/`) and keeps running:

- Windows: `helpers/uia.cs`, compiled once by Windows PowerShell (`Add-Type`, C# 5 on
  .NET Framework) into `uia-<hash>.dll`, then started as `powershell -File uia-<hash>.ps1`.
- macOS: `helpers/ax.swift`, compiled once with `xcrun swiftc -O` into `ax-<hash>`.
- Linux: `helpers/atspi.py`, run with `python3 -u`.

A helper reads one JSON command per line and answers one JSON line. The agent's text
reaches it only as data in those commands, never as code.

## The driver interface

`henia_eyes::Driver` (`crates/henia-eyes/src/driver.rs`), implemented once per platform:

```rust
#[async_trait]
pub trait Driver: Send + Sync {
    fn target(&self) -> AppTarget;            // platform, device, OS, app, Flutter or not
    fn is_web(&self) -> bool { false }         // a web page needs each site's permission
    fn alive(&self) -> bool { true }
    async fn location(&self) -> Result<(String, String), String>;   // address and title
    async fn apply(&self, view: &View) -> Result<Applied, String>;  // size, theme, locale
    async fn shot(&self) -> Result<Shot, String>;                   // PNG, after it settles
    async fn tree(&self) -> Result<Tree, String>;                   // boxes in shot pixels
    async fn outline(&self, selector: Option<&str>) -> Result<String, String>; // from tree
    async fn check(&self, selector: Option<&str>, shot: &Shot) -> Result<Vec<Raw>, String>;
    async fn locate(&self, selector: &str) -> Result<Located, String>;
    async fn act(&self, action: Action) -> Result<Option<String>, String>;
    async fn focus_is_secret(&self) -> Result<bool, String>;        // never type a password
    async fn logs(&self, lines: usize) -> Result<Logs, String>;
    async fn close(&self);   // stop what Henia started, undo what it changed, detach
}
```

- `outline`, `check` and `locate` have default implementations on `tree()` and the
  shot; the web driver overrides them with `app_outline.js` and `ui_check.js`.
- `Action` is `Tap { x, y, node }`, `LongPress`, `Type`, `Key`, `Scroll`, `Swipe`, `Back`,
  `Home`, `Reload`, `Navigate` (web), `WaitFor { selector, timeout_ms }`, `Launch`, `Stop`.
  Points are in the pixels of the last shot. A tap that carries its `node` lets a native
  driver act through the element's own pattern (UIA Invoke or Toggle, AX Press, AT-SPI
  click) before it moves the user's pointer.
- `View` carries `sized` and `themed`: a native window is resized, and a phone switched
  to dark, only when the agent asked. `Applied` says what the platform really did and,
  in `notes`, what it could not (a desktop keeps the system's dark mode).
- `Host` gives a driver Henia's data folder and its process supervision (`spawn` lists
  the child on the Processes page and stops it with Henia; `stop_tree`).
- Opening (`henia_eyes::open`): `parse(args)` reads `app_open`'s arguments into a
  `Target`, `Target::rule()` is the permission rule, `starts()` says whether opening
  starts or installs something (plan mode refuses it), `can_always()` whether "always"
  may be offered, `open(host, target)` gives an `Arc<dyn Driver>`, `list(host)` the
  devices, emulators, simulators and windows.

A review mode or any other feature uses exactly this: open a target, take `shot()` and
`tree()`, map a point of the shot to `tree.at_point(x, y)` or a selector to
`tree.find(selector)`, act with `act()`.

## The element tree

`henia_eyes::Tree` (`tree.rs`): nodes in tree order, the root first, each with `role`
(one of `ROLES`: window, dialog, button, link, textbox, checkbox, radio, switch,
combobox, slider, tab, tablist, menu, menuitem, list, listitem, table, cell, tree,
treeitem, image, text, heading, toolbar, progressbar, scroll, group), `kind` (what the
platform calls it), `name`, `text`, `id`, `rect` (in shot pixels), `enabled`, `visible`,
`focused`, `selected`, `checked`, `clickable`, `editable`, `scrollable`, `secret`,
`truncated` (only where the platform says so) and `path` (the platform's address of the
element). `scale` is shot pixels per unit and `unit` is `dp` (Android), `pt` (iOS,
macOS) or `px` (desktop at 100%). A password field never gives its value.

## Selectors

A native selector finds one element and stays the same from one look to the next while
the element does. It is one or more steps joined by ` > `, each searching below the
element the step before found:

- `id=VALUE`: the platform identifier (Android `resource-id`, UIA `AutomationId`,
  AX identifier, idb `AXUniqueId`, AT-SPI accessible id, Flutter `ValueKey`).
- `ROLE "LABEL"`: a role and the element's name, or its text when it has no name.
  `"LABEL"` alone matches any role, `ROLE` alone any label.
- `text=VALUE`: label or text contains VALUE, ignoring case.
- `[N]` at the end of a step: the Nth match in tree order (from 1).

Henia makes a selector for every element: the `id` when there is one, else role and
label, else a role under the nearest ancestor with an id or a label
(`id=com.app:id/list > group[2]`). Every outline line ends with it, unless it is just the
role and label already at the start of the line. A state list copied with it
(`button "OK" [focused]`) is ignored. On a web page selectors stay CSS.

## Platforms

### Android (Kotlin, Java, Compose, Flutter, React Native)

`adb` is found in `ANDROID_HOME`, `ANDROID_SDK_ROOT`, the Android Studio folder
(`%LOCALAPPDATA%\Android\Sdk`, `~/Library/Android/sdk`, `~/Android/Sdk`), then PATH.
Without it `app_open` says how to install platform-tools.

- `device`: a serial, `emulator` for the running one, or an AVD name: Henia boots it on a
  free console port (`headless: true` without a window), waits for `sys.boot_completed`,
  and stops it on close.
- `package` starts the app (`cmd package resolve-activity`, `am start -W`); `app` an
  `.apk` installs it first. An app Henia started is force-stopped on close.
- Theme: `cmd uimode night`, put back on close. Locale: per app with
  `cmd locale set-app-locales` (Android 13+), reset on close. The screen keeps its size.
- Text goes through `input text`, quoted for the device shell; only printable ASCII.
- Tap targets are measured against 48dp with the density of `wm density`.

### iOS simulator (macOS with Xcode)

`xcrun simctl` lists, boots (`bootstatus -b`), installs, launches, terminates, takes the
shot, sets the appearance (put back on close) and reads the logs. The tree and the input
need Meta's idb: `brew install facebook/fb/idb-companion` and `pipx install fb-idb`
(or `pip3 install fb-idb`). Without idb Henia still shows the screen and says what to
install. Boxes come in points; the shot's width over the screen's width in points gives
the scale. Tap targets: 44pt.

### macOS (SwiftUI, AppKit, Catalyst, Electron and Tauri from outside)

Needs Xcode or the Command Line Tools (`xcode-select --install`) for the helper, and two
permissions for Henia, asked once by macOS: Accessibility (System Settings > Privacy &
Security > Accessibility) to read and press elements, Screen Recording for the shot.
When Accessibility is missing `app_open` explains where to turn it on. The window is
found by title, app name, bundle id or process number, or started from an `.app` or a
program. Resizing works; the system's dark mode is left alone.

### Windows (WPF, WinUI, WinForms, Win32, any desktop app)

Works out of the box (Windows PowerShell 5.1 and .NET Framework are part of Windows).
The helper is per-monitor DPI aware, so boxes and shots are in the same physical pixels
at any scaling; `PrintWindow` with full content captures WebView2 and DirectX windows.
A window is found by title, process name or number, or started from a program with
`args`; Henia closes only a window its own program opened, and leaves one that asks to
save. The window can be resized (and is put back on close).

### Linux (GTK, Qt, Electron, Tauri, Java with the bridge)

Needs python3 with GObject and the AT-SPI typelib: Debian and Ubuntu
`sudo apt install python3-gi gir1.2-atspi-2.0 at-spi2-core`, Fedora
`sudo dnf install python3-gobject at-spi2-core`, Arch
`sudo pacman -S python-gobject at-spi2-core`. Qt apps need
`QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` (Henia sets it for a program it starts), Electron
apps `--force-renderer-accessibility`. The shot comes from the X11 display; on Wayland
from `grim` (wlroots), `gnome-screenshot` or `spectacle`, cut to the window.

### Flutter in debug mode

`flutter` takes the VM service address `flutter run` prints
(`http://127.0.0.1:PORT/TOKEN=/`), or `auto` on Android (Henia reads it from the app's
logcat and forwards the port). Henia calls `ext.flutter.inspector.getRootWidgetTree`
(summary tree with previews; older SDKs `getRootWidgetSummaryTreeWithPreviews`) for the
widgets the project created and their text, then evaluates one expression in
`package:flutter/src/widgets/widget_inspector.dart` that gives each widget's global box
(`RenderBox.localToGlobal`), its `ValueKey` and whether a `RenderParagraph` exceeded its
lines with clip or fade. Boxes go to shot pixels with the device pixel ratio, from the
platform view that hosts Flutter. Evaluation needs `flutter run` (debug); without it, or
in a release build, the platform tree is used. Shots and input stay with the platform.

## Native layout check

`ui_check` on a native app runs `henia_eyes::check` on the tree and the shot's pixels, with
the same report as the web check (`UiFinding`, the same `UiRule` values):

- `clipped`: an element cut by the screen edge (error), or reaching past a parent that
  clips (warning; Android views only, since UIA, AX and UIKit boxes need not hold their
  children). Elements inside a scrolling container are skipped. More than 1.5px.
- `overlap`: a control covered at its center by another control, not its ancestor or
  descendant, with a different box, in the same scrolling container.
- `tap_target`: a control below 48dp (Android), 44pt (iOS, macOS) or 24px (desktop),
  fully on screen. On the desktop a small control with nothing to click within its 24px
  circle is fine (WCAG 2.5.8).
- `text_cut`: only where the tree says the text was cut (Flutter today), not when it
  ends with an ellipsis.
- `contrast`: for each enabled text, link, heading or text button, the box's pixels are
  read: the background is the most common color (it must cover 35% or the box is
  skipped as busy), the text is the color with enough pixels (1.2%) that stands out most.
  The ink height gives the text size; WCAG AA asks 4.5:1, or 3:1 from 24 units. Error
  below 3:1 (2:1 large), warning below the need.
- `empty_box`: an empty list, table, tree or scroll area of at least 48x48 units whose
  pixels show nothing (98% one color) and no message over it.

By default a native app is checked at its size and theme now; `sizes` resize a desktop
window and `themes` switch a phone or simulator for the check only, then everything goes
back. The same shot twice (a desktop that keeps its theme) is checked once.

## Permissions and safety

- Opening a native target asks like starting a program: `tool:app_open:android:<device>:<package|apk|screen>`,
  `tool:app_open:ios:<device>:<bundle|app|screen>`, `tool:app_open:exe:<path>:<folder>:<args as JSON>`,
  `tool:app_open:process:<name>`, `tool:app_open:title:<text>`, `tool:app_open:list`.
  A window known only by its title or process number is never allowed always.
- Plan mode looks only: no starting, installing or booting, no taps, typing, keys,
  swipes, launch or stop, and on a native app no back, reload or scroll.
- Input reaches only the target: the helper brings the window to the front, checks that
  the point clicked shows it and that the keyboard focus is in it, and refuses a password
  field, in the same call; what cannot be read counts as not allowed.
- Close stops only what Henia started (an emulator it booted, a program it launched, an
  app it started), puts back what it changed (window size, night mode, app locale,
  simulator appearance) and leaves everything it only attached to running.

## Tests

- `cargo test -p henia-eyes`: parsing and conversion of every platform's output from
  fixtures in `crates/henia-eyes/tests/fixtures` (uiautomator XML, UIA, AX, AT-SPI,
  idb, simctl, Flutter inspector), selectors, keys and every native rule.
- `HENIA_TEST_WINDOWS=1 cargo test -p henia-eyes --test real_windows`: a window that is
  open (`HENIA_TEST_WINDOW`, default `Henia`) and Notepad on a file of its own.
- `HENIA_TEST_ANDROID=1 cargo test -p henia-eyes --test real_android`: boots the AVD
  `HENIA_TEST_AVD` (default `Pixel_6`) without a window and drives Settings.
- `HENIA_TEST_FLUTTER_URL=<VM service address> cargo test -p henia-eyes --test real_flutter`:
  checks a debug desktop probe with `ValueKey('press')`, `ValueKey('count')`,
  `ValueKey('title')` and `ValueKey('tiny')`. The title must be clipped to one line,
  and pressing the button must change the count. The test may run repeatedly without
  restarting the probe. The Flutter VM's process identifies the target window.
- The real tests return immediately when their opt-in environment variable is absent;
  a default `cargo test` run compiles them but does not verify a real device or window.
- `cargo check -p henia-eyes --target aarch64-apple-darwin` and
  `--target x86_64-unknown-linux-gnu` type-check the macOS, iOS and Linux code from any
  host.

## Point review

The local desktop session opens a compact `Show me where` panel from the session title menu
for the app already opened by that session. Capture uses the shared `Eyes.driver()` shot and tree, so web and native
screens use the same selector and pixel coordinates. A note keeps its screenshot, page,
point, selector, bounds and text. Drafts are stored by session and can be removed or marked
resolved. Sending adds the unsent notes to a normal session message with their screenshots
listed under `Attached files:`. Sent notes stay in the panel so the user or agent can track
and resolve them; later notes form another batch and carry their review ids in the message.

The panel can also click, press a key, scroll and type through the existing `app_act` path.
That path keeps app ownership and origin permissions, refuses actions in plan mode, and
checks focused password and code fields before typing. Review commands are local desktop
commands and are not enabled for network or remote clients.
