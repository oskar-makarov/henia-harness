#![allow(unsafe_code)]

use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ACCESS_DENIED, HANDLE, HLOCAL, LUID,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SetEntriesInAclW,
    EXPLICIT_ACCESS_W, GRANT_ACCESS, SDDL_REVISION_1, TRUSTEE_IS_SID, TRUSTEE_W,
};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetVolumeInformationW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
    WRITE_OWNER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{Level, Policy, PrivateGit};

type Result<T> = std::result::Result<T, windows::core::Error>;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `FILE_PERSISTENT_ACLS`: the drive keeps rights and labels.
const PERSISTENT_ACLS: u32 = 0x8;
/// `SE_GROUP_INTEGRITY`.
const GROUP_INTEGRITY: u32 = 0x20;
/// Low, and half way from it to medium, where everything without a label is.
fn rid(level: Level) -> u32 {
    match level {
        Level::Copy => 0x1000,
        Level::Project => 0x1800,
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Memory the system asks to be given back with `LocalFree`.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: allocated by the system for us and freed once.
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

// --- Running -----------------------------------------------------------------------------

/// Lowers this process, starts the command, which inherits the low token, and waits.
pub fn run(policy: &Policy, mut command: Command) -> std::result::Result<i32, String> {
    if policy.block_network {
        return Err("Windows cannot cut the network of a command.".into());
    }
    // Whoever kills this process means the command: they end together. What the command
    // leaves running when it ends by itself lives on, as without the isolation.
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close().limit_breakaway_ok();
    let job = win32job::Job::create_with_limit_info(&limits).map_err(|e| e.to_string())?;
    job.assign_current_process().map_err(|e| e.to_string())?;
    lower(rid(policy.level)).map_err(|e| format!("The rights cannot be lowered: {e}"))?;
    if let (Some(git), Some(path)) = (&policy.git, path_of(&command)) {
        command.env("PATH", with_private_git(git, &path));
    }
    let status = command
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Cannot start {}: {e}", command.get_program().display()))?;
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_breakaway_ok();
    let _ = job.set_extended_limit_info(&limits);
    Ok(status.code().unwrap_or(1))
}

/// The search path the command gets: its own, else the one of this process.
fn path_of(command: &Command) -> Option<std::ffi::OsString> {
    let own = command
        .get_envs()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"));
    match own {
        Some((_, path)) => path.map(OsStr::to_os_string),
        None => std::env::var_os("PATH"),
    }
}

fn with_private_git(git: &PrivateGit, path: &OsStr) -> std::ffi::OsString {
    let folders = std::env::split_paths(path).map(|folder| {
        inside(&folder, &git.installed).map_or(folder.clone(), |rest| git.copy.join(rest))
    });
    std::env::join_paths(folders).unwrap_or_else(|_| path.to_os_string())
}

/// `path` below `root`, whatever the case of the letters.
fn inside(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for part in root.components() {
        if !rest.next()?.as_os_str().eq_ignore_ascii_case(part) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

/// Takes the privileges of this process away and lowers its integrity, for good.
fn lower(rid: u32) -> Result<()> {
    // SAFETY: every pointer is to a local that outlives its call; the buffers have the
    // sizes the system asked for and the alignment of the structures read from them.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES | TOKEN_ADJUST_DEFAULT,
            &mut token,
        )?;
        let token = Handle(token);
        // An elevated Henia has privileges that pass every check of rights.
        let privileges = token_information(token.0, TokenPrivileges)?;
        let privileges = &*privileges.as_ptr().cast::<TOKEN_PRIVILEGES>();
        let mut traverse = LUID::default();
        LookupPrivilegeValueW(None, SE_CHANGE_NOTIFY_NAME, &mut traverse)?;
        for held in std::slice::from_raw_parts(
            privileges.Privileges.as_ptr(),
            privileges.PrivilegeCount as usize,
        ) {
            if held.Luid == traverse {
                continue;
            }
            let remove = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: held.Luid,
                    Attributes: SE_PRIVILEGE_REMOVED,
                }],
            };
            AdjustTokenPrivileges(token.0, false, Some(&remove), 0, None, None)?;
        }
        let mut sid = PSID::default();
        let name = wide(OsStr::new(&format!("S-1-16-{rid}")));
        ConvertStringSidToSidW(PCWSTR(name.as_ptr()), &mut sid)?;
        let _sid = Local(sid.0);
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: GROUP_INTEGRITY,
            },
        };
        SetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            (&label as *const TOKEN_MANDATORY_LABEL).cast(),
            size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        )?;
        // Said to have worked is not enough: nothing runs unless it did.
        let level = token_information(token.0, TokenIntegrityLevel)?;
        let level = &*level.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let last = u32::from(*GetSidSubAuthorityCount(level.Label.Sid)) - 1;
        if *GetSidSubAuthority(level.Label.Sid, last) != rid {
            return Err(ERROR_ACCESS_DENIED.into());
        }
    }
    Ok(())
}

