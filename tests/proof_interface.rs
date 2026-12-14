// Proofs for interface requirements whose clauses the main suite did not
// hold. They need the test seam: run them with `--features test-trust`.
#![cfg(feature = "test-trust")]

mod common;
use common::*;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use serde_json::{Value, json};

/// The text of an MCP tool result, and whether it is an error.
fn tool_text(response: &Value) -> (bool, String) {
    (
        response["result"]["isError"] == true,
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no tool result: {response}"))
            .to_owned(),
    )
}

/// The decoded result of an MCP call that must succeed.
fn agent(fixture: &Fixture, flags: &[&str], name: &str, arguments: Value) -> Value {
    let response = fixture.mcp_response(flags, name, arguments);
    let (failed, text) = tool_text(&response);
    assert!(!failed, "{name}: {text}");
    serde_json::from_str(&text).unwrap()
}

/// The text of an MCP call that must be refused.
fn refused(fixture: &Fixture, flags: &[&str], name: &str, arguments: Value) -> String {
    let response = fixture.mcp_response(flags, name, arguments);
    let (failed, text) = tool_text(&response);
    assert!(failed, "{name} was not refused: {text}");
    text
}

/// Several JSON-RPC requests to one server; one reply per request with an id.
fn session(fixture: &Fixture, flags: &[&str], requests: &[Value]) -> Vec<Value> {
    fixture.ensure_inventory();
    let mut server = fixture
        .command()
        .arg("mcp")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = server.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = server.wait_with_output().unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Run a command as the person at a terminal who types `typed` when asked
/// (test seam FILEPNT_TEST_TYPED); `None` runs it with no terminal at all.
fn typing(mut command: Command, typed: Option<&str>) -> Output {
    if typed.is_some() {
        command.env("FILEPNT_TEST_TYPED", "1");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(typed) = typed {
        writeln!(child.stdin.take().unwrap(), "{typed}").unwrap();
    } else {
        drop(child.stdin.take());
    }
    child.wait_with_output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn config_text(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap_or_default()
}

// IFACE-002 -----------------------------------------------------------------

#[test]
fn view_without_a_terminal_is_refused_as_the_bare_folder_is() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    let filepnt = || {
        let mut command = json_command();
        command
            .arg("--db")
            .arg(fixture.0.join("inventory.sqlite3"))
            .stdin(Stdio::null());
        command
    };
    let view = filepnt()
        .arg("view")
        .arg(fixture.path(""))
        .output()
        .unwrap();
    let bare = filepnt().arg(fixture.path("")).output().unwrap();
    assert!(!view.status.success(), "{view:?}");
    assert_eq!(view.status.code(), bare.status.code());
    assert_eq!(
        stderr(&view),
        "filepnt: view requires an interactive terminal\n"
    );
    assert_eq!(stderr(&view), stderr(&bare));
    assert!(view.stdout.is_empty(), "{view:?}");
}

// IFACE-003 / PRIV-004 (folder) ----------------------------------------------

#[test]
fn folder_public_removes_the_marker_only_for_the_typed_name() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("diary")).unwrap();
    fs::write(fixture.path("diary/day.txt"), "a day").unwrap();
    fixture.run_args(&["folder", "private", fixture.path("diary").to_str().unwrap()]);
    let marker = fixture.path("diary/.filepnt-private");
    assert!(marker.is_dir());
    let unmark = || {
        let mut command = fixture.command();
        command
            .args(["folder", "public"])
            .arg(fixture.path("diary"));
        command
    };

    let no_terminal = typing(unmark(), None);
    assert!(!no_terminal.status.success());
    assert!(stderr(&no_terminal).contains("interactive terminal"));
    assert!(marker.is_dir());

    let wrong = typing(unmark(), Some("diaryx"));
    assert!(!wrong.status.success(), "{wrong:?}");
    assert!(
        stderr(&wrong).contains("Type diary to confirm"),
        "{wrong:?}"
    );
    assert!(
        stderr(&wrong).ends_with("filepnt: not confirmed\n"),
        "{wrong:?}"
    );
    assert!(marker.is_dir(), "a wrong name removed the marker");

    let right = typing(unmark(), Some("diary"));
    assert!(right.status.success(), "{right:?}");
    assert!(!marker.exists(), "the typed name left the marker");
}

// PRIV-004 / IFACE-017 -------------------------------------------------------

