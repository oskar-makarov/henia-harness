//! The Android driver on a real emulator. Runs only with `HENIA_TEST_ANDROID=1`; it boots
//! the AVD named by `HENIA_TEST_AVD` (default `Pixel_6`) without a window, opens Settings,
//! and stops the emulator at the end: `cargo test -p henia-eyes --test real_android`.
//! `HENIA_TEST_OUT` keeps the shots, the dump and the findings in a folder.

use std::sync::Arc;
use std::time::Duration;

use henia_eyes::android::{self, AndroidDriver, AndroidSpec};
use henia_eyes::driver::{Action, Driver, Host, PlainHost, View};
use henia_protocol::AppTheme;

fn keep(name: &str, bytes: &[u8]) {
    if let Ok(dir) = std::env::var("HENIA_TEST_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}

fn mean_luma(png: &[u8]) -> f64 {
    let img = henia_eyes::image::Image::decode(png).unwrap();
    let sum: u64 = img
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| (u64::from(p[0]) * 299 + u64::from(p[1]) * 587 + u64::from(p[2]) * 114) / 1000)
        .sum();
    sum as f64 / (img.width * img.height) as f64
}

fn findings_text(found: &[henia_eyes::Raw]) -> String {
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
}

#[tokio::test]
async fn settings_on_a_booted_emulator() {
    if std::env::var("HENIA_TEST_ANDROID").as_deref() != Ok("1") {
        return;
    }
    let avd = std::env::var("HENIA_TEST_AVD").unwrap_or_else(|_| "Pixel_6".into());
    let dir = std::env::temp_dir().join("henia-eyes-test");
    std::fs::create_dir_all(&dir).unwrap();
    let host: Arc<dyn Host> = Arc::new(PlainHost(dir));
    let adb = android::find_adb().expect("adb is installed");
    let before = android::devices(&adb).await.unwrap_or_default();
    let started = std::time::Instant::now();
    let driver = AndroidDriver::open(
        host,
        AndroidSpec {
            device: Some(avd.clone()),
            package: Some("com.android.settings".into()),
            headless: true,
            wait: Duration::from_secs(420),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let boot_s = started.elapsed().as_secs();
    let serial = driver.adb().serial.clone();
    // Whatever happens next, the emulator is stopped.
    let mut report = String::new();
    let outcome = steps(&driver, &mut report).await;
    driver.close().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let left = android::devices(&adb).await.unwrap_or_default();
    println!("open {boot_s} s\n{report}");
    keep(
        "android.txt",
        format!("open {boot_s} s\n{report}").as_bytes(),
    );
    outcome.unwrap();
    // An emulator Henia booted is stopped; one that was running already stays.
    let was_running = before.iter().any(|d| d.serial == serial);
    assert_eq!(
        left.iter().any(|d| d.serial == serial),
        was_running,
        "{serial}: before {before:?}, after {left:?}"
    );
}

async fn steps(driver: &AndroidDriver, report: &mut String) -> Result<(), String> {
    let target = driver.target();
    report.push_str(&format!("target {target:?}\n"));
    if target
        .os
        .as_deref()
        .is_none_or(|o| !o.starts_with("Android "))
    {
        return Err(format!("no Android version: {target:?}"));
    }
    // A freshly booted emulator takes its time: wait for the list, as an agent would.
    let t0 = std::time::Instant::now();
    driver
        .act(Action::WaitFor {
            selector: "id=com.android.settings:id/recycler_view".into(),
            timeout_ms: 180_000,
        })
        .await?;
    report.push_str(&format!(
        "settings list shown after {} s\n",
        t0.elapsed().as_secs()
    ));
    // Light first, whatever the device was in: close puts the device's own mode back.
    let applied = driver
        .apply(&View {
            theme: AppTheme::Light,
            themed: true,
            ..View::default()
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    report.push_str(&format!(
        "applied {}x{} {:?}\n",
        applied.width, applied.height, applied.theme
    ));
    let (url, title) = driver.location().await?;
    report.push_str(&format!("location {url} {title}\n"));
    if !url.starts_with("android://com.android.settings/") {
        return Err(format!("Settings is not in front: {url}"));
    }
    let t0 = std::time::Instant::now();
    let shot = driver.shot().await?;
    let shot_ms = t0.elapsed().as_millis();
    let t0 = std::time::Instant::now();
    let tree = driver.tree().await?;
    let tree_ms = t0.elapsed().as_millis();
    report.push_str(&format!(
        "shot {}x{} in {shot_ms} ms, tree {} nodes in {tree_ms} ms, scale {}\n",
        shot.width,
        shot.height,
        tree.nodes.len(),
        tree.scale
    ));
    if (shot.width, shot.height) != (applied.width, applied.height) {
        return Err("the shot is not the screen's size".into());
    }
    for (i, s) in tree.selectors().iter().enumerate() {
        if tree.find(s) != Ok(i) {
            return Err(format!("selector {s} does not find node {i}"));
        }
    }
    keep("settings-light.png", &shot.png);
    let outline = tree.outline(None, 250);
    keep("settings-outline.txt", outline.as_bytes());
    keep(
        "settings-tree.json",
        serde_json::to_string_pretty(&tree)
            .unwrap_or_default()
            .as_bytes(),
    );
    let found = driver.check(None, &shot).await?;
    report.push_str(&format!(
        "light findings {}\n{}\n",
        found.len(),
        findings_text(&found)
    ));

    // Tap a row through its selector, look, go back.
    // A row of the list: it takes a tap and holds a title.
    let row = (0..tree.nodes.len())
        .find(|&i| {
            let n = &tree.nodes[i];
            n.clickable
                && n.visible
                && n.rect.is_some_and(|r| r.y > 400.0)
                && tree
                    .subtree(i)
                    .into_iter()
                    .skip(1)
                    .any(|j| tree.nodes[j].role == "text" && !tree.nodes[j].text.is_empty())
        })
        .ok_or("no row to tap")?;
    let selector = tree.selectors()[row].clone();
    let at = driver.locate(&selector).await?;
    driver
        .act(Action::Tap {
            x: at.x,
            y: at.y,
            node: at.node,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (inside, _) = driver.location().await?;
    report.push_str(&format!(
        "tapped {selector} at {:.0},{:.0}: now {inside}\n",
        at.x, at.y
    ));
    let inner = driver.shot().await?;
    keep("settings-inner.png", &inner.png);
    driver.act(Action::Back).await?;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    report.push_str(&format!("after back: {}\n", driver.location().await?.0));

    // Scroll the list down and back.
    driver
        .act(Action::Scroll {
            x: f64::from(applied.width) / 2.0,
            y: f64::from(applied.height) * 0.7,
            delta: 600.0,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    report.push_str(&format!("after scroll: {}\n", driver.location().await?.0));
    let scrolled = driver.tree().await?;
    report.push_str(&format!(
        "after scrolling: first title {:?}\n",
        scrolled
            .nodes
            .iter()
            .find(|n| n.role == "text" && n.visible)
            .map(|n| n.text.clone())
    ));
    driver
        .act(Action::Swipe {
            x: f64::from(applied.width) / 2.0,
            y: f64::from(applied.height) * 0.3,
            x2: f64::from(applied.width) / 2.0,
            y2: f64::from(applied.height) * 0.8,
            ms: 300,
        })
        .await?;

    tokio::time::sleep(Duration::from_millis(800)).await;
    report.push_str(&format!("after swipe: {}\n", driver.location().await?.0));
    // Dark mode, set by Henia and put back on close.
    let dark = driver
        .apply(&View {
            theme: AppTheme::Dark,
            themed: true,
            ..View::default()
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    report.push_str(&format!("after dark: {}\n", driver.location().await?.0));
    let dark_shot = driver.shot().await?;
    keep("settings-dark.png", &dark_shot.png);
    let (light_luma, dark_luma) = (mean_luma(&shot.png), mean_luma(&dark_shot.png));
    report.push_str(&format!(
        "dark applied {:?}, mean luma light {light_luma:.0} dark {dark_luma:.0}\n",
        dark.theme
    ));
    if dark_luma >= light_luma {
        return Err("the dark shot is not darker".into());
    }
    let found = driver.check(None, &dark_shot).await?;
    report.push_str(&format!(
        "dark findings {}\n{}\n",
        found.len(),
        findings_text(&found)
    ));

    // A field takes text: the dialer's number, found by its hint, typed into, then left.
    driver
        .adb()
        .shell("am start -W -a android.intent.action.DIAL")
        .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let field = driver.locate("textbox \"Phone Number\"").await?;
    driver
        .act(Action::Tap {
            x: field.x,
            y: field.y,
            node: field.node,
        })
        .await?;
    if driver.focus_is_secret().await? {
        return Err("the number field reads as a password".into());
    }
    // One digit at a time: the dialer formats the number as it comes, and a burst of keys
    // on a busy emulator can land around its cursor moves.
    for digit in ["1", "2", "3", "4", "5"] {
        driver.act(Action::Type { text: digit.into() }).await?;
    }
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let t = driver.tree().await?;
    let typed = t
        .nodes
        .iter()
        .find(|n| n.id.as_deref().is_some_and(|i| i.ends_with(":id/digits")))
        .map(|n| n.text.clone())
        .unwrap_or_default();
    report.push_str(&format!("typed into the dialer: {typed:?}\n"));
    keep("dialer-typed.png", &driver.shot().await?.png);
    if typed
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        != "12345"
    {
        return Err(format!("the typed number is not in the field: {typed:?}"));
    }
    driver.act(Action::Back).await?;
    driver.act(Action::Back).await?;
    // Back in Settings (started again if Android let it go), its own log lines.
    driver.act(Action::Launch).await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let logs = driver.logs(20).await?;
    report.push_str(&format!(
        "logs: {} lines from {}\n",
        logs.lines.len(),
        logs.source
    ));
    if logs.lines.is_empty() {
        return Err("no logcat lines for Settings".into());
    }
    Ok(())
}
