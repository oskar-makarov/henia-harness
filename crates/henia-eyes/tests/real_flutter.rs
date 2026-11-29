//! The Flutter driver on a real debug app. Runs only with `HENIA_TEST_FLUTTER_URL` set to
//! the VM service address `flutter run` printed for a desktop app that shows a
//! `ValueKey('press')` button counting presses into `ValueKey('count')`, a one-line
//! `ValueKey('title')` text cut with `TextOverflow.clip`, and a 16px `ValueKey('tiny')`
//! icon button. `HENIA_TEST_OUT` keeps the shot and the report.

use std::sync::Arc;
use std::time::Duration;

use henia_eyes::driver::{Action, Driver, Host, PlainHost, View};
use henia_eyes::open::{self, Spec, Target};
use henia_eyes::win::DesktopSpec;
use henia_protocol::UiRule;

fn keep(name: &str, bytes: &[u8]) {
    if let Ok(dir) = std::env::var("HENIA_TEST_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}

#[tokio::test]
async fn a_debug_flutter_app_gives_its_widget_tree_with_real_boxes() {
    let Ok(url) = std::env::var("HENIA_TEST_FLUTTER_URL") else {
        return;
    };
    let dir = std::env::temp_dir().join("henia-eyes-test");
    std::fs::create_dir_all(&dir).unwrap();
    let host: Arc<dyn Host> = Arc::new(PlainHost(dir));
    let driver = open::open(
        host,
        Target {
            spec: Spec::Desktop(DesktopSpec {
                wait: Duration::from_secs(10),
                ..Default::default()
            }),
            flutter: Some(url),
        },
    )
    .await
    .unwrap();
    let mut report = String::new();
    let outcome = steps(driver.as_ref(), &mut report).await;
    driver.close().await;
    println!("{report}");
    keep("flutter.txt", report.as_bytes());
    outcome.unwrap();
}

async fn steps(driver: &dyn Driver, report: &mut String) -> Result<(), String> {
    let target = driver.target();
    report.push_str(&format!("target {target:?}\n"));
    if !target.flutter {
        return Err("the target does not say Flutter".into());
    }
    let applied = driver.apply(&View::default()).await?;
    let shot = driver.shot().await?;
    let t0 = std::time::Instant::now();
    let tree = driver.tree().await?;
    report.push_str(&format!(
        "shot {}x{}, tree from {} with {} nodes in {} ms, scale {}\n",
        shot.width,
        shot.height,
        tree.source,
        tree.nodes.len(),
        t0.elapsed().as_millis(),
        tree.scale
    ));
    report.push_str(&format!("{}\n", tree.outline(None, 250)));
    if tree.source != "flutter" {
        return Err("the tree is the platform's, not the inspector's".into());
    }
    if (shot.width, shot.height) != (applied.width, applied.height) {
        return Err("the shot is not the window's size".into());
    }
    let press = tree.find("id=press")?;
    let b = &tree.nodes[press];
    if b.role != "button" || b.name != "Press me" || !b.clickable {
        return Err(format!("the button reads wrong: {b:?}"));
    }
    let r = b.rect.ok_or("the button has no box")?;
    if r.x < 0.0
        || r.y < 0.0
        || r.x + r.width > shot.width as f64
        || r.y + r.height > shot.height as f64
    {
        return Err(format!("the button's box is off the shot: {r:?}"));
    }
    let title = tree.find("id=title")?;
    if tree.nodes[title].truncated != Some(true) {
        return Err(format!(
            "the cut title is not marked cut: {:?}",
            tree.nodes[title]
        ));
    }
    keep("flutter.png", &shot.png);
    let found = driver.check(None, &shot).await?;
    report.push_str(&format!(
        "findings {}\n{}\n",
        found.len(),
        found
            .iter()
            .map(|f| format!(
                "[{:?}] {:?} {} {}: {}",
                f.severity, f.rule, f.selector, f.measure, f.reason
            ))
            .collect::<Vec<_>>()
            .join("\n")
    ));
    if !found
        .iter()
        .any(|f| f.rule == UiRule::TextCut && f.selector == "id=title")
    {
        return Err("the cut title is not found".into());
    }
    // 16px, with nothing else to click within its 24px circle: fine on a desktop (WCAG 2.5.8).
    let tiny = tree.nodes[tree.find("id=tiny")?]
        .rect
        .ok_or("the small button has no box")?;
    if (tiny.width.round(), tiny.height.round()) != (16.0, 16.0) {
        return Err(format!("the small button measures {tiny:?}"));
    }
    if found.iter().any(|f| f.rule == UiRule::TapTarget) {
        return Err("a lone 16px button on a desktop is not a problem".into());
    }
    // A tap where the inspector says the button is.
    let before = tree.nodes[tree.find("id=count")?].text.clone();
    let at = driver.locate("id=press").await?;
    driver
        .act(Action::Tap {
            x: at.x,
            y: at.y,
            node: at.node,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let after_tree = driver.tree().await?;
    let after = after_tree.nodes[after_tree.find("id=count")?].text.clone();
    report.push_str(&format!("count before {before:?}, after {after:?}\n"));
    if before == after {
        return Err("the tap did not reach the button".into());
    }
    Ok(())
}