#[test]
fn retargeting_a_private_profile_needs_the_typed_name() {
    let fixture = Fixture::without_allowance();
    let env_file = fixture.0.join("model.env");
    fs::write(&env_file, "LOCAL_KEY=x\n").unwrap();
    let original = "[model local]\nendpoint = http://127.0.0.1:18001/v1\nmodel = m1\nkey_env = LOCAL_KEY\nprivate = yes\n";
    let set = |extra: &[&str]| {
        let mut command = fixture.command();
        command.args(["config", "set", "local"]).args(extra);
        command
    };
    let env_file = env_file.to_str().unwrap().to_owned();
    for (flag, value) in [
        ("--endpoint", "http://127.0.0.1:18002/v1"),
        ("--model", "m2"),
        ("--key-env", "OTHER_KEY"),
        ("--env-file", env_file.as_str()),
    ] {
        fixture.write_config(original);
        let before = config_text(&fixture);
        let refused = typing(set(&[flag, value]), None);
        assert!(!refused.status.success(), "{flag}: {refused:?}");
        assert!(
            stderr(&refused).contains("must be confirmed in an interactive terminal"),
            "{flag}: {refused:?}"
        );
        assert_eq!(config_text(&fixture), before, "{flag}");

        let wrong = typing(set(&[flag, value]), Some("locall"));
        assert!(!wrong.status.success(), "{flag}: {wrong:?}");
        assert!(
            stderr(&wrong).contains("Type local to confirm"),
            "{wrong:?}"
        );
        assert!(stderr(&wrong).contains("not confirmed"), "{wrong:?}");
        assert_eq!(config_text(&fixture), before, "{flag}");

        let right = typing(set(&[flag, value]), Some("local"));
        assert!(right.status.success(), "{flag}: {right:?}");
        let after = config_text(&fixture);
        assert_ne!(after, before, "{flag}");
        assert!(after.contains("private = yes"), "{after}");
    }
    // Changing nothing about where a private profile points asks nothing.
    fixture.write_config(original);
    let same = typing(set(&["--private"]), None);
    assert!(same.status.success(), "{same:?}");
}

/// A stand-in editor that replaces the file it is given with `source`.
fn editor(dir: &Path, source: &Path) -> PathBuf {
    if cfg!(windows) {
        let script = dir.join("editor.cmd");
        fs::write(
            &script,
            format!("@copy /Y \"{}\" %1 >NUL\r\n", source.display()),
        )
        .unwrap();
        script
    } else {
        let script = dir.join("editor.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\n/bin/cp '{}' \"$1\"\n", source.display()),
        )
        .unwrap();
        make_executable(&script);
        script
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}

#[test]
fn config_edit_asks_the_typed_name_for_a_new_grant() {
    let fixture = Fixture::without_allowance();
    fixture.write_config("");
    let edited = fixture.0.join("edited.ini");
    fs::write(
        &edited,
        format!(
            "[folder {}]\nallow = content\n",
            folder_key(&fixture.path(""))
        ),
    )
    .unwrap();
    let script = editor(&fixture.0, &edited);
    let edit = || {
        let mut command = fixture.command();
        set_editor(&mut command, &fixture.0, &script);
        command.args(["config", "edit"]);
        command
    };

    let no_terminal = typing(edit(), None);
    assert!(
        stderr(&no_terminal).contains("config edit needs an interactive terminal"),
        "{no_terminal:?}"
    );
    assert_eq!(config_text(&fixture), "");

    let wrong = typing(edit(), Some("rot"));
    assert!(!wrong.status.success(), "{wrong:?}");
    assert!(
        stderr(&wrong).contains("--allow-content") && stderr(&wrong).contains("Type root"),
        "{wrong:?}"
    );
    assert_eq!(config_text(&fixture), "", "a wrong name saved the grant");

    let right = typing(edit(), Some("root"));
    assert!(right.status.success(), "{right:?}");
    let saved: Value = serde_json::from_slice(&right.stdout).unwrap();
    assert_eq!(saved["status"], "saved");
    assert!(config_text(&fixture).contains("allow = content"));
}

// IFACE-004 -----------------------------------------------------------------

#[test]
fn version_flags_print_the_version() {
    for flag in ["-V", "--version"] {
        let output = filepnt().arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag}: {output:?}");
        // The version, then the commit and its date, so alpha builds differ.
        let shown = String::from_utf8(output.stdout).unwrap();
        let prefix = format!("filepnt {} (", env!("CARGO_PKG_VERSION"));
        let rest = shown
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(")\n"))
            .unwrap_or_else(|| panic!("{flag}: {shown:?}"));
        let (commit, date) = rest.split_once(' ').unwrap_or_else(|| panic!("{shown:?}"));
        assert!(
            commit == "unknown"
                || (commit.len() == 7 && commit.chars().all(|c| c.is_ascii_hexdigit())),
            "{shown:?}"
        );
        assert!(
            date == "unknown" || (date.len() == 10 && date.as_bytes()[4] == b'-'),
            "{shown:?}"
        );
    }
    for path in [
        &["folder", "public", "--help"][..],
        &["config", "edit", "-h"],
    ] {
        let output = filepnt().args(path).output().unwrap();
        assert!(output.status.success(), "{path:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("Usage: filepnt"));
    }
}

// IFACE-006 / IFACE-021 -----------------------------------------------------

