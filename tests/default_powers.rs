//! MCP-004: powers are on by default, except where privacy is the point.
//! Organizing, pruning, scheduling, an agent's own annotations and spending
//! on a registered model need no flag and no allowance; file content, image
//! samples and dotenv variable names still need the person's grant. The
//! person narrows with `--deny-POWER` at launch or `config set --deny`, and
//! sets a token budget no agent can raise. A power a folder withholds never
//! stops the server.

mod common;

use std::{fs, sync::atomic::Ordering};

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

fn result(response: &Value) -> Value {
    assert!(!is_error(response), "{response}");
    serde_json::from_str(&text(response)).unwrap()
}

/// A folder the person indexed and set nothing for.
fn fresh() -> Fixture {
    let fixture = Fixture::without_allowance();
    fixture.write_config("");
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(fixture.path(name), format!("synthetic {name}")).unwrap();
    }
    fixture.run("index");
    fixture
}

fn root(fixture: &Fixture) -> std::path::PathBuf {
    fixture.0.join("root")
}

#[test]
fn a_fresh_registration_organizes_prunes_schedules_and_annotates_without_a_grant() {
    let fixture = fresh();
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let answers = fixture.unpinned(
        &root(&fixture),
        &[],
        &[
            ("plan_organization", json!({"scheme":"documents"})),
            ("apply_plan", json!({"plan_id":1})),
            ("prune", json!({"keep_days":1,"confirm":true})),
            ("add_job", json!({"minutes":60})),
            (
                "set_annotation",
                json!({"file_id":1,"annotation":{"summary":"Agent","model":"m","revision":revision}}),
            ),
            ("read_file", json!({"file_id":1})),
        ],
    );
    for answer in &answers[..5] {
        assert!(!is_error(answer), "{answer}");
    }
    // File text still needs the person's grant, and the refusal says how.
    assert!(is_error(&answers[5]), "{}", answers[5]);
    assert!(
        text(&answers[5]).contains("--allow-content"),
        "{}",
        answers[5]
    );
    assert!(!text(&answers[5]).contains("synthetic"), "{}", answers[5]);
}

#[test]
fn instructions_say_which_powers_are_on_and_which_are_withheld() {
    let fixture = fresh();
    let answers = fixture.unpinned_raw(
        &root(&fixture),
        &["--allow-content"],
        &[json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}}})],
        |_| {},
    );
    let said = answers[0]["result"]["instructions"].as_str().unwrap();
    for on in ["apply", "prune", "schedule", "annotate"] {
        assert!(said.contains(&format!("--allow-{on} (on)")), "{said}");
    }
    // Granted at launch but not allowed for this folder: withheld, naming
    // the line the person runs, and the server still started.
    assert!(said.contains("--allow-content (withheld"), "{said}");
    assert!(said.contains("filepnt config set"), "{said}");
    assert!(said.contains("--allow-env-names (withheld"), "{said}");
}

#[test]
fn the_person_denies_a_default_power_at_launch_or_for_a_folder() {
    let fixture = fresh();
    // Each run makes the next plan, so plan n is the one to apply.
    let plan = |flags: &[&str], id: i64| {
        fixture.unpinned(
            &root(&fixture),
            flags,
            &[
                ("plan_organization", json!({"scheme":"documents"})),
                ("apply_plan", json!({"plan_id":id})),
            ],
        )
    };
    let denied = plan(&["--deny-apply"], 1);
    assert!(!is_error(&denied[0]), "{}", denied[0]);
    assert!(is_error(&denied[1]), "{}", denied[1]);
    assert!(text(&denied[1]).contains("--deny-apply"), "{}", denied[1]);
    // `--allow-apply` for a power already on changes nothing.
    let allowed = plan(&["--allow-apply"], 2);
    assert!(!is_error(&allowed[1]), "{}", allowed[1]);

    // At a terminal, for this folder: no typed confirmation to narrow.
    let set = fixture.run_args(&[
        "config",
        "set",
        root(&fixture).to_str().unwrap(),
        "--deny",
        "apply,spend",
    ]);
    assert_eq!(set["deny"], json!(["apply", "spend"]), "{set}");
    let answers = fixture.unpinned(
        &root(&fixture),
        &["--allow-apply"],
        &[
            ("revert_plan", json!({"plan_id":2})),
            ("apply_plan", json!({"plan_id":3})),
            ("annotate_files", json!({"model":"fake","confirm":true})),
        ],
    );
    assert!(!is_error(&answers[0]), "{}", answers[0]);
    for answer in &answers[1..] {
        assert!(is_error(answer), "{answer}");
        assert!(
            text(answer).contains("filepnt config set") && text(answer).contains("--deny none"),
            "{answer}"
        );
    }
}