/// # Safety
/// `token` is an open token with the right to query it.
unsafe fn token_information(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>> {
    let mut size = 0;
    let _ = GetTokenInformation(token, class, None, 0, &mut size);
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    GetTokenInformation(
        token,
        class,
        Some(buffer.as_mut_ptr().cast()),
        size,
        &mut size,
    )?;
    Ok(buffer)
}

// --- Labels ------------------------------------------------------------------------------

/// The label of a level for the folder and all that is in it. What is made there later inherits
/// it. The folder itself comes last, so its label says that the work was finished.
pub fn label(folder: &Path, level: Level) -> std::result::Result<(), String> {
    keeps_rights(folder)?;
    let level = rid(level);
    // Never up: a lower label is there for a copy, whose commands may be running now, and
    // the commands of the project can write below their own level too.
    let now = level_of(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    if now.is_some_and(|now| now <= level) {
        return Ok(());
    }
    walk(folder, Some(level))
}

pub fn unlabel(folder: &Path) -> std::result::Result<(), String> {
    match level_of(folder) {
        Ok(None) => Ok(()),
        // Gone since: nothing to take back.
        Err(_) if !folder.exists() => Ok(()),
        _ => walk(folder, None),
    }
}

fn keeps_rights(folder: &Path) -> std::result::Result<(), String> {
    let mut root = PathBuf::new();
    for part in folder.components() {
        match part {
            Component::Prefix(prefix) => {
                if let Prefix::UNC(..) | Prefix::VerbatimUNC(..) = prefix.kind() {
                    return Err(format!(
                        "{} is on another computer, where Windows does not limit commands.",
                        folder.display()
                    ));
                }
                root.push(part);
            }
            Component::RootDir => root.push(part),
            _ => break,
        }
    }
    let root_text = wide(root.as_os_str());
    let mut flags = 0;
    // SAFETY: a terminated string and a local for the answer.
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root_text.as_ptr()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
    }
    .map_err(|e| format!("{}: {e}", root.display()))?;
    if flags & PERSISTENT_ACLS == 0 {
        return Err(format!(
            "The drive {} keeps no access rights (it is not NTFS), so Windows cannot limit commands there.",
            root.display()
        ));
    }
    Ok(())
}

/// Folders still to be listed, and how many are being listed now.
#[derive(Default)]
struct Queue {
    folders: Vec<PathBuf>,
    working: usize,
}

fn walk(root: &Path, level: Option<u32>) -> std::result::Result<(), String> {
    let queue = Mutex::new(Queue {
        folders: vec![root.to_path_buf()],
        working: 0,
    });
    let changed = Condvar::new();
    let hold = || queue.lock().unwrap_or_else(|e| e.into_inner());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let skipped = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let folder = {
                    let mut state = hold();
                    loop {
                        if let Some(folder) = state.folders.pop() {
                            state.working += 1;
                            break folder;
                        }
                        if state.working == 0 {
                            changed.notify_all();
                            return;
                        }
                        state = changed.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                };
                let mut below = Vec::new();
                for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                    // A link or a junction leads elsewhere: neither followed nor labelled.
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    if kind.is_symlink() {
                        continue;
                    }
                    let lower = |level| {
                        kind.is_dir()
                            && matches!(level_of(&entry.path()), Ok(Some(now)) if now < level)
                    };
                    if level.is_some_and(lower) {
                        continue;
                    }
                    // Someone else's file stays closed to the commands.
                    if set_label(&entry.path(), kind.is_dir(), level).is_err() {
                        skipped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    if kind.is_dir() {
                        below.push(entry.path());
                    }
                }
                let mut state = hold();
                state.folders.append(&mut below);
                state.working -= 1;
                changed.notify_all();
            });
        }
    });
    let skipped = skipped.into_inner();
    if skipped > 0 {
        eprintln!(
            "henia: {skipped} items in {} keep their rights",
            root.display()
        );
    }
    set_label(root, root.is_dir(), level).map_err(|e| {
        format!(
            "Windows does not let Henia change the rights of {}: {e}",
            root.display()
        )
    })
}