#[test]
fn json_output_equals_the_mcp_result_for_every_read() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "garden budget notes").unwrap();
    fs::write(fixture.path("b.txt"), "second").unwrap();
    fixture.run("index");
    fixture.summarize_as_caller("1", "Garden budget.");
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "documents"]);
    let plan = plan["plan_id"].as_i64().unwrap().to_string();
    let run = fixture.run("index start")["run_id"].as_i64().unwrap();
    let run_text = run.to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while fixture.run_args(&["run", "show", &run.to_string()])["status"] != "completed" {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let pairs: Vec<(Vec<&str>, &str, Value)> = vec![
        (vec!["plan", "list"], "list_plans", json!({})),
        (
            vec!["plan", "show", &plan],
            "show_plan",
            json!({"plan_id":plan.parse::<i64>().unwrap()}),
        ),
        (vec!["task", "list"], "list_tasks", json!({})),
        (
            vec!["task", "show", "summarize"],
            "show_task",
            json!({"task":"summarize"}),
        ),
        (
            vec!["task", "show", "standardize_tags"],
            "show_task",
            json!({"task":"standardize_tags"}),
        ),
        (vec!["scheme", "list"], "list_schemes", json!({})),
        (vec!["model", "list"], "list_models", json!({})),
        (vec!["file", "read", "1"], "read_file", json!({"file_id":1})),
        (
            vec!["file", "read", "1", "--offset", "7", "--limit", "6"],
            "read_file",
            json!({"file_id":1,"offset":7,"limit":6}),
        ),
        (
            vec!["search", "--text", "garden"],
            "search",
            json!({"text":"garden"}),
        ),
        (
            vec!["search", "--kind", "document"],
            "search",
            json!({"kind":"document"}),
        ),
        (
            vec!["file", "list", "--fields", "path,summary"],
            "list_files",
            json!({"fields":["path","summary"]}),
        ),
        (
            vec!["run", "show", &run_text],
            "show_run",
            json!({"run_id":run}),
        ),
        (vec!["job", "list"], "list_jobs", json!({})),
        (vec!["check"], "check", json!({})),
    ];
    for (args, tool, arguments) in pairs {
        assert_eq!(
            fixture.run_args(&args),
            fixture.mcp(tool, arguments),
            "{args:?} and {tool} differ"
        );
    }
    // status: the agent's copy leaves out the database path (IFACE-016) and
    // how many records of the person's fields wait for them (AUG-007);
    // everything else is the same.
    let mut person = fixture.run("status");
    assert!(person["database"].is_string(), "{person}");
    assert_eq!(person["annotations_waiting"], 0, "{person}");
    person.as_object_mut().unwrap().remove("database");
    person
        .as_object_mut()
        .unwrap()
        .remove("annotations_waiting");
    assert_eq!(person, fixture.mcp("status", json!({})));
}

// IFACE-010 -----------------------------------------------------------------

#[test]
fn initialize_echoes_each_supported_protocol_version() {
    let fixture = Fixture::new();
    for version in ["2024-11-05", "2025-06-18", "2025-03-26", "2025-11-25"] {
        let replies = session(
            &fixture,
            &[],
            &[json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":version,"capabilities":{},
                    "clientInfo":{"name":"t","version":"1"}}})],
        );
        assert_eq!(replies[0]["result"]["protocolVersion"], version);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "filepnt");
    }
}

// IFACE-011 -----------------------------------------------------------------

#[test]
fn env_names_without_its_flag_is_refused_naming_it() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".env"), "NAME_ONE=x\n").unwrap();
    let text = refused(
        &fixture,
        &["--allow-content"],
        "env_names",
        json!({"path":".env"}),
    );
    assert_eq!(
        text,
        "`env_names` needs --allow-env-names, which the person grants when starting `filepnt mcp` and allows for this folder with `filepnt config set`; here, --allow-env-names was not given at launch"
    );
    assert!(!text.contains("NAME_ONE"));
    let granted = agent(
        &fixture,
        &["--allow-env-names"],
        "env_names",
        json!({"path":".env"}),
    );
    assert!(granted.to_string().contains("NAME_ONE"), "{granted}");
}

// IFACE-013 -----------------------------------------------------------------

/// A fixture whose one file has a summary, tags, a standardized label and
/// both classification flags.
fn annotated() -> Fixture {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "garden budget notes").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    agent(
        &fixture,
        &["--allow-content"],
        "set_annotation",
        json!({"file_id":1,"annotation":{"revision":revision,"model":"m",
            "summary":"Garden budget.","tags":["gardening"],
            "sexual_content":false,"private_info":true}}),
    );
    let prepared = agent(
        &fixture,
        &["--allow-content"],
        "standardize_tags",
        json!({"model":"caller"}),
    );
    agent(
        &fixture,
        &["--allow-content"],
        "submit_task",
        json!({"task":"standardize_tags","revision":prepared["revision"],"model":"m",
            "result":{"mapping":{"gardening":"Garden"}}}),
    );
    fixture
}

const CONTENT_KEYS: [&str; 4] = [
    "\"tags\"",
    "\"standardized_tags\"",
    "\"sexual_content\"",
    "\"private_info\"",
];

