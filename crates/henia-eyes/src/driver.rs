//! The driver interface: what Henia needs from any app to see it and act on it, whatever
//! runs it. Each platform implements [`Driver`]; the tools (`app_open`, `app_view`, `app_act`,
//! `ui_check`) and the review mode only talk to this trait.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use henia_protocol::{AppTarget, AppTheme};

use crate::check::Raw;
use crate::image::Image;
use crate::tree::{Node, Tree};

/// How the app is shown: window size, color scheme and locale. A driver applies what its
/// platform allows and says what it did in [`Applied`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub width: u32,
    pub height: u32,
    pub theme: AppTheme,
    pub locale: Option<String>,
    /// The agent asked for a size: a native window is resized only then; a phone keeps its
    /// screen unless asked.
    pub sized: bool,
    /// The agent asked for a theme.
    pub themed: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            width: 1440,
            height: 900,
            theme: AppTheme::Light,
            locale: None,
            sized: false,
            themed: false,
        }
    }
}

impl View {
    pub fn phone(&self) -> bool {
        self.width <= 480
    }

    /// The same view for comparing what was applied: the flags do not count.
    pub fn same_as(&self, other: &View) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.theme == other.theme
            && self.locale == other.locale
    }
}

/// What a driver applied of a [`View`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The size of the shots now, in pixels.
    pub width: u32,
    pub height: u32,
    /// The color scheme the app shows now.
    pub theme: AppTheme,
    pub locale: Option<String>,
    /// What could not be applied and why, for the model.
    pub notes: Vec<String>,
}

/// A PNG of the app as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Shot {
    pub fn from_png(png: Vec<u8>) -> Result<Shot, String> {
        let (width, height) =
            crate::image::png_size(&png).ok_or("The shot the platform gave is not a PNG.")?;
        Ok(Shot { png, width, height })
    }
}

/// Where an action lands: a point of the shot, with the element there when the driver
/// knows it (a native driver acts through the element's own pattern before the pointer).
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    pub x: f64,
    pub y: f64,
    pub node: Option<Node>,
}

/// What the agent does to the app. Points are in the pixels of the last shot. One action
/// lives for one call, so the element a tap carries stays inline.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Action {
    Tap {
        x: f64,
        y: f64,
        node: Option<Node>,
    },
    LongPress {
        x: f64,
        y: f64,
        ms: u64,
    },
    /// Types into the focused field.
    Type {
        text: String,
    },
    /// Enter, Tab, Escape, Backspace, Delete, arrows, Home, End, PageUp, PageDown, Space,
    /// F1 to F12, and combinations like `ctrl+a`.
    Key {
        key: String,
    },
    /// Scrolls what is under a point; positive goes down.
    Scroll {
        x: f64,
        y: f64,
        delta: f64,
    },
    Swipe {
        x: f64,
        y: f64,
        x2: f64,
        y2: f64,
        ms: u64,
    },
    Back,
    Home,
    Reload,
    /// Web only: opens an address in the page.
    Navigate {
        url: String,
    },
    /// Waits until a selector finds a shown element.
    WaitFor {
        selector: String,
        timeout_ms: u64,
    },
    /// Starts the app (again), or brings it to the front.
    Launch,
    /// Stops the app; the driver stays and `Launch` starts it again.
    Stop,
}

impl Action {
    /// Whether the action changes the app: plan mode only looks.
    pub fn changes(&self) -> bool {
        !matches!(self, Action::WaitFor { .. })
    }
}

/// Logs the app wrote, newest last.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Logs {
    pub lines: Vec<String>,
    /// Where they came from: `logcat`, `simctl log`, `log show`, the app's output.
    pub source: String,
}

/// One app Henia sees and acts on. Methods take `&self`: a driver keeps its own state
/// behind locks, so the tools can hold it in an `Arc`.
#[async_trait]
pub trait Driver: Send + Sync {
    /// The platform, device and app, for the feed card and the model.
    fn target(&self) -> AppTarget;

