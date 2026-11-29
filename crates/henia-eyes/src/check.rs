//! `ui_check` for native apps: the rules of the web check, adapted to what a native tree
//! gives, measured on the tree and on the pixels of the shot. Nothing is reported without a
//! measurement, and where a platform's tree cannot tell (text cut off, on most of them) the
//! rule does not run.

use henia_protocol::{UiFinding, UiRect, UiRule, UiSeverity};
use serde::{Deserialize, Serialize};

use crate::image::{contrast, Image};
use crate::tree::{Tree, Unit};

/// One finding of one shot, as a check returns it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Raw {
    pub rule: UiRule,
    pub severity: UiSeverity,
    pub selector: String,
    pub rect: UiRect,
    pub measure: String,
    pub reason: String,
}

/// The findings of all shots, each problem once with the shots it was found in. Errors
/// come first, then in the order found.
pub fn merge(shots: Vec<(u32, Vec<Raw>)>) -> Vec<UiFinding> {
    let mut out: Vec<UiFinding> = Vec::new();
    for (shot, raws) in shots {
        for raw in raws {
            match out
                .iter_mut()
                .find(|f| f.rule == raw.rule && f.selector == raw.selector)
            {
                Some(found) => {
                    if !found.shots.contains(&shot) {
                        found.shots.push(shot);
                        found.rects.push(raw.rect);
                    }
                    if raw.severity == UiSeverity::Error {
                        found.severity = UiSeverity::Error;
                    }
                }
                None => out.push(UiFinding {
                    rule: raw.rule,
                    severity: raw.severity,
                    selector: raw.selector,
                    measure: raw.measure,
                    reason: raw.reason,
                    shots: vec![shot],
                    rects: vec![raw.rect],
                }),
            }
        }
    }
    let rank = |s: UiSeverity| match s {
        UiSeverity::Error => 0,
        UiSeverity::Warning => 1,
    };
    out.sort_by_key(|f| rank(f.severity));
    out
}

/// What a platform asks of a control's size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    /// The smallest side, in the tree's unit.
    pub min: f64,
    /// A smaller control is fine when nothing else to tap is within a circle of `min`
    /// around its center (WCAG 2.5.8). Desktop only: phone guidelines ask for the size.
    pub spacing_exception: bool,
}

impl Targets {
    pub fn for_unit(unit: Unit) -> Targets {
        match unit {
            Unit::Dp => Targets {
                min: 48.0,
                spacing_exception: false,
            },
            Unit::Pt => Targets {
                min: 44.0,
                spacing_exception: false,
            },
            Unit::Px => Targets {
                min: 24.0,
                spacing_exception: true,
            },
        }
    }
}

/// The roles of controls, for the overlap and size rules.
pub const CONTROLS: [&str; 13] = [
    "button", "link", "textbox", "checkbox", "radio", "switch", "combobox", "slider", "tab",
    "menuitem", "listitem", "treeitem", "cell",
];

/// How far past an edge counts as cut: subpixel rounding is not.
const CUT: f64 = 1.5;

fn r1(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r:.1}")
    }
}

fn intersect(a: &UiRect, b: &UiRect) -> Option<UiRect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let r = (a.x + a.width).min(b.x + b.width);
    let bt = (a.y + a.height).min(b.y + b.height);
    (r > x && bt > y).then_some(UiRect {
        x,
        y,
        width: r - x,
        height: bt - y,
    })
}

fn contains_point(r: &UiRect, x: f64, y: f64) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height
}

fn same_rect(a: &UiRect, b: &UiRect) -> bool {
    (a.x - b.x).abs() <= 1.0
        && (a.y - b.y).abs() <= 1.0
        && (a.width - b.width).abs() <= 1.0
        && (a.height - b.height).abs() <= 1.0
}