#[test]
fn an_agent_without_content_gets_no_tags_labels_or_flags() {
    let fixture = annotated();
    let every = json!(["path", "annotation", "summary", "tags", "standardized_tags"]);
    // Search rows carry tags and labels, never the flags.
    let all = &CONTENT_KEYS[..];
    let rows = &CONTENT_KEYS[..2];
    let calls = [
        ("list_files", json!({}), all),
        ("list_files", json!({"fields":every}), rows),
        ("search", json!({}), rows),
        ("search", json!({"kind":"document"}), rows),
    ];
    for (name, arguments, shown) in &calls {
        // Granted, the fields are there: the check below is not vacuous.
        let granted = agent(&fixture, &["--allow-content"], name, arguments.clone()).to_string();
        for key in *shown {
            assert!(
                granted.contains(key),
                "{name} granted lacks {key}: {granted}"
            );
        }
        let plain = agent(&fixture, &[], name, arguments.clone()).to_string();
        assert!(plain.contains("a.txt"), "{name}: {plain}");
        for key in CONTENT_KEYS {
            assert!(
                !plain.contains(key),
                "{name} {arguments} shows {key}: {plain}"
            );
        }
        for value in ["gardening", "Garden"] {
            assert!(!plain.contains(value), "{name} shows {value}: {plain}");
        }
    }
    // read_file is content itself: refused whole, nothing of the annotation in it.
    let text = refused(&fixture, &[], "read_file", json!({"file_id":1}));
    assert!(text.contains("--allow-content"), "{text}");
    for key in CONTENT_KEYS {
        assert!(!text.contains(key), "{text}");
    }
    let granted = agent(
        &fixture,
        &["--allow-content"],
        "read_file",
        json!({"file_id":1}),
    );
    assert_eq!(granted["text"], "garden budget notes", "{granted}");
}

// IFACE-014 -----------------------------------------------------------------

#[test]
fn model_runs_need_annotate_and_history_needs_no_power() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a note").unwrap();
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    for (name, arguments) in [
        ("standardize_tags", json!({"model":"fake"})),
        ("summarize_file", json!({"file_id":1,"model":"fake"})),
        ("tag_file", json!({"file_id":1,"model":"fake"})),
        ("classify_file", json!({"file_id":1,"model":"fake"})),
        ("annotate_files", json!({"model":"fake"})),
    ] {
        // A model run is on unless the person denies spending (MCP-004).
        let text = refused(
            &fixture,
            &["--allow-content", "--deny-spend"],
            name,
            arguments,
        );
        assert!(
            text.contains(&format!("`{name}` is off here: denied with --deny-spend")),
            "{text}"
        );
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    let run = fixture.run("index start")["run_id"].as_i64().unwrap();
    let events = agent(&fixture, &[], "list_events", json!({}));
    assert!(!events["items"].as_array().unwrap().is_empty(), "{events}");
    let shown = agent(&fixture, &[], "show_run", json!({"run_id":run}));
    assert_eq!(shown["run_id"], run, "{shown}");
}

// IFACE-016 -----------------------------------------------------------------

#[test]
fn an_agent_sees_no_env_file_or_converter_path() {
    let fixture = Fixture::new();
    let env_file = fixture.0.join("secret-place.env");
    fs::write(&env_file, "HIDDEN_KEY_NAME=x\n").unwrap();
    let converter = fixture.0.join("tools").join("pdftotext-at-hidden-path.exe");
    fs::create_dir(fixture.0.join("tools")).unwrap();
    fs::write(&converter, "").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model keyed]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake-model\nkey_env = HIDDEN_KEY_NAME\nenv_file = {}\nprivate = no\n\n[converter pdftotext]\npath = {}\n\n[folder {}]\nallow = content\n",
        env_file.display(),
        converter.display(),
        folder_key(&fixture.path(""))
    ));
    // The person sees both.
    let listed = fixture.run("model list").to_string();
    assert!(listed.contains("secret-place.env"), "{listed}");
    assert!(listed.contains("pdftotext-at-hidden-path"), "{listed}");
    for flags in [&[][..], &["--allow-content"]] {
        let replies = session(
            &fixture,
            flags,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_models","arguments":{}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"status","arguments":{}}}),
            ],
        );
        assert_eq!(replies.len(), 2);
        let output = serde_json::to_string(&replies).unwrap();
        assert!(output.contains("fake-model"), "{output}");
        for hidden in [
            "secret-place",
            "pdftotext-at-hidden-path",
            "tools",
            "HIDDEN_KEY_NAME",
            &port.to_string(),
            "env_file",
        ] {
            assert!(!output.contains(hidden), "{hidden} leaked: {output}");
        }
    }
}

// IFACE-022 -----------------------------------------------------------------

