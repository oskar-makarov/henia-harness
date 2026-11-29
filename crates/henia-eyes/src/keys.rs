//! Key names the agent uses, and their codes on each platform.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mod {
    Ctrl,
    Shift,
    Alt,
    /// Windows key, Command on a Mac.
    Meta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Space,
    F(u8),
    /// A letter (lower case) or a digit.
    Char(char),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    pub mods: Vec<Mod>,
    pub key: Key,
}

pub const KNOWN: &str = "Enter, Tab, Escape, Backspace, Delete, arrows (Up, Down, Left, Right), Home, End, PageUp, PageDown, Space, F1 to F12, a letter or a digit, with ctrl+, shift+, alt+ or meta+";

/// `Enter`, `ArrowUp`, `ctrl+shift+a`, `cmd+s`, `F5`.
pub fn parse(text: &str) -> Result<Combo, String> {
    let bad = || format!("Unknown key `{text}`: use {KNOWN}.");
    let parts: Vec<String> = text
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .collect();
    let (last, mods) = parts.split_last().ok_or_else(bad)?;
    let mut out = Vec::new();
    for m in mods {
        out.push(match m.as_str() {
            "ctrl" | "control" => Mod::Ctrl,
            "shift" => Mod::Shift,
            "alt" | "option" | "opt" => Mod::Alt,
            "meta" | "cmd" | "command" | "win" | "super" => Mod::Meta,
            _ => return Err(bad()),
        });
    }
    let key = match last.as_str() {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "space" | " " => Key::Space,
        k if k.len() >= 2 && k.starts_with('f') && k[1..].parse::<u8>().is_ok() => {
            let n: u8 = k[1..].parse().map_err(|_| bad())?;
            if !(1..=12).contains(&n) {
                return Err(bad());
            }
            Key::F(n)
        }
        k if k.chars().count() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
            Key::Char(k.chars().next().ok_or_else(bad)?)
        }
        _ => return Err(bad()),
    };
    Ok(Combo { mods: out, key })
}

/// Windows virtual-key codes.
pub fn windows_vk(key: Key) -> u16 {
    match key {
        Key::Enter => 0x0D,
        Key::Tab => 0x09,
        Key::Escape => 0x1B,
        Key::Backspace => 0x08,
        Key::Delete => 0x2E,
        Key::Left => 0x25,
        Key::Up => 0x26,
        Key::Right => 0x27,
        Key::Down => 0x28,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Space => 0x20,
        Key::F(n) => 0x6F + u16::from(n),
        Key::Char(c) => c.to_ascii_uppercase() as u16,
    }
}

pub fn windows_mod(m: Mod) -> u16 {
    match m {
        Mod::Ctrl => 0x11,
        Mod::Shift => 0x10,
        Mod::Alt => 0x12,
        Mod::Meta => 0x5B,
    }
}

/// Android `KEYCODE_*` values.
pub fn android_keycode(key: Key) -> u32 {
    match key {
        Key::Enter => 66,
        Key::Tab => 61,
        Key::Escape => 111,
        Key::Backspace => 67,
        Key::Delete => 112,
        Key::Up => 19,
        Key::Down => 20,
        Key::Left => 21,
        Key::Right => 22,
        Key::Home => 122,
        Key::End => 123,
        Key::PageUp => 92,
        Key::PageDown => 93,
        Key::Space => 62,
        Key::F(n) => 130 + u32::from(n),
        Key::Char(c) if c.is_ascii_digit() => 7 + (c as u32 - '0' as u32),
        Key::Char(c) => 29 + (c.to_ascii_lowercase() as u32 - 'a' as u32),
    }
}

pub fn android_mod(m: Mod) -> u32 {
    match m {
        Mod::Ctrl => 113,
        Mod::Shift => 59,
        Mod::Alt => 57,
        Mod::Meta => 117,
    }
}

