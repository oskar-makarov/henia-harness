//! Firmware toolchains and simulators: finding them (on PATH or where their installers put
//! them), saying how to install a missing one, the commands for each step, and the facts
//! worth knowing in their output (sizes, the chip, errors with a hint for a beginner).

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Arduino,
    PlatformIo,
    Esptool,
    EspIdf,
    ProbeRs,
    OpenOcd,
    Mpremote,
    Wokwi,
    Qemu,
    Renode,
}

pub const ALL: [Tool; 10] = [
    Tool::Arduino,
    Tool::PlatformIo,
    Tool::Esptool,
    Tool::EspIdf,
    Tool::ProbeRs,
    Tool::OpenOcd,
    Tool::Mpremote,
    Tool::Wokwi,
    Tool::Qemu,
    Tool::Renode,
];

impl Tool {
    pub fn parse(name: &str) -> Result<Self, String> {
        Ok(match name.trim().to_ascii_lowercase().as_str() {
            "arduino" | "arduino-cli" => Tool::Arduino,
            "platformio" | "pio" => Tool::PlatformIo,
            "esptool" | "esptool.py" => Tool::Esptool,
            "esp-idf" | "idf" | "idf.py" | "espidf" => Tool::EspIdf,
            "probe-rs" | "probers" => Tool::ProbeRs,
            "openocd" => Tool::OpenOcd,
            "mpremote" | "micropython" | "circuitpython" => Tool::Mpremote,
            "wokwi" | "wokwi-cli" => Tool::Wokwi,
            "qemu" => Tool::Qemu,
            "renode" => Tool::Renode,
            other => {
                return Err(format!(
                    "`{other}` is not a toolchain Henia drives: arduino-cli, platformio, esptool, esp-idf, probe-rs, openocd or mpremote."
                ))
            }
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Arduino => "arduino-cli",
            Tool::PlatformIo => "platformio",
            Tool::Esptool => "esptool",
            Tool::EspIdf => "esp-idf",
            Tool::ProbeRs => "probe-rs",
            Tool::OpenOcd => "openocd",
            Tool::Mpremote => "mpremote",
            Tool::Wokwi => "wokwi-cli",
            Tool::Qemu => "qemu",
            Tool::Renode => "renode",
        }
    }

    /// The program names to look for, first found wins.
    fn programs(self) -> &'static [&'static str] {
        match self {
            Tool::Arduino => &["arduino-cli"],
            Tool::PlatformIo => &["pio", "platformio"],
            Tool::Esptool => &["esptool", "esptool.py"],
            Tool::EspIdf => &["idf.py"],
            Tool::ProbeRs => &["probe-rs"],
            Tool::OpenOcd => &["openocd"],
            Tool::Mpremote => &["mpremote"],
            Tool::Wokwi => &["wokwi-cli"],
            Tool::Qemu => &[
                "qemu-system-arm",
                "qemu-system-xtensa",
                "qemu-system-riscv32",
                "qemu-system-aarch64",
            ],
            Tool::Renode => &["renode", "Renode"],
        }
    }

