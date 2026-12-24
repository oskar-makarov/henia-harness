use super::*;

#[test]
fn a_host_is_a_name_and_never_an_option_or_a_command() {
    for good in [
        "server",
        "my-box_2",
        "10.0.0.7",
        "deploy@example.com",
        "_x",
        "a.b.c",
    ] {
        assert!(host_fits(good), "{good}");
        assert_eq!(address(good).unwrap(), format!("ssh://{good}"));
    }
    for bad in [
        "",
        "-oProxyCommand=calc",
        "--",
        "a b",
        "a\nb",
        "a\n",
        "a\r",
        "a;id",
        "a'b",
        "a\"b",
        "$(id)",
        "`id`",
        "a|b",
        "a&b",
        "a\\b",
        "a/b",
        "%h",
        "user@-oProxyCommand=x",
        "-x@host",
        "a@b@c",
        "@host",
        "host@",
        "хост",
        "a\0b",
        "*",
        "host:22",
    ] {
        assert!(!host_fits(bad), "{bad:?}");
        // Spaces around a typed name are taken off; nothing else is.
        assert!(bad.trim() != bad || address(&format!("ssh://{bad}")).is_err());
    }
    assert!(address("ssh://ssh://x").is_err());
    assert!(!host_fits(&"a".repeat(400)));
}

fn arguments(command: &Command) -> Vec<String> {
    let all = command.as_std().get_args();
    all.map(|a| a.to_string_lossy().into_owned()).collect()
}

#[test]
fn the_name_stands_behind_the_options_and_the_command_is_constant() {
    let all = arguments(&command("box", &["-T"], Some(LOADER)));
    let at = all.iter().rposition(|a| a == "--").unwrap();
    assert_eq!(&all[at + 1..], ["box", LOADER]);
    for must in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ForwardAgent=no",
        "PermitLocalCommand=no",
        "RemoteCommand=none",
    ] {
        assert!(all[..at].iter().any(|a| a == must), "{must}");
    }
    assert!(!all.iter().any(|a| a.contains("accept-new")
        || a.contains("StrictHostKeyChecking=no")
        || a.contains("UserKnownHostsFile")));
    // Words of a request never reach the command line: they go as a quoted value.
    let evil = "'; import os; os.system('id') #\\\"\n";
    let request = json!({ "action": "project", "path": evil });
    let program = program_text(&request, "abc", 7);
    assert!(!program.contains("os.system('id') #\\\"\n"));
    assert!(program.contains("i.read(7)"));
}

#[test]
fn hosts_come_from_the_settings_and_their_includes_without_patterns() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("conf.d")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write(
        "config",
        "# Host no\nInclude conf.d/*.conf\nHost box other *.example !not -bad\n  HostName 1.2.3.4\nhost=\"quoted\"\nMatch host x\nHost box\nInclude config\n",
    );
    write("conf.d/a.conf", "Host first\n");
    write("conf.d/a.txt", "Host never\n");
    let mut found = Vec::new();
    read_hosts(&dir.path().join("config"), &mut found, 0);
    assert_eq!(found, ["first", "box", "other", "quoted"]);
}

#[test]
fn what_ssh_says_becomes_a_reason_with_the_key_shown() {
    let said = |code, err: &str| {
        trouble(&Said {
            code,
            out: String::new(),
            err: err.into(),
        })
    };
    let unknown = said(255, "debug1: Server host key: ssh-ed25519 SHA256:jump1\r\ndebug1: Server host key: ssh-ed25519 SHA256:AbC+/9\r\nNo ED25519 host key is known for x and you have requested strict checking.\r\nHost key verification failed.\r\n");
    assert_eq!(unknown.problem, SshProblem::UnknownKey);
    assert_eq!(
        unknown.fingerprint.as_deref(),
        Some("ssh-ed25519 SHA256:AbC+/9")
    );
    let changed = said(255, "@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n@@@@\nHost key verification failed.");
    assert_eq!(changed.problem, SshProblem::ChangedKey);
    let auth = said(255, "me@box: Permission denied (publickey,password).");
    assert_eq!(auth.problem, SshProblem::Auth);
    for away in [
        "ssh: Could not resolve hostname nope: No such host is known.",
        "ssh: connect to host x port 22: Connection refused",
        "ssh: connect to host x port 22: Connection timed out",
        "kex_exchange_identification: read: Unknown error",
    ] {
        assert_eq!(said(255, away).problem, SshProblem::Unreachable, "{away}");
    }
    assert_eq!(
        said(127, "bash: line 1: python3: command not found").problem,
        SshProblem::NoPython
    );
    let other = said(255, "debug1: noise\nBad configuration option: foo\n");
    assert_eq!(other.problem, SshProblem::Other);
    assert_eq!(other.text(), "Bad configuration option: foo");
    assert_eq!(refused("old_system", "").problem, SshProblem::OldSystem);
    assert!(refused("no_folder", "").text().contains("no such folder"));
}