#[test]
fn every_paged_list_says_next_cursor_and_null_on_the_last_page() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "garden").unwrap();
    fs::write(fixture.path("b.txt"), "second").unwrap();
    fixture.run("index");
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "documents"]);
    let plan = plan["plan_id"].as_i64().unwrap();
    for (name, arguments) in [
        ("list_files", json!({})),
        ("list_events", json!({})),
        ("list_plans", json!({})),
        ("show_plan", json!({"plan_id":plan})),
        ("search", json!({})),
        ("read_file", json!({"file_id":1})),
        (
            "annotate_files",
            json!({"model":"caller","tasks":"summarize","skip_indexing":true}),
        ),
        ("list_tasks", json!({})),
        ("list_jobs", json!({})),
        ("list_schemes", json!({})),
        ("list_models", json!({})),
    ] {
        let result = fixture.mcp(name, arguments);
        assert!(result.get("next_cursor").is_some(), "{name}: {result}");
        assert!(result["next_cursor"].is_null(), "{name}: {result}");
    }
    // A page short of the end carries a cursor string.
    for (name, arguments) in [
        ("list_files", json!({"limit":1})),
        ("list_events", json!({"limit":1})),
        ("search", json!({"limit":1})),
        ("show_plan", json!({"plan_id":plan,"limit":1})),
        ("read_file", json!({"file_id":1,"limit":2})),
        (
            "annotate_files",
            json!({"model":"caller","tasks":"summarize","skip_indexing":true,"limit":1}),
        ),
    ] {
        let result = fixture.mcp(name, arguments);
        assert!(result["next_cursor"].is_string(), "{name}: {result}");
    }
    let plans = fixture.run_args(&["organization", "plan", "--scheme", "documents"]);
    assert!(plans["plan_id"].is_i64());
    assert!(
        fixture.mcp("list_plans", json!({"limit":1}))["next_cursor"].is_string(),
        "two plans, a page of one"
    );
}

// IFACE-026 -----------------------------------------------------------------

#[test]
fn tools_lists_every_task_and_task_show_gives_each_contract() {
    let fixture = Fixture::new();
    let tools = fixture.run("tools");
    let tasks: Vec<&str> = tools["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["task"].as_str().unwrap())
        .collect();
    assert_eq!(tasks, ["summarize", "tag", "classify", "standardize_tags"]);
    for task in ["summarize", "tag", "classify"] {
        let shown = fixture.run_args(&["task", "show", task]);
        assert_eq!(shown["task"], task);
        assert!(!shown["prompt"].as_str().unwrap().is_empty(), "{shown}");
        let schema = &shown["output_schema"];
        assert_eq!(schema["type"], "object", "{shown}");
        assert!(
            !schema["properties"].as_object().unwrap().is_empty(),
            "{shown}"
        );
        // Over MCP the same contract (IFACE-021).
        assert_eq!(fixture.mcp("show_task", json!({"task":task})), shown);
    }
    let required =
        |task: &str| fixture.run_args(&["task", "show", task])["output_schema"]["required"].clone();
    assert_eq!(required("summarize"), json!(["summary"]));
    assert_ne!(required("tag"), required("classify"));
}

// IFACE-031 -----------------------------------------------------------------

#[test]
fn plan_revert_only_plans_and_says_so() {
    let fixture = Fixture::new();
    let help = fixture
        .command()
        .args(["plan", "revert", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("Nothing moves until `plan apply`"), "{help}");
    let manifest = fixture.run("tools");
    let description = manifest["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "revert_plan")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        description.contains("Nothing moves until apply_plan"),
        "{description}"
    );

    fs::write(fixture.path("a.txt"), "first").unwrap();
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "documents"]);
    let target = plan["items"][0]["target"].as_str().unwrap().to_owned();
    let plan = plan["plan_id"].as_i64().unwrap().to_string();
    fixture.run_args(&["plan", "apply", &plan]);
    assert!(fixture.path(&target).is_file());
    let reverted = fixture.run_args(&["plan", "revert", &plan]);
    let undo = reverted["plan_id"].as_i64().unwrap();
    // The reversal is planned, not done: the file stays where the plan put it.
    assert!(fixture.path(&target).is_file(), "revert moved the file");
    assert!(!fixture.path("a.txt").exists(), "revert moved the file");
    let over_mcp = agent(
        &fixture,
        &[],
        "revert_plan",
        json!({"plan_id":plan.parse::<i64>().unwrap()}),
    );
    assert!(over_mcp["plan_id"].as_i64().unwrap() > undo);
    assert!(
        fixture.path(&target).is_file(),
        "revert_plan moved the file"
    );
    // Applying the latest reversal is what moves the file back.
    let latest = over_mcp["plan_id"].as_i64().unwrap().to_string();
    fixture.run_args(&["plan", "apply", &latest]);
    assert!(fixture.path("a.txt").is_file());
    assert!(!fixture.path(&target).exists());
}

// IFACE-032 -----------------------------------------------------------------