    /// How a beginner gets it.
    pub fn install_hint(self) -> &'static str {
        match self {
            Tool::Arduino => "Install the Arduino IDE 2 from arduino.cc (it brings arduino-cli, and Henia finds it there), or arduino-cli alone with `winget install ArduinoSA.CLI`. Then install your board's core once: `arduino-cli core update-index` and `arduino-cli core install arduino:avr` (Uno, Nano, Mega) or `esp32:esp32`.",
            Tool::PlatformIo => "Install Python, then `pip install platformio` (or the PlatformIO extension of VS Code, which Henia also finds).",
            Tool::Esptool => "Install Python, then `pip install esptool`.",
            Tool::EspIdf => "Use Espressif's ESP-IDF installer (docs.espressif.com, Get Started). Then start Henia's commands from the ESP-IDF PowerShell, or run `export.ps1` of ESP-IDF first so idf.py is on PATH.",
            Tool::ProbeRs => "Run `irm https://github.com/probe-rs/probe-rs/releases/latest/download/probe-rs-tools-installer.ps1 | iex` in PowerShell (see probe.rs for macOS and Linux).",
            Tool::OpenOcd => "Download xPack OpenOCD (xpack.github.io/openocd), unpack it and add its bin folder to PATH.",
            Tool::Mpremote => "Install Python, then `pip install mpremote`.",
            Tool::Wokwi => "Run `iwr https://wokwi.com/ci/install.ps1 -useb | iex` in PowerShell (or `curl -L https://wokwi.com/ci/install.sh | sh`). It needs a free CI token from wokwi.com/dashboard/ci: save it in Henia's vault as WOKWI_CLI_TOKEN.",
            Tool::Qemu => "`winget install SoftwareFreedomConservancy.QEMU` for ARM and RISC-V. For ESP32, Espressif's QEMU: `python $env:IDF_PATH/tools/idf_tools.py install qemu-xtensa qemu-riscv32`.",
            Tool::Renode => "Install Renode from github.com/renode/renode/releases (the Windows .msi), or `pip install pyrenode3`.",
        }
    }

    /// Where installers put the program when it is not on PATH.
    fn known_places(self) -> Vec<PathBuf> {
        let home = dirs::home_dir().unwrap_or_default();
        let mut places = Vec::new();
        match self {
            Tool::Arduino => {
                let ide = [
                    "resources",
                    "app",
                    "lib",
                    "backend",
                    "resources",
                    "arduino-cli",
                ];
                if cfg!(windows) {
                    for base in [
                        dirs::data_local_dir().map(|d| d.join("Programs").join("Arduino IDE")),
                        std::env::var_os("ProgramFiles")
                            .map(|p| PathBuf::from(p).join("Arduino IDE")),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        let mut path = base;
                        for part in ide {
                            path.push(part);
                        }
                        path.set_extension("exe");
                        places.push(path);
                    }
                } else if cfg!(target_os = "macos") {
                    places.push(PathBuf::from(
                        "/Applications/Arduino IDE.app/Contents/Resources/app/lib/backend/resources/arduino-cli",
                    ));
                }
            }
            Tool::PlatformIo => {
                let penv = home.join(".platformio").join("penv");
                places.push(if cfg!(windows) {
                    penv.join("Scripts").join("pio.exe")
                } else {
                    penv.join("bin").join("pio")
                });
            }
            Tool::Wokwi => places.push(home.join(".wokwi").join("bin").join(if cfg!(windows) {
                "wokwi-cli.exe"
            } else {
                "wokwi-cli"
            })),
            Tool::Qemu if cfg!(windows) => {
                if let Some(pf) = std::env::var_os("ProgramFiles") {
                    places.push(PathBuf::from(pf).join("qemu").join("qemu-system-arm.exe"));
                }
            }
            Tool::Renode if cfg!(windows) => {
                if let Some(pf) = std::env::var_os("ProgramFiles") {
                    places.push(
                        PathBuf::from(pf)
                            .join("Renode")
                            .join("bin")
                            .join("Renode.exe"),
                    );
                }
            }
            _ => {}
        }
        places
    }
}

/// A program on PATH, with Windows' extensions.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        let mut list: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| e.to_ascii_lowercase())
            .collect();
        list.insert(0, String::new());
        list
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            // A name with no extension is only a program off Windows.
            if candidate.is_file()
                && (!cfg!(windows) || !ext.is_empty() || program.contains(".exe"))
            {
                return Some(candidate);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub tool: Tool,
    pub path: Option<PathBuf>,
    /// Found but not usable as it is (ESP-IDF installed, not in this shell).
    pub note: Option<String>,
}

pub fn find(tool: Tool) -> Found {
    let path = tool
        .programs()
        .iter()
        .find_map(|p| which(p))
        .or_else(|| tool.known_places().into_iter().find(|p| p.is_file()));
    let mut note = None;
    if path.is_none() && tool == Tool::EspIdf {
        let idf = std::env::var_os("IDF_PATH").map(PathBuf::from).or_else(|| {
            [
                PathBuf::from("C:\\Espressif\\frameworks"),
                dirs::home_dir()
                    .unwrap_or_default()
                    .join("esp")
                    .join("esp-idf"),
            ]
            .into_iter()
            .find(|p| p.is_dir())
        });
        if let Some(idf) = idf {
            note = Some(format!(
                "ESP-IDF is installed ({}) but idf.py is not on PATH here: run its export.ps1 (or export.sh), or start Henia from the ESP-IDF PowerShell.",
                idf.display()
            ));
        }
    }
    Found { tool, path, note }
}

/// What is installed, in lines for the model and the user.
pub fn report(found: &[Found]) -> String {
    let mut lines = Vec::new();
    for f in found {
        lines.push(match (&f.path, &f.note) {
            (Some(path), _) => format!("{}: {}", f.tool.name(), path.display()),
            (None, Some(note)) => format!("{}: {note}", f.tool.name()),
            (None, None) => format!(
                "{}: not installed. {}",
                f.tool.name(),
                f.tool.install_hint()
            ),
        });
    }
    lines.join("\n")
}

// ---- Commands ----

/// PowerShell ends a single-quoted string at any of these; doubling one keeps it.
const PS_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

