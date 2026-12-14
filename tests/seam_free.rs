//! Checks run against a build without the test seam (CORE-003): the real
//! OS config lookup is used, so allowances planted through environment
//! variables, the seam's own included, are never honoured. Run with plain
//! `cargo test`; the build these run against has no `test-trust`.
#![cfg(not(feature = "test-trust"))]

mod common;

use common::HomeIn;

use std::{
    fs,
    io::Write,
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn decoy_allowances_are_never_honoured_without_the_seam() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("filepnt-seamfree-{}-{stamp}", std::process::id()));
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let key = root
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let allowance = format!("[folder {key}]\nallow = content\n");
    let decoy = dir.join("decoy");
    for folder in [
        decoy.join("seam").join("config").join("filepnt"),
        decoy.join("home"),
        decoy.join("appdata").join("filepnt"),
        decoy.join("xdg").join("filepnt"),
        decoy.join("unix").join(".config").join("filepnt"),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config.ini"), &allowance).unwrap();
    }
    let filepnt = || {
        let mut command = common::filepnt_in(&dir);
        command
            .env("FILEPNT_TEST_OS_HOME", decoy.join("seam"))
            .env("FILEPNT_HOME", decoy.join("home"))
            .home_in("APPDATA", decoy.join("appdata"))
            .home_in("XDG_CONFIG_HOME", decoy.join("xdg"))
            .home_in("HOME", decoy.join("unix"))
            .arg("--root")
            .arg(&root)
            .arg("--db")
            .arg(dir.join("inventory.sqlite3"))
            .stdin(Stdio::null());
        command
    };
    // The server opens only an inventory the person made.
    assert!(filepnt().arg("index").output().unwrap().status.success());
    let mut server = filepnt()
        .args(["mcp", "--allow-content"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        server.stdin.take().unwrap(),
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"read_file","arguments":{{"file_id":1}}}}}}"#
    )
    .unwrap();
    let output = server.wait_with_output().unwrap();
    // The real lookup ignores the decoys. On Windows the operating system
    // gives the per-user folder only for the user's real profile, and the
    // sandbox's profile folder is not it: there the lookup itself refuses,
    // so no allowance is honoured at all. Elsewhere it finds the real folder,
    // which is not the decoys', and content is withheld (MCP-004).
    if cfg!(windows) {
        assert!(!output.status.success(), "{output:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            message.contains("cannot ask the operating system for the per-user config folder, so no allowance is honoured"),
            "{message}"
        );
    } else {
        assert!(output.status.success(), "{output:?}");
        let answer = String::from_utf8_lossy(&output.stdout);
        assert!(answer.contains("--allow content"), "{answer}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_terminal_seam_is_ignored_without_the_seam() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("filepnt-seamterm-{}-{stamp}", std::process::id()));
    let root = dir.join("root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.txt"), "a").unwrap();
    let filepnt = || {
        let mut command = common::filepnt_in(&dir);
        command
            .env("FILEPNT_HOME", dir.join("home"))
            // Claims a terminal; stdin is not one, so this is a script.
            .env("FILEPNT_TEST_TERMINAL", "1")
            .arg("--json")
            .arg("--root")
            .arg(&root)
            .arg("--db")
            .arg(dir.join("inventory.sqlite3"))
            .stdin(Stdio::null());
        command
    };
    assert!(filepnt().arg("index").output().unwrap().status.success());
    let events = filepnt().args(["event", "list"]).output().unwrap();
    let events = String::from_utf8_lossy(&events.stdout);
    assert!(events.contains("\"cli:script\""), "{events}");
    assert!(!events.contains("cli:terminal"), "{events}");
    let _ = fs::remove_dir_all(&dir);
}