#[test]
fn mcp_bound_refusals_match_the_cli() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    fixture.run("index");
    let all = [
        "--allow-content",
        "--allow-annotate",
        "--allow-prune",
        "--allow-schedule",
    ];
    for (cli, tool, arguments) in [
        (
            &["prune", "--keep-days", "0", "--yes"][..],
            "prune",
            json!({"keep_days":0,"confirm":true}),
        ),
        (
            &["prune", "--keep-days", "36501", "--yes"],
            "prune",
            json!({"keep_days":36501,"confirm":true}),
        ),
        (
            &["job", "add", "--minutes", "1441"],
            "add_job",
            json!({"minutes":1441}),
        ),
        (
            &["job", "add", "--minutes", "0"],
            "add_job",
            json!({"minutes":0}),
        ),
        (
            &[
                "file",
                "annotate",
                "--model",
                "caller",
                "--budget-tokens",
                "0",
            ],
            "annotate_files",
            json!({"model":"caller","budget_tokens":0}),
        ),
        (
            &[
                "tag",
                "standardize",
                "--model",
                "caller",
                "--budget-tokens",
                "100000001",
            ],
            "standardize_tags",
            json!({"model":"caller","budget_tokens":100_000_001}),
        ),
        (
            &["file", "read", "1", "--limit", "12001"],
            "read_file",
            json!({"file_id":1,"limit":12001}),
        ),
        (
            &["file", "read", "1", "--limit", "0"],
            "read_file",
            json!({"file_id":1,"limit":0}),
        ),
    ] {
        let output = fixture.command().args(cli).output().unwrap();
        assert!(!output.status.success(), "{cli:?}");
        let line = stderr(&output);
        let line = line
            .trim_end()
            .strip_prefix("filepnt: ")
            .unwrap()
            .to_owned();
        assert_eq!(refused(&fixture, &all, tool, arguments), line, "{cli:?}");
    }
}

// IFACE-033 -----------------------------------------------------------------

/// A stand-in `claude` in the sandbox's stand-ins, the only folder on a
/// test's PATH, that records its arguments.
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

#[test]
fn install_run_says_what_will_change_before_changing_it() {
    let fixture = Fixture::new();
    let served = fixture.0.join("served");
    fs::create_dir(&served).unwrap();
    let record = fixture.0.join("claude-args.txt");
    stand_in_claude(&fixture, &record);
    let install = |extra: &[&str]| {
        let mut command = fixture.command();
        command
            .args(["install", "mcp-claude-code"])
            .arg(&served)
            .args(extra);
        command
    };
    let ran = typing(install(&["--run"]), None);
    assert!(ran.status.success(), "{ran:?}");
    let said = stderr(&ran);
    assert!(
        said.contains(&format!(
            "filepnt: install will set Claude Code's `filepnt` server (`claude mcp add`) to serve {}",
            served.display()
        )),
        "{said}"
    );
    let result: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(result["status"], "added", "{result}");
    let recorded = fs::read_to_string(&record).unwrap();
    let words: Vec<&str> = recorded.split_whitespace().collect();
    assert_eq!(
        words[..6],
        ["mcp", "add", "filepnt", "--", "filepnt", "mcp"],
        "{recorded}"
    );
    assert_eq!(words.len(), 7, "no powers granted: {recorded}");

    // With a power, the statement comes before the typed confirmation, and a
    // wrong name changes nothing: claude is not run, no allowance is written.
    fs::remove_file(&record).unwrap();
    let config = config_text(&fixture);
    let wrong = typing(install(&["--run", "--allow-content"]), Some("nope"));
    assert!(!wrong.status.success(), "{wrong:?}");
    let said = stderr(&wrong);
    let statement = said.find("install will set").unwrap();
    let allowance = said.find("and allow content for that folder").unwrap();
    let prompt = said.find("Type served to confirm").unwrap();
    assert!(statement < allowance && allowance < prompt, "{said}");
    assert!(!record.exists(), "claude ran before the confirmation");
    assert_eq!(config_text(&fixture), config);

    let right = typing(install(&["--run", "--allow-content"]), Some("served"));
    assert!(right.status.success(), "{right:?}");
    let recorded = fs::read_to_string(&record).unwrap();
    assert!(
        recorded.trim_end().ends_with("--allow-content"),
        "{recorded}"
    );
    assert!(config_text(&fixture).contains(&folder_key(&served)));
}

#[test]
fn install_run_finds_the_host_only_in_absolute_path_folders() {
    let fixture = Fixture::new();
    let served = fixture.0.join("served");
    fs::create_dir(&served).unwrap();
    // A claude planted in the project folder the person runs filepnt from,
    // reachable only through the current folder or relative PATH entries.
    let project = fixture.0.join("project");
    let record = fixture.0.join("planted-ran.txt");
    let planted = Fixture(project.clone());
    stand_in_claude(&planted, &record);
    let planted_dir = stand_ins(&project);
    for name in ["claude", "claude.cmd", "claude.exe"] {
        let from = planted_dir.join(name);
        if from.exists() {
            fs::copy(&from, project.join(name)).unwrap();
        }
    }
    let mut command = fixture.command();
    command.current_dir(&project);
    set_path(
        &mut command,
        &fixture.0,
        &[
            Path::new("."),
            Path::new("stand-ins"),
            stand_ins(&fixture.0).as_path(),
        ],
    );
    command
        .args(["install", "mcp-claude-code"])
        .arg(&served)
        .arg("--run");
    let ran = typing(command, None);
    std::mem::forget(planted);
    assert!(!ran.status.success(), "{ran:?}");
    assert!(stderr(&ran).contains("was not found on PATH"), "{ran:?}");
    assert!(!record.exists(), "a claude in the current folder ran");
}

// IFACE-034 -----------------------------------------------------------------