/// An argument as the shell reads it: PowerShell on Windows, sh elsewhere. Only letters,
/// digits and `-_./:=+` go bare (and `\\` in PowerShell, where it is no escape).
pub fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || "-_./:=+".contains(c) || (cfg!(windows) && c == '\\')
        });
    if plain {
        return arg.to_string();
    }
    if cfg!(windows) {
        let mut out = String::from("'");
        for c in arg.chars() {
            if PS_QUOTES.contains(&c) {
                out.push(c);
            }
            out.push(c);
        }
        out.push('\'');
        out
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// The program at the start of a command: quoted and called with `&` in PowerShell when
/// its path needs quotes.
pub fn program(path: &Path) -> String {
    let text = path.display().to_string();
    let quoted = quote(&text);
    if cfg!(windows) && quoted.starts_with('\'') {
        format!("& {quoted}")
    } else {
        quoted
    }
}

/// What a firmware step needs.
#[derive(Debug, Default, Clone)]
pub struct Request {
    pub action: String,
    pub port: Option<String>,
    /// Arduino's fully qualified board name, `arduino:avr:uno`.
    pub fqbn: Option<String>,
    /// The sketch, project folder or file.
    pub path: Option<String>,
    /// PlatformIO's environment.
    pub env: Option<String>,
    /// The chip for probe-rs (`STM32F411CEUx`), esptool (`esp32s3`) or ESP-IDF's target.
    pub chip: Option<String>,
    /// esptool's flash address, `0x0` by default.
    pub address: Option<String>,
    /// OpenOCD's config files.
    pub config: Vec<String>,
    /// mpremote: the code to run with `exec`, the file name on the board for `copy`.
    pub code: Option<String>,
    pub target: Option<String>,
    /// Arduino core to install: `arduino:avr`, `esp32:esp32`.
    pub core: Option<String>,
}

/// One command of a step.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub command: String,
    /// Writes to the board: flashing, erasing, copying files to it, running code on it.
    pub touches_board: bool,
    /// The serial port it uses: Henia lets go of it meanwhile.
    pub port: Option<String>,
}

/// Every value the agent gives goes into a command line: none may start like an option or
/// hold a control character, and the ones with a known shape must have it.
fn validate(r: &Request) -> Result<(), String> {
    let shapes: [(&Option<String>, &str, &str); 7] = [
        (&r.port, "port", r"^[A-Za-z0-9_./\\:]+$"),
        (
            &r.fqbn,
            "fqbn",
            r"^[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+(:[A-Za-z0-9_.=,-]+)?$",
        ),
        (&r.env, "env", r"^[A-Za-z0-9_.-]+$"),
        (&r.chip, "chip", r"^[A-Za-z0-9_.-]+$"),
        (&r.address, "address", r"^(0[xX])?[0-9A-Fa-f]+$"),
        (
            &r.core,
            "core",
            r"^[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+(@[A-Za-z0-9_.-]+)?$",
        ),
        (&r.target, "target", r"^[^/\\:*?<>|]+$"),
    ];
    let free = [(&r.path, "path"), (&r.code, "code")];
    let plain = |value: &str, what: &str| -> Result<(), String> {
        if value.starts_with('-') {
            return Err(format!("`{what}` may not start with -."));
        }
        if value
            .chars()
            .any(|c| c.is_control() && !(what == "code" && (c == '\n' || c == '\t')))
        {
            return Err(format!("`{what}` has a control character."));
        }
        Ok(())
    };
    for (value, what, shape) in shapes {
        if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            plain(value, what)?;
            if !regex::Regex::new(shape).is_ok_and(|re| re.is_match(value)) {
                return Err(format!("`{value}` is not a valid {what}."));
            }
        }
    }
    for (value, what) in free {
        if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            plain(value, what)?;
        }
    }
    for file in &r.config {
        plain(file.trim(), "config")?;
    }
    Ok(())
}

fn need<'a>(value: &'a Option<String>, what: &str) -> Result<&'a str, String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("Give `{what}`."))
}

/// The actions each toolchain does, for the tool's description and errors.
pub fn actions(tool: Tool) -> &'static str {
    match tool {
        Tool::Arduino => "boards, build, upload, install_core",
        Tool::PlatformIo => "boards, build, upload",
        Tool::Esptool => "chip_info, upload, erase",
        Tool::EspIdf => "build, upload, set_target",
        Tool::ProbeRs => "boards, upload",
        Tool::OpenOcd => "upload",
        Tool::Mpremote => "boards, list_files, run, exec, copy, reset",
        Tool::Wokwi | Tool::Qemu | Tool::Renode => "",
    }
}