fn open(path: &Path, access: u32) -> Result<Handle> {
    let name = wide(path.as_os_str());
    // SAFETY: a terminated string. The link itself is opened, not what it leads to.
    unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map(Handle)
}

/// Sets or removes the label of one file or folder. That needs a right (`WRITE_OWNER`) the
/// owner often does not have on a second drive. They may give it to themselves: it is
/// added for the moment and the old rights are put back.
fn set_label(path: &Path, dir: bool, level: Option<u32>) -> Result<()> {
    let denied = match open(path, WRITE_OWNER.0) {
        Ok(file) => return write_label(&file, dir, level),
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => e,
        Err(e) => return Err(e),
    };
    let rights = open(path, READ_CONTROL.0 | WRITE_DAC.0).map_err(|_| denied)?;
    let mut old = descriptor(&rights, DACL_SECURITY_INFORMATION)?;
    let old = PSECURITY_DESCRIPTOR(old.as_mut_ptr().cast());
    // SAFETY: `old` and everything made from it live to the end of the block.
    unsafe {
        // Without this the system forgets that the rights are inherited.
        SetSecurityDescriptorControl(old, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERIT_REQ)?;
        let (mut present, mut defaulted) = Default::default();
        let mut acl = std::ptr::null_mut();
        GetSecurityDescriptorDacl(old, &mut present, &mut acl, &mut defaulted)?;
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Handle(token);
        let user = token_information(token.0, TokenUser)?;
        let user = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: WRITE_OWNER.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                ptstrName: PWSTR(user.0.cast()),
                ..Default::default()
            },
        };
        let mut wider = std::ptr::null_mut();
        SetEntriesInAclW(Some(&[entry]), Some(acl), &mut wider).ok()?;
        let _wider = Local(wider.cast());
        let mut new = SECURITY_DESCRIPTOR::default();
        let new = PSECURITY_DESCRIPTOR((&mut new as *mut SECURITY_DESCRIPTOR).cast());
        InitializeSecurityDescriptor(new, 1)?;
        SetSecurityDescriptorDacl(new, true, Some(wider), false)?;
        SetKernelObjectSecurity(rights.0, DACL_SECURITY_INFORMATION, new)?;
        let done = open(path, WRITE_OWNER.0).and_then(|file| write_label(&file, dir, level));
        SetKernelObjectSecurity(rights.0, DACL_SECURITY_INFORMATION, old)?;
        done
    }
}

fn write_label(file: &Handle, dir: bool, level: Option<u32>) -> Result<()> {
    // SAFETY: the descriptors and lists live through the calls that read them.
    unsafe {
        if let Some(rid) = level {
            let inherited = if dir { "OICI" } else { "" };
            let text = format!("S:(ML;{inherited};NW;;;S-1-16-{rid})");
            let text = wide(OsStr::new(&text));
            let mut made = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut made,
                None,
            )?;
            let _made = Local(made.0);
            return SetKernelObjectSecurity(file.0, LABEL_SECURITY_INFORMATION, made);
        }
        let mut empty = ACL::default();
        InitializeAcl(&mut empty, size_of::<ACL>() as u32, ACL_REVISION)?;
        let mut none = SECURITY_DESCRIPTOR::default();
        let none = PSECURITY_DESCRIPTOR((&mut none as *mut SECURITY_DESCRIPTOR).cast());
        InitializeSecurityDescriptor(none, 1)?;
        SetSecurityDescriptorSacl(none, true, Some(&empty), false)?;
        SetKernelObjectSecurity(file.0, LABEL_SECURITY_INFORMATION, none)
    }
}

