#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io::Error;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::{become_command, Method, Policy, Support};

// The numbers are the same on every architecture.
const CREATE_RULESET: libc::c_long = 444;
const ADD_RULE: libc::c_long = 445;
const RESTRICT_SELF: libc::c_long = 446;
const IO_URING_SETUP: u32 = 425;

/// `LANDLOCK_ACCESS_FS_*` that change something. Reading and running stay free.
const WRITE_FILE: u64 = 1 << 1;
const REMOVE_DIR: u64 = 1 << 4;
/// Up to `REFER` (moving between folders, version 2) and `TRUNCATE` (version 3).
const TRUNCATE: u64 = 1 << 14;
const ALL_WRITES: u64 = WRITE_FILE | ((TRUNCATE << 1) - REMOVE_DIR);
/// The only ones that mean something for a single file.
const FILE_WRITES: u64 = WRITE_FILE | TRUNCATE;

/// What programs write to that is not a file.
const DEVICES: [&str; 9] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
    "/dev/shm",
];

pub fn detect() -> Support {
    let landlock = landlock_version();
    let method = if landlock >= 3 {
        Ok(Method::Landlock)
    } else if bubblewrap_works() {
        Ok(Method::Bubblewrap)
    } else {
        let has = if landlock > 0 {
            format!("has Landlock version {landlock}, and 3 is needed (Linux 6.2)")
        } else {
            "has no Landlock".to_string()
        };
        Err(format!(
            "This Linux kernel {has}. Bubblewrap is missing or not allowed to run."
        ))
    };
    Support {
        network: match method {
            Ok(Method::Landlock) => ARCH.is_some(),
            Ok(_) => true,
            Err(_) => false,
        },
        method,
    }
}

fn landlock_version() -> i64 {
    // SAFETY: with the version flag the kernel reads no memory.
    unsafe { libc::syscall(CREATE_RULESET, std::ptr::null::<u8>(), 0usize, 1u32) as i64 }
}

fn bubblewrap_works() -> bool {
    let quiet = |args: &[&str]| {
        Command::new("bwrap")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    quiet(&[
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--unshare-net",
        "true",
    ])
}

pub fn run(policy: &Policy, command: Command) -> Result<i32, String> {
    match crate::support().method.clone()? {
        Method::Bubblewrap => {
            // Found with the path of this process, not the one the command gets.
            let bwrap = std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .map(|folder| folder.join("bwrap"))
                .find(|file| file.is_file())
                .ok_or("bwrap was not found.")?;
            let mut outer = Command::new(bwrap);
            outer
                .args(bubblewrap_args(policy))
                .arg(command.get_program())
                .args(command.get_args());
            Err(become_command(crate::with_env_of(outer, &command)))
        }
        _ => {
            restrict_writes(policy).map_err(|e| format!("Landlock: {e}"))?;
            if policy.block_network {
                cut_network().map_err(|e| format!("seccomp: {e}"))?;
            }
            Err(become_command(command))
        }
    }
}

pub fn bubblewrap_args(policy: &Policy) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--ro-bind", "/", "/", "--dev", "/dev"]
        .map(Into::into)
        .to_vec();
    for path in &policy.write {
        args.extend(["--bind".into(), path.into(), path.into()]);
    }
    if policy.block_network {
        args.push("--unshare-net".into());
    }
    args.push("--".into());
    args
}

#[repr(C)]
struct RulesetAttr {
    access_fs: u64,
}

#[repr(C, packed)]
struct PathAttr {
    allowed: u64,
    parent: i32,
}

