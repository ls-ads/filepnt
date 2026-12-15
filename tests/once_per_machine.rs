//! MCP-003: filepnt is added as an MCP server once per machine, not once per
//! project. Unpinned, the server serves the indexed folder that contains the
//! folder it was started in, with powers that folder's allowance gives, never
//! more than its launch flags; a folder outside every indexed one gets one
//! sentence naming `filepnt index`.

mod common;

use std::{
    fs,
    path::Path,
    process::{Output, Stdio},
};

use common::*;
use serde_json::{Value, json};

fn text(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn is_error(response: &Value) -> bool {
    response["result"]["isError"] == true
}

fn paths(response: &Value) -> Vec<String> {
    let result: Value = serde_json::from_str(&text(response)).unwrap();
    result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().replace('\\', "/"))
        .collect()
}

/// A fixture with two indexed folders: `root` (every power allowed) and
/// `other` (no allowance), each with a file in a subfolder.
fn two_folders() -> (Fixture, std::path::PathBuf) {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.path("sub")).unwrap();
    fs::write(fixture.path("sub/mine.txt"), "a note in root").unwrap();
    let other = fixture.0.join("other");
    fs::create_dir_all(other.join("deep")).unwrap();
    fs::write(other.join("deep/theirs.txt"), "a note in other").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let mut index_other = fixture.plain_command();
    index_other
        .arg("--json")
        .env("FILEPNT_HOME", fixture.config_dir())
        .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
        .env("FILEPNT_TEST_TERMINAL", "1")
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .args(["index", "--recursive"])
        .arg(&other);
    let output = index_other.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    (fixture, other)
}

#[test]
fn an_unpinned_server_serves_the_indexed_folder_holding_its_own() {
    let (fixture, other) = two_folders();
    // Started in a subfolder of `root`: it serves `root`.
    let answers = fixture.unpinned(&fixture.path("sub"), &[], &[("list_files", json!({}))]);
    assert!(!is_error(&answers[0]), "{}", answers[0]);
    assert_eq!(paths(&answers[0]), ["sub/mine.txt"], "{}", answers[0]);
    // Started in `other` itself: it serves `other`.
    let answers = fixture.unpinned(&other.join("deep"), &[], &[("list_files", json!({}))]);
    assert_eq!(paths(&answers[0]), ["deep/theirs.txt"], "{}", answers[0]);
}

#[test]
fn the_served_folder_comes_from_the_process_never_the_environment() {
    let (fixture, other) = two_folders();
    let answers = fixture.unpinned_with(
        &fixture.path("sub"),
        &[],
        &[("list_files", json!({}))],
        |command| {
            for name in ["PWD", "INIT_CWD", "CLAUDE_PROJECT_DIR", "FILEPNT_ROOT"] {
                set_env(command, name, &other);
            }
        },
    );
    assert_eq!(paths(&answers[0]), ["sub/mine.txt"], "{}", answers[0]);
}

#[test]
fn powers_are_the_served_folders_allowance_under_the_launch_flags() {
    let (fixture, other) = two_folders();
    let read = |folder: &Path, flags: &[&str], file: &str| -> Value {
        let listed = fixture.unpinned(folder, flags, &[("list_files", json!({}))]);
        let result: Value = serde_json::from_str(&text(&listed[0])).unwrap();
        let id = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"].as_str().unwrap().replace('\\', "/") == file)
            .and_then(|item| item["file_id"].as_i64())
            .unwrap();
        fixture.unpinned(folder, flags, &[("read_file", json!({"file_id":id}))])[0].clone()
    };
    // Allowed and granted: the content is read.
    let allowed = read(&fixture.path("sub"), &["--allow-content"], "sub/mine.txt");
    assert!(!is_error(&allowed), "{allowed}");
    assert!(text(&allowed).contains("a note in root"), "{allowed}");
    // Allowed but not granted at launch: the flags are the ceiling.
    let ungranted = read(&fixture.path("sub"), &[], "sub/mine.txt");
    assert!(is_error(&ungranted), "{ungranted}");
    assert!(text(&ungranted).contains("--allow-content"), "{ungranted}");
    // Granted but this folder allows nothing: content is withheld, naming
    // the line the person runs, and the server still starts (MCP-004).
    let unallowed = read(&other, &["--allow-content"], "deep/theirs.txt");
    assert!(is_error(&unallowed), "{unallowed}");
    assert!(
        text(&unallowed).contains("`filepnt config set FOLDER --allow content`"),
        "{unallowed}"
    );
    assert!(!text(&unallowed).contains("a note in other"), "{unallowed}");
}

#[test]
fn a_folder_outside_every_indexed_one_gets_one_sentence_naming_index() {
    let (fixture, _) = two_folders();
    let elsewhere = fixture.0.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("loose.txt"), "never indexed").unwrap();
    let answers = fixture.unpinned(
        &elsewhere,
        &["--allow-content"],
        &[
            ("status", json!({})),
            ("list_files", json!({})),
            ("read_file", json!({"file_id":1})),
            ("index", json!({})),
        ],
    );
    assert_eq!(answers.len(), 4);
    for answer in &answers {
        assert!(is_error(answer), "{answer}");
        assert_eq!(
            text(answer),
            "filepnt cannot serve this folder yet; run `filepnt index` first",
            "{answer}"
        );
    }
    // Nothing was indexed or made there.
    assert_eq!(
        fs::read_dir(&elsewhere).unwrap().count(),
        1,
        "the server wrote into a folder it does not serve"
    );
}