/// The commands of a step, in order; each runs only if the one before succeeded.
pub fn steps(tool: Tool, exe: &Path, r: &Request) -> Result<Vec<Step>, String> {
    validate(r)?;
    let p = program(exe);
    let q = |s: &str| quote(s);
    let port = r.port.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let step = |command: String, touches_board: bool, port: Option<&str>| Step {
        command,
        touches_board,
        port: port.map(str::to_string),
    };
    let action = r.action.trim();
    let out = match (tool, action) {
        (Tool::Arduino, "boards") => {
            vec![step(format!("{p} board list --format json"), false, None)]
        }
        (Tool::Arduino, "build") => vec![step(
            format!(
                "{p} compile --fqbn {} {}",
                q(need(&r.fqbn, "fqbn")?),
                q(need(&r.path, "path")?)
            ),
            false,
            None,
        )],
        (Tool::Arduino, "upload") => {
            let port = port.ok_or("Give `port`: list the boards first.")?;
            vec![step(
                format!(
                    "{p} compile --upload -p {} --fqbn {} {}",
                    q(port),
                    q(need(&r.fqbn, "fqbn")?),
                    q(need(&r.path, "path")?)
                ),
                true,
                Some(port),
            )]
        }
        (Tool::Arduino, "install_core") => {
            let core = need(&r.core, "core")?;
            vec![
                step(format!("{p} core update-index"), false, None),
                step(format!("{p} core install {}", q(core)), false, None),
            ]
        }
        (Tool::PlatformIo, "boards") => {
            vec![step(format!("{p} device list --json-output"), false, None)]
        }
        (Tool::PlatformIo, "build" | "upload") => {
            let mut command = format!("{p} run");
            if let Some(dir) = r.path.as_deref().filter(|d| !d.trim().is_empty()) {
                command.push_str(&format!(" -d {}", q(dir)));
            }
            if let Some(env) = r.env.as_deref().filter(|e| !e.trim().is_empty()) {
                command.push_str(&format!(" -e {}", q(env)));
            }
            if action == "upload" {
                command.push_str(" -t upload");
                if let Some(port) = port {
                    command.push_str(&format!(" --upload-port {}", q(port)));
                }
            }
            vec![step(
                command,
                action == "upload",
                if action == "upload" { port } else { None },
            )]
        }
        (Tool::Esptool, "chip_info" | "upload" | "erase") => {
            let port = port.ok_or("Give `port`: list the ports first.")?;
            let chip = r
                .chip
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .unwrap_or("auto");
            let base = format!("{p} --chip {} --port {}", q(chip), q(port));
            match action {
                "chip_info" => vec![step(format!("{base} flash_id"), false, Some(port))],
                "erase" => vec![step(format!("{base} erase_flash"), true, Some(port))],
                _ => vec![step(
                    format!(
                        "{base} --baud 460800 write_flash {} {}",
                        q(r.address
                            .as_deref()
                            .filter(|a| !a.trim().is_empty())
                            .unwrap_or("0x0")),
                        q(need(&r.path, "path")?)
                    ),
                    true,
                    Some(port),
                )],
            }
        }
        (Tool::EspIdf, "build" | "upload" | "set_target") => {
            let mut base = p.clone();
            if let Some(dir) = r.path.as_deref().filter(|d| !d.trim().is_empty()) {
                base.push_str(&format!(" -C {}", q(dir)));
            }
            match action {
                "build" => vec![step(format!("{base} build"), false, None)],
                "set_target" => vec![step(
                    format!("{base} set-target {}", q(need(&r.chip, "chip")?)),
                    false,
                    None,
                )],
                _ => {
                    let port = port.ok_or("Give `port`: list the ports first.")?;
                    vec![step(
                        format!("{base} -p {} flash", q(port)),
                        true,
                        Some(port),
                    )]
                }
            }
        }
        (Tool::ProbeRs, "boards") => vec![step(format!("{p} list"), false, None)],
        (Tool::ProbeRs, "upload") => {
            let chip = q(need(&r.chip, "chip")?);
            vec![
                step(
                    format!(
                        "{p} download --verify --chip {chip} {}",
                        q(need(&r.path, "path")?)
                    ),
                    true,
                    None,
                ),
                step(format!("{p} reset --chip {chip}"), true, None),
            ]
        }
        (Tool::OpenOcd, "upload") => {
            if r.config.is_empty() {
                return Err("Give `config`: OpenOCD's interface and target files, for example [\"interface/stlink.cfg\", \"target/stm32f4x.cfg\"].".into());
            }
            let mut command = p.clone();
            for file in &r.config {
                command.push_str(&format!(" -f {}", q(file)));
            }
            let elf = need(&r.path, "path")?.replace('\\', "/");
            command.push_str(&format!(
                " -c {}",
                q(&format!("program {elf} verify reset exit"))
            ));
            vec![step(command, true, None)]
        }
        (Tool::Mpremote, "boards") => vec![step(format!("{p} connect list"), false, None)],
        (Tool::Mpremote, "list_files" | "run" | "exec" | "copy" | "reset") => {
            let port = port.ok_or("Give `port`: list the ports first.")?;
            let base = format!("{p} connect {}", q(port));
            match action {
                "list_files" => vec![step(format!("{base} ls"), false, Some(port))],
                "run" => vec![step(
                    format!("{base} run {}", q(need(&r.path, "path")?)),
                    true,
                    Some(port),
                )],
                "exec" => vec![step(
                    format!("{base} exec {}", q(need(&r.code, "code")?)),
                    true,
                    Some(port),
                )],
                "reset" => vec![step(format!("{base} reset"), true, Some(port))],
                _ => {
                    let file = need(&r.path, "path")?;
                    let name = r
                        .target
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            Path::new(file)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        });
                    vec![step(
                        format!("{base} cp {} {}", q(file), q(&format!(":{name}"))),
                        true,
                        Some(port),
                    )]
                }
            }
        }
        _ => {
            return Err(format!(
                "{} does not do `{action}` here. Its actions: {}.",
                tool.name(),
                actions(tool)
            ))
        }
    };
    Ok(out)
}