fn check(result: i64) -> Result<i64, Error> {
    if result < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn restrict_writes(policy: &Policy) -> Result<(), Error> {
    let attr = RulesetAttr {
        access_fs: ALL_WRITES,
    };
    // SAFETY: `attr` outlives the call and its size is passed.
    let ruleset = unsafe {
        let fd = check(libc::syscall(
            CREATE_RULESET,
            &attr,
            std::mem::size_of::<RulesetAttr>(),
            0u32,
        ) as i64)?;
        OwnedFd::from_raw_fd(fd as i32)
    };
    let allow = |path: &Path| -> Result<(), Error> {
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
            .open(path)?;
        let attr = PathAttr {
            allowed: if opened.metadata()?.is_dir() {
                ALL_WRITES
            } else {
                FILE_WRITES
            },
            parent: opened.as_raw_fd(),
        };
        // SAFETY: `attr` and both descriptors live through the call. 1 is a path rule.
        check(unsafe { libc::syscall(ADD_RULE, ruleset.as_raw_fd(), 1u32, &attr, 0u32) } as i64)?;
        Ok(())
    };
    for path in &policy.write {
        allow(path).map_err(|e| Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    }
    for device in DEVICES {
        // A container may lack some of them.
        let _ = allow(Path::new(device));
    }
    // SAFETY: plain numbers and an open descriptor.
    unsafe {
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as i64)?;
        check(libc::syscall(RESTRICT_SELF, ruleset.as_raw_fd(), 0u32) as i64)?;
    }
    Ok(())
}

/// `AUDIT_ARCH_*` of the architectures the filter is written for.
const ARCH: Option<u32> = if cfg!(target_arch = "x86_64") {
    Some(0xC000_003E)
} else if cfg!(target_arch = "aarch64") {
    Some(0xC000_00B7)
} else {
    None
};

/// Only local sockets (and the kernel's own netlink) can be made from now on. Works in a
/// container and needs no namespace.
fn cut_network() -> Result<(), Error> {
    let arch = ARCH.ok_or_else(|| Error::other("this architecture is not supported"))?;
    let load = |offset: u32| (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, offset);
    let equal =
        |value: u32, yes: u8, no: u8| (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, yes, no, value);
    let answer = |value: u32| (libc::BPF_RET | libc::BPF_K, 0, 0, value);
    let refuse = |errno: i32| answer(libc::SECCOMP_RET_ERRNO | errno as u32);
    // `struct seccomp_data`: the call's number at 0, the architecture at 4, arguments from 16.
    let program = [
        load(4),
        equal(arch, 1, 0),
        // Calls of another architecture have other numbers.
        answer(libc::SECCOMP_RET_KILL_PROCESS),
        load(0),
        // x32 numbers on x86-64.
        (
            libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K,
            6,
            0,
            0x4000_0000,
        ),
        // It could make sockets past this filter. Programs do without it.
        equal(IO_URING_SETUP, 6, 0),
        equal(libc::SYS_socket as u32, 0, 3),
        load(16),
        equal(libc::AF_UNIX as u32, 1, 0),
        equal(libc::AF_NETLINK as u32, 0, 1),
        answer(libc::SECCOMP_RET_ALLOW),
        refuse(libc::EACCES),
        refuse(libc::ENOSYS),
    ]
    .map(|(code, jt, jf, k)| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    });
    let program = libc::sock_fprog {
        len: program.len() as u16,
        filter: program.as_ptr().cast_mut(),
    };
    // SAFETY: the kernel copies the program during the call. Landlock set no_new_privs.
    check(unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &program as *const libc::sock_fprog,
        )
    } as i64)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubblewrap_limits_writes_and_the_network() {
        if !bubblewrap_works() {
            eprintln!("not tested here: bubblewrap does not work");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (project, outside) = (root.join("project"), root.join("outside"));
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "kept").unwrap();
        let run = |block_network: bool| {
            let out = Command::new("bwrap")
                .args(bubblewrap_args(&Policy {
                    write: vec![project.clone()],
                    block_network,
                    ..Default::default()
                }))
                .args(["sh", "-c"])
                .arg("echo a > in.txt; rm -f ../outside/keep.txt; echo a > ../outside/new.txt; wc -l < /proc/net/dev; cat in.txt")
                .current_dir(&project)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        let open = run(false);
        assert!(open.ends_with("a\n"), "{open}");
        assert!(outside.join("keep.txt").is_file() && !outside.join("new.txt").exists());
        // Two lines of heading and the loopback interface alone.
        assert_eq!(run(true).lines().next().map(str::trim), Some("3"));
    }
}