#[test]
fn a_call_names_another_folder_only_if_the_person_allows_it() {
    let (fixture, other) = two_folders();
    // From `other`, which allows nothing, a call names `root`, which allows
    // content: it is served there with that folder's powers.
    let root = fixture.0.join("root");
    let answers = fixture.unpinned(
        &other,
        &["--allow-content"],
        &[("list_files", json!({"folder": root}))],
    );
    assert!(!is_error(&answers[0]), "{}", answers[0]);
    assert_eq!(paths(&answers[0]), ["sub/mine.txt"], "{}", answers[0]);
    // From `root`, a folder indexed but not allowed, one that exists but is
    // not indexed, and one that does not exist are refused in the same words.
    let unindexed = fixture.0.join("unindexed");
    fs::create_dir_all(&unindexed).unwrap();
    let answers = fixture.unpinned(
        &fixture.path("sub"),
        &["--allow-content"],
        &[
            ("list_files", json!({"folder": other})),
            ("list_files", json!({"folder": unindexed})),
            (
                "list_files",
                json!({"folder": fixture.0.join("no-such-folder")}),
            ),
            ("read_file", json!({"file_id": 1, "folder": other})),
        ],
    );
    let said: Vec<String> = answers.iter().map(text).collect();
    for (answer, words) in answers.iter().zip(&said) {
        assert!(is_error(answer), "{answer}");
        assert_eq!(words, &said[0], "{answers:?}");
        assert!(!words.contains("a note in other"), "{answer}");
    }
    assert!(said[0].contains("filepnt config set"), "{}", said[0]);
}

fn stand_in_claude(fixture: &Fixture, record: &Path) {
    let dir = stand_ins(&fixture.0);
    fs::create_dir_all(&dir).unwrap();
    if cfg!(windows) {
        fs::write(
            dir.join("claude.cmd"),
            format!("@echo %*> \"{}\"\r\n", record.display()),
        )
        .unwrap();
    } else {
        let script = dir.join("claude");
        fs::write(
            &script,
            format!("#!/bin/sh\necho \"$@\" > '{}'\n", record.display()),
        )
        .unwrap();
        make_executable(&script);
    }
}

fn install(fixture: &Fixture, folder: &Path, args: &[&str]) -> Output {
    let mut command = fixture.plain_command();
    command
        .arg("--json")
        .env("FILEPNT_HOME", fixture.config_dir())
        .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
        .env("FILEPNT_TEST_TERMINAL", "1")
        .current_dir(folder)
        .arg("install")
        .args(args)
        .stdin(Stdio::null());
    command.output().unwrap()
}

#[test]
fn install_without_a_folder_registers_once_for_the_person() {
    let fixture = Fixture::new();
    let project = fixture.0.join("project");
    fs::create_dir_all(&project).unwrap();
    let config = fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap();
    // Printed: user scope, and a launch line that names no folder.
    let printed = install(
        &fixture,
        &project,
        &["mcp-claude-code", "--allow-content", "--print"],
    );
    assert!(printed.status.success(), "{printed:?}");
    let printed: Value = serde_json::from_slice(&printed.stdout).unwrap();
    assert_eq!(
        printed["command"],
        json!([
            "claude",
            "mcp",
            "add",
            "--scope",
            "user",
            "filepnt",
            "--",
            "filepnt",
            "mcp",
            "--allow-content"
        ]),
        "{printed}"
    );
    // Run, with a stand-in claude confined to the sandbox: no allowance is
    // asked for or written, since registering grants nothing anywhere.
    let record = fixture.0.join("claude-args.txt");
    stand_in_claude(&fixture, &record);
    let ran = install(&fixture, &project, &["mcp-claude-code", "--allow-content"]);
    assert!(ran.status.success(), "{ran:?}");
    let recorded = fs::read_to_string(&record).unwrap();
    let words: Vec<&str> = recorded.split_whitespace().collect();
    assert_eq!(
        words,
        [
            "mcp",
            "add",
            "--scope",
            "user",
            "filepnt",
            "--",
            "filepnt",
            "mcp",
            "--allow-content"
        ],
        "{recorded}"
    );
    assert_eq!(
        fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap(),
        config,
        "an allowance was written"
    );
    // OpenCode's form goes in the person's own OpenCode config, not the
    // project's.
    let opencode = install(&fixture, &project, &["mcp-opencode"]);
    assert!(opencode.status.success(), "{opencode:?}");
    let written: Value = serde_json::from_slice(&opencode.stdout).unwrap();
    let file = Path::new(written["file"].as_str().unwrap());
    assert!(file.starts_with(fixture.0.join("user")), "{written}");
    assert!(!project.join("opencode.json").exists());
    let saved: Value = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(
        saved["mcp"]["filepnt"]["command"],
        json!(["filepnt", "mcp"]),
        "{saved}"
    );
}

#[test]
fn install_scope_project_pins_the_current_folder() {
    let fixture = Fixture::new();
    let project = fixture.0.join("project");
    fs::create_dir_all(&project).unwrap();
    let printed = install(
        &fixture,
        &project,
        &["mcp-claude-code", "--scope", "project", "--print"],
    );
    assert!(printed.status.success(), "{printed:?}");
    let printed: Value = serde_json::from_slice(&printed.stdout).unwrap();
    let command: Vec<String> = serde_json::from_value(printed["command"].clone()).unwrap();
    assert_eq!(
        command[..8],
        [
            "claude", "mcp", "add", "--scope", "project", "filepnt", "--", "filepnt"
        ],
        "{printed}"
    );
    assert_eq!(command[8], "mcp");
    assert_eq!(
        folder_key(Path::new(&command[9])),
        folder_key(&project),
        "{printed}"
    );
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}