    /// A web page from the network, where each site needs the user's permission.
    fn is_web(&self) -> bool {
        false
    }

    /// Whether the app is still there (a closed window or a stopped emulator is not).
    fn alive(&self) -> bool {
        true
    }

    /// An address and a title: the page's URL and title, or `android://package/activity`
    /// and the window title.
    async fn location(&self) -> Result<(String, String), String>;

    /// Applies a view as far as the platform allows.
    async fn apply(&self, view: &View) -> Result<Applied, String>;

    /// A PNG of the app as it is now, after it settles.
    async fn shot(&self) -> Result<Shot, String>;

    /// The element tree, boxes in the pixels of [`Driver::shot`].
    async fn tree(&self) -> Result<Tree, String>;

    /// The outline the model reads, of the window or of the elements under `selector`.
    async fn outline(&self, selector: Option<&str>) -> Result<String, String> {
        let tree = self.tree().await?;
        let under = match selector {
            Some(s) => Some(tree.find(s)?),
            None => None,
        };
        Ok(tree.outline(under, 250))
    }

    /// Measures the layout as it is now, on the shot just taken.
    async fn check(&self, selector: Option<&str>, shot: &Shot) -> Result<Vec<Raw>, String> {
        let tree = self.tree().await?;
        let under = match selector {
            Some(s) => Some(tree.find(s)?),
            None => None,
        };
        let image = Image::decode(&shot.png)?;
        Ok(crate::check::check(&tree, Some(&image), under))
    }

    /// Where `selector` is, scrolled into view where the platform can.
    async fn locate(&self, selector: &str) -> Result<Located, String> {
        let tree = self.tree().await?;
        let i = tree.find(selector)?;
        let (x, y) = tree.center_of(selector)?;
        Ok(Located {
            x,
            y,
            node: tree.nodes.get(i).cloned(),
        })
    }

    /// Does one action. The text that comes back says how, when it matters.
    async fn act(&self, action: Action) -> Result<Option<String>, String>;

    /// Whether the focused field takes a password or a code: the agent never types there.
    async fn focus_is_secret(&self) -> Result<bool, String>;

    /// The app's recent logs.
    async fn logs(&self, _lines: usize) -> Result<Logs, String> {
        Err("This platform gives Henia no logs of the app.".into())
    }

    /// Stops what Henia started for this app and undoes what it changed on the device;
    /// an app Henia only attached to keeps running.
    async fn close(&self);
}

/// What a driver needs from the program that hosts it.
#[async_trait]
pub trait Host: Send + Sync {
    /// Henia's data folder: compiled helpers and shots go there.
    fn data_dir(&self) -> PathBuf;

    /// Starts a child Henia watches and stops when it exits, without a console window.
    fn spawn(
        &self,
        command: &mut tokio::process::Command,
        label: &str,
    ) -> std::io::Result<tokio::process::Child>;

    /// Stops a child and everything it started.
    async fn stop_tree(&self, pid: u32);
}

/// A plain host for tests and tools: children are not listed anywhere.
pub struct PlainHost(pub PathBuf);

#[async_trait]
impl Host for PlainHost {
    fn data_dir(&self) -> PathBuf {
        self.0.clone()
    }

    fn spawn(
        &self,
        command: &mut tokio::process::Command,
        _label: &str,
    ) -> std::io::Result<tokio::process::Child> {
        crate::run::hide_window(command);
        command.spawn()
    }

    async fn stop_tree(&self, pid: u32) {
        crate::run::kill_tree(pid).await;
    }
}

/// A folder under the data folder, made if needed.
pub fn folder(host: &dyn Host, name: &str) -> Result<PathBuf, String> {
    let dir = host.data_dir().join("eyes").join(name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Writes a file only when its content changed, and gives its path.
pub fn write_once(dir: &Path, name: &str, content: &[u8]) -> Result<PathBuf, String> {
    let path = dir.join(name);
    if std::fs::read(&path).ok().as_deref() != Some(content) {
        std::fs::write(&path, content)
            .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    }
    Ok(path)
}
