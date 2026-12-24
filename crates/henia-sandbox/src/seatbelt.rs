//! The profile for macOS's `sandbox-exec`. Plain text, so it is made and tested on every
//! system.

use crate::Policy;

pub const PROGRAM: &str = "/usr/bin/sandbox-exec";

/// Everything is allowed but writing outside the policy's paths and, when asked, the
/// network, the computer's own included.
pub fn profile(policy: &Policy) -> String {
    let mut text = String::from(
        "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n  \
         (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/tty\")\n  \
         (literal \"/dev/ptmx\") (literal \"/dev/dtracehelper\")\n  \
         (regex #\"^/dev/ttys[0-9]+$\") (regex #\"^/dev/fd/[0-9]+$\")",
    );
    for path in &policy.write {
        // A subpath of a file is the file itself.
        text.push_str(&format!(
            "\n  (subpath {})",
            quoted(&path.to_string_lossy())
        ));
    }
    text.push_str(")\n");
    if policy.block_network {
        text.push_str("(deny network*)\n");
    }
    text
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_given_paths_are_writable() {
        let mut policy = Policy {
            write: vec!["/Users/me/project".into(), "/private/tmp/h 1".into()],
            ..Default::default()
        };
        let text = profile(&policy);
        // The last rule that matches wins: the denial comes before what is allowed.
        let deny = text.find("(deny file-write*)").unwrap();
        let allow = text.find("(allow file-write*").unwrap();
        assert!(text.find("(allow default)").unwrap() < deny && deny < allow);
        assert!(text.contains("(subpath \"/Users/me/project\")"));
        assert!(text.contains("(subpath \"/private/tmp/h 1\")"));
        assert!(!text.contains("network"));
        assert_eq!(text.matches('(').count(), text.matches(')').count());
        policy.block_network = true;
        assert!(profile(&policy).ends_with("(deny network*)\n"));
    }

    #[test]
    fn a_path_cannot_close_its_quotes() {
        let policy = Policy {
            write: vec!["/a\") (allow file-write*) (\"\\".into()],
            ..Default::default()
        };
        assert!(profile(&policy).contains(r#"(subpath "/a\") (allow file-write*) (\"\\")"#));
    }
}
