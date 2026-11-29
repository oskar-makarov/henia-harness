//! Serial ports: the list with a guess of the board on each, and open ports. An open port
//! has one owner (a session, or the user's serial monitor), a reader thread that keeps
//! the last lines in a ring with timestamps, and batches of new lines for the monitor.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use henia_protocol::{
    Event, LineEnding, OpenSerial, SerialDir, SerialLine, SerialPortInfo, SerialPortKind,
};

use crate::{hardware, lock, now_ms};

/// Lines kept per port.
const RING: usize = 5_000;
/// A line with no newline is shown after this long (a REPL prompt, `>>> `).
const PARTIAL: Duration = Duration::from_millis(250);
/// New lines go to the monitor in batches.
const BATCH: Duration = Duration::from_millis(100);
/// A longer line is cut: binary data or a device that never sends a newline.
const MAX_LINE: usize = 2_000;
/// Speeds tried by `detect_baud`, the common ones first.
pub const BAUDS: [u32; 10] = [
    115_200, 9_600, 57_600, 74_880, 38_400, 19_200, 230_400, 250_000, 460_800, 921_600,
];

/// What reads and writes a port. A real port, or a stand-in in tests.
pub trait Link: Send {
    /// Reads what came, waiting a short while; `Ok(0)` or `TimedOut` when nothing did.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()>;
}

struct Real(Box<dyn serialport::SerialPort>);

impl Link for Real {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.write_all(data)?;
        self.0.flush()
    }
}

pub type Opener = Arc<dyn Fn(&str, u32) -> Result<Box<dyn Link>, String> + Send + Sync>;
pub type Lister = Arc<dyn Fn() -> Vec<SerialPortInfo> + Send + Sync>;

fn fakes() -> &'static Mutex<(Option<Opener>, Option<Lister>)> {
    static FAKES: OnceLock<Mutex<(Option<Opener>, Option<Lister>)>> = OnceLock::new();
    FAKES.get_or_init(|| Mutex::new((None, None)))
}

/// Tests open stand-ins instead of real ports, and list their own.
pub fn set_fakes_for_tests(opener: Option<Opener>, lister: Option<Lister>) {
    *lock(fakes()) = (opener, lister);
}

fn open_link(name: &str, baud: u32) -> Result<Box<dyn Link>, String> {
    if let Some(opener) = lock(fakes()).0.clone() {
        return opener(name, baud);
    }
    let port = serialport::new(name, baud)
        .timeout(Duration::from_millis(20))
        .open()
        .map_err(|e| match e.kind() {
            serialport::ErrorKind::NoDevice => {
                format!("{name} is not there: the board may be unplugged. List the ports again.")
            }
            serialport::ErrorKind::Io(ErrorKind::PermissionDenied) => format!(
                "{name} is busy: another program has it open (the Arduino IDE's serial \
                 monitor, a flashing tool, another terminal). Close it there and try again."
            ),
            _ => format!("Cannot open {name}: {e}"),
        })?;
    Ok(Box::new(Real(port)))
}

// ---- The list ----