fn descriptor(file: &Handle, what: OBJECT_SECURITY_INFORMATION) -> Result<Vec<u64>> {
    let mut size = 0;
    // SAFETY: the second call gets a buffer of the size the first one asked for.
    unsafe {
        let _ = GetKernelObjectSecurity(file.0, what.0, None, 0, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let sd = PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast());
        GetKernelObjectSecurity(file.0, what.0, Some(sd), size, &mut size)?;
        Ok(buffer)
    }
}

/// The rights in Windows' text form.
fn text_of(path: &Path, what: OBJECT_SECURITY_INFORMATION) -> Result<String> {
    let mut sd = descriptor(&open(path, READ_CONTROL.0)?, what)?;
    let mut text = PWSTR::null();
    // SAFETY: a valid descriptor, and a string the system made and ended with a zero.
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            PSECURITY_DESCRIPTOR(sd.as_mut_ptr().cast()),
            SDDL_REVISION_1,
            what,
            &mut text,
            None,
        )?;
        let _text = Local(text.0.cast());
        Ok(text.to_string().unwrap_or_default())
    }
}

/// The level of our label on it, when it has one that new files in it inherit.
fn level_of(path: &Path) -> Result<Option<u32>> {
    let text = text_of(path, LABEL_SECURITY_INFORMATION)?;
    if path.is_dir() && !text.contains("OICI") {
        return Ok(None);
    }
    Ok([Level::Copy, Level::Project]
        .map(rid)
        .into_iter()
        .find(|rid| {
            // The text has a short name for the low level.
            text.contains(&format!(";S-1-16-{rid})")) || *rid == 0x1000 && text.contains(";LW)")
        }))
}

// --- Git for Windows ---------------------------------------------------------------------

pub fn private_git(folder: &Path, level: Level) -> std::result::Result<Option<PrivateGit>, String> {
    let Some(installed) = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .find_map(|dir| git_root(&dir))
    else {
        return Ok(None);
    };
    // An update of Git changes these files, and the copy is made anew.
    let stamp: String = [shell_library(&installed), installed.join("cmd/git.exe")]
        .iter()
        .filter_map(|file| fs::metadata(file).ok())
        .map(|m| {
            let changed = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |t| t.as_secs());
            format!("-{:x}-{changed:x}", m.len())
        })
        .collect();
    let name = match level {
        Level::Project => "git",
        Level::Copy => "copies-git",
    };
    let copy = folder.join(format!("{name}{stamp}"));
    if !copy.is_dir() {
        make_copy(&installed, folder, name, &copy)
            .map_err(|e| format!("Git's shell cannot be copied to {}: {e}", folder.display()))?;
    }
    Ok(Some(PrivateGit { installed, copy }))
}

fn shell_library(root: &Path) -> PathBuf {
    root.join("usr").join("bin").join("msys-2.0.dll")
}

/// The folder Git for Windows is in, from a folder on the search path that has its git.
fn git_root(dir: &Path) -> Option<PathBuf> {
    if !dir.join("git.exe").is_file() {
        return None;
    }
    dir.ancestors()
        .skip(1)
        .take(2)
        .find(|root| shell_library(root).is_file())
        .map(Path::to_path_buf)
}