// ---- Output ----

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub port: String,
    pub name: Option<String>,
    pub fqbn: Option<String>,
    pub detail: Option<String>,
}

/// `arduino-cli board list --format json`, the 1.x shape and the older one.
pub fn arduino_boards(json: &str) -> Vec<Board> {
    let value: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    let list = value["detected_ports"]
        .as_array()
        .or_else(|| value.as_array())
        .cloned()
        .unwrap_or_default();
    list.iter()
        .filter_map(|entry| {
            let port = entry["port"]["address"].as_str()?.to_string();
            let board = entry["matching_boards"].as_array().and_then(|b| b.first());
            Some(Board {
                port,
                name: board.and_then(|b| b["name"].as_str()).map(str::to_string),
                fqbn: board.and_then(|b| b["fqbn"].as_str()).map(str::to_string),
                detail: entry["port"]["protocol_label"].as_str().map(str::to_string),
            })
        })
        .collect()
}

/// `pio device list --json-output`.
pub fn pio_devices(json: &str) -> Vec<Board> {
    let value: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    value
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|d| {
            let hwid = d["hwid"].as_str().unwrap_or_default();
            let name = hwid
                .split_once("VID:PID=")
                .and_then(|(_, ids)| {
                    let (vid, rest) = ids.split_once(':')?;
                    let pid = rest.get(..4)?;
                    crate::serial::guess_board(
                        u16::from_str_radix(vid, 16).ok()?,
                        u16::from_str_radix(pid, 16).ok()?,
                    )
                })
                .map(str::to_string);
            Some(Board {
                port: d["port"].as_str()?.to_string(),
                name,
                fqbn: None,
                detail: d["description"].as_str().map(str::to_string),
            })
        })
        .collect()
}

fn first_match<'a>(output: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    output.lines().map(str::trim).find_map(|line| {
        prefixes
            .iter()
            .find_map(|p| line.strip_prefix(p))
            .map(str::trim)
    })
}

/// Compiler errors (`file:line:col: error: text`), at most a few.
fn errors(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| l.contains(": error:") || l.contains(": fatal error:"))
        .take(5)
        .map(|l| {
            let l = l.trim();
            // Keep the file name, not the whole path.
            match l.find(": error:").or(l.find(": fatal error:")) {
                Some(at) => {
                    let (place, rest) = l.split_at(at);
                    let short = place.rsplit(['\\', '/']).next().unwrap_or(place);
                    format!("{short}{rest}")
                }
                None => l.to_string(),
            }
        })
        .collect()
}