/// macOS virtual key codes (`kVK_*`).
pub fn mac_keycode(key: Key) -> u16 {
    const LETTERS: [u16; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    const FKEYS: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
    match key {
        Key::Enter => 36,
        Key::Tab => 48,
        Key::Escape => 53,
        Key::Backspace => 51,
        Key::Delete => 117,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Home => 115,
        Key::End => 119,
        Key::PageUp => 116,
        Key::PageDown => 121,
        Key::Space => 49,
        Key::F(n) => FKEYS[usize::from(n.clamp(1, 12)) - 1],
        Key::Char(c) if c.is_ascii_digit() => DIGITS[(c as u8 - b'0') as usize],
        Key::Char(c) => LETTERS[(c.to_ascii_lowercase() as u8 - b'a') as usize],
    }
}

/// X11 keysyms, for AT-SPI.
pub fn x11_keysym(key: Key) -> u32 {
    match key {
        Key::Enter => 0xff0d,
        Key::Tab => 0xff09,
        Key::Escape => 0xff1b,
        Key::Backspace => 0xff08,
        Key::Delete => 0xffff,
        Key::Left => 0xff51,
        Key::Up => 0xff52,
        Key::Right => 0xff53,
        Key::Down => 0xff54,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::Space => 0x20,
        Key::F(n) => 0xffbd + u32::from(n),
        Key::Char(c) => c.to_ascii_lowercase() as u32,
    }
}

pub fn x11_mod(m: Mod) -> u32 {
    match m {
        Mod::Ctrl => 0xffe3,
        Mod::Shift => 0xffe1,
        Mod::Alt => 0xffe9,
        Mod::Meta => 0xffeb,
    }
}

/// USB HID usage codes, for `idb ui key` on the iOS simulator.
pub fn hid_usage(key: Key) -> u32 {
    match key {
        Key::Enter => 40,
        Key::Escape => 41,
        Key::Backspace => 42,
        Key::Tab => 43,
        Key::Space => 44,
        Key::Right => 79,
        Key::Left => 80,
        Key::Down => 81,
        Key::Up => 82,
        Key::Delete => 76,
        Key::Home => 74,
        Key::End => 77,
        Key::PageUp => 75,
        Key::PageDown => 78,
        Key::F(n) => 57 + u32::from(n),
        Key::Char('0') => 39,
        Key::Char(c) if c.is_ascii_digit() => 30 + (c as u32 - '1' as u32),
        Key::Char(c) => 4 + (c.to_ascii_lowercase() as u32 - 'a' as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_codes() {
        assert_eq!(
            parse("ctrl+Shift+A"),
            Ok(Combo {
                mods: vec![Mod::Ctrl, Mod::Shift],
                key: Key::Char('a')
            })
        );
        assert_eq!(parse("ArrowUp").map(|c| c.key), Ok(Key::Up));
        assert_eq!(parse("cmd+s").map(|c| c.mods), Ok(vec![Mod::Meta]));
        assert_eq!(parse("F12").map(|c| c.key), Ok(Key::F(12)));
        assert!(parse("F13").is_err());
        assert!(parse("hyper+x").is_err());
        assert!(parse("PrintScreen").is_err());
        assert_eq!(windows_vk(Key::Char('a')), 0x41);
        assert_eq!(windows_vk(Key::F(1)), 0x70);
        assert_eq!(android_keycode(Key::Char('a')), 29);
        assert_eq!(android_keycode(Key::Char('z')), 54);
        assert_eq!(android_keycode(Key::Char('0')), 7);
        assert_eq!(android_keycode(Key::F(12)), 142);
        assert_eq!(mac_keycode(Key::Char('a')), 0);
        assert_eq!(mac_keycode(Key::Char('z')), 6);
        assert_eq!(mac_keycode(Key::Char('5')), 23);
        assert_eq!(x11_keysym(Key::F(1)), 0xffbe);
        assert_eq!(hid_usage(Key::Char('a')), 4);
        assert_eq!(hid_usage(Key::Char('1')), 30);
        assert_eq!(hid_usage(Key::Char('0')), 39);
        assert_eq!(hid_usage(Key::F(1)), 58);
    }
}