/// The board or adapter a USB serial device probably is, from its vendor and product ids.
pub fn guess_board(vid: u16, pid: u16) -> Option<&'static str> {
    Some(match (vid, pid) {
        (0x2341 | 0x2a03, 0x0043 | 0x0001 | 0x0243) => "Arduino Uno",
        (0x2341 | 0x2a03, 0x0042 | 0x0010) => "Arduino Mega 2560",
        (0x2341 | 0x2a03, 0x8036 | 0x0036) => "Arduino Leonardo",
        (0x2341, 0x8037 | 0x0037) => "Arduino Micro",
        (0x2341, 0x0058) => "Arduino Nano Every",
        (0x2341, 0x8057 | 0x0057) => "Arduino Nano 33 IoT",
        (0x2341, 0x805a | 0x005a) => "Arduino Nano 33 BLE",
        (0x2341, 0x0069 | 0x1002) => "Arduino Uno R4 Minima",
        (0x2341, 0x006d | 0x1007) => "Arduino Uno R4 WiFi",
        (0x2341 | 0x2a03, _) => "Arduino board",
        (0x303a, 0x1001) => "ESP32-S3 or ESP32-C3 (built-in USB)",
        (0x303a, 0x0002) => "ESP32-S2 (built-in USB)",
        (0x303a, _) => "Espressif board",
        (0x10c4, 0xea60) => "CP210x USB to UART (often an ESP32 or ESP8266 board)",
        (0x10c4, _) => "Silicon Labs USB to UART",
        (0x1a86, 0x7523) => "CH340 USB to UART (Arduino Nano clone, ESP8266, ESP32)",
        (0x1a86, 0x55d4) => "CH9102 USB to UART (often an ESP32 board)",
        (0x1a86, 0x5523) => "CH341 USB adapter",
        (0x1a86, _) => "WCH USB to UART",
        (0x0403, 0x6001) => "FTDI FT232R USB to UART",
        (0x0403, 0x6010) => "FTDI FT2232 (often a JTAG debugger)",
        (0x0403, 0x6014) => "FTDI FT232H",
        (0x0403, 0x6015) => "FTDI FT-X USB to UART",
        (0x0403, _) => "FTDI USB adapter",
        (0x0483, 0x374b | 0x374e | 0x374f | 0x3752 | 0x3753 | 0x3748) => {
            "STM32 board with ST-LINK (Nucleo or Discovery)"
        }
        (0x0483, 0x5740) => "STM32 (USB virtual COM port)",
        (0x0483, _) => "STMicroelectronics device",
        (0x2e8a, 0x0005) => "Raspberry Pi Pico (MicroPython)",
        (0x2e8a, 0x000a) => "Raspberry Pi Pico (Pico SDK)",
        (0x2e8a, 0x000c) => "Raspberry Pi Debug Probe",
        (0x2e8a, 0x0003) => "RP2040 or RP2350 in boot mode (a drive, not a port)",
        (0x2e8a, _) => "Raspberry Pi RP2040 or RP2350 board",
        (0x239a, _) => "Adafruit board (often CircuitPython)",
        (0x1b4f, _) => "SparkFun board",
        (0x2886, _) => "Seeed Studio board (XIAO or Wio)",
        (0x16c0, 0x0483) => "Teensy",
        (0x0d28, 0x0204) => "micro:bit or DAPLink board",
        (0x1366, _) => "SEGGER J-Link",
        (0x1915, _) => "Nordic nRF board",
        (0x1fc9, _) => "NXP board",
        (0x04d8, _) => "Microchip device",
        _ => return None,
    })
}

fn info(port: serialport::SerialPortInfo) -> SerialPortInfo {
    let mut out = SerialPortInfo {
        name: port.port_name,
        kind: SerialPortKind::Unknown,
        vid: None,
        pid: None,
        serial_number: None,
        manufacturer: None,
        product: None,
        board: None,
        baud: None,
    };
    match port.port_type {
        serialport::SerialPortType::UsbPort(usb) => {
            out.kind = SerialPortKind::Usb;
            out.vid = Some(usb.vid);
            out.pid = Some(usb.pid);
            out.board = guess_board(usb.vid, usb.pid).map(str::to_string);
            out.serial_number = usb.serial_number;
            out.manufacturer = usb.manufacturer;
            out.product = usb.product;
        }
        serialport::SerialPortType::BluetoothPort => out.kind = SerialPortKind::Bluetooth,
        serialport::SerialPortType::PciPort => out.kind = SerialPortKind::Pci,
        serialport::SerialPortType::Unknown => {}
    }
    out
}

/// The ports of this computer, open ones with their speed.
pub fn list() -> Vec<SerialPortInfo> {
    let lister = lock(fakes()).1.clone();
    let mut ports = match lister {
        Some(lister) => lister(),
        None => serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(info)
            .collect(),
    };
    ports.sort_by(|a, b| {
        // USB first: that is where boards are.
        (a.kind != SerialPortKind::Usb, natural(&a.name))
            .cmp(&(b.kind != SerialPortKind::Usb, natural(&b.name)))
    });
    let open = lock(&hub().ports).clone();
    for port in &mut ports {
        port.baud = open.get(&port.name).map(|p| p.baud);
    }
    ports
}

