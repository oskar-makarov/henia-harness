//! The owner's rule: nothing Henia started outlives it, even when Henia crashes.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

fn running(pid: u32) -> bool {
    let mut system = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(pid).is_some()
}

/// Kills the child if the test fails half way.
struct Guard(u32);

impl Drop for Guard {
    fn drop(&mut self) {
        let mut system = System::new().unwrap();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        if let Some(p) = system.process(Pid::from_u32(self.0)) {
            p.kill();
        }
    }
}

// Only the Windows job object kills the tree when the parent is killed. On Unix that needs
// PR_SET_PDEATHSIG, which the crate cannot set without unsafe code; there a crash leaves
// the children for the orphan sweep at the next start.
#[cfg(windows)]
#[test]
fn the_tree_dies_when_henia_is_killed() {
    let mut parent = Command::new(env!("CARGO_BIN_EXE_mock_tree"))
        .arg("parent")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(parent.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let child: u32 = line.trim().parse().unwrap();
    let _guard = Guard(child);
    assert!(
        running(child),
        "the child should run before the parent dies"
    );
    // TerminateProcess: no clean-up code of the parent runs, as in a crash.
    parent.kill().unwrap();
    parent.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while running(child) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!running(child), "the child outlived the killed parent");
}