/// Runs the native rules on a tree and its shot. `under` limits the check to a subtree.
pub fn check(tree: &Tree, shot: Option<&Image>, under: Option<usize>) -> Vec<Raw> {
    let mut out = Vec::new();
    if tree.nodes.is_empty() {
        return out;
    }
    let selectors = tree.selectors();
    let scope: Vec<usize> = match under {
        Some(i) => tree.subtree(i),
        None => (0..tree.nodes.len()).collect(),
    };
    let screen = UiRect {
        x: 0.0,
        y: 0.0,
        width: tree.width,
        height: tree.height,
    };
    let units = |px: f64| px / tree.scale;
    let shown: Vec<bool> = (0..tree.nodes.len()).map(|i| tree.shown(i)).collect();
    let boxed = |i: usize| -> Option<UiRect> {
        let r = tree.nodes[i].rect?;
        (shown[i] && r.width >= 1.0 && r.height >= 1.0).then_some(r)
    };
    // Fully on the screen: a box cut by the screen edge measures less than it is.
    let on_screen = |r: &UiRect| {
        r.x >= -CUT
            && r.y >= -CUT
            && r.x + r.width <= tree.width + CUT
            && r.y + r.height <= tree.height + CUT
    };

    // ---- clipped: by the screen, or by a parent that does not scroll ---------------------
    for &i in &scope {
        let Some(r) = boxed(i) else { continue };
        if i == 0 || tree.scroller(i).is_some() {
            continue;
        }
        let Some(inside) = intersect(&r, &screen) else {
            continue;
        };
        let lost = (r.width * r.height - inside.width * inside.height).max(0.0);
        let past = [
            -r.x,
            -r.y,
            r.x + r.width - tree.width,
            r.y + r.height - tree.height,
        ]
        .into_iter()
        .fold(0.0f64, f64::max);
        if past > CUT && lost > 0.0 {
            out.push(Raw {
                rule: UiRule::Clipped,
                severity: UiSeverity::Error,
                selector: selectors[i].clone(),
                rect: r,
                measure: format!("{}px", r1(past)),
                reason: format!(
                    "{} is cut by {}px at the edge of the screen.",
                    selectors[i],
                    r1(past)
                ),
            });
            continue;
        }
        let Some(p) = tree.nodes[i].parent else {
            continue;
        };
        if !tree.clips || p == 0 || tree.nodes[p].scrollable {
            continue;
        }
        let Some(pr) = boxed(p) else { continue };
        let past = [
            pr.x - r.x,
            pr.y - r.y,
            r.x + r.width - (pr.x + pr.width),
            r.y + r.height - (pr.y + pr.height),
        ]
        .into_iter()
        .fold(0.0f64, f64::max);
        // A child as big as its parent or bigger is a layout wrapper, not a cut.
        let wrapper = r.width >= pr.width - CUT && r.height >= pr.height - CUT;
        if past > CUT && !wrapper && intersect(&r, &pr).is_some() {
            out.push(Raw {
                rule: UiRule::Clipped,
                severity: UiSeverity::Warning,
                selector: selectors[i].clone(),
                rect: r,
                measure: format!("{}px", r1(past)),
                reason: format!(
                    "{} reaches {}px past the edge of {}.",
                    selectors[i],
                    r1(past),
                    selectors[p]
                ),
            });
        }
    }

    // ---- overlap: a control covered at its center by another one -------------------------
    // Controls a user aims at; a clickable page or panel is not one.
    let controls: Vec<usize> = (0..tree.nodes.len())
        .filter(|&i| {
            let n = &tree.nodes[i];
            n.interactive()
                && CONTROLS.contains(&n.role.as_str())
                && boxed(i).is_some()
                && tree.active(i)
        })
        .collect();
    let mut pairs = std::collections::HashSet::new();
    for &i in controls.iter().filter(|i| scope.contains(i)) {
        let r = boxed(i).unwrap_or(screen);
        let (cx, cy) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
        for &j in &controls {
            if i == j || tree.is_ancestor(i, j) || tree.is_ancestor(j, i) {
                continue;
            }
            let o = boxed(j).unwrap_or(screen);
            // Floating over a list (a button over scrolled rows) is how it is meant to be.
            if same_rect(&r, &o) || tree.scroller(i) != tree.scroller(j) {
                continue;
            }
            if contains_point(&o, cx, cy) && pairs.insert((i.min(j), i.max(j))) {
                let both = intersect(&r, &o).unwrap_or(r);
                out.push(Raw {
                    rule: UiRule::Overlap,
                    severity: UiSeverity::Error,
                    selector: selectors[i].clone(),
                    rect: r,
                    measure: format!("{}x{}px", r1(both.width), r1(both.height)),
                    reason: format!(
                        "{} is covered at its center by {} (they overlap by {}x{}px).",
                        selectors[i],
                        selectors[j],
                        r1(both.width),
                        r1(both.height)
                    ),
                });
                break;
            }
        }
    }

    // ---- tap targets --------------------------------------------------------------------
    let targets = Targets::for_unit(tree.unit);
    let unit = tree.unit.name();
    // A box flush with the edge of the list it scrolls in is partly scrolled out: the platform
    // gives only the part shown (Android does), which says nothing of the control's size.
    // Elsewhere the box is whole and reaches past the scrolling container's edge.
    let scrolled_out = |i: usize, r: &UiRect| {
        tree.ancestors(i)
            .filter(|&a| tree.nodes[a].scrollable)
            .filter_map(boxed)
            .any(|s| {
                let past = r.y < s.y - CUT
                    || r.y + r.height > s.y + s.height + CUT
                    || r.x < s.x - CUT
                    || r.x + r.width > s.x + s.width + CUT;
                let flush = tree.clips
                    && ((r.y - s.y).abs() <= CUT
                        || (r.y + r.height - (s.y + s.height)).abs() <= CUT);
                past || flush
            })
    };
    for &i in controls.iter().filter(|i| scope.contains(i)) {
        let Some(r) = boxed(i) else { continue };
        if !on_screen(&r) || tree.nodes[i].role == "window" {
            continue;
        }
        let (w, h) = (units(r.width), units(r.height));
        if w >= targets.min - 0.5 && h >= targets.min - 0.5 {
            continue;
        }
        if scrolled_out(i, &r) {
            continue;
        }
        let mut crowded = None;
        if targets.spacing_exception {
            let radius = targets.min * tree.scale / 2.0;
            let (cx, cy) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
            crowded = controls.iter().copied().find(|&j| {
                if j == i || tree.is_ancestor(i, j) || tree.is_ancestor(j, i) {
                    return false;
                }
                let Some(o) = boxed(j) else { return false };
                let nx = cx.clamp(o.x, o.x + o.width);
                let ny = cy.clamp(o.y, o.y + o.height);
                ((nx - cx).powi(2) + (ny - cy).powi(2)).sqrt() < radius
            });
            if crowded.is_none() {
                continue;
            }
        }
        let size = format!("{}x{}{unit}", r1(w), r1(h));
        out.push(Raw {
            rule: UiRule::TapTarget,
            severity: UiSeverity::Warning,
            selector: selectors[i].clone(),
            rect: r,
            measure: size.clone(),
            reason: match crowded {
                Some(j) => format!(
                    "{} is {size}, smaller than {}{unit}, and {} is within its {}{unit} circle.",
                    selectors[i], targets.min, selectors[j], targets.min
                ),
                None => format!(
                    "{} is {size}, smaller than the {}{unit} the platform asks for a touch target.",
                    selectors[i], targets.min
                ),
            },
        });
    }

    // ---- text cut off, where the tree says so -------------------------------------------
    for &i in &scope {
        let n = &tree.nodes[i];
        let Some(r) = boxed(i) else { continue };
        let ends = n.text.trim_end();
        if n.truncated == Some(true) && !ends.ends_with('…') && !ends.ends_with("...") {
            out.push(Raw {
                rule: UiRule::TextCut,
                severity: UiSeverity::Error,
                selector: selectors[i].clone(),
                rect: r,
                measure: format!("{}x{}px", r1(r.width), r1(r.height)),
                reason: format!(
                    "The text of {} does not fit its box and is cut off with no ellipsis.",
                    selectors[i]
                ),
            });
        }
    }

    // ---- contrast, measured on the pixels behind each text ------------------------------
    if let Some(img) = shot {
        let sx = f64::from(img.width) / tree.width.max(1.0);
        let sy = f64::from(img.height) / tree.height.max(1.0);
        for &i in &scope {
            let n = &tree.nodes[i];
            let textual = matches!(n.role.as_str(), "text" | "heading" | "link")
                || (n.role == "button" && n.children.is_empty() && !n.text.trim().is_empty());
            if !textual || n.editable || n.secret || n.text.trim().is_empty() || !tree.active(i) {
                continue;
            }
            let Some(r) = boxed(i) else { continue };
            if !on_screen(&r) || r.width < 4.0 || r.height < 6.0 {
                continue;
            }
            if r.width * r.height > 0.4 * tree.width * tree.height {
                continue;
            }
            let part = img.crop(
                (r.x * sx).round() as i64,
                (r.y * sy).round() as i64,
                (r.width * sx).round() as i64,
                (r.height * sy).round() as i64,
            );
            let Some(m) = measure_text(&part) else {
                continue;
            };
            let em = m.ink_height / sy / tree.scale / 0.9;
            // 18pt (24 CSS px) and up is large text in WCAG; the unit stands for a CSS px.
            let large = em >= 24.0;
            let need = if large { 3.0 } else { 4.5 };
            if m.ratio + 0.005 < need {
                out.push(Raw {
                    rule: UiRule::Contrast,
                    severity: if m.ratio < (if large { 2.0 } else { 3.0 }) {
                        UiSeverity::Error
                    } else {
                        UiSeverity::Warning
                    },
                    selector: selectors[i].clone(),
                    rect: r,
                    measure: format!("{:.2}:1", m.ratio),
                    reason: format!(
                        "Text of {} has a contrast of {:.2}:1 on the shot ({} on {}), below the {need}:1 of WCAG AA for {} text (about {}{unit}).",
                        selectors[i],
                        m.ratio,
                        hex(m.fg),
                        hex(m.bg),
                        if large { "large" } else { "normal" },
                        r1(em)
                    ),
                });
            }
        }
    }

    // ---- empty containers: a list, grid or scroll area that shows nothing ----------------
    if let Some(img) = shot {
        let sx = f64::from(img.width) / tree.width.max(1.0);
        let sy = f64::from(img.height) / tree.height.max(1.0);
        for &i in &scope {
            let n = &tree.nodes[i];
            if !matches!(n.role.as_str(), "list" | "table" | "tree" | "scroll")
                || !n.children.is_empty()
                || !n.label().is_empty()
            {
                continue;
            }
            let Some(r) = boxed(i) else { continue };
            if !on_screen(&r) || units(r.width) < 48.0 || units(r.height) < 48.0 {
                continue;
            }
            // An empty state drawn over it, in the tree, is an answer.
            let told = tree.nodes.iter().enumerate().any(|(j, o)| {
                j != i
                    && !o.label().is_empty()
                    && boxed(j).is_some_and(|or| {
                        contains_point(&r, or.x + or.width / 2.0, or.y + or.height / 2.0)
                    })
            });
            if told {
                continue;
            }
            let part = img.crop(
                (r.x * sx).round() as i64,
                (r.y * sy).round() as i64,
                (r.width * sx).round() as i64,
                (r.height * sy).round() as i64,
            );
            // Something drawn that the tree does not list (a picture, a canvas) is content.
            if uniform_share(&part) < 0.98 {
                continue;
            }
            out.push(Raw {
                rule: UiRule::EmptyBox,
                severity: UiSeverity::Warning,
                selector: selectors[i].clone(),
                rect: r,
                measure: format!("{}x{}{unit}", r1(units(r.width)), r1(units(r.height))),
                reason: format!(
                    "{} is an empty {} ({}x{}{unit}) with nothing in it and no message saying why.",
                    selectors[i],
                    n.role,
                    r1(units(r.width)),
                    r1(units(r.height))
                ),
            });
        }
    }
    out
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The text and background colors measured in a text box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextColors {
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub ratio: f64,
    /// The height of the tallest line of ink, in the image's pixels.
    pub ink_height: f64,
}

fn bucket(c: [u8; 3]) -> u16 {
    (u16::from(c[0] >> 3) << 10) | (u16::from(c[1] >> 3) << 5) | u16::from(c[2] >> 3)
}

/// Finds the background (the most common color, which must cover a good part of the box)
/// and the text (the color that stands out most from it among those with enough pixels to
/// be glyphs, not anti-aliasing). `None` when the background is busy or nothing is drawn.
pub fn measure_text(img: &Image) -> Option<TextColors> {
    let total = (img.width * img.height) as usize;
    if total < 16 {
        return None;
    }
    let mut counts: std::collections::HashMap<u16, (usize, [u64; 3])> =
        std::collections::HashMap::new();
    for &c in img.rgb.as_chunks::<3>().0 {
        let e = counts.entry(bucket(c)).or_insert((0, [0; 3]));
        e.0 += 1;
        for (sum, v) in e.1.iter_mut().zip(c) {
            *sum += u64::from(v);
        }
    }
    let mean = |(n, sum): (usize, [u64; 3])| -> [u8; 3] {
        [
            (sum[0] / n as u64) as u8,
            (sum[1] / n as u64) as u8,
            (sum[2] / n as u64) as u8,
        ]
    };
    let (&bg_key, &bg_val) = counts.iter().max_by_key(|(_, v)| v.0)?;
    if (bg_val.0 as f64) < 0.35 * total as f64 {
        return None;
    }
    let bg = mean(bg_val);
    let enough = 4usize.max((total as f64 * 0.012) as usize);
    let (_, fg_val) = counts
        .iter()
        .filter(|(k, v)| **k != bg_key && v.0 >= enough)
        .map(|(k, v)| (k, *v))
        .max_by(|a, b| {
            contrast(mean(a.1), bg)
                .partial_cmp(&contrast(mean(b.1), bg))
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
    let fg = mean(fg_val);
    let ratio = contrast(fg, bg);
    if ratio < 1.15 {
        return None;
    }
    // Rows with ink: pixels that stand apart from the background by a third of the way to
    // the text color.
    let ink = |c: [u8; 3]| contrast(c, bg) >= 1.0 + (ratio - 1.0) / 3.0;
    let mut runs = Vec::new();
    let mut run = 0u32;
    for y in 0..img.height {
        let inked = (0..img.width).any(|x| ink(img.pixel(x, y)));
        if inked {
            run += 1;
        } else if run > 0 {
            runs.push(run);
            run = 0;
        }
    }
    if run > 0 {
        runs.push(run);
    }
    let ink_height = f64::from(runs.into_iter().max().unwrap_or(0));
    if ink_height < 3.0 {
        return None;
    }
    Some(TextColors {
        fg,
        bg,
        ratio,
        ink_height,
    })
}

/// The share of the most common color.
fn uniform_share(img: &Image) -> f64 {
    let total = (img.width * img.height) as usize;
    if total == 0 {
        return 0.0;
    }
    let mut counts: std::collections::HashMap<u16, usize> = std::collections::HashMap::new();
    for &c in img.rgb.as_chunks::<3>().0 {
        *counts.entry(bucket(c)).or_default() += 1;
    }
    counts.values().copied().max().unwrap_or(0) as f64 / total as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::{paint, solid};
    use crate::tree::tests::{node, rect};
    use crate::tree::Flat;

    fn tree(nodes: Vec<(Option<usize>, crate::tree::Node)>, unit: Unit, scale: f64) -> Tree {
        Tree::from_flat(
            nodes
                .into_iter()
                .map(|(parent, node)| Flat { parent, node })
                .collect(),
            400.0,
            800.0,
            scale,
            unit,
        )
    }

    fn button(name: &str, r: Option<UiRect>) -> crate::tree::Node {
        let mut b = node("button", name, r);
        b.clickable = true;
        b
    }

    fn rules(found: &[Raw]) -> Vec<(UiRule, String)> {
        found.iter().map(|r| (r.rule, r.selector.clone())).collect()
    }

    #[test]
    fn a_clean_screen_has_no_findings() {
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), button("Save", rect(20.0, 20.0, 160.0, 130.0))),
                (Some(0), button("Cancel", rect(200.0, 20.0, 160.0, 130.0))),
            ],
            Unit::Dp,
            2.625,
        );
        let mut img = solid(400, 800, [255, 255, 255]);
        paint(&mut img, 40, 60, 60, 20, [33, 33, 33]);
        assert_eq!(check(&t, Some(&img), None), vec![]);
    }

    #[test]
    fn small_buttons_on_a_phone_and_on_a_desktop() {
        let phone = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                // 30dp at 2.625: below 48dp.
                (Some(0), button("x", rect(10.0, 10.0, 78.75, 78.75))),
                (Some(0), button("ok", rect(200.0, 10.0, 126.0, 126.0))),
            ],
            Unit::Dp,
            2.625,
        );
        let found = check(&phone, None, None);
        assert_eq!(
            rules(&found),
            vec![(UiRule::TapTarget, "button \"x\"".into())]
        );
        assert_eq!(found[0].measure, "30x30dp");
        // On a desktop a small control is fine with room around it.
        let desk = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), button("a", rect(10.0, 10.0, 16.0, 16.0))),
                (Some(0), button("b", rect(100.0, 10.0, 16.0, 16.0))),
                (Some(0), button("c", rect(118.0, 10.0, 16.0, 16.0))),
            ],
            Unit::Px,
            1.0,
        );
        let found = rules(&check(&desk, None, None));
        assert_eq!(
            found,
            vec![
                (UiRule::TapTarget, "button \"b\"".into()),
                (UiRule::TapTarget, "button \"c\"".into())
            ]
        );
    }

    #[test]
    fn a_row_half_scrolled_out_is_not_a_small_target() {
        let mut scroll = node("scroll", "", rect(0.0, 100.0, 400.0, 600.0));
        scroll.scrollable = true;
        let mut t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), scroll),
                (Some(1), node("list", "", rect(0.0, 100.0, 400.0, 600.0))),
                // As Android gives the last row of a list: only its shown part.
                (Some(2), button("Storage", rect(0.0, 670.0, 400.0, 30.0))),
                // A small button inside the list, away from its edges, is still measured.
                (Some(2), button("Info", rect(300.0, 300.0, 40.0, 40.0))),
                // The first row, flush with the top, is whole: measured too.
                (Some(2), button("Top", rect(0.0, 100.0, 400.0, 30.0))),
            ],
            Unit::Dp,
            2.625,
        );
        t.clips = true;
        assert_eq!(
            rules(&check(&t, None, None)),
            vec![(UiRule::TapTarget, "button \"Info\"".into())],
            "on Android a row flush with the scroller's edge is cut by it"
        );
        // Elsewhere boxes are whole: a row flush with the top is measured, one that reaches
        // past the bottom is scrolled out.
        t.clips = false;
        t.nodes[3].rect = rect(0.0, 670.0, 400.0, 60.0);
        assert_eq!(
            rules(&check(&t, None, None)),
            vec![
                (UiRule::TapTarget, "button \"Info\"".into()),
                (UiRule::TapTarget, "button \"Top\"".into())
            ]
        );
    }

    #[test]
    fn covered_and_cut_controls() {
        let mut list = node("list", "", rect(0.0, 100.0, 400.0, 600.0));
        list.scrollable = true;
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), button("under", rect(10.0, 10.0, 200.0, 60.0))),
                (Some(0), button("over", rect(50.0, 20.0, 200.0, 60.0))),
                // Past the right edge of the screen.
                (Some(0), button("wide", rect(300.0, 720.0, 140.0, 60.0))),
                (Some(0), list),
                // In a list: scrolled out, not cut.
                (Some(4), button("row", rect(0.0, 680.0, 400.0, 140.0))),
            ],
            Unit::Px,
            1.0,
        );
        let found = check(&t, None, None);
        assert_eq!(
            rules(&found),
            vec![
                (UiRule::Clipped, "button \"wide\"".into()),
                (UiRule::Overlap, "button \"under\"".into()),
            ]
        );
        assert_eq!(found[0].measure, "40px");
    }

    #[test]
    fn a_child_past_its_fixed_parent_is_cut() {
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (
                    Some(0),
                    node("group", "card", rect(10.0, 10.0, 200.0, 100.0)),
                ),
                (
                    Some(1),
                    node("text", "Long title", rect(20.0, 20.0, 230.0, 30.0)),
                ),
            ],
            Unit::Px,
            1.0,
        );
        // A platform whose boxes need not hold their children says nothing.
        assert_eq!(check(&t, None, None), vec![]);
        let mut t = t;
        t.clips = true;
        let found = check(&t, None, None);
        assert_eq!(
            rules(&found),
            vec![(UiRule::Clipped, "text \"Long title\"".into())]
        );
        assert_eq!(found[0].measure, "40px");
        assert_eq!(found[0].severity, UiSeverity::Warning);
    }

    #[test]
    fn contrast_is_measured_on_the_pixels() {
        let mut light = node("text", "Hint", rect(20.0, 20.0, 200.0, 40.0));
        light.text = "Hint".into();
        let mut dark = node("text", "Title", rect(20.0, 100.0, 200.0, 40.0));
        dark.text = "Title".into();
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), light),
                (Some(0), dark),
            ],
            Unit::Px,
            1.0,
        );
        let mut img = solid(400, 800, [255, 255, 255]);
        // Glyphs 14px high in #aaaaaa (2.32:1) and in #222222.
        for k in 0..6 {
            paint(&mut img, 30 + k * 12, 33, 4, 14, [170, 170, 170]);
            paint(&mut img, 30 + k * 12, 113, 4, 14, [34, 34, 34]);
        }
        let found = check(&t, Some(&img), None);
        assert_eq!(
            rules(&found),
            vec![(UiRule::Contrast, "text \"Hint\"".into())]
        );
        assert_eq!(found[0].measure, "2.32:1");
        assert_eq!(found[0].severity, UiSeverity::Error);
        assert!(
            found[0].reason.contains("#aaaaaa on #ffffff"),
            "{}",
            found[0].reason
        );
    }

    #[test]
    fn a_busy_background_is_not_measured() {
        let mut img = solid(40, 20, [255, 255, 255]);
        for x in 0..40 {
            paint(&mut img, x, 0, 1, 20, [(x * 6) as u8, 100, 200]);
        }
        assert_eq!(measure_text(&img), None);
        assert_eq!(measure_text(&solid(40, 20, [9, 9, 9])), None);
    }

    #[test]
    fn an_empty_list_with_no_message() {
        let mut empty = node("list", "", rect(0.0, 100.0, 400.0, 400.0));
        empty.id = Some("rows".into());
        let mut told = node("list", "", rect(0.0, 500.0, 400.0, 200.0));
        told.id = Some("other".into());
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), empty),
                (Some(0), told),
                (
                    Some(0),
                    node("text", "Nothing yet", rect(100.0, 580.0, 200.0, 30.0)),
                ),
            ],
            Unit::Dp,
            2.0,
        );
        let mut img = solid(400, 800, [250, 250, 250]);
        paint(&mut img, 110, 590, 100, 10, [20, 20, 20]);
        let found = check(&t, Some(&img), None);
        assert_eq!(rules(&found), vec![(UiRule::EmptyBox, "id=rows".into())]);
        assert_eq!(found[0].measure, "200x200dp");
    }

    #[test]
    fn text_cut_only_where_the_tree_says_so() {
        let mut cut = node("text", "A very long", rect(10.0, 10.0, 100.0, 20.0));
        cut.text = "A very long".into();
        cut.truncated = Some(true);
        let mut dots = node("text", "Short…", rect(10.0, 40.0, 100.0, 20.0));
        dots.text = "Short…".into();
        dots.truncated = Some(true);
        let t = tree(
            vec![
                (None, node("window", "", rect(0.0, 0.0, 400.0, 800.0))),
                (Some(0), cut),
                (Some(0), dots),
            ],
            Unit::Pt,
            3.0,
        );
        assert_eq!(
            rules(&check(&t, None, None)),
            vec![(UiRule::TextCut, "text \"A very long\"".into())]
        );
    }

    #[test]
    fn merging_lists_each_problem_once_errors_first() {
        let raw = |rule, severity, selector: &str| Raw {
            rule,
            severity,
            selector: selector.into(),
            rect: UiRect {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            },
            measure: "1px".into(),
            reason: "r".into(),
        };
        let merged = merge(vec![
            (0, vec![raw(UiRule::Contrast, UiSeverity::Warning, "a")]),
            (
                1,
                vec![
                    raw(UiRule::Contrast, UiSeverity::Error, "a"),
                    raw(UiRule::TapTarget, UiSeverity::Warning, "c"),
                ],
            ),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].shots, vec![0, 1]);
        assert_eq!(merged[0].severity, UiSeverity::Error);
    }
}
