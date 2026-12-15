//! MCP-005: one install command, the same in every datapnt tool. It
//! performs the registration line and nothing else; with `--print` it shows
//! that line, then the allowance line when content is asked for, and
//! changes nothing. Every `claude` here is a stand-in in the sandbox's
//! own folder, and every home is the sandbox's: no test registers anything
//! on the person's machine.

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
};

use common::*;
use serde_json::{Value, json};

/// A stand-in `claude` that appends each call's arguments to `record`.
fn stand_in_claude(fixture: &Fixture, record: &Path) {
    let dir = stand_ins(&fixture.0);
    fs::create_dir_all(&dir).unwrap();
    if cfg!(windows) {
        fs::write(
            dir.join("claude.cmd"),
            format!("@echo %*>> \"{}\"\r\n", record.display()),
        )
        .unwrap();
    } else {
        let script = dir.join("claude");
        fs::write(
            &script,
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n", record.display()),
        )
        .unwrap();
        make_executable(&script);
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}

struct Sandbox {
    fixture: Fixture,
    project: PathBuf,
    record: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let fixture = Fixture::new();
        let project = fixture.0.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(fixture.0.join("user")).unwrap();
        let record = fixture.0.join("claude-calls.txt");
        Self {
            fixture,
            project,
            record,
        }
    }

    /// The sandbox's own `~/.claude.json`, where Claude Code keeps the
    /// person's user-scope servers.
    fn claude_json(&self) -> PathBuf {
        self.fixture.0.join("user").join(".claude.json")
    }

    fn config(&self) -> String {
        fs::read_to_string(self.fixture.config_dir().join("config.ini")).unwrap_or_default()
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.record)
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_owned())
            .collect()
    }

    /// `filepnt install ARGS` as the person at a terminal, from the project
    /// folder; `json` adds `--json`.
    fn install(&self, args: &[&str], json: bool) -> Output {
        let mut command = self.fixture.plain_command();
        if json {
            command.arg("--json");
        }
        command
            .env("FILEPNT_HOME", self.fixture.config_dir())
            .env("FILEPNT_TEST_OS_HOME", self.fixture.0.join("os"))
            .env("FILEPNT_TEST_TERMINAL", "1")
            .current_dir(&self.project)
            .arg("install")
            .args(args)
            .stdin(Stdio::null());
        command.output().unwrap()
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The lines a person pastes: those not starting with `#`.
fn pasted(output: &Output) -> Vec<String> {
    stdout(output)
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn said(output: &Output) -> String {
    stdout(output)
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// The family's fields, exactly: no rename, no reshape (A21).
fn check_shape(result: &Value) {
    for field in [
        "target",
        "scope",
        "line",
        "command",
        "allowance",
        "status",
        "existing",
        "said",
    ] {
        assert!(result.get(field).is_some(), "{field}: {result}");
    }
    assert!(result["line"].is_string(), "{result}");
    assert!(result["command"].is_array(), "{result}");
    let words: Vec<&str> = result["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_str().unwrap())
        .collect();
    if result["target"] == "mcp-claude-code" {
        assert_eq!(
            words.join(" "),
            result["line"].as_str().unwrap(),
            "{result}"
        );
    }
    assert!(result["allowance"].is_string() || result["allowance"].is_null());
    assert!(result["existing"].is_string() || result["existing"].is_null());
    assert!(result["said"].is_string() || result["said"].is_null());
    assert!(
        ["printed", "registered", "unchanged", "replaced", "refused"]
            .contains(&result["status"].as_str().unwrap()),
        "{result}"
    );
}

#[test]
fn print_shows_the_line_and_the_allowance_line_and_changes_nothing() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let config = sandbox.config();
    let printed = sandbox.install(&["mcp-claude-code", "--print", "--allow-content"], false);
    assert!(printed.status.success(), "{printed:?}");
    assert_eq!(
        pasted(&printed),
        [
            "claude mcp add --scope user filepnt -- filepnt mcp --allow-content",
            "filepnt config set FOLDER --allow content",
        ],
        "{printed:?}"
    );
    assert!(!said(&printed).is_empty(), "{printed:?}");
    let plain = sandbox.install(&["mcp-claude-code", "--print"], false);
    assert_eq!(
        pasted(&plain),
        ["claude mcp add --scope user filepnt -- filepnt mcp"]
    );
    let json = json_of(&sandbox.install(&["mcp-claude-code", "--print", "--allow-content"], true));
    check_shape(&json);
    assert_eq!(json["status"], "printed");
    assert_eq!(json["target"], "mcp-claude-code");
    assert_eq!(json["scope"], "user");
    assert_eq!(
        json["allowance"],
        "filepnt config set FOLDER --allow content"
    );
    assert!(
        json["existing"].is_null() && json["said"].is_null(),
        "{json}"
    );
    assert!(
        sandbox.calls().is_empty(),
        "claude ran: {:?}",
        sandbox.calls()
    );
    assert_eq!(sandbox.config(), config);
}

#[test]
fn launch_flags_pass_through_as_filepnt_mcp_spells_them() {
    let sandbox = Sandbox::new();
    let printed = sandbox.install(
        &[
            "mcp-claude-code",
            "--print",
            "--deny-spend",
            "--deny-apply",
            "--allow-vision",
            "--allow-content",
        ],
        true,
    );
    assert!(printed.status.success(), "{printed:?}");
    let result = json_of(&printed);
    check_shape(&result);
    let line = result["line"].as_str().unwrap();
    assert!(
        line.starts_with("claude mcp add --scope user filepnt -- filepnt mcp "),
        "{line}"
    );
    for flag in [
        "--allow-content",
        "--allow-vision",
        "--deny-spend",
        "--deny-apply",
    ] {
        assert!(line.split(' ').any(|word| word == flag), "{flag}: {line}");
    }
    assert_eq!(
        result["allowance"],
        "filepnt config set FOLDER --allow content,vision"
    );
}

#[test]
fn the_bare_command_performs_exactly_the_line_and_sets_no_allowance() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let config = sandbox.config();
    let ran = sandbox.install(&["mcp-claude-code", "--allow-content"], false);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        sandbox.calls(),
        ["mcp add --scope user filepnt -- filepnt mcp --allow-content"]
    );
    assert_eq!(
        pasted(&ran),
        [
            "claude mcp add --scope user filepnt -- filepnt mcp --allow-content",
            "filepnt config set FOLDER --allow content",
        ]
    );
    assert!(
        said(&ran).contains("Registered filepnt with Claude Code at user scope"),
        "{ran:?}"
    );
    assert!(!stderr(&ran).contains("Type"), "{ran:?}");
    assert_eq!(sandbox.config(), config, "install wrote an allowance");
}

#[test]
fn run_is_refused_like_any_unknown_flag() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    for client in ["mcp-claude-code", "mcp-opencode"] {
        let ran = sandbox.install(&[client, "--run"], false);
        assert_eq!(ran.status.code(), Some(2), "{ran:?}");
        assert!(
            stderr(&ran).contains("unexpected argument '--run'"),
            "{ran:?}"
        );
    }
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());
    assert!(
        !sandbox
            .fixture
            .0
            .join("user")
            .join("config")
            .join("opencode")
            .exists()
    );
    let help = sandbox.install(&["--help"], false);
    assert!(!stdout(&help).contains("--run"), "{help:?}");
    assert!(stdout(&help).contains("--print"), "{help:?}");
}