/// `COM10` after `COM9`.
fn natural(name: &str) -> (String, u64) {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, tail) = name.split_at(name.len() - digits);
    (head.to_string(), tail.parse().unwrap_or(0))
}

/// What a port is called in questions and messages: its name and the board guessed.
pub fn label(name: &str) -> String {
    match list()
        .into_iter()
        .find(|p| p.name == name)
        .and_then(|p| p.board)
    {
        Some(board) => format!("{name} ({board})"),
        None => name.to_string(),
    }
}

/// The board on a port, for "the first time per board": its USB ids and serial number
/// when it has them (the same board on another port is the same board), else the port.
pub fn board_key(name: &str) -> String {
    match list().into_iter().find(|p| p.name == name) {
        Some(SerialPortInfo {
            vid: Some(vid),
            pid: Some(pid),
            serial_number,
            ..
        }) => format!(
            "usb:{vid:04x}:{pid:04x}:{}",
            serial_number.unwrap_or_else(|| name.to_string())
        ),
        _ => format!("port:{name}"),
    }
}

// ---- Open ports ----

struct Ring {
    lines: VecDeque<SerialLine>,
    /// How many lines came before the first one kept.
    dropped: u64,
}

impl Ring {
    fn total(&self) -> u64 {
        self.dropped + self.lines.len() as u64
    }
}

pub struct Port {
    pub name: String,
    pub baud: u32,
    /// The session that opened it; `None` for the user's monitor.
    pub owner: Option<String>,
    pub board: Option<String>,
    /// Taken when the port closes, which lets go of it at once.
    link: Mutex<Option<Box<dyn Link>>>,
    ring: Mutex<Ring>,
    stop: Arc<AtomicBool>,
}

impl Port {
    /// How many lines came so far: where a wait or a read starts.
    pub fn total(&self) -> u64 {
        lock(&self.ring).total()
    }

    /// Lines since `offset` (a `total` taken before), the oldest kept when they were dropped.
    pub fn since(&self, offset: u64) -> Vec<SerialLine> {
        let ring = lock(&self.ring);
        let skip = offset.saturating_sub(ring.dropped) as usize;
        ring.lines.iter().skip(skip).cloned().collect()
    }

    /// The last `n` lines.
    pub fn last(&self, n: usize) -> Vec<SerialLine> {
        let ring = lock(&self.ring);
        let skip = ring.lines.len().saturating_sub(n);
        ring.lines.iter().skip(skip).cloned().collect()
    }

    fn push(&self, line: SerialLine) {
        let mut ring = lock(&self.ring);
        if ring.lines.len() >= RING {
            ring.lines.pop_front();
            ring.dropped += 1;
        }
        ring.lines.push_back(line);
    }

    /// Writes bytes and keeps them as a sent line.
    pub fn write(&self, data: &[u8]) -> Result<(), String> {
        match lock(&self.link).as_mut() {
            Some(link) => link
                .write_all(data)
                .map_err(|e| format!("Cannot write to {}: {e}", self.name))?,
            None => return Err(format!("{} is closed.", self.name)),
        }
        let line = make_line(SerialDir::Tx, data);
        self.push(line.clone());
        hardware::emit(Event::SerialData {
            port: self.name.clone(),
            lines: vec![line],
        });
        Ok(())
    }

    pub fn info(&self) -> OpenSerial {
        OpenSerial {
            port: self.name.clone(),
            baud: self.baud,
            session_id: self.owner.clone(),
            board: self.board.clone(),
        }
    }
}

pub fn make_line(dir: SerialDir, bytes: &[u8]) -> SerialLine {
    let text = String::from_utf8_lossy(bytes)
        .trim_end_matches(['\r', '\n'])
        .to_string();
    let hex = bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    SerialLine {
        at: now_ms(),
        dir,
        values: if dir == SerialDir::Rx {
            crate::plot::parse(&text)
        } else {
            Vec::new()
        },
        text,
        hex,
    }
}

