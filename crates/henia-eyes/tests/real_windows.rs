//! The Windows driver on real windows. Runs only with `HENIA_TEST_WINDOWS=1` (it opens
//! Notepad and reads another window): `cargo test -p henia-eyes --test real_windows`.
//! `HENIA_TEST_WINDOW` names a window to attach to and check (default `Henia`);
//! `HENIA_TEST_OUT` keeps the shots and reports in a folder.

use std::sync::Arc;
use std::time::Duration;

use henia_eyes::driver::{Action, Driver, Host, PlainHost, View};
use henia_eyes::win::{DesktopSpec, Uia, WindowsDriver};

fn enabled() -> bool {
    cfg!(windows) && std::env::var("HENIA_TEST_WINDOWS").as_deref() == Ok("1")
}

fn host() -> Arc<dyn Host> {
    let dir = std::env::temp_dir().join("henia-eyes-test");
    std::fs::create_dir_all(&dir).unwrap();
    Arc::new(PlainHost(dir))
}

/// Empty input exercises the focus guard without changing the user's text or files.
#[tokio::test]
async fn an_embedded_webview_focus_belongs_to_its_host_window() {
    let Ok(title) = std::env::var("HENIA_TEST_WEBVIEW_WINDOW") else {
        return;
    };
    if !cfg!(windows) {
        return;
    }
    let uia = Uia::new(host()).unwrap();
    let window = uia
        .windows()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.title == title && w.process.eq_ignore_ascii_case("henia"))
        .expect("the explicitly selected Henia window");
    let result = uia
        .call(serde_json::json!({"op":"type","hwnd":window.hwnd,"text":""}))
        .await;
    uia.stop().await;
    assert!(
        result.is_ok(),
        "the host's WebView2 focus must be accepted: {result:?}"
    );
}

