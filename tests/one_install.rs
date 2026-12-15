//! MCP-005: one install command, the same in every datapnt tool. Without
//! `--run` it prints the registration line, then the allowance line when
//! content is asked for, and changes nothing; with `--run` it performs that
//! line and nothing else. Every `claude` here is a stand-in in the sandbox's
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

#[test]
fn without_run_it_prints_the_line_and_the_allowance_line_and_changes_nothing() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let config = sandbox.config();
    let printed = sandbox.install(&["mcp-claude-code", "--allow-content"], false);
    assert!(printed.status.success(), "{printed:?}");
    let lines: Vec<String> = stdout(&printed).lines().map(str::to_owned).collect();
    assert_eq!(
        lines,
        [
            "claude mcp add --scope user filepnt -- filepnt mcp --allow-content",
            "filepnt config set FOLDER --allow content",
        ],
        "{printed:?}"
    );
    // Without content there is only the one line.
    let plain = sandbox.install(&["mcp-claude-code"], false);
    assert_eq!(
        stdout(&plain).trim_end(),
        "claude mcp add --scope user filepnt -- filepnt mcp"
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
            "--deny-spend",
            "--deny-apply",
            "--allow-vision",
            "--allow-content",
        ],
        true,
    );
    assert!(printed.status.success(), "{printed:?}");
    let result: Value = serde_json::from_slice(&printed.stdout).unwrap();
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
fn run_performs_exactly_the_line_and_sets_no_allowance() {
    let sandbox = Sandbox::new();
    stand_in_claude(&sandbox.fixture, &sandbox.record);
    let served = sandbox.fixture.0.join("served");
    fs::create_dir_all(&served).unwrap();
    let config = sandbox.config();
    // No terminal input at all: nothing is asked for.
    let ran = sandbox.install(&["mcp-claude-code", "--allow-content", "--run"], false);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        sandbox.calls(),
        ["mcp add --scope user filepnt -- filepnt mcp --allow-content"]
    );
    let said = stdout(&ran);
    let first = said.lines().next().unwrap();
    assert!(
        first.contains("registered filepnt for Claude Code at user scope"),
        "{said}"
    );
    assert!(
        said.contains("filepnt config set FOLDER --allow content"),
        "{said}"
    );
    assert!(!stderr(&ran).contains("Type"), "{ran:?}");
    assert_eq!(sandbox.config(), config, "install wrote an allowance");
    // A folder argument still pins the server, at the scope asked for.
    let pinned = sandbox.install(
        &[
            "mcp-claude-code",
            served.to_str().unwrap(),
            "--run",
            "--json",
        ],
        false,
    );
    assert!(pinned.status.success(), "{pinned:?}");
    let call = sandbox.calls().pop().unwrap();
    assert!(
        call.starts_with("mcp add --scope user filepnt -- filepnt mcp "),
        "{call}"
    );
    assert!(call.ends_with("served"), "{call}");
    assert_eq!(sandbox.config(), config);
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
    let same = sandbox.install(&["mcp-claude-code", "--allow-content", "--run"], true);
    assert!(same.status.success(), "{same:?}");
    let result: Value = serde_json::from_slice(&same.stdout).unwrap();
    assert_eq!(result["status"], "unchanged", "{result}");
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());

    // A different one: both are shown, nothing runs.
    let different = sandbox.install(&["mcp-claude-code", "--run"], false);
    assert!(!different.status.success(), "{different:?}");
    let said = stderr(&different);
    assert!(said.contains("filepnt mcp --allow-content"), "{said}");
    assert!(said.contains("--replace"), "{said}");
    assert!(sandbox.calls().is_empty(), "{:?}", sandbox.calls());

    // --replace removes and adds at that scope only.
    let replaced = sandbox.install(&["mcp-claude-code", "--run", "--replace"], true);
    assert!(replaced.status.success(), "{replaced:?}");
    let result: Value = serde_json::from_slice(&replaced.stdout).unwrap();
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
    let ran = sandbox.install(&["mcp-claude-code", "--run"], false);
    assert!(ran.status.success(), "{ran:?}");
    let said = stderr(&ran);
    assert!(said.contains(".mcp.json"), "{said}");
    assert!(said.contains("takes precedence"), "{said}");
    assert_eq!(fs::read_to_string(&mcp_json).unwrap(), text);
    assert_eq!(
        sandbox.calls(),
        ["mcp add --scope user filepnt -- filepnt mcp"]
    );
}

#[test]
fn without_claude_it_says_so_prints_the_line_and_fails() {
    let sandbox = Sandbox::new();
    let ran = sandbox.install(&["mcp-claude-code", "--run"], false);
    assert!(!ran.status.success(), "{ran:?}");
    let said = format!("{}{}", stdout(&ran), stderr(&ran));
    assert!(said.contains("`claude` was not found"), "{said}");
    assert!(
        said.contains("claude mcp add --scope user filepnt -- filepnt mcp"),
        "{said}"
    );
}

#[test]
fn opencode_takes_the_same_form() {
    let sandbox = Sandbox::new();
    // User scope writes OpenCode's own configuration, project scope the
    // project's; neither asks for anything.
    let user = sandbox.install(&["mcp-opencode", "--allow-content", "--run"], true);
    assert!(user.status.success(), "{user:?}");
    let result: Value = serde_json::from_slice(&user.stdout).unwrap();
    assert_eq!(result["status"], "added", "{result}");
    assert_eq!(result["scope"], "user", "{result}");
    let file = PathBuf::from(result["file"].as_str().unwrap());
    assert!(file.starts_with(sandbox.fixture.0.join("user")), "{result}");
    let again = sandbox.install(&["mcp-opencode", "--allow-content", "--run"], true);
    let result: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(result["status"], "unchanged", "{result}");
    let different = sandbox.install(&["mcp-opencode", "--run"], true);
    assert!(!different.status.success(), "{different:?}");
    let project = sandbox.install(&["mcp-opencode", "--scope", "project", "--run"], true);
    assert!(project.status.success(), "{project:?}");
    assert!(sandbox.project.join("opencode.json").exists());
}