/// Only the programs are copied (about 100 MB): the shell takes its name from where its
/// library is. The rest is reached through junctions.
fn make_copy(installed: &Path, folder: &Path, name: &str, copy: &Path) -> std::io::Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if copy.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(folder)?;
    for old in fs::read_dir(folder)?.flatten() {
        // Junctions in it are removed, not followed. One still in use stays.
        if old
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("{name}-"))
        {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    let making = folder.join(format!("{name}-making-{}", std::process::id()));
    fs::create_dir_all(making.join("usr"))?;
    let copied = |path: &Path| ["cmd", "bin", "usr"].iter().any(|n| path.ends_with(n));
    for (from, to) in [
        (installed.to_path_buf(), making.clone()),
        (installed.join("usr"), making.join("usr")),
    ] {
        for entry in fs::read_dir(&from)?.flatten() {
            let (path, target) = (entry.path(), to.join(entry.file_name()));
            if !path.is_dir() {
                continue;
            }
            if !copied(&path) {
                junction(&target, &path)?;
            } else if !path.ends_with("usr") {
                copy_folder(&path, &target)?;
            }
        }
    }
    fs::rename(&making, copy)
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn junction(link: &Path, target: &Path) -> std::io::Result<()> {
    let done = Command::new("cmd")
        .raw_arg(format!(
            "/d /c mklink /J \"{}\" \"{}\"",
            link.display(),
            target.display()
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if done.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "no junction to {}",
            target.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with the rights a second drive usually has: the user owns it, may change
    /// the files, and nothing more.
    fn as_on_a_second_drive(dir: &Path) {
        let done = Command::new("icacls")
            .arg(dir)
            .args(["/inheritance:r", "/grant:r", "*S-1-5-11:(OI)(CI)(M)"])
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(done.success());
    }

    #[test]
    fn labels_come_and_go_and_the_rights_stay() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        fs::create_dir(&root).unwrap();
        as_on_a_second_drive(&root);
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("a").join("f.txt"), "x").unwrap();
        let paths = [root.clone(), root.join("a"), root.join("a").join("f.txt")];
        let rights = || {
            paths
                .iter()
                .map(|p| text_of(p, DACL_SECURITY_INFORMATION).unwrap())
                .collect::<Vec<_>>()
        };
        let before = rights();
        assert!(open(&root, WRITE_OWNER.0).is_err(), "the case is not made");

        label(&root, Level::Project).unwrap();
        for path in &paths {
            assert_eq!(level_of(path).unwrap(), Some(0x1800), "{}", path.display());
        }
        assert_eq!(rights(), before);
        fs::write(root.join("a").join("new.txt"), "x").unwrap();
        assert_eq!(level_of(&paths[2]).unwrap(), Some(0x1800));
        // A part of it that copies of the project write to as well.
        label(&paths[1], Level::Copy).unwrap();
        assert_eq!(level_of(&paths[2]).unwrap(), Some(0x1000));
        assert_eq!(level_of(&root).unwrap(), Some(0x1800));
        // It stays so when the project is labelled again, as after a new clone of a part.
        label(&paths[1], Level::Project).unwrap();
        walk(&root, Some(0x1800)).unwrap();
        assert_eq!(level_of(&paths[1]).unwrap(), Some(0x1000));
        assert_eq!(level_of(&paths[2]).unwrap(), Some(0x1000));

        unlabel(&root).unwrap();
        for path in &paths {
            assert_eq!(level_of(path).unwrap(), None, "{}", path.display());
        }
        assert_eq!(level_of(&root.join("a").join("new.txt")).unwrap(), None);
        assert_eq!(rights(), before);
    }

    #[test]
    fn a_junction_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("p"), dir.path().join("o"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("f.txt"), "x").unwrap();
        junction(&root.join("link"), &outside).unwrap();
        label(&root, Level::Project).unwrap();
        assert!(level_of(&root).unwrap().is_some());
        assert_eq!(level_of(&outside).unwrap(), None);
        assert_eq!(level_of(&outside.join("f.txt")).unwrap(), None);
    }

    #[test]
    fn a_folder_on_another_computer_is_refused() {
        assert!(label(Path::new(r"\\server\share\p"), Level::Project)
            .unwrap_err()
            .contains("another computer"));
    }

    #[test]
    fn the_search_path_leads_to_the_private_git() {
        let git = PrivateGit {
            installed: r"C:\Program Files\Git".into(),
            copy: r"D:\h\git-1".into(),
        };
        let path = OsStr::new(r"C:\Windows;c:\program files\git\cmd;C:\Program Files\GitHub");
        assert_eq!(
            with_private_git(&git, path),
            r"C:\Windows;D:\h\git-1\cmd;C:\Program Files\GitHub"
        );
    }
}
