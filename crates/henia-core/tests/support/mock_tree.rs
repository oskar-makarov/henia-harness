//! A stand-in for Henia in the supervision test. `mock_tree parent` sets up supervision as
//! Henia does, starts `mock_tree sleep` and prints its pid. The test kills the parent the
//! hard way and expects the child to die with it.

use std::io::Write;
use std::time::Duration;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("parent") => {
            henia_core::process::init();
            let exe = std::env::current_exe().unwrap();
            let mut child = std::process::Command::new(exe)
                .arg("sleep")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            println!("{}", child.id());
            std::io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(120));
            let _ = child.kill();
            let _ = child.wait();
        }
        _ => std::thread::sleep(Duration::from_secs(120)),
    }
}