struct Hub {
    ports: Mutex<HashMap<String, Arc<Port>>>,
}

fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(|| Hub {
        ports: Mutex::new(HashMap::new()),
    })
}

pub fn get(name: &str) -> Option<Arc<Port>> {
    lock(&hub().ports).get(name).cloned()
}

pub fn open_ports() -> Vec<OpenSerial> {
    let mut ports: Vec<OpenSerial> = lock(&hub().ports).values().map(|p| p.info()).collect();
    ports.sort_by_key(|p| natural(&p.port));
    ports
}

/// Who has the port open, in words.
fn holder(port: &Port) -> String {
    match &port.owner {
        Some(_) => "an agent session".into(),
        None => "the serial monitor".into(),
    }
}

/// Opens a port for `owner`. A port open by someone else stays theirs: one owner at a time.
/// The same owner opening it again at another speed reopens it.
pub fn open(name: &str, baud: u32, owner: Option<&str>) -> Result<Arc<Port>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the port, for example COM3 or /dev/ttyUSB0.".into());
    }
    if !(50..=4_000_000).contains(&baud) {
        return Err(format!("{baud} is not a serial speed."));
    }
    if let Some(port) = get(name) {
        if port.owner.as_deref() != owner {
            return Err(format!(
                "{name} is open in {}. One program at a time can use a port: close it there first.",
                holder(&port)
            ));
        }
        if port.baud == baud {
            return Ok(port);
        }
        close(name);
    }
    let link = open_link(name, baud)?;
    let board = list()
        .into_iter()
        .find(|p| p.name == name)
        .and_then(|p| p.board);
    let port = Arc::new(Port {
        name: name.to_string(),
        baud,
        owner: owner.map(str::to_string),
        board,
        link: Mutex::new(Some(link)),
        ring: Mutex::new(Ring {
            lines: VecDeque::new(),
            dropped: 0,
        }),
        stop: Arc::new(AtomicBool::new(false)),
    });
    lock(&hub().ports).insert(name.to_string(), port.clone());
    let reader = port.clone();
    std::thread::Builder::new()
        .name(format!("serial {name}"))
        .spawn(move || read_loop(reader))
        .map_err(|e| e.to_string())?;
    hardware::changed();
    Ok(port)
}

/// Closes a port; its reader thread ends within a read timeout.
pub fn close(name: &str) -> bool {
    let removed = lock(&hub().ports).remove(name);
    if let Some(port) = &removed {
        port.stop.store(true, Ordering::SeqCst);
        lock(&port.link).take();
        hardware::changed();
    }
    removed.is_some()
}

/// Closes the ports of these sessions.
pub fn release(sessions: &std::collections::HashSet<String>) {
    let names: Vec<String> = lock(&hub().ports)
        .values()
        .filter(|p| p.owner.as_ref().is_some_and(|o| sessions.contains(o)))
        .map(|p| p.name.clone())
        .collect();
    for name in names {
        close(&name);
    }
}

pub fn close_all() {
    let names: Vec<String> = lock(&hub().ports).keys().cloned().collect();
    for name in names {
        close(&name);
    }
}