#[test]
fn a_folder_registers_for_this_folder_unless_scope_user() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let served = sandbox.fixture.0.join("served");
    fs::create_dir_all(&served).unwrap();
    let pinned = sandbox.install(&["mcp-claude-code", served.to_str().unwrap()], true);
    assert!(pinned.status.success(), "{pinned:?}");
    let result = json_of(&pinned);
    check_shape(&result);
    assert_eq!(result["scope"], "project", "{result}");
    let call = sandbox.calls().pop().unwrap();
    assert!(
        call.starts_with("mcp add --scope project filepnt -- filepnt mcp "),
        "{call}"
    );
    assert!(call.ends_with("served"), "{call}");

    let everywhere = sandbox.install(
        &[
            "mcp-claude-code",
            served.to_str().unwrap(),
            "--scope",
            "user",
            "--print",
        ],
        false,
    );
    assert!(everywhere.status.success(), "{everywhere:?}");
    assert!(
        said(&everywhere).contains("every session will serve"),
        "{everywhere:?}"
    );
    assert!(
        pasted(&everywhere)[0].starts_with("claude mcp add --scope user filepnt -- filepnt mcp ")
    );
}

#[test]
fn an_identical_registration_changes_nothing_and_a_different_one_needs_replace() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    fs::write(
        sandbox.claude_json(),
        json!({"numStartups":3,"mcpServers":{"filepnt":
            {"type":"stdio","command":"filepnt","args":["mcp","--allow-content"],"env":{}}}})
        .to_string(),
    )
    .unwrap();
    let same = sandbox.install(&["mcp-claude-code", "--allow-content"], true);
    assert!(same.status.success(), "{same:?}");
    let result = json_of(&same);
    check_shape(&result);
    assert_eq!(result["status"], "unchanged", "{result}");
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());

    // --print notes a different one and still exits 0.
    let looked = sandbox.install(&["mcp-claude-code", "--print"], true);
    assert!(looked.status.success(), "{looked:?}");
    let result = json_of(&looked);
    assert_eq!(result["status"], "printed");
    assert_eq!(
        result["existing"], "filepnt mcp --allow-content",
        "{result}"
    );

    // A different one: both are shown, nothing runs.
    let different = sandbox.install(&["mcp-claude-code"], false);
    assert!(!different.status.success(), "{different:?}");
    let text = said(&different);
    assert!(text.contains("filepnt mcp --allow-content"), "{text}");
    assert!(text.contains("--replace"), "{text}");
    let refused = json_of(&sandbox.install(&["mcp-claude-code"], true));
    check_shape(&refused);
    assert_eq!(refused["status"], "refused");
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());

    // --replace removes and adds at that scope only.
    let replaced = sandbox.install(&["mcp-claude-code", "--replace"], true);
    assert!(replaced.status.success(), "{replaced:?}");
    let result = json_of(&replaced);
    assert_eq!(result["status"], "replaced", "{result}");
    assert_eq!(
        sandbox.calls(),
        [
            "mcp remove filepnt --scope user",
            "mcp add --scope user filepnt -- filepnt mcp"
        ]
    );
}