fn keep(name: &str, bytes: &[u8]) {
    if let Ok(dir) = std::env::var("HENIA_TEST_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}

#[tokio::test]
async fn an_existing_window_is_seen_and_checked_without_changing_it() {
    if !enabled() {
        return;
    }
    let title = std::env::var("HENIA_TEST_WINDOW").unwrap_or_else(|_| "Henia".into());
    let driver = WindowsDriver::open(
        host(),
        DesktopSpec {
            window: Some(title.clone()),
            wait: Duration::from_secs(5),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let applied = driver.apply(&View::default()).await.unwrap();
    let shot = driver.shot().await.unwrap();
    let shot_ms = started.elapsed().as_millis();
    assert_eq!((shot.width, shot.height), (applied.width, applied.height));
    let started = std::time::Instant::now();
    let tree = driver.tree().await.unwrap();
    let tree_ms = started.elapsed().as_millis();
    assert!(tree.nodes.len() > 5, "{} nodes", tree.nodes.len());
    // Every selector finds its own element again.
    for (i, s) in tree.selectors().iter().enumerate() {
        assert_eq!(tree.find(s), Ok(i), "{s}");
    }
    let outline = driver.outline(None).await.unwrap();
    let found = driver.check(None, &shot).await.unwrap();
    let report = format!(
        "{title}: {}x{} scale {} theme {:?}, {} nodes ({tree_ms} ms tree, {shot_ms} ms shot), target {:?}\n\nOUTLINE\n{outline}\n\nFINDINGS {}\n{}",
        shot.width,
        shot.height,
        tree.scale,
        applied.theme,
        tree.nodes.len(),
        driver.target(),
        found.len(),
        found
            .iter()
            .map(|f| format!("[{:?}] {:?} {} {}: {}", f.severity, f.rule, f.selector, f.measure, f.reason))
            .collect::<Vec<_>>()
            .join("\n")
    );
    println!("{report}");
    keep(&format!("{}.png", title.to_lowercase()), &shot.png);
    keep(&format!("{}.txt", title.to_lowercase()), report.as_bytes());
    keep(
        &format!("{}-tree.json", title.to_lowercase()),
        serde_json::to_string_pretty(&tree).unwrap().as_bytes(),
    );
    driver.close().await;
    // Attached only: the window is still there.
    let uia = Uia::new(host()).unwrap();
    let still = uia.windows().await.unwrap();
    uia.stop().await;
    assert!(still.iter().any(|w| w.title.contains(&title)));
}

/// Notepad on Windows 11 brings back the tabs the user had open: the test works only in
/// a file of its own, checks that its tab is the one shown before typing, saves it, closes
/// its tab, and never touches another tab.
#[tokio::test]
async fn notepad_opens_its_own_file_takes_text_resizes_and_closes() {
    if !enabled() {
        return;
    }
    let dir = std::env::temp_dir().join("henia-eyes-test");
    std::fs::create_dir_all(&dir).unwrap();
    let name = format!("henia-eyes-{}.txt", std::process::id());
    let file = dir.join(&name);
    std::fs::write(&file, "start\r\n").unwrap();
    let uia = Uia::new(host()).unwrap();
    let before: Vec<_> = uia
        .windows()
        .await
        .unwrap()
        .into_iter()
        .filter(|w| w.process.eq_ignore_ascii_case("notepad"))
        .collect();
    uia.stop().await;
    let driver = WindowsDriver::open(
        host(),
        DesktopSpec {
            exe: Some("notepad.exe".into()),
            args: vec![file.display().to_string()],
            wait: Duration::from_secs(20),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Our file is the tab shown, or the test stops before it types anything.
    let mut ours = false;
    for _ in 0..20 {
        let (_, title) = driver.location().await.unwrap();
        let tree = driver.tree().await.unwrap();
        let tab_ok = tree
            .nodes
            .iter()
            .filter(|n| n.role == "tab")
            .all(|n| !n.selected || n.name.contains(&name));
        if title.contains(&name) && tab_ok {
            ours = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !ours {
        driver.close().await;
        panic!("Notepad does not show the test's own file: nothing was typed.");
    }
    // Whatever happens, the window is closed the normal way, so Notepad keeps its session.
    let outcome = notepad_steps(&driver, &name).await;
    driver.close().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let saved = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    outcome.unwrap();
    assert!(saved.contains("Henia sees Notepad"), "{saved:?}");
    let uia = Uia::new(host()).unwrap();
    let after: Vec<_> = uia
        .windows()
        .await
        .unwrap()
        .into_iter()
        .filter(|w| w.process.eq_ignore_ascii_case("notepad"))
        .collect();
    uia.stop().await;
    assert_eq!(
        after.len(),
        before.len(),
        "the Notepad window Henia opened is closed, the others stay: {after:?}"
    );
}

async fn notepad_steps(driver: &WindowsDriver, name: &str) -> Result<(), String> {
    let applied = driver
        .apply(&View {
            width: 900,
            height: 640,
            sized: true,
            ..Default::default()
        })
        .await?;
    if (applied.width, applied.height) != (900, 640) {
        return Err(format!(
            "resized to {}x{}: {:?}",
            applied.width, applied.height, applied.notes
        ));
    }
    let tree = driver.tree().await?;
    let editor = tree
        .nodes
        .iter()
        .position(|n| n.role == "textbox" && n.editable)
        .ok_or("Notepad has no text box")?;
    let selector = tree.selectors()[editor].clone();
    let at = driver.locate(&selector).await?;
    driver
        .act(Action::Tap {
            x: at.x,
            y: at.y,
            node: at.node,
        })
        .await?;
    if driver.focus_is_secret().await? {
        return Err("the focus is a password field".into());
    }
    driver
        .act(Action::Key {
            key: "ctrl+End".into(),
        })
        .await?;
    driver
        .act(Action::Type {
            text: "Henia sees Notepad".into(),
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let tree = driver.tree().await?;
    let shot = driver.shot().await?;
    if (shot.width, shot.height) != (900, 640) {
        return Err(format!("shot {}x{}", shot.width, shot.height));
    }
    keep("notepad.png", &shot.png);
    keep(
        "notepad-tree.json",
        serde_json::to_string_pretty(&tree)
            .unwrap_or_default()
            .as_bytes(),
    );
    keep("notepad.txt", tree.outline(None, 250).as_bytes());
    let found = driver.check(None, &shot).await?;
    keep(
        "notepad-findings.txt",
        found
            .iter()
            .map(|f| {
                format!(
                    "[{:?}] {:?} {} {}: {}",
                    f.severity, f.rule, f.selector, f.measure, f.reason
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            .as_bytes(),
    );
    // Save our file, then close its tab: the user's tabs are not touched.
    driver
        .act(Action::Key {
            key: "ctrl+s".into(),
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (_, title) = driver.location().await?;
    if !title.contains(name) {
        return Err(format!("not on our tab any more: {title}"));
    }
    driver
        .act(Action::Key {
            key: "ctrl+w".into(),
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    Ok(())
}