#[test]
fn every_write_records_its_message_and_reports_its_events() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    fs::write(fixture.path("b.txt"), "second").unwrap();
    fixture.run("index");
    let newest = || {
        fixture.run("event list")["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let check = |result: &Value, message: &str| {
        let changed = &result["changed"];
        let first = changed["first_event_id"].as_i64().unwrap();
        let last = changed["last_event_id"].as_i64().unwrap();
        assert_eq!(
            changed["events"].as_i64().unwrap(),
            last - first + 1,
            "{result}"
        );
        let events: Vec<Value> = newest()
            .into_iter()
            .filter(|event| (first..=last).contains(&event["event_id"].as_i64().unwrap()))
            .collect();
        assert_eq!(events.len() as i64, last - first + 1, "{result}");
        assert!(
            events.iter().all(|event| event["message"] == message),
            "{message}: {events:?}"
        );
    };

    // annotation set
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let output = fixture.submit(
        &["annotation", "set", "1", "--message", "by hand"],
        &json!({"revision":revision,"model":"m","summary":"First."}),
    );
    assert!(output.status.success(), "{output:?}");
    let set: Value = serde_json::from_slice(&output.stdout).unwrap();
    check(&set, "by hand");

    // Over MCP: the same `changed` schema, and the message kept.
    let revision = fixture.run_args(&["file", "read", "2"])["revision"].clone();
    let over_mcp = agent(
        &fixture,
        &["--allow-content"],
        "set_annotation",
        json!({"file_id":2,"message":"agent edit",
            "annotation":{"revision":revision,"model":"m","summary":"Second."}}),
    );
    let keys = |value: &Value| -> Vec<String> {
        value["changed"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(keys(&over_mcp), keys(&set), "{over_mcp}");
    assert_eq!(keys(&set), ["events", "first_event_id", "last_event_id"]);
    check(&over_mcp, "agent edit");

    // organization plan, plan apply, plan revert
    let planned = fixture.run_args(&[
        "organization",
        "plan",
        "--scheme",
        "documents",
        "--message",
        "tidy",
    ]);
    check(&planned, "tidy");
    let plan = planned["plan_id"].as_i64().unwrap().to_string();
    let applied = fixture.run_args(&["plan", "apply", &plan, "--message", "go"]);
    check(&applied, "go");
    let reverted = fixture.run_args(&["plan", "revert", &plan, "--message", "back"]);
    check(&reverted, "back");

    let planned = agent(
        &fixture,
        &[],
        "plan_organization",
        json!({"scheme":"documents","message":"agent tidy"}),
    );
    check(&planned, "agent tidy");
}

// IFACE-037 -----------------------------------------------------------------

#[test]
fn caller_mode_tasks_need_content() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a note").unwrap();
    fixture.run("index");
    for (name, arguments) in [
        ("summarize_file", json!({"file_id":1,"model":"caller"})),
        ("tag_file", json!({"file_id":1,"model":"caller"})),
        ("classify_file", json!({"file_id":1,"model":"caller"})),
        ("annotate_files", json!({"model":"caller"})),
        ("standardize_tags", json!({"model":"caller"})),
    ] {
        // Annotate is the power to run a model, not to receive content.
        let text = refused(&fixture, &["--allow-annotate"], name, arguments.clone());
        assert!(
            text.contains(&format!("`{name}` needs --allow-content")),
            "{text}"
        );
        agent(&fixture, &["--allow-content"], name, arguments);
    }
}

#[test]
fn the_folder_allowance_holds_for_any_spelling_of_the_root() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a note").unwrap();
    fixture.run("index");
    let root = fixture.0.join("root");
    let mut spellings = vec![
        format!("{}{}", root.display(), std::path::MAIN_SEPARATOR),
        root.join(".").display().to_string(),
        root.join("..").join("root").display().to_string(),
    ];
    if cfg!(windows) {
        spellings.push(root.display().to_string().to_uppercase());
    }
    for spelling in spellings {
        let mut server = fixture
            .plain_command()
            .arg("--json")
            .env("FILEPNT_HOME", fixture.config_dir())
            .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
            .arg("--root")
            .arg(&spelling)
            .arg("--db")
            .arg(fixture.0.join("inventory.sqlite3"))
            .args(["mcp", "--allow-content"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            server.stdin.take().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"read_file","arguments":{"file_id":1}}})
        )
        .unwrap();
        let output = server.wait_with_output().unwrap();
        assert!(output.status.success(), "{spelling}: {output:?}");
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (failed, text) = tool_text(&reply);
        assert!(!failed, "{spelling}: {text}");
        assert!(text.contains("a note"), "{spelling}: {text}");
    }
}

// MCP-002 -------------------------------------------------------------------

fn tables(path: &Path) -> Vec<String> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut statement = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap()
}

