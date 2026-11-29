//! Henia's app eyes beyond the browser: one [`Driver`] interface, implemented for Android
//! (adb), the iOS simulator (simctl and idb), macOS (Accessibility), Windows (UI
//! Automation), Linux (AT-SPI) and Flutter (the Dart VM service), with one element tree
//! ([`Tree`]), one selector syntax and one set of native layout rules ([`check`]). The web
//! driver lives in `henia-core`, over the DevTools protocol, behind the same trait.
//!
//! Everything here is plain Rust without `unsafe`: platform calls go through the platform's
//! own tools or a small helper program that Henia writes into its data folder (C# compiled
//! by Windows PowerShell, Swift compiled by `swiftc`, Python with GObject), started once
//! and kept running. See `docs/eyes.md`.

pub mod android;
pub mod check;
pub mod driver;
pub mod flutter;
pub mod image;
pub mod ios;
pub mod keys;
pub mod linux;
pub mod mac;
pub mod open;
pub mod run;
pub mod tree;
pub mod win;

pub use check::{merge, Raw};
pub use driver::{Action, Applied, Driver, Host, Located, Logs, PlainHost, Shot, View};
pub use tree::{Node, Tree, Unit};