#[test]
fn a_per_project_entry_that_takes_precedence_is_named_and_left_alone() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let mcp_json = sandbox.project.join(".mcp.json");
    let text = json!({"mcpServers":{"filepnt":{"command":"filepnt","args":["mcp","/somewhere"]}}})
        .to_string();
    fs::write(&mcp_json, &text).unwrap();
    let ran = sandbox.install(&["mcp-claude-code"], false);
    assert!(ran.status.success(), "{ran:?}");
    let text_said = said(&ran);
    assert!(text_said.contains(".mcp.json"), "{text_said}");
    assert!(text_said.contains("takes precedence"), "{text_said}");
    assert_eq!(fs::read_to_string(&mcp_json).unwrap(), text);
    assert_eq!(
        sandbox.calls(),
        ["mcp add --scope user filepnt -- filepnt mcp"]
    );
}

#[test]
fn without_claude_it_says_so_prints_the_line_and_fails() {
    let sandbox = Sandbox::new();
    let ran = sandbox.install(&["mcp-claude-code"], false);
    assert!(!ran.status.success(), "{ran:?}");
    assert!(said(&ran).contains("`claude` was not found"), "{ran:?}");
    assert_eq!(
        pasted(&ran),
        ["claude mcp add --scope user filepnt -- filepnt mcp"]
    );
}

#[test]
fn opencode_takes_the_same_form() {
    let sandbox = Sandbox::new();
    let user = sandbox.install(&["mcp-opencode", "--allow-content"], true);
    assert!(user.status.success(), "{user:?}");
    let result = json_of(&user);
    check_shape(&result);
    assert_eq!(result["status"], "registered", "{result}");
    assert_eq!(result["scope"], "user", "{result}");
    let file = PathBuf::from(result["file"].as_str().unwrap());
    assert!(file.starts_with(sandbox.fixture.0.join("user")), "{result}");
    let again = json_of(&sandbox.install(&["mcp-opencode", "--allow-content"], true));
    assert_eq!(again["status"], "unchanged", "{again}");
    let different = sandbox.install(&["mcp-opencode"], true);
    assert!(!different.status.success(), "{different:?}");
    assert_eq!(json_of(&different)["status"], "refused");
    let project = sandbox.install(&["mcp-opencode", "--scope", "project"], true);
    assert!(project.status.success(), "{project:?}");
    assert!(sandbox.project.join("opencode.json").exists());
}