#[test]
fn an_agent_adds_no_table_to_an_existing_private_store() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("diary")).unwrap();
    fs::create_dir(fixture.path("diary/.filepnt-private")).unwrap();
    fs::write(fixture.path("diary/day.txt"), "a day").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = yes\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run_args(&["index", "--recursive"]);
    // The person's run with a private model makes the store.
    let output = fixture
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "fake",
            "--recursive",
            "--tasks",
            "summarize",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let store = fixture.path("diary/.filepnt-private/annotations.sqlite3");
    assert!(store.is_file());
    let db = rusqlite::Connection::open(&store).unwrap();
    db.execute_batch("DROP TABLE tag_vocabulary_person;")
        .unwrap();
    drop(db);
    let before = tables(&store);
    assert!(!before.contains(&"tag_vocabulary_person".to_owned()));
    for (name, arguments) in [
        ("standardize_tags", json!({"model":"caller"})),
        ("list_files", json!({})),
        ("search", json!({"text":"day"})),
        (
            "annotate_files",
            json!({"model":"caller","tasks":"summarize","recursive":true}),
        ),
    ] {
        fixture.mcp_response(&["--allow-content"], name, arguments);
        assert_eq!(tables(&store), before, "{name} changed the store's schema");
    }
    // The person's next run restores it.
    fixture
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "fake",
            "--recursive",
            "--tasks",
            "summarize",
        ])
        .output()
        .unwrap();
    assert!(tables(&store).contains(&"tag_vocabulary_person".to_owned()));
}

#[test]
fn standardize_tags_skips_a_storeless_private_folder_and_maps_the_rest() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "garden notes").unwrap();
    fs::create_dir(fixture.path("diary")).unwrap();
    fs::create_dir(fixture.path("diary/.filepnt-private")).unwrap();
    fs::write(fixture.path("diary/day.txt"), "a day").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let files = fixture.run("file list");
    let id = files["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "a.txt")
        .unwrap()["file_id"]
        .as_i64()
        .unwrap();
    let revision = agent(
        &fixture,
        &["--allow-content"],
        "read_file",
        json!({"file_id":id}),
    )["revision"]
        .clone();
    agent(
        &fixture,
        &["--allow-content"],
        "set_annotation",
        json!({"file_id":id,"annotation":{"revision":revision,"model":"m","tags":["gardening"]}}),
    );
    let prepared = agent(
        &fixture,
        &["--allow-content"],
        "standardize_tags",
        json!({"model":"caller"}),
    );
    assert_eq!(prepared["status"], "prepared", "{prepared}");
    assert_eq!(
        prepared["context"]["tags"],
        json!(["gardening"]),
        "{prepared}"
    );
    let submitted = agent(
        &fixture,
        &["--allow-content"],
        "submit_task",
        json!({"task":"standardize_tags","revision":prepared["revision"],"model":"m",
            "result":{"mapping":{"gardening":"Garden"}}}),
    );
    assert_eq!(submitted["status"], "recorded", "{submitted}");
    let row = agent(
        &fixture,
        &["--allow-content"],
        "list_files",
        json!({"fields":["path","standardized_tags"]}),
    );
    let row = row["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "a.txt")
        .unwrap()
        .clone();
    assert_eq!(row["standardized_tags"], json!(["Garden"]), "{row}");
    assert!(
        !fixture
            .path("diary/.filepnt-private/annotations.sqlite3")
            .exists()
    );
}

/// An inventory an earlier filepnt made: one table this version adds is gone.
fn needing_upgrade() -> Fixture {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fixture.run("index");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute_batch("DROP TABLE content_checked;").unwrap();
    fixture
}

#[test]
fn every_call_on_an_inventory_needing_an_upgrade_gets_the_one_sentence() {
    let fixture = needing_upgrade();
    let all = [
        "--allow-content",
        "--allow-annotate",
        "--allow-prune",
        "--allow-apply",
        "--allow-schedule",
        "--allow-env-names",
    ];
    let listed = session(
        &fixture,
        &all,
        &[json!({"jsonrpc":"2.0","id":0,"method":"tools/list"})],
    );
    let names: Vec<String> = listed[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    let mut requests = Vec::new();
    for (index, name) in names.iter().enumerate() {
        for arguments in [
            json!({"bogus":1}),
            json!({"limit":"many","file_id":-1}),
            json!([]),
        ] {
            requests.push(
                json!({"jsonrpc":"2.0","id":requests.len() + 1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}}),
            );
        }
        let _ = index;
    }
    let replies = session(&fixture, &all, &requests);
    assert_eq!(replies.len(), requests.len());
    for (request, reply) in requests.iter().zip(&replies) {
        let (failed, text) = tool_text(reply);
        assert!(failed, "{request}: {text}");
        assert_eq!(
            text, "filepnt cannot serve this folder yet; run `filepnt index` first",
            "{request}"
        );
    }
    // The person's index upgrades it, and the agent's calls then work.
    fixture.run("index");
    agent(&fixture, &[], "status", json!({}));
}

#[test]
fn the_upgrade_check_works_on_a_database_it_cannot_write() {
    let fixture = needing_upgrade();
    let database = fixture.0.join("inventory.sqlite3");
    let before = fs::read(&database).unwrap();
    let mut permissions = fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&database, permissions.clone()).unwrap();
    let response = fixture.mcp_response(&[], "status", json!({}));
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&database, permissions).unwrap();
    let (failed, text) = tool_text(&response);
    assert!(failed, "{text}");
    assert!(text.ends_with("run `filepnt index` first"), "{text}");
    assert_eq!(fs::read(&database).unwrap(), before);
}