#[test]
fn spending_is_on_with_a_confirmation_and_the_persons_budget_as_its_ceiling() {
    let fixture = fresh();
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    let annotate = |flags: &[&str], arguments: Value| {
        fixture.unpinned(&root(&fixture), flags, &[("annotate_files", arguments)])[0].clone()
    };
    let controls = fixture.config_dir().join("mcp-model-controls");
    fs::write(&controls, b"P").unwrap();
    let paused = annotate(
        &[],
        json!({"model":"fake","tasks":"summarize","confirm":true}),
    );
    assert!(is_error(&paused), "{paused}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    fs::write(controls, b"PU").unwrap();
    // Each spend says so: without confirm nothing is sent.
    let unconfirmed = annotate(&[], json!({"model":"fake","tasks":"summarize"}));
    assert!(is_error(&unconfirmed), "{unconfirmed}");
    assert!(text(&unconfirmed).contains("confirm"), "{unconfirmed}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // `--deny-spend` turns it off.
    let denied = annotate(
        &["--deny-spend"],
        json!({"model":"fake","tasks":"summarize","confirm":true}),
    );
    assert!(is_error(&denied), "{denied}");
    assert!(text(&denied).contains("--deny-spend"), "{denied}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // The person's budget is a ceiling the agent's own cannot raise: 100
    // tokens a file, so a budget of 150 stops after the second.
    let set = fixture.run_args(&[
        "config",
        "set",
        root(&fixture).to_str().unwrap(),
        "--budget-tokens",
        "150",
    ]);
    assert_eq!(set["budget_tokens"], 150, "{set}");
    let ran = result(&annotate(
        &[],
        json!({"model":"fake","tasks":"summarize","confirm":true,"budget_tokens":100000}),
    ));
    assert_eq!(ran["budget_reached"], true, "{ran}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_pinned_server_withholds_a_power_its_folder_does_not_allow_instead_of_stopping() {
    let fixture = fresh();
    let response = fixture.mcp_response(&["--allow-content"], "read_file", json!({"file_id":1}));
    assert!(is_error(&response), "{response}");
    assert!(
        text(&response).contains("filepnt config set")
            && text(&response).contains("--allow content"),
        "{response}"
    );
    // And it still serves what needs no grant.
    let listed = fixture.mcp_response(&["--allow-content"], "list_files", json!({}));
    assert_eq!(result(&listed)["items"].as_array().unwrap().len(), 3);
}

#[test]
fn lifting_a_denial_or_raising_a_budget_asks_the_person_at_a_terminal() {
    let fixture = fresh();
    let folder = root(&fixture);
    fixture.run_args(&[
        "config",
        "set",
        folder.to_str().unwrap(),
        "--deny",
        "apply",
        "--budget-tokens",
        "100",
    ]);
    let before = fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap();
    // From a script, neither loosening is made: each needs the typed name.
    for loosen in [["--deny", "none"], ["--budget-tokens", "200"]] {
        let mut command = fixture.plain_command();
        command
            .arg("--json")
            .env("FILEPNT_HOME", fixture.config_dir())
            .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
            .args(["config", "set"])
            .arg(&folder)
            .args(loosen)
            .stdin(std::process::Stdio::null());
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{loosen:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("interactive terminal"),
            "{output:?}"
        );
    }
    assert_eq!(
        fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap(),
        before
    );
}