fn read_loop(port: Arc<Port>) {
    let mut buf = [0u8; 4096];
    let mut partial: Vec<u8> = Vec::new();
    let mut partial_since = Instant::now();
    let mut batch: Vec<SerialLine> = Vec::new();
    let mut flushed = Instant::now();
    let mut lost = None;
    while !port.stop.load(Ordering::SeqCst) {
        let read = match lock(&port.link).as_mut() {
            Some(link) => link.read(&mut buf),
            None => break,
        };
        match read {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                if partial.is_empty() {
                    partial_since = Instant::now();
                }
                for &byte in &buf[..n] {
                    partial.push(byte);
                    if byte == b'\n' || partial.len() >= MAX_LINE {
                        let line = make_line(SerialDir::Rx, &partial);
                        partial.clear();
                        partial_since = Instant::now();
                        port.push(line.clone());
                        batch.push(line);
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                lost = Some(e.to_string());
                break;
            }
        }
        if !partial.is_empty() && partial_since.elapsed() >= PARTIAL {
            let line = make_line(SerialDir::Rx, &partial);
            partial.clear();
            port.push(line.clone());
            batch.push(line);
        }
        if !batch.is_empty() && flushed.elapsed() >= BATCH {
            hardware::emit(Event::SerialData {
                port: port.name.clone(),
                lines: std::mem::take(&mut batch),
            });
            flushed = Instant::now();
        }
    }
    if !partial.is_empty() {
        let line = make_line(SerialDir::Rx, &partial);
        port.push(line.clone());
        batch.push(line);
    }
    if let Some(error) = lost {
        let line = SerialLine {
            text: format!(
                "[Henia] {} stopped answering ({error}): the board was unplugged or reset. \
                 The port is closed.",
                port.name
            ),
            ..make_line(SerialDir::Rx, b"")
        };
        port.push(line.clone());
        batch.push(line);
        // Only this port: one opened again meanwhile is another.
        let mut ports = lock(&hub().ports);
        if ports.get(&port.name).is_some_and(|p| Arc::ptr_eq(p, &port)) {
            ports.remove(&port.name);
        }
        drop(ports);
        hardware::changed();
    }
    if !batch.is_empty() {
        hardware::emit(Event::SerialData {
            port: port.name.clone(),
            lines: batch,
        });
    }
}

/// The bytes to send: text with a line ending, or hex pairs (`48 65 0A`, `0x48,0x65`).
pub fn encode(text: &str, ending: LineEnding, hex: bool) -> Result<Vec<u8>, String> {
    if hex {
        let mut out = Vec::new();
        for token in text
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
        {
            let token = token.trim_start_matches("0x").trim_start_matches("0X");
            if token.len() > 2 && token.len() % 2 == 0 {
                for pair in token.as_bytes().chunks(2) {
                    let pair = std::str::from_utf8(pair).unwrap_or_default();
                    out.push(
                        u8::from_str_radix(pair, 16)
                            .map_err(|_| format!("`{token}` is not hex."))?,
                    );
                }
            } else {
                out.push(
                    u8::from_str_radix(token, 16).map_err(|_| format!("`{token}` is not hex."))?,
                );
            }
        }
        if out.is_empty() {
            return Err("Give the bytes as hex, for example 48 65 0A.".into());
        }
        return Ok(out);
    }
    let mut out = text.as_bytes().to_vec();
    out.extend_from_slice(match ending {
        LineEnding::None => b"",
        LineEnding::Lf => b"\n",
        LineEnding::Cr => b"\r",
        LineEnding::CrLf => b"\r\n",
    });
    Ok(out)
}

/// How much a sample looks like text a board prints: share of printable bytes.
pub fn text_score(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let good = bytes
        .iter()
        .filter(|&&b| (0x20..0x7f).contains(&b) || matches!(b, b'\r' | b'\n' | b'\t'))
        .count();
    good as f64 / bytes.len() as f64
}

/// Finds the speed a board talks at: listens a moment at each common speed and keeps the
/// one where the bytes read as text. Needs the board to print something (reset it).
pub fn detect_baud(name: &str, listen: Duration) -> Result<(u32, String), String> {
    if let Some(port) = get(name) {
        return Err(format!(
            "{name} is open in {} at {} baud: close it before looking for its speed.",
            holder(&port),
            port.baud
        ));
    }
    let mut best: Option<(u32, f64, Vec<u8>)> = None;
    let mut heard = false;
    for baud in BAUDS {
        let mut link = open_link(name, baud)?;
        let mut sample = Vec::new();
        let started = Instant::now();
        let mut buf = [0u8; 512];
        while started.elapsed() < listen && sample.len() < 512 {
            match link.read(&mut buf) {
                Ok(n) => sample.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                Err(e) => return Err(format!("Cannot read {name}: {e}")),
            }
        }
        drop(link);
        if sample.len() < 8 {
            heard |= !sample.is_empty();
            continue;
        }
        heard = true;
        let score = text_score(&sample);
        if score > 0.97 && sample.contains(&b'\n') {
            return Ok((baud, String::from_utf8_lossy(&sample).into_owned()));
        }
        if best.as_ref().is_none_or(|(_, s, _)| score > *s) {
            best = Some((baud, score, sample));
        }
    }
    match best {
        Some((baud, score, sample)) if score > 0.85 => {
            Ok((baud, String::from_utf8_lossy(&sample).into_owned()))
        }
        _ if !heard => Err(format!(
            "{name} said nothing at any common speed. Press the board's reset button (or \
             make the program print something) and try again, or give the speed from the \
             program (`Serial.begin(...)`)."
        )),
        _ => Err(format!(
            "{name} sent data, but it does not read as text at any common speed: give the \
             speed from the program (`Serial.begin(...)`)."
        )),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A device on the other end of a stand-in port: what it sends at the right speed,
    /// noise at any other, and what it was sent.
    pub struct Device {
        pub baud: u32,
        pub outgoing: Mutex<VecDeque<u8>>,
        pub received: Mutex<Vec<u8>>,
        /// Reading fails from now on: unplugged.
        pub unplugged: AtomicBool,
    }

    impl Device {
        pub fn new(baud: u32) -> Arc<Self> {
            Arc::new(Self {
                baud,
                outgoing: Mutex::new(VecDeque::new()),
                received: Mutex::new(Vec::new()),
                unplugged: AtomicBool::new(false),
            })
        }
        pub fn say(&self, text: &str) {
            lock(&self.outgoing).extend(text.as_bytes());
        }
    }

    pub struct FakeLink {
        pub device: Arc<Device>,
        pub baud: u32,
    }

    impl Link for FakeLink {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.device.unplugged.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("device not functioning"));
            }
            let mut out = lock(&self.device.outgoing);
            if out.is_empty() {
                drop(out);
                std::thread::sleep(Duration::from_millis(5));
                return Err(ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(out.len());
            for (i, byte) in out.drain(..n).enumerate() {
                // At the wrong speed the bits come out as garbage.
                buf[i] = if self.baud == self.device.baud {
                    byte
                } else {
                    byte ^ 0xA5 | 0x80
                };
            }
            Ok(n)
        }
        fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
            lock(&self.device.received).extend_from_slice(data);
            Ok(())
        }
    }

    #[test]
    fn boards_are_guessed_from_usb_ids() {
        assert_eq!(guess_board(0x2341, 0x0043), Some("Arduino Uno"));
        assert!(guess_board(0x10c4, 0xea60).unwrap().contains("ESP32"));
        assert!(guess_board(0x1a86, 0x7523).unwrap().contains("CH340"));
        assert!(guess_board(0x0403, 0x6001).unwrap().contains("FTDI"));
        assert!(guess_board(0x0483, 0x374b).unwrap().contains("STM32"));
        assert!(guess_board(0x2e8a, 0x0005).unwrap().contains("Pico"));
        assert!(guess_board(0x303a, 0x1001).unwrap().contains("ESP32"));
        assert_eq!(guess_board(0x1234, 0x5678), None);
        assert!(natural("COM9") < natural("COM10"));
    }

    #[test]
    fn encodes_text_endings_and_hex() {
        assert_eq!(encode("hi", LineEnding::CrLf, false).unwrap(), b"hi\r\n");
        assert_eq!(encode("hi", LineEnding::None, false).unwrap(), b"hi");
        assert_eq!(
            encode("48 65,0x0A 0d0A", LineEnding::Lf, true).unwrap(),
            vec![0x48, 0x65, 0x0a, 0x0d, 0x0a]
        );
        assert!(encode("zz", LineEnding::Lf, true).is_err());
        assert!(encode("  ", LineEnding::Lf, true).is_err());
        let line = make_line(SerialDir::Rx, b"temp:21.5\r\n");
        assert_eq!(line.text, "temp:21.5");
        assert_eq!(line.hex, "74 65 6D 70 3A 32 31 2E 35 0D 0A");
        assert_eq!(line.values.len(), 1);
        assert!(text_score(b"hello\n") > 0.99 && text_score(&[0xff, 0xfe, 0x80]) < 0.1);
    }
}