/// The facts of a step's output worth a line of their own, and what to do about a known
/// failure. Empty when there is nothing to add.
pub fn summarize(tool: Tool, output: &str) -> Vec<String> {
    let mut facts = Vec::new();
    match tool {
        Tool::Arduino => {
            if let Some(size) = first_match(output, &["Sketch uses "]) {
                facts.push(format!("Program: {size}"));
            }
            if let Some(ram) = first_match(output, &["Global variables use "]) {
                facts.push(format!(
                    "Memory: {}",
                    ram.split(", leaving").next().unwrap_or(ram)
                ));
            }
        }
        Tool::PlatformIo => {
            for prefix in ["RAM:", "Flash:"] {
                if let Some(line) = first_match(output, &[prefix]) {
                    let usage = line.split(']').nth(1).unwrap_or(line).trim();
                    facts.push(format!("{prefix} {usage}"));
                }
            }
            if output.contains("[SUCCESS]") {
                facts.push("PlatformIO: success.".into());
            } else if output.contains("[FAILED]") {
                facts.push("PlatformIO: failed.".into());
            }
        }
        Tool::EspIdf => {
            if let Some(size) = output
                .lines()
                .map(str::trim)
                .find(|l| l.contains(".bin binary size") && !l.starts_with("Bootloader"))
            {
                facts.push(format!("App: {size}"));
            }
            if output.contains("Project build complete") {
                facts.push("Build complete.".into());
            }
            if output.contains("ninja: build stopped") {
                facts.push("The build failed.".into());
            }
        }
        _ => {}
    }
    // esptool's lines show in its own output and in PlatformIO's, Arduino's and idf.py's.
    if let Some(chip) = first_match(output, &["Chip is ", "Chip type:"]) {
        facts.push(format!("Chip: {chip}"));
    }
    if let Some(flash) = first_match(output, &["Detected flash size:"]) {
        facts.push(format!("Flash size: {flash}"));
    }
    if let Some(mac) = first_match(output, &["MAC:"]) {
        facts.push(format!("MAC: {mac}"));
    }
    if let Some(wrote) = first_match(output, &["Wrote "]) {
        facts.push(format!(
            "Wrote {}",
            wrote.split(" in ").next().unwrap_or(wrote)
        ));
    }
    if output.contains("Hash of data verified") {
        facts.push("Flash verified.".into());
    }
    for error in errors(output) {
        facts.push(format!("Error: {error}"));
    }
    // What a beginner does about the usual failures.
    let hints: [(&[&str], &str); 7] = [
        (
            &["Failed to connect to ESP", "No serial data received", "Wrong boot mode detected"],
            "The ESP did not enter download mode: hold its BOOT button, press and release EN (or RESET), release BOOT, then try again. A charge-only USB cable also does this.",
        ),
        (
            &["Access is denied", "could not open port", "Resource busy", "Permission denied"],
            "The port is busy: close the serial monitor of another program (the Arduino IDE, PuTTY) and try again.",
        ),
        (
            &["programmer is not responding", "not in sync"],
            "The board did not answer the uploader: check the port and the board (fqbn), try another cable, or press reset just as the upload starts. A Nano clone may need the old bootloader (arduino:avr:nano:cpu=atmega328old).",
        ),
        (
            &["Platform 'arduino:avr' not found", "platform not installed", "Platform '"],
            "The board's core is not installed: install it with the action install_core (for example core arduino:avr or esp32:esp32).",
        ),
        (
            &["No probe was found", "no probe found", "Probe could not be created"],
            "No debug probe found: plug in the ST-LINK, J-Link or CMSIS-DAP probe; on Windows a ST-LINK may need its driver (or WinUSB through Zadig) for probe-rs.",
        ),
        (
            &["Please specify upload_port", "Looking for upload port...\nError"],
            "PlatformIO found no board: plug it in, or give `port`.",
        ),
        (
            &["could not open port 'COM", "FileNotFoundError"],
            "The port is not there: the board may be unplugged or on another port. List the ports again.",
        ),
    ];
    for (needles, hint) in hints {
        if needles.iter().any(|n| output.contains(n)) && !facts.iter().any(|f| f.ends_with(hint)) {
            facts.push(format!("Hint: {hint}"));
        }
    }
    facts
}

/// What a Wokwi run says about itself: passed, timed out, failed, and the serial output
/// without the CLI's own lines.
pub fn wokwi_outcome(output: &str) -> (Option<bool>, String) {
    let passed = if output.contains("TEST PASSED") || output.contains("Expected text found") {
        Some(true)
    } else if output.contains("Timeout:")
        || output.contains("TEST FAILED")
        || output.contains("Error:")
    {
        Some(false)
    } else {
        None
    };
    let serial: Vec<&str> = output
        .lines()
        .filter(|l| {
            !(l.starts_with("Wokwi CLI")
                || l.starts_with("Connected to Wokwi")
                || l.starts_with("Starting simulation")
                || l.starts_with("Expected text found")
                || l.starts_with("TEST PASSED")
                || l.starts_with("Timeout:"))
        })
        .collect();
    (passed, serial.join("\n").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../tests/fixtures/hardware/", $name))
        };
    }

    #[test]
    fn board_lists() {
        let boards = arduino_boards(fixture!("arduino-board-list.json"));
        assert_eq!(boards.len(), 3);
        assert_eq!(boards[0].port, "COM3");
        assert_eq!(boards[0].name.as_deref(), Some("Arduino Uno"));
        assert_eq!(boards[0].fqbn.as_deref(), Some("arduino:avr:uno"));
        assert_eq!(boards[1].name, None);
        let old = arduino_boards(fixture!("arduino-board-list-old.json"));
        assert_eq!(old[0].fqbn.as_deref(), Some("arduino:avr:mega"));
        let pio = pio_devices(fixture!("pio-device-list.json"));
        assert_eq!(pio.len(), 2);
        assert!(pio[0].name.as_deref().unwrap().contains("CH340"));
        assert_eq!(pio[1].name, None);
        assert!(arduino_boards("not json").is_empty());
    }

    #[test]
    fn arduino_and_platformio_output() {
        let ok = summarize(Tool::Arduino, fixture!("arduino-compile.txt"));
        assert_eq!(
            ok[0],
            "Program: 1030 bytes (3%) of program storage space. Maximum is 32256 bytes."
        );
        assert_eq!(ok[1], "Memory: 9 bytes (0%) of dynamic memory");
        let failed = summarize(Tool::Arduino, fixture!("arduino-compile-error.txt"));
        assert!(failed.contains(
            &"Error: Blink.ino:9:3: error: 'digitalWrit' was not declared in this scope"
                .to_string()
        ));
        let busy = summarize(Tool::Arduino, fixture!("arduino-upload-error.txt"));
        assert!(busy.iter().any(|f| f.starts_with("Hint: The port is busy")));
        let pio = summarize(Tool::PlatformIo, fixture!("pio-run.txt"));
        assert!(pio.contains(&"RAM: 6.6% (used 21584 bytes from 327680 bytes)".to_string()));
        assert!(pio.contains(&"Flash: 20.4% (used 267317 bytes from 1310720 bytes)".to_string()));
        assert!(pio.contains(&"PlatformIO: success.".to_string()));
        assert!(pio.contains(&"Chip: ESP32-D0WD-V3 (revision v3.1)".to_string()));
        assert!(pio.contains(&"Flash verified.".to_string()));
        let pio_failed = summarize(Tool::PlatformIo, fixture!("pio-run-failed.txt"));
        assert!(pio_failed.contains(&"PlatformIO: failed.".to_string()));
        assert!(pio_failed.contains(
            &"Error: main.cpp:4:3: error: 'Serail' was not declared in this scope".to_string()
        ));
    }

    #[test]
    fn esptool_and_idf_output() {
        let v5 = summarize(Tool::Esptool, fixture!("esptool-flash-id.txt"));
        assert!(v5.contains(&"Chip: ESP32-S3 (QFN56) (revision v0.2)".to_string()));
        assert!(v5.contains(&"Flash size: 16MB".to_string()));
        assert!(v5.contains(&"MAC: f4:12:fa:43:5c:10".to_string()));
        let v4 = summarize(Tool::Esptool, fixture!("esptool-v4-write.txt"));
        assert!(v4.contains(&"Chip: ESP32-D0WD-V3 (revision v3.1)".to_string()));
        assert!(v4.contains(&"Wrote 252064 bytes (139421 compressed) at 0x00000000".to_string()));
        assert!(v4.contains(&"Flash verified.".to_string()));
        let stuck = summarize(Tool::Esptool, fixture!("esptool-no-connect.txt"));
        assert!(stuck.iter().any(|f| f.contains("hold its BOOT button")));
        let idf = summarize(Tool::EspIdf, fixture!("idf-build.txt"));
        assert!(idf.contains(&"Build complete.".to_string()));
        assert!(idf[0].starts_with("App: hello_world.bin binary size 0x2c3a0 bytes"));
        let broken = summarize(Tool::EspIdf, fixture!("idf-build-error.txt"));
        assert!(broken.contains(&"The build failed.".to_string()));
        assert!(broken.iter().any(|f| f.starts_with(
            "Error: hello_world_main.c:20:5: error: implicit declaration of function 'prinf'"
        )));
    }

    #[test]
    fn wokwi_output() {
        let (passed, serial) = wokwi_outcome(fixture!("wokwi-run.txt"));
        assert_eq!(passed, Some(true));
        assert!(serial.starts_with("ets Jul 29 2019"));
        assert!(serial.ends_with("temp:21.7,hum:41"));
        let (timed_out, serial) = wokwi_outcome(fixture!("wokwi-timeout.txt"));
        assert_eq!(timed_out, Some(false));
        assert_eq!(serial, "Booting...");
    }

    #[test]
    fn commands_for_each_step() {
        let exe = Path::new("arduino-cli");
        let r = Request {
            action: "upload".into(),
            port: Some("COM3".into()),
            fqbn: Some("arduino:avr:uno".into()),
            path: Some("C:\\My Sketches\\Blink".into()),
            ..Default::default()
        };
        let steps = steps(Tool::Arduino, exe, &r).unwrap();
        let quoted = quote("C:\\My Sketches\\Blink");
        assert_eq!(
            steps[0].command,
            format!("arduino-cli compile --upload -p COM3 --fqbn arduino:avr:uno {quoted}")
        );
        assert!(steps[0].touches_board);
        assert_eq!(steps[0].port.as_deref(), Some("COM3"));
        let build = super::steps(
            Tool::Arduino,
            exe,
            &Request {
                action: "build".into(),
                ..r.clone()
            },
        )
        .unwrap();
        assert!(!build[0].touches_board);
        let pio = super::steps(
            Tool::PlatformIo,
            Path::new("pio"),
            &Request {
                action: "upload".into(),
                env: Some("esp32dev".into()),
                port: Some("COM4".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            pio[0].command,
            "pio run -e esp32dev -t upload --upload-port COM4"
        );
        let esp = super::steps(
            Tool::Esptool,
            Path::new("esptool"),
            &Request {
                action: "upload".into(),
                port: Some("COM5".into()),
                path: Some("fw.bin".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            esp[0].command,
            "esptool --chip auto --port COM5 --baud 460800 write_flash 0x0 fw.bin"
        );
        let probe = super::steps(
            Tool::ProbeRs,
            Path::new("probe-rs"),
            &Request {
                action: "upload".into(),
                chip: Some("STM32F411CEUx".into()),
                path: Some("app.elf".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(probe.len(), 2);
        let ocd = super::steps(
            Tool::OpenOcd,
            Path::new("openocd"),
            &Request {
                action: "upload".into(),
                config: vec!["interface/stlink.cfg".into(), "target/stm32f4x.cfg".into()],
                path: Some("build\\app.elf".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            ocd[0].command,
            format!(
                "openocd -f interface/stlink.cfg -f target/stm32f4x.cfg -c {}",
                quote("program build/app.elf verify reset exit")
            )
        );
        let copy = super::steps(
            Tool::Mpremote,
            Path::new("mpremote"),
            &Request {
                action: "copy".into(),
                port: Some("COM8".into()),
                path: Some("src/main.py".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            copy[0].command,
            "mpremote connect COM8 cp src/main.py :main.py"
        );
        assert!(super::steps(
            Tool::Esptool,
            Path::new("esptool"),
            &Request {
                action: "upload".into(),
                ..Default::default()
            }
        )
        .is_err());
        assert!(super::steps(
            Tool::OpenOcd,
            Path::new("openocd"),
            &Request {
                action: "build".into(),
                ..Default::default()
            }
        )
        .unwrap_err()
        .contains("upload"));
        assert_eq!(
            program(Path::new("C:\\Program Files\\x\\a.exe")).starts_with("& '"),
            cfg!(windows)
        );
        // Values cannot pass as options or break out of their quotes.
        let bad = |r: Request| super::steps(Tool::Arduino, exe, &r).unwrap_err();
        let upload = Request {
            action: "upload".into(),
            port: Some("COM3".into()),
            fqbn: Some("arduino:avr:uno".into()),
            path: Some("Blink".into()),
            ..Default::default()
        };
        assert!(bad(Request {
            fqbn: Some("--config-file x".into()),
            ..upload.clone()
        })
        .contains("start with -"));
        assert!(bad(Request {
            fqbn: Some("a:b:c d".into()),
            ..upload.clone()
        })
        .contains("not a valid fqbn"));
        assert!(bad(Request {
            port: Some("COM3; calc".into()),
            ..upload.clone()
        })
        .contains("not a valid port"));
        assert!(bad(Request {
            path: Some("-x".into()),
            ..upload.clone()
        })
        .contains("start with -"));
        assert!(bad(Request {
            path: Some("a\nb".into()),
            ..upload.clone()
        })
        .contains("control"));
        assert!(super::steps(
            Tool::Esptool,
            Path::new("esptool"),
            &Request {
                action: "upload".into(),
                port: Some("COM5".into()),
                path: Some("fw.bin".into()),
                address: Some("0x10000 --before x".into()),
                ..Default::default()
            }
        )
        .is_err());
        if cfg!(windows) {
            assert_eq!(quote("it's"), "'it''s'");
            assert_eq!(quote("a\u{2019}; calc"), "'a\u{2019}\u{2019}; calc'");
            assert_eq!(quote("@args"), "'@args'");
            assert_eq!(quote("a,b"), "'a,b'");
        }
        assert_eq!(Tool::parse("pio").unwrap(), Tool::PlatformIo);
        assert!(Tool::parse("keil").is_err());
    }
}
