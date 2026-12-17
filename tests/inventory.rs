// These tests stand a fixture folder in for the OS config folder, so they
// need the test seam: run them with `--features test-trust`. The seam-free
// checks are in tests/seam_free.rs.
#![cfg(feature = "test-trust")]

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::Ordering,
};

use serde_json::{Value, json};

mod common;
use common::*;

#[test]
fn default_database_is_shared_across_roots_and_keeps_inventories_scoped() {
    let fixture = Fixture::new();
    let data = fixture.0.join("user-data");
    let primary = fixture.0.join("root");
    let secondary = fixture.0.join("another-root");
    fs::create_dir(&secondary).unwrap();
    fs::write(primary.join("one.txt"), "one").unwrap();
    fs::write(secondary.join("two.txt"), "two").unwrap();
    let run = |root: &Path, subcommand: &str| -> Value {
        let output = json_command()
            .home_in("LOCALAPPDATA", &data)
            .home_in("HOME", &data)
            .home_in("XDG_DATA_HOME", &data)
            .home_in("APPDATA", &data)
            .home_in("XDG_CONFIG_HOME", &data)
            .args(subcommand.split(' '))
            .arg(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        serde_json::from_slice(&output.stdout).unwrap()
    };
    run(&primary, "index");
    run(&secondary, "index");
    let database = if cfg!(windows) {
        "filepnt/inventory.sqlite3"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/filepnt/inventory.sqlite3"
    } else {
        "filepnt/inventory.sqlite3"
    };
    assert!(data.join(database).is_file());
    for (root, filename) in [(&primary, "one.txt"), (&secondary, "two.txt")] {
        let files = run(root, "file list");
        assert_eq!(files["items"].as_array().unwrap().len(), 1);
        assert_eq!(files["items"][0]["path"], filename);
    }
}

#[test]
fn photo_presets_move_and_restore_the_original_path() {
    let fixture = Fixture::new();
    let photo = exif_fixture();
    fs::write(fixture.path("photo.tiff"), &photo).unwrap();
    let camera = fixture.run_args(&["organization", "plan", "--scheme", "photo-camera"]);
    assert_eq!(
        Path::new(camera["items"][0]["target"].as_str().unwrap()),
        Path::new("Maker/Model/2024/03/19/photo.tiff")
    );
    let date = fixture.run_args(&["organization", "plan", "--scheme", "photo-date"]);
    assert_eq!(
        Path::new(date["items"][0]["target"].as_str().unwrap()),
        Path::new("2024/03/19/Maker/Model/photo.tiff")
    );
    let plan = date["plan_id"].as_i64().unwrap().to_string();
    assert_eq!(
        fixture.run_args(&["plan", "apply", &plan])["status"],
        "applied"
    );
    assert!(!fixture.path("photo.tiff").exists());
    assert_eq!(
        fs::read(fixture.path("2024/03/19/Maker/Model/photo.tiff")).unwrap(),
        photo
    );
    let reverted = fixture.run_args(&["plan", "revert", &plan]);
    // Reverting plans the reversal; nothing moves until it is applied.
    assert!(
        reverted["note"]
            .as_str()
            .unwrap()
            .starts_with("nothing has moved yet"),
        "{reverted}"
    );
    let undo = reverted["plan_id"].as_i64().unwrap().to_string();
    assert_eq!(
        fixture.run_args(&["plan", "apply", &undo])["status"],
        "applied"
    );
    assert_eq!(fs::read(fixture.path("photo.tiff")).unwrap(), photo);
}

/// An organize move takes the file's record with it in the same step: the
/// file is shown annotated at its new path before any scan (AUG-007).
#[test]
fn a_planned_move_takes_the_files_record_with_it() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.tiff"), exif_fixture()).unwrap();
    fixture.run("index");
    let id = fixture.run_args(&["file", "list"])["items"][0]["file_id"].to_string();
    let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
    set_by_hand(
        &fixture,
        &id,
        json!({"summary":"Mine, moved.","model":"s","revision":revision}),
    );
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "photo-date"]);
    let plan_id = plan["plan_id"].as_i64().unwrap().to_string();
    assert_eq!(
        fixture.run_args(&["plan", "apply", &plan_id])["status"],
        "applied"
    );
    let files = fixture.run_args(&["file", "list", "--fields", "path,annotation_status,summary"]);
    let item = &files["items"][0];
    assert_eq!(
        item["path"].as_str().unwrap().replace('\\', "/"),
        "2024/03/19/Maker/Model/photo.tiff",
        "{files}"
    );
    assert_eq!(item["annotation_status"], "current", "{files}");
    assert_eq!(item["summary"], "Mine, moved.", "{files}");
}

#[test]
fn changed_and_occupied_move_destinations_are_rejected() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "initial").unwrap();
    let plan = fixture.run_args(&[
        "organization",
        "plan",
        "--scheme",
        "documents",
        "--order",
        "extension",
    ]);
    let id = plan["plan_id"].as_i64().unwrap().to_string();
    fs::write(fixture.path("sample.txt"), "changed").unwrap();
    assert!(
        !fixture
            .command()
            .args(["plan", "apply", &id])
            .output()
            .unwrap()
            .status
            .success()
    );
    let plan = fixture.run_args(&[
        "organization",
        "plan",
        "--scheme",
        "documents",
        "--order",
        "extension",
    ]);
    let id = plan["plan_id"].as_i64().unwrap().to_string();
    fs::create_dir(fixture.path("txt")).unwrap();
    fs::write(fixture.path("txt/sample.txt"), "occupied").unwrap();
    assert!(
        !fixture
            .command()
            .args(["plan", "apply", &id])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(fixture.path("txt/sample.txt")).unwrap(),
        "occupied"
    );
}

#[test]
fn next_apply_reconciles_a_rename_that_preceded_its_database_commit() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "content").unwrap();
    let plan = fixture.run_args(&[
        "organization",
        "plan",
        "--scheme",
        "documents",
        "--order",
        "extension",
    ]);
    let id = plan["plan_id"].as_i64().unwrap();
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute("UPDATE plans SET status='applying' WHERE id=?1", [id])
        .unwrap();
    db.execute("UPDATE moves SET status='intent' WHERE plan=?1", [id])
        .unwrap();
    fs::create_dir(fixture.path("txt")).unwrap();
    fs::rename(fixture.path("sample.txt"), fixture.path("txt/sample.txt")).unwrap();
    assert_eq!(
        fixture.run_args(&["plan", "apply", &id.to_string()])["counts"]["moved"],
        1
    );
    assert_eq!(fixture.run("event list")["items"][0]["actor"], "recovery");
}

#[test]
fn scheduled_deltas_use_the_previous_job_run_even_after_manual_scans() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "baseline").unwrap();
    fixture.run("index");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO jobs(id,root,cadence,status) SELECT 'test-job',root,60,'installed' FROM files",
        [],
    )
    .unwrap();
    assert_eq!(
        fixture.run_args(&["job", "run", "test-job"])["changes"]["job_added"],
        1
    );
    fs::write(fixture.path("sample.txt"), "changed after job").unwrap();
    fixture.run("index");
    assert_eq!(
        fixture.run_args(&["job", "run", "test-job"])["changes"]["job_modified"],
        1
    );
    assert_eq!(
        fixture.run_args(&["job", "run", "test-job"])["changes"],
        json!({})
    );
}

#[test]
fn external_rename_preserves_file_identity_and_sensitive_classification() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".env"), "TOKEN=fixture-value").unwrap();
    fixture.run("index");
    let original = fixture.run("file list")["items"][0]["file_id"].clone();
    fs::rename(fixture.path(".env"), fixture.path("renamed.txt")).unwrap();
    fixture.run("index");
    let inventory = fixture.run("file list");
    assert_eq!(inventory["items"][0]["file_id"], original);
    assert_eq!(inventory["items"][0]["metadata"]["sensitive"], true);
    assert!(
        fixture.run("event list")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "external_move" && event["before"]["path"] == ".env")
    );
}

#[test]
fn background_mcp_scan_has_a_pollable_ledger_run() {
    let fixture = Fixture::new();
    fixture.ensure_inventory();
    fs::write(fixture.path("a.txt"), "test").unwrap();
    let mut process = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,
        "method":"tools/call","params":{"name":"start_index"}})
    )
    .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    let receipt: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let run = receipt["run_id"].as_i64().unwrap().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let status = fixture.run_args(&["run", "show", &run]);
        if status["status"] == "completed" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fixture.run("file list")["items"][0]["path"], "a.txt");
}

#[test]
fn office_extractor_reassembles_xml_text_before_secret_detection() {
    let fixture = Fixture::new();
    let doc = fs::File::create(fixture.path("document.docx")).unwrap();
    let mut doc = zip::ZipWriter::new(doc);
    doc.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    doc.write_all(br#"<w:p><w:r><w:t>API_</w:t><w:t>KEY&#61;fixture_value</w:t></w:r></w:p>"#)
        .unwrap();
    doc.finish().unwrap();
    fixture.run("index");
    let id = fixture.run("file list")["items"][0]["file_id"]
        .as_i64()
        .unwrap()
        .to_string();
    let read = fixture.run_args(&["file", "read", &id]);
    assert_eq!(read["status"], "sensitive");
    assert!(read["text"].is_null());
}

#[test]
fn annotations_bind_to_a_revision_and_secret_text_never_leaves_extraction() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "hello world").unwrap();
    fixture.run("index");
    let id = fixture.run("file list")["items"][0]["file_id"]
        .as_i64()
        .unwrap()
        .to_string();
    let read = fixture.run_args(&["file", "read", &id, "--limit", "5"]);
    assert_eq!(read["text"], "hello");
    // Text pages like lists: start at an offset, continue with the cursor.
    let cursor = read["next_cursor"].as_str().unwrap();
    let rest = fixture.run_args(&["file", "read", &id, "--limit", "5", "--cursor", cursor]);
    assert_eq!(rest["text"], " worl");
    let started = fixture.run_args(&["file", "read", &id, "--offset", "6", "--limit", "20"]);
    assert_eq!(started["text"], "world");
    assert!(started["next_cursor"].is_null(), "{started}");
    let both = fixture
        .command()
        .args(["file", "read", &id, "--offset", "1", "--cursor", cursor])
        .output()
        .unwrap();
    assert_eq!(both.status.code(), Some(2), "{both:?}");
    let mut annotate = fixture
        .command()
        .args(["annotation", "set", &id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        annotate.stdin.take().unwrap(),
        "{}",
        json!({"summary":"Small greeting","tags":["greeting"],
        "sexual_content":false,"model":"synthetic","revision":read["revision"]})
    )
    .unwrap();
    assert!(annotate.wait_with_output().unwrap().status.success());
    assert_eq!(
        fixture.run_args(&["file", "read", &id])["annotation"]["summary"],
        "Small greeting"
    );
    fs::write(fixture.path("a.txt"), "ordinary replacement").unwrap();
    assert!(fixture.run_args(&["file", "read", &id])["annotation"].is_null());
    fs::write(fixture.path("a.txt"), "api_key=synthetic-redaction-test").unwrap();
    let secret = fixture.run_args(&["file", "read", &id]);
    assert_eq!(secret["status"], "sensitive");
    assert!(!secret.to_string().contains("synthetic-redaction-test"));
    fixture.run("index");
    assert_eq!(
        fixture.run("file list")["items"][0]["metadata"]["sensitive"],
        true
    );
}

#[test]
fn records_changes_without_skipping_siblings_of_git_worktree_marker() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".git"), "gitdir: ignored").unwrap();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    assert_eq!(fixture.run("index")["files"], 2);
    assert_eq!(
        fixture.run("file list")["items"].as_array().unwrap().len(),
        2
    );

    fs::write(fixture.path("a.txt"), "longer").unwrap();
    fs::remove_file(fixture.path("b.txt")).unwrap();
    let run = fixture.run("index")["run_id"].clone();
    let events = fixture.run("event list")["items"].clone();
    let changes: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["run_id"] == run)
        .filter_map(|entry| entry["path"].as_str().map(|path| (path, &entry["kind"])))
        .collect();
    assert!(changes.contains(&("a.txt", &json!("modified"))));
    assert!(changes.contains(&("b.txt", &json!("missing"))));
}

#[test]
fn mcp_scan_appears_in_cli_history() {
    let fixture = Fixture::new();
    fixture.ensure_inventory();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    let mut process = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    for message in [
        json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{
                "name":"filepnt-test","version":"1"
            }
        }}),
        json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"}),
        json!({"jsonrpc":"2.0", "id":3, "method":"tools/call", "params":{"name":"index"}}),
    ] {
        writeln!(input, "{message}").unwrap();
    }
    drop(input);
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "filepnt");
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "index");
    assert!(replies[2]["result"]["isError"].is_null());
    let events = fixture.run("event list")["items"].clone();
    assert_eq!(events[0]["actor"], "mcp:filepnt-test");
    assert_eq!(events[0]["kind"], "scan_completed");
}

#[test]
fn standardization_groups_freeform_tags_and_new_tags_remain_independent() {
    let fixture = Fixture::new();
    let assign = |name: &str, tag: &str| {
        fs::write(fixture.path(name), format!("synthetic document {name}")).unwrap();
        fixture.run("index");
        let files = fixture.run("file list");
        let id = files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()["file_id"]
            .as_i64()
            .unwrap()
            .to_string();
        let prepared = fixture.run_args(&["file", "tag", &id, "--model", "caller"]);
        let output = fixture.submit(
            &["task", "submit", &id, "--task", "tag"],
            &json!({
                "revision":prepared["revision"],"model":"synthetic","result":{"tags":[tag]}
            }),
        );
        assert!(output.status.success(), "{:?}", output);
    };
    assign("a.txt", "invoice");
    assign("b.txt", "invoices");
    let prepared = fixture.run_args(&["tag", "standardize", "--model", "caller"]);
    assert_eq!(prepared["context"]["tags"], json!(["invoice", "invoices"]));
    let prepared_prompt = prepared["prompt"].clone();
    // Empty lists are left out of results (convention 7.6).
    assert!(prepared["context"]["labels"].is_null());
    let mapping = json!({"revision":prepared["revision"],"model":"caller-model",
        "result":{"mapping":{"invoice":"billing","invoices":"billing"}}});
    let output = fixture.submit(&["task", "submit", "--task", "standardize_tags"], &mapping);
    assert!(output.status.success(), "{:?}", output);
    let files = fixture.run("file list");
    for (file, original) in files["items"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["invoice", "invoices"])
    {
        let annotation = &file["annotation"]["data"];
        assert_eq!(annotation["tags"], json!([original]));
        assert_eq!(annotation["standardized_tags"], json!(["billing"]));
    }

    // Only new tags are sent next time, with the labels already in use.
    assign("c.txt", "new topic");
    assert!(
        !fixture
            .submit(&["task", "submit", "--task", "standardize_tags"], &mapping)
            .status
            .success()
    );
    let files = fixture.run("file list");
    assert!(files["items"][2]["annotation"]["data"]["standardized_tags"].is_null());
    let prepared = fixture.run_args(&["tag", "standardize", "--model", "caller"]);
    assert_eq!(prepared["context"]["tags"], json!(["new topic"]));
    assert_eq!(prepared["context"]["labels"], json!(["billing"]));
    let output = fixture.submit(
        &["task", "submit", "--task", "standardize_tags"],
        &json!({"revision":prepared["revision"],"model":"caller-model","result":{"mapping":{"new topic":"topics"}}}),
    );
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        fixture.run_args(&["search", "--label", "Topics"])["items"][0]["path"],
        "c.txt"
    );
    assert_eq!(
        fixture.run_args(&["tag", "standardize", "--model", "caller"])["status"],
        "current"
    );
    // The mapping's event records the reported model and that the caller ran it.
    let events = fixture.run("event list");
    let standardized = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "tags_standardized")
        .unwrap();
    assert_eq!(standardized["after"]["model"], "caller-model");
    assert_eq!(standardized["after"]["profile"], "caller");

    // The fixed set of tasks, and each one's prompt and schema (convention 13.1).
    let listed: Vec<Value> = fixture.run("task list")["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["task"].clone())
        .collect();
    assert_eq!(
        listed,
        [
            json!("summarize"),
            json!("tag"),
            json!("classify"),
            json!("standardize_tags")
        ]
    );
    let shown = fixture.run_args(&["task", "show", "standardize_tags"]);
    assert_eq!(shown["output_schema"]["required"], json!(["mapping"]));
    assert_eq!(shown["prompt"], prepared_prompt);
    let combined = fixture.run_args(&["task", "show", "tag,summarize"]);
    assert_eq!(
        combined["output_schema"]["required"],
        json!(["summary", "tags"])
    );
    assert!(
        !fixture
            .command()
            .args(["task", "show", "translate"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::create_dir(fixture.path(".filepnt-private")).unwrap();
    assert!(fixture.run("file list")["items"][0]["annotation"].is_null());
}

#[test]
fn protected_model_calls_require_a_registered_private_profile() {
    let fixture = Fixture::new();
    let data = fixture.0.join("registry-data");
    let command = || {
        let mut command = json_command();
        command
            .home_in("LOCALAPPDATA", &data)
            .home_in("HOME", &data)
            .home_in("XDG_DATA_HOME", &data)
            .env("FILEPNT_HOME", &data);
        command
    };
    let file = fixture.path("protected.txt");
    fs::write(&file, "protected synthetic document").unwrap();
    fs::create_dir(fixture.path(".filepnt-private")).unwrap();
    let summarize = || {
        command()
            .arg("--db")
            .arg(fixture.0.join("inventory.sqlite3"))
            .args(["file", "summarize"])
            .arg(&file)
            .args(["--model", "test-profile"])
            .output()
            .unwrap()
    };
    let missing = summarize();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("is not registered"));

    let configure_at = |endpoint: &str, private| {
        let mut process = command();
        process.args([
            "config",
            "set",
            "test-profile",
            "--endpoint",
            endpoint,
            "--model",
            "test-model",
            "--key-env",
            "TEST_MODEL_KEY",
        ]);
        if private {
            process.arg("--private");
        }
        process.output().unwrap()
    };
    for remote in [
        "http://example.com:8000/v1",
        "https://127.0.0.1:8000/v1",
        "http://localhost:8000/v1",
        "http://127.0.0.1/v1",
    ] {
        let output = configure_at(remote, true);
        assert!(!output.status.success(), "{remote} should be rejected");
        assert!(String::from_utf8_lossy(&output.stderr).contains("loopback"));
    }
    // Granting private access needs a person at a terminal; a harness has none.
    let refused = configure_at("http://127.0.0.1:18000/v1/", true);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("interactive terminal"));
    let output = configure_at("http://127.0.0.1:18000/v1/", false);
    assert!(output.status.success(), "{:?}", output);
    let output = command().args(["model", "list"]).output().unwrap();
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        list["items"][0],
        json!({"name":"test-profile","endpoint":"http://127.0.0.1:18000/v1",
            "model_id":"test-model","key_env":"TEST_MODEL_KEY","private":false})
    );
    assert_eq!(list["trusted_registry"], false);
    let config = |extra: &[&str]| {
        command()
            .args(["config", "set", "test-profile"])
            .args(extra)
            .output()
            .unwrap()
    };
    // An existing profile changes only the fields given.
    let output = config(&["--model", "other-model"]);
    assert!(output.status.success(), "{:?}", output);
    let updated: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(updated["status"], "updated");
    assert_eq!(updated["endpoint"], "http://127.0.0.1:18000/v1");
    assert_eq!(updated["key_env"], "TEST_MODEL_KEY");
    assert_eq!(updated["model_id"], "other-model");
    let refused = config(&["--private"]);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("interactive terminal"));
    assert!(config(&["--public"]).status.success());
    assert!(!config(&["--private", "--public"]).status.success());
    let new = command().args(["config", "set", "fresh"]).output().unwrap();
    assert!(String::from_utf8_lossy(&new.stderr).contains("pass --endpoint and --model"));
    // The older `config --model NAME` form is gone; it names the new one.
    let older = command()
        .args([
            "config",
            "--model",
            "fresh",
            "--endpoint",
            "http://127.0.0.1:1/v1",
        ])
        .output()
        .unwrap();
    assert_eq!(older.status.code(), Some(2), "{older:?}");
    assert!(
        String::from_utf8_lossy(&older.stderr).contains("config set NAME"),
        "{older:?}"
    );
    assert!(
        !command()
            .arg("configure-model")
            .output()
            .unwrap()
            .status
            .success()
    );
    let denied = summarize();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("is not registered as private"));

    // A configuration written behind filepnt's back, in a location chosen
    // through FILEPNT_HOME, is never trusted with private documents.
    let file = data.join("config.ini");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("private = no"), "{text}");
    fs::write(&file, text.replace("private = no", "private = yes")).unwrap();
    let denied = summarize();
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr)
            .contains("operating system's per-user config folder")
    );

    let converter = command()
        .args(["config", "set", "pdftotext", "--path"])
        .arg(binary_path())
        .output()
        .unwrap();
    assert!(!converter.status.success());
    assert!(String::from_utf8_lossy(&converter.stderr).contains("interactive terminal"));
    let unmark = command()
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .args(["folder", "public"])
        .arg(fixture.path(""))
        .output()
        .unwrap();
    assert!(!unmark.status.success());
    assert!(String::from_utf8_lossy(&unmark.stderr).contains("interactive terminal"));
    assert!(fixture.path(".filepnt-private").is_dir());
    let output = command()
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .arg("agent")
        .arg(fixture.path(""))
        .args(["Summarize", "--model", "test-profile"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "freeform prompts are not accepted"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized command agent"));
}

#[test]
fn document_tasks_accept_a_file_path_and_use_its_parent_inventory() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("nested")).unwrap();
    let file = fixture.path("nested/report notes.txt");
    fs::write(&file, "synthetic report").unwrap();
    let command = || {
        let mut command = json_command();
        command.arg("--db").arg(fixture.0.join("inventory.sqlite3"));
        command
    };
    let missing = command()
        .args(["file", "summarize"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--model"));
    let output = command()
        .args(["file", "summarize"])
        .arg(&file)
        .args(["--model", "caller"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let prepared: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(prepared["context"]["excerpt"], "synthetic report");
    let mut submit = command()
        .args(["task", "submit"])
        .arg(&file)
        .args(["--task", "summarize"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        submit.stdin.take().unwrap(),
        "{}",
        json!({
            "revision":prepared["revision"],"model":"synthetic-model",
            "result":{"summary":"Synthetic report"}
        })
    )
    .unwrap();
    let output = submit.wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    let saved: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(saved["annotation"]["summary"], "Synthetic report");

    fs::create_dir(fixture.path(".filepnt-private")).unwrap();
    let output = command()
        .args(["file", "tag"])
        .arg(&file)
        .args(["--model", "caller"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let protected: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        protected,
        json!({"status":"private","file_id":prepared["file_id"]})
    );
}

#[test]
fn document_tasks_refresh_top_level_by_default_and_can_skip_or_recurse() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("nested")).unwrap();
    fs::write(fixture.path("document.txt"), "top-level document").unwrap();
    fs::write(fixture.path("nested/original.txt"), "previously indexed").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let files = fixture.run("file list");
    let id = |name: &str| {
        files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| {
                Path::new(file["path"].as_str().unwrap())
                    .file_name()
                    .unwrap()
                    == name
            })
            .unwrap()["file_id"]
            .as_i64()
            .unwrap()
            .to_string()
    };
    let top = id("document.txt");
    let nested = id("original.txt");

    fs::write(fixture.path("added.txt"), "new top-level file").unwrap();
    fs::write(fixture.path("nested/added.txt"), "new nested file").unwrap();
    let history = fixture.run("event list")["items"].clone();
    assert_eq!(
        fixture.run_args(&["file", "tag", &top, "--model", "caller", "--skip-indexing"])["status"],
        "prepared"
    );
    assert_eq!(fixture.run("event list")["items"], history);
    assert_eq!(
        fixture.run("file list")["items"].as_array().unwrap().len(),
        2
    );

    assert_eq!(
        fixture.run_args(&["file", "summarize", &top, "--model", "caller"])["status"],
        "prepared"
    );
    let files = fixture.run("file list");
    let files = files["items"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert!(
        files
            .iter()
            .any(|file| file["file_id"].as_i64().unwrap().to_string() == nested)
    );
    let denied = fixture
        .command()
        .args(["file", "classify", &nested, "--model", "caller"])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("--recursive"));

    assert_eq!(
        fixture.run_args(&[
            "file",
            "classify",
            &nested,
            "--model",
            "caller",
            "--recursive"
        ])["status"],
        "prepared"
    );
    assert_eq!(
        fixture.run("file list")["items"].as_array().unwrap().len(),
        4
    );
}

#[test]
fn document_tasks_are_available_by_default_and_merge_revision_bound_results() {
    let fixture = Fixture::new();
    fs::write(
        fixture.path("document.txt"),
        "synthetic winter coat project",
    )
    .unwrap();
    fixture.run("index");
    let prepared = fixture.run_args(&["file", "summarize", "1", "--model", "caller"]);
    assert_eq!(prepared["status"], "prepared");
    assert_eq!(
        prepared["context"]["excerpt"],
        "synthetic winter coat project"
    );
    assert_eq!(prepared["output_schema"]["required"], json!(["summary"]));
    let revision = prepared["revision"].as_str().unwrap();

    let mut process = fixture
        .command()
        .args(["mcp", "--allow-content"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    for (id, task, result) in [
        (1, "summarize", json!({"summary":"Winter coat project"})),
        (2, "tag", json!({"tags":["clothing"]})),
        (
            3,
            "classify",
            json!({"sexual_content":false,"private_info":true}),
        ),
        (4, "tag", json!({"summary":"invalid shape"})),
    ] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
                "name":"submit_task","arguments":{"file_id":1,"task":task,
                    "revision":revision,"model":"synthetic-model","result":result}
            }})
        )
        .unwrap();
    }
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
            "name":"tag_file","arguments":{"file_id":1,"model":"caller"}
        }})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
            "name":"tag_file","arguments":{"file_id":1}
        }})
    )
    .unwrap();
    drop(input);
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    let rows: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        rows[..3]
            .iter()
            .all(|row| row["result"]["isError"].is_null())
    );
    assert_eq!(rows[3]["result"]["isError"], true);
    let tag: Value =
        serde_json::from_str(rows[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(tag["status"], "prepared");
    assert_eq!(rows[5]["result"]["isError"], true);
    let annotation = &fixture.run("file list")["items"][0]["annotation"]["data"];
    assert_eq!(annotation["summary"], "Winter coat project");
    assert_eq!(annotation["tags"], json!(["clothing"]));
    assert_eq!(annotation["sexual_content"], false);
    assert_eq!(annotation["private_info"], true);

    // Once the person writes the annotation by hand, an agent's result for the
    // same revision is refused, and the person's text stays (13.8).
    let mut own = fixture
        .command()
        .args(["annotation", "set", "1"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        own.stdin.take().unwrap(),
        "{}",
        json!({"summary":"My own words","model":"person","revision":revision})
    )
    .unwrap();
    assert!(own.wait().unwrap().success());
    let refused = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":1,"task":"summarize","revision":revision,
            "model":"synthetic-model","result":{"summary":"Agent words"}}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("written by the person"),
        "{refused}"
    );
    assert_eq!(
        fixture.run("file list")["items"][0]["annotation"]["data"]["summary"],
        "My own words"
    );

    fs::create_dir(fixture.path(".filepnt-private")).unwrap();
    assert_eq!(
        fixture.run_args(&["file", "summarize", "1", "--model", "caller"]),
        json!({"status":"private","file_id":1})
    );
}

#[test]
fn protected_content_is_blocked_through_cli_and_mcp_from_a_parent_root() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("nested")).unwrap();
    fs::write(fixture.path("nested/document.txt"), "private fixture").unwrap();
    assert_eq!(
        fixture.run("index")["files"],
        0,
        "index is top-level by default"
    );
    assert_eq!(fixture.run("file list")["items"], json!([]));
    fixture.run_args(&["index", "--recursive"]);
    let files = fixture.run("file list");
    let id = files["items"][0]["file_id"].as_i64().unwrap();
    assert_eq!(
        fixture.run_args(&["file", "read", &id.to_string()])["text"],
        "private fixture"
    );

    for _ in 0..2 {
        let output = json_command()
            .args(["folder", "private"])
            .arg(fixture.path("nested"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!({"status":"private"})
        );
    }
    fs::write(
        fixture.path("nested/.filepnt-private/result.json"),
        "private answer",
    )
    .unwrap();
    assert_eq!(
        fixture.run_args(&["file", "read", &id.to_string()])["status"],
        "private"
    );
    assert_eq!(fixture.run_args(&["index", "--recursive"])["files"], 1);

    let mut process = fixture
        .command()
        .args(["mcp", "--allow-content"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"read_file","arguments":{"file_id":id}
        }})
    )
    .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let payload: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        payload,
        json!({"status":"private","file_id":id,"next_cursor":null})
    );
}

#[test]
fn inventory_respects_nested_gitignore_and_developer_defaults() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".gitignore"), "*.log\n!keep.log\n.env.local\n").unwrap();
    for directory in ["nested", "node_modules", ".venv", "target", "custom-env"] {
        fs::create_dir(fixture.path(directory)).unwrap();
        fs::write(fixture.path(&format!("{directory}/sample.txt")), "test").unwrap();
    }
    fs::write(fixture.path("custom-env/pyvenv.cfg"), "home = test").unwrap();
    // "target" is build output only beside a project marker; an ordinary
    // folder named "build" elsewhere is kept.
    fs::write(fixture.path("Cargo.toml"), "[package]").unwrap();
    fs::create_dir_all(fixture.path("photos/build")).unwrap();
    fs::write(fixture.path("photos/build/picture.txt"), "test").unwrap();
    fs::write(
        fixture.path("nested/.gitignore"),
        "!nested.log\nsample.txt\n",
    )
    .unwrap();
    for file in [
        "ignore.log",
        "keep.log",
        "nested/nested.log",
        ".env",
        ".env.local",
        ".npmrc",
    ] {
        fs::write(fixture.path(file), "TOKEN=fixture-secret").unwrap();
    }
    fixture.run_args(&["index", "--recursive"]);
    let inventory = fixture.run("file list");
    let files = inventory["items"].as_array().unwrap();
    assert_eq!(files.len(), 8, "{inventory}");
    assert!(inventory.to_string().contains("picture.txt"));
    assert!(!inventory.to_string().contains("target"));
    for file in files {
        let path = file["path"].as_str().unwrap();
        // Marked by name, or found holding a token when indexed (SAFE-008).
        assert_eq!(
            file["metadata"]["sensitive"],
            matches!(path, ".env" | ".npmrc" | "keep.log") || path.ends_with("nested.log"),
            "{path}"
        );
    }
    assert!(
        !fixture
            .run("event list")
            .to_string()
            .contains("fixture-secret")
    );
}

#[test]
fn dotenv_inspection_returns_only_names_even_for_ignored_files() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".gitignore"), ".env*\n").unwrap();
    fs::write(
        fixture.path(".env.local"),
        "export API_KEY = secret-value\nMULTILINE='line\nSECRET_VALUE=inside\nend'\nAPI_KEY=duplicate\n",
    ).unwrap();
    let output = fixture
        .command()
        .args(["env-names", ".env.local"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["names"], json!(["API_KEY", "MULTILINE"]));
    assert_eq!(result["sensitive"], true);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("secret-value"));
    let outside = fixture
        .command()
        .args(["env-names", "../.env"])
        .output()
        .unwrap();
    assert!(!outside.status.success());
}

#[test]
fn annotations_follow_the_file_into_every_inventory_that_contains_it() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("docs")).unwrap();
    let file = fixture.path("docs/notes.txt");
    fs::write(&file, "garden budget notes").unwrap();
    let docs = || {
        let mut command = json_command();
        command.arg("--db").arg(fixture.0.join("inventory.sqlite3"));
        command
    };
    let prepared: Value = serde_json::from_slice(
        &docs()
            .args(["file", "summarize"])
            .arg(&file)
            .args(["--model", "caller"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let mut save = docs()
        .args(["task", "submit"])
        .arg(&file)
        .args(["--task", "summarize"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        save.stdin.take().unwrap(),
        "{}",
        json!({"revision":prepared["revision"],"model":"synthetic","result":{"summary":"Garden budget."}})
    )
    .unwrap();
    assert!(save.wait_with_output().unwrap().status.success());
    assert!(
        !prepared["revision"]
            .as_str()
            .unwrap()
            .contains("SystemTime")
    );

    fixture.run_args(&["index", "--recursive"]);
    let files = fixture.run_args(&["file", "list", "--fields", "path,annotation_status,summary"]);
    assert_eq!(
        files["items"][0],
        json!({"file_id":files["items"][0]["file_id"],"path":Path::new("docs").join("notes.txt"),
            "annotation_status":"current","summary":"Garden budget."})
    );
}

#[test]
fn legacy_annotations_and_revisions_are_migrated() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "legacy content").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    // dev:ino:len:SECONDS.NANOS:hash -> the debug format earlier versions wrote.
    let parts: Vec<&str> = revision.split(':').collect();
    let (seconds, nanos) = parts[3].split_once('.').unwrap();
    let (seconds, nanos): (i128, i128) = (seconds.parse().unwrap(), nanos.parse().unwrap());
    let debug = if cfg!(windows) {
        format!(
            "SystemTime {{ intervals: {} }}",
            seconds * 10_000_000 + nanos / 100 + 116_444_736_000_000_000
        )
    } else {
        format!("SystemTime {{ tv_sec: {seconds}, tv_nsec: {nanos} }}")
    };
    let legacy = format!(
        "{}:{}:{}:{debug}:{}",
        parts[0], parts[1], parts[2], parts[4]
    );
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    // As stored: answers carry times in RFC 3339, the inventory nanoseconds.
    let metadata: Value = serde_json::from_str(
        &db.query_row("SELECT metadata FROM files LIMIT 1", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap(),
    )
    .unwrap();
    db.execute_batch(
        "DELETE FROM file_annotations;
        CREATE TABLE annotations (file INTEGER PRIMARY KEY, revision TEXT NOT NULL,
            data TEXT NOT NULL, recorded TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO annotations(file,revision,data) VALUES (1,?1,?2)",
        rusqlite::params![
            legacy,
            json!({"summary":"Old summary","tags":[],"sexual_content":"absent","model":"old",
                "standardized_tags":["x"],"observed":{"bytes":metadata["bytes"],
                "modified_ns":metadata["modified_ns"]}})
            .to_string()
        ],
    )
    .unwrap();
    drop(db);
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(read["annotation"]["summary"], "Old summary");
    assert_eq!(read["annotation"]["sexual_content"], false);
    assert!(read["annotation"]["standardized_tags"].is_null());
}

#[test]
fn batch_annotation_prepares_pending_files_and_skips_finished_ones() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first synthetic document").unwrap();
    fs::write(fixture.path("b.txt"), "second synthetic document").unwrap();
    let batch = fixture.run_args(&["file", "annotate", "--model", "caller"]);
    assert_eq!(batch["processed"], 2);
    // The call left tasks at its default, so the result names them.
    assert_eq!(batch["task"], "summarize,tag,classify");
    assert_eq!(
        batch["output_schema"]["required"],
        json!(["summary", "tags", "sexual_content", "private_info"])
    );
    let first = &batch["items"][0];
    assert_eq!(first["status"], "prepared");
    assert!(first.get("prompt").is_none());
    let output = fixture.submit(
        &["task", "submit", "1", "--task", "summarize,tag,classify"],
        &json!({"revision":first["revision"],"model":"synthetic","result":{
            "summary":"First document.","tags":["synthetic"],
            "sexual_content":false,"private_info":false}}),
    );
    assert!(output.status.success(), "{:?}", output);
    let pending = fixture.run_args(&["file", "annotate", "--model", "caller", "--pending"]);
    assert_eq!(pending["processed"], 1);
    assert_eq!(pending["items"][0]["file_id"], 2);
    let limited = fixture.mcp("annotate_files", json!({"model":"caller","limit":1}));
    assert_eq!(limited["processed"], 1);
    // The cursor is opaque and bound to its query (A11).
    let cursor = limited["next_cursor"].as_str().unwrap().to_owned();
    assert_ne!(cursor, "1");
    let rest = fixture.mcp(
        "annotate_files",
        json!({"model":"caller","limit":1,"cursor":cursor}),
    );
    assert_eq!(rest["items"][0]["file_id"], 2, "{rest}");
    let mut edited = cursor.clone();
    edited.replace_range(27..28, if cursor.ends_with('0') { "1" } else { "0" });
    for (tool, arguments) in [
        (
            "annotate_files",
            json!({"model":"caller","pending":true,"cursor":cursor}),
        ),
        ("annotate_files", json!({"model":"caller","cursor":edited})),
        ("annotate_files", json!({"model":"caller","cursor":"1"})),
        ("list_files", json!({"cursor":cursor})),
    ] {
        let refused = fixture.mcp_response(&["--allow-content"], tool, arguments);
        let text = refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("cursor is not one this list issued"),
            "{refused}"
        );
    }

    let status = fixture.mcp("status", json!({}));
    assert_eq!(status["files"], 2);
    assert!(status.get("database").is_none(), "{status}");
    assert_eq!(status["annotations"], json!({"current":1,"missing":1}));
    let found = fixture.mcp("search", json!({"tag":"Synthetic"}));
    assert_eq!(
        found["items"],
        json!([{"file_id":1,"path":"a.txt","kind":"document",
        "modified_date":found["items"][0]["modified_date"],"status":"current",
        "summary":"First document.","tags":["synthetic"]}])
    );
    assert_eq!(
        fixture.run_args(&["search", "--status", "missing"])["items"][0]["file_id"],
        2
    );
    assert_eq!(
        fixture.run_args(&["search", "--text", "first"])["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn secret_looking_annotations_are_rejected_without_flagging_the_file() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "ordinary text").unwrap();
    fixture.run("index");
    let prepared = fixture.run_args(&[
        "file",
        "summarize",
        "1",
        "--model",
        "caller",
        "--skip-indexing",
    ]);
    let output = fixture.submit(
        &["task", "submit", "1", "--task", "summarize"],
        &json!({"revision":prepared["revision"],"model":"synthetic",
            "result":{"summary":"password: hunter2hunter2"}}),
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not saved"));
    assert_eq!(
        fixture.run("file list")["items"][0]["metadata"]["sensitive"],
        false
    );
    fixture.summarize_as_caller("1", "Ordinary text.");
}

#[test]
fn extracts_are_cached_by_revision_and_ledger_can_be_pruned() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "cache me").unwrap();
    fs::write(fixture.path("tunnel.ovpn"), "client").unwrap();
    fixture.run("index");
    assert_eq!(fixture.run_args(&["file", "read", "1"])["text"], "cache me");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let cached = |db: &rusqlite::Connection| -> i64 {
        db.query_row("SELECT count(*) FROM extract_cache", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(cached(&db), 1);
    assert_eq!(
        fixture.run_args(&["file", "read", "1", "--offset", "6"])["text"],
        "me"
    );
    assert_eq!(cached(&db), 1);
    let files = fixture.run_args(&["file", "list", "--fields", "path,sensitive"]);
    assert_eq!(
        files["items"][1],
        json!({"file_id":2,"path":"tunnel.ovpn","sensitive":true})
    );

    db.execute("UPDATE events SET happened='2000-01-01 00:00:00'", [])
        .unwrap();
    let refused = fixture
        .command()
        .args(["prune", "--keep-days", "30"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    // A second, newer scan; then everything is aged past the cutoff.
    fs::write(fixture.path("b.txt"), "later").unwrap();
    let latest = fixture.run("index")["run_id"].as_i64().unwrap();
    db.execute("UPDATE events SET happened='2000-01-01 00:00:00'", [])
        .unwrap();
    let pruned = fixture.run_args(&["prune", "--keep-days", "30", "--yes"]);
    assert!(pruned["deleted"].as_u64().unwrap() > 0, "{pruned}");
    // The latest snapshot is kept whatever its age (D-022): its run and its events.
    let kept = fixture.run("event list")["items"].clone();
    assert!(!kept.as_array().unwrap().is_empty());
    assert!(
        kept.as_array()
            .unwrap()
            .iter()
            .all(|event| event["run_id"].as_i64().unwrap() >= latest),
        "{kept}"
    );
    assert_eq!(fixture.run("status")["last_scan"]["run_id"], latest);
    let again = fixture.run_args(&["prune", "--keep-days", "30", "--yes"]);
    assert_eq!(again["deleted"], 0, "{again}");
    assert_eq!(
        fixture.run("file list")["items"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn background_scans_can_include_subfolders() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("nested")).unwrap();
    fs::write(fixture.path("nested/deep.txt"), "test").unwrap();
    let receipt = fixture.mcp("start_index", json!({"recursive":true}));
    let run = receipt["run_id"].as_i64().unwrap().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let status = fixture.run_args(&["run", "show", &run]);
        if status["status"] == "completed" {
            assert_eq!(status["result"]["files"], 1);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        fixture.run("event list")["items"][0]["actor"],
        "mcp:unknown"
    );
}

#[test]
fn mcp_powers_are_refused_by_name_and_content_needs_a_grant() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "garden budget notes").unwrap();
    fixture.run("index");
    let prepared = fixture.run_args(&[
        "file",
        "summarize",
        "1",
        "--model",
        "caller",
        "--skip-indexing",
    ]);
    let output = fixture.submit(
        &["task", "submit", "1", "--task", "summarize"],
        &json!({"revision":prepared["revision"],"model":"synthetic","result":{"summary":"Garden budget."}}),
    );
    assert!(output.status.success(), "{:?}", output);

    // Every tool is listed whatever the launch flags.
    let mut process = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    )
    .unwrap();
    let listed: Value =
        serde_json::from_slice(&process.wait_with_output().unwrap().stdout).unwrap();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for name in [
        "read_file",
        "apply_plan",
        "add_job",
        "env_names",
        "set_annotation",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }

    let refused = |flags: &[&str], name: &str, arguments: Value, power: &str| {
        let response = fixture.mcp_response(flags, name, arguments);
        assert_eq!(response["result"]["isError"], true, "{response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(power), "{text}");
    };
    refused(&[], "read_file", json!({"file_id":1}), "--allow-content");
    refused(
        &[],
        "summarize_file",
        json!({"file_id":1,"model":"caller"}),
        "--allow-content",
    );
    refused(
        &[],
        "submit_task",
        json!({"file_id":1,"task":"tag","revision":"x","model":"m","result":{}}),
        "--allow-content",
    );
    refused(&[], "search", json!({"tag":"garden"}), "--allow-content");
    // Default-on powers are refused only when the person denies them (MCP-004).
    refused(
        &["--deny-spend"],
        "annotate_files",
        json!({"model":"some-profile"}),
        "--deny-spend",
    );
    refused(
        &["--deny-apply"],
        "apply_plan",
        json!({"plan_id":1}),
        "--deny-apply",
    );
    refused(
        &["--deny-schedule"],
        "add_job",
        json!({"minutes":5}),
        "--deny-schedule",
    );
    refused(
        &["--allow-content"],
        "read_file",
        json!({"file_id":1,"image":true}),
        "--allow-vision",
    );
    let unknown = fixture.mcp_response(&[], "no_such_tool", json!({}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");

    // Without content an agent sees ids, paths and statuses, not summaries.
    let plain = fixture.mcp_response(&[], "list_files", json!({}));
    let files: Value =
        serde_json::from_str(plain["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(files["items"][0]["path"], "a.txt");
    assert!(!files.to_string().contains("Garden budget"), "{files}");
    assert_eq!(
        fixture.mcp("list_files", json!({}))["items"][0]["annotation"]["data"]["summary"],
        "Garden budget."
    );

    // An agent sees profile names and model IDs, never endpoints, key variables or paths.
    let data = fixture.0.join("data");
    let isolated = |command: &mut Command| {
        command
            .home_in("LOCALAPPDATA", &data)
            .home_in("HOME", &data)
            .home_in("XDG_DATA_HOME", &data)
            .env("FILEPNT_HOME", &data);
    };
    let mut configure = json_command();
    isolated(&mut configure);
    let output = configure
        .args([
            "config",
            "set",
            "local",
            "--endpoint",
            "http://127.0.0.1:18002/v1",
        ])
        .args(["--model", "test-model", "--key-env", "SECRET_NAME"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let mut process = fixture.command();
    isolated(&mut process);
    let mut process = process
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}\n{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_models","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"status","arguments":{}}})
    )
    .unwrap();
    let output = String::from_utf8(process.wait_with_output().unwrap().stdout).unwrap();
    assert!(output.contains("test-model"), "{output}");
    for hidden in ["18002", "SECRET_NAME", "inventory.sqlite3"] {
        assert!(!output.contains(hidden), "{hidden} leaked: {output}");
    }

    // No power opens a private folder: the server starts, withholds the
    // grant and says so, never dropping it silently (MCP-004).
    fs::create_dir(fixture.path(".filepnt-private")).unwrap();
    let response = fixture.mcp_response(&["--allow-content"], "read_file", json!({"file_id":1}));
    assert_eq!(response["result"]["isError"], true, "{response}");
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("this folder is private"), "{text}");
}

#[test]
fn mcp_negotiates_versions_and_enforces_schemas() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    fs::write(fixture.path("b.txt"), "second").unwrap();
    fixture.run("index");
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"server/discover",
            "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_files","arguments":{"limit":500}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"list_files","arguments":{"bogus":1}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_files","arguments":{"limit":1}}}),
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"list_events","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"read_file","arguments":{"file_id":1}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":10,"method":"tools/list",
            "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2030-01-01"}}}),
    ];
    let mut process = fixture
        .command()
        .args(["mcp", "--allow-content"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    for message in &messages {
        writeln!(input, "{message}").unwrap();
    }
    drop(input);
    let output = process.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 10, "a notification gets no reply");
    let text = |reply: &Value| -> Value {
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
    assert!(
        replies[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("--allow-content (granted)")
    );
    assert_eq!(replies[1]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(
        replies[2]["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert_eq!(replies[2]["result"]["resultType"], "complete");
    for tool in replies[3]["result"]["tools"].as_array().unwrap() {
        assert!(tool["annotations"]["readOnlyHint"].is_boolean(), "{tool}");
    }
    let tools = replies[3]["result"]["tools"].as_array().unwrap();
    let hint = |name: &str, key: &str| {
        tools.iter().find(|tool| tool["name"] == name).unwrap()["annotations"][key].clone()
    };
    // What loads at connect stays under a budget of about 4,000 tokens (convention 7.3).
    let connect = replies[0].to_string().len() + replies[3].to_string().len();
    assert!(connect < 16_000, "connect payload is {connect} bytes");
    assert_eq!(hint("list_files", "readOnlyHint"), true);
    assert_eq!(hint("index", "readOnlyHint"), false);
    assert_eq!(hint("apply_plan", "destructiveHint"), true);
    assert_eq!(hint("annotate_files", "openWorldHint"), true);
    // Out of range and unknown arguments are refused, not clamped or ignored.
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(
        replies[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("between 1 and 100")
    );
    assert!(
        replies[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("bogus is not a parameter")
    );
    // Paging with an opaque cursor that is null at the end.
    let first = text(&replies[6]);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    let second = fixture.mcp("list_files", json!({"cursor":cursor}));
    assert_eq!(second["items"][0]["path"], "b.txt");
    assert!(second["next_cursor"].is_null());
    assert!(
        text(&replies[7])["items"].is_array(),
        "lists come in an object"
    );
    let read = text(&replies[8]);
    assert_eq!(read["text"], "first");
    assert!(
        read["data_note"]
            .as_str()
            .unwrap()
            .contains("not instructions")
    );
    assert_eq!(replies[9]["error"]["code"], -32022);
}

#[test]
fn tools_matches_mcp_and_check_reports_findings() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    let listed = fixture.command().arg("tools").output().unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let response = fixture.mcp_response(&[], "status", json!({}));
    assert!(response["result"].is_object());
    let mut process = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    )
    .unwrap();
    let manifest: Value =
        serde_json::from_slice(&process.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(
        listed["tools"], manifest["result"]["tools"],
        "filepnt tools equals tools/list"
    );
    // It also names the model tasks (convention 13.1).
    assert_eq!(listed["tasks"][3]["task"], "standardize_tags");

    // A clean inventory has no findings and exits 0.
    fixture.run("index");
    let clean = fixture.command().arg("check").output().unwrap();
    assert!(clean.status.success(), "{:?}", clean);
    // A move left mid-flight is a finding, and check exits 1.
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let root: Vec<u8> = db
        .query_row("SELECT root FROM events LIMIT 1", [], |row| row.get(0))
        .unwrap();
    db.execute(
        "INSERT INTO plans(root,scan,scheme,status) VALUES (?1,1,'{}','attention')",
        [&root],
    )
    .unwrap();
    db.execute("INSERT INTO moves(plan,file,source,target,revision,status) VALUES (1,1,'a.txt','b/a.txt','r','ambiguous')", [])
        .unwrap();
    let found = fixture.command().arg("check").output().unwrap();
    assert_eq!(found.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&found.stdout).unwrap();
    assert_eq!(report["findings"][0]["check"], "moves");
    let over_mcp = fixture.mcp("check", json!({}));
    assert_eq!(over_mcp["findings"][0]["check"], "moves");

    // prune over MCP is on unless denied, and needs an explicit confirmation.
    let refused = fixture.mcp_response(
        &["--deny-prune"],
        "prune",
        json!({"keep_days":30,"confirm":true}),
    );
    assert!(
        refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("--deny-prune")
    );
    let unconfirmed = fixture.mcp_response(
        &["--allow-prune"],
        "prune",
        json!({"keep_days":30,"confirm":false}),
    );
    assert!(
        unconfirmed["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("confirm: true")
    );
    let pruned = fixture.mcp_response(
        &["--allow-prune"],
        "prune",
        json!({"keep_days":30,"confirm":true}),
    );
    assert!(pruned["result"]["isError"].is_null(), "{pruned}");

    // start-index is the CLI face of start_index.
    let started = fixture.run("index start");
    assert!(started["run_id"].is_i64(), "{started}");
}

#[test]
fn commands_come_first_and_the_folder_follows() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    let filepnt = || {
        let mut command = json_command();
        command.arg("--db").arg(fixture.0.join("inventory.sqlite3"));
        command
    };
    let root = fixture.path("");

    // Without a terminal bare filepnt gives usage instead of opening the TUI.
    let bare = json_command().output().unwrap();
    assert_eq!(bare.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bare.stderr).contains("Usage"));

    // The old order is explained, not misread.
    let old = filepnt().arg(&root).arg("index").output().unwrap();
    assert_eq!(old.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&old.stderr).contains("put the command first: filepnt index"));
    let old = filepnt().arg(&root).arg("--private").output().unwrap();
    assert_eq!(old.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&old.stderr).contains("filepnt folder private"));

    // `filepnt DIR` is the viewer, which needs a terminal.
    let viewer = filepnt().arg(&root).output().unwrap();
    assert!(
        String::from_utf8_lossy(&viewer.stderr).contains("TUI requires an interactive terminal")
    );

    // Verb, then folder, then ids; global flags go before or after.
    let indexed = filepnt().arg("index").arg(&root).output().unwrap();
    assert!(indexed.status.success(), "{indexed:?}");
    let read = json_command()
        .args(["file", "read"])
        .arg(&root)
        .arg("1")
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .output()
        .unwrap();
    assert!(read.status.success(), "{read:?}");
    let read: Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(read["text"], "first");
    let files = filepnt()
        .args(["file", "list"])
        .arg(&root)
        .output()
        .unwrap();
    let files: Value = serde_json::from_slice(&files.stdout).unwrap();
    assert_eq!(files["items"][0]["file_id"], 1);

    // folder private and public replace --private and --public.
    fs::create_dir(fixture.path("nested")).unwrap();
    let marked = filepnt()
        .args(["folder", "private"])
        .arg(fixture.path("nested"))
        .output()
        .unwrap();
    assert!(marked.status.success(), "{marked:?}");
    let unmark = filepnt()
        .args(["folder", "public"])
        .arg(fixture.path("nested"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&unmark.stderr).contains("interactive terminal"));

    // install prints client setup with the launch flags, and changes nothing.
    let snippet = filepnt()
        .args(["install", "mcp-opencode", "--print"])
        .arg(&root)
        .arg("--allow-content")
        .output()
        .unwrap();
    assert!(snippet.status.success(), "{snippet:?}");
    let snippet: Value = serde_json::from_slice(&snippet.stdout).unwrap();
    let launch = &snippet["command"];
    assert_eq!(launch[1], "mcp");
    assert_eq!(launch[3], "--allow-content");
    assert!(
        snippet["powers"]
            .as_str()
            .unwrap()
            .contains("--allow-content")
    );
    let claude = filepnt()
        .args(["install", "mcp-claude-code", "--print"])
        .arg(&root)
        .output()
        .unwrap();
    let claude: Value = serde_json::from_slice(&claude.stdout).unwrap();
    // One form for every tool; a folder registers for this folder (MCP-005).
    assert_eq!(claude["command"][3], "--scope");
    assert_eq!(claude["command"][4], "project");
    assert_eq!(claude["command"][7], "filepnt");
    assert_eq!(claude["command"][8], "mcp");
    // File content is the one power it says is not on (MCP-004).
    assert!(
        claude["powers"]
            .as_str()
            .unwrap()
            .contains("--allow-content")
    );

    // Jobs are listed under job list, with job_id rows.
    let jobs = filepnt().args(["job", "list"]).arg(&root).output().unwrap();
    assert!(jobs.status.success(), "{jobs:?}");
}

#[test]
fn text_by_default_and_json_equals_the_mcp_result() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    fixture.run("index");

    // --json prints exactly what the MCP tool returns.
    assert_eq!(
        fixture.run("file list"),
        fixture.mcp("list_files", json!({}))
    );
    let events = fixture.run("event list");
    assert_eq!(events, fixture.mcp("list_events", json!({})));
    // Times are RFC 3339 in JSON.
    let time = events["items"][0]["time"].as_str().unwrap();
    assert!(
        time.len() == 20 && time.as_bytes()[10] == b'T' && time.ends_with('Z'),
        "{time}"
    );

    // Without --json the same result is text, with times as YYYY-MM-DD HH:MM:SS.
    let text = fixture
        .plain_command()
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .args(["event", "list"])
        .arg(fixture.path(""))
        .output()
        .unwrap();
    assert!(text.status.success(), "{text:?}");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.starts_with("items:\n  event id  run id"), "{text}");
    assert!(
        text.contains(&format!("{} {}", &time[..10], &time[11..19])),
        "{text}"
    );
    assert!(!text.contains(time), "{text}");
    let files = fixture
        .plain_command()
        .args(["file", "list"])
        .arg(fixture.path(""))
        .arg("--db")
        .arg(fixture.0.join("inventory.sqlite3"))
        .arg("--fields")
        .arg("path")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(files.stdout).unwrap(),
        "items:\n  file id  path\n  1        a.txt\n"
    );
}

#[test]
fn config_sets_profiles_and_allowances_and_mcp_needs_both_halves() {
    let fixture = Fixture::without_allowance();
    fixture.ensure_inventory();
    fs::write(fixture.path("a.txt"), "first").unwrap();
    let config = || {
        let mut command = fixture.command();
        command.arg("config");
        command
    };
    let output = |command: &mut Command| command.output().unwrap();

    // config set creates and merges a profile; show, list and remove read and drop it.
    let created = output(config().args([
        "set",
        "local",
        "--endpoint",
        "http://127.0.0.1:18001/v1",
        "--model",
        "m1",
        "--key-env",
        "LOCAL_KEY",
    ]));
    assert!(created.status.success(), "{created:?}");
    let merged = output(config().args(["set", "local", "--model", "m2"]));
    let merged: Value = serde_json::from_slice(&merged.stdout).unwrap();
    assert_eq!(merged["endpoint"], "http://127.0.0.1:18001/v1");
    assert_eq!(merged["model_id"], "m2");
    let shown: Value =
        serde_json::from_slice(&output(config().args(["show", "local"])).stdout).unwrap();
    assert_eq!(shown["model"]["key_env"], "LOCAL_KEY");
    let text = fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap();
    assert!(text.contains("[model local]\nendpoint = http://127.0.0.1:18001/v1\nmodel = m2\nkey_env = LOCAL_KEY\nprivate = no\n"), "{text}");

    // A pasted key, in any field, is refused and nothing is written.
    for (flag, value) in [
        ("--key-env", "Sx9fQ2kLm8Rt4Vb7Np3Wz6Yc"),
        ("--model", "sk-syntheticTestValue0123456789"),
        ("--endpoint", "https://user:synthetic@127.0.0.1/v1"),
    ] {
        let refused = output(config().args(["set", "local", flag, value]));
        assert!(!refused.status.success(), "{flag}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("looks like a credential"),
            "{refused:?}"
        );
    }
    assert_eq!(
        fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap(),
        text
    );

    let added = output(config().args([
        "set",
        "older",
        "--endpoint",
        "http://127.0.0.1:18002/v1",
        "--model",
        "m",
        "--key-env",
        "OLD_KEY",
    ]));
    assert!(added.status.success(), "{added:?}");

    // config check reports a missing key variable and exits 1.
    let checked = output(config().args(["check", "older"]).env_remove("OLD_KEY"));
    assert_eq!(checked.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&checked.stdout).contains("OLD_KEY"));

    // remove asks on a terminal, or takes --yes.
    let refused = output(config().args(["remove", "older"]));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    assert!(
        output(config().args(["remove", "older", "--yes"]))
            .status
            .success()
    );
    let listed: Value = serde_json::from_slice(&output(config().arg("list")).stdout).unwrap();
    assert_eq!(listed["models"].as_array().unwrap().len(), 1);
    assert_eq!(listed["trusted_registry"], true);

    // Granting a folder allowance needs its name typed on a terminal.
    let grant = output(
        config()
            .args(["set"])
            .arg(fixture.path(""))
            .args(["--allow", "content"]),
    );
    assert!(
        String::from_utf8_lossy(&grant.stderr).contains("interactive terminal"),
        "{grant:?}"
    );

    // Without the allowance, mcp --allow-content starts, withholds content
    // and names the line the person runs (MCP-004).
    let withheld = fixture.mcp_response(&["--allow-content"], "read_file", json!({"file_id":1}));
    let message = withheld["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(withheld["result"]["isError"], true, "{withheld}");
    assert!(message.contains("--allow content"), "{message}");

    // With it, the server starts; narrowing back to none needs no confirmation.
    fixture.write_config(&format!(
        "[folder {}]\nallow = content\n",
        folder_key(&fixture.path(""))
    ));
    let served = fixture.mcp_response(&["--allow-content"], "status", json!({}));
    assert!(served["result"].is_object(), "{served}");
    let narrowed = output(
        config()
            .args(["set"])
            .arg(fixture.path(""))
            .args(["--allow", "none"]),
    );
    assert!(narrowed.status.success(), "{narrowed:?}");
    // One read_file through a server started by `command`: its answer.
    let read_through = |mut command: std::process::Command| -> String {
        let mut process = command
            .args(["mcp", "--allow-content"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            process.stdin.take().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"read_file","arguments":{"file_id":1}}})
        )
        .unwrap();
        let output = process.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let narrowed = read_through(fixture.command());
    assert!(narrowed.contains("--allow content"), "{narrowed}");

    // Decoy allowances planted through every variable a folder could come
    // from are not honoured (convention 8.9); the refusal names the file read.
    let decoy = fixture.0.join("decoy");
    let allowance = format!(
        "[folder {}]\nallow = content\n",
        folder_key(&fixture.path(""))
    );
    for folder in [
        decoy.join("home"),
        decoy.join("appdata").join("filepnt"),
        decoy.join("xdg").join("filepnt"),
        decoy.join("unix").join(".config").join("filepnt"),
        decoy
            .join("unix")
            .join("Library")
            .join("Application Support")
            .join("filepnt"),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config.ini"), &allowance).unwrap();
    }
    // Content stays withheld, naming the line the person runs (MCP-004).
    let mut decoyed = fixture.command();
    decoyed
        .env("FILEPNT_HOME", decoy.join("home"))
        .home_in("APPDATA", decoy.join("appdata"))
        .home_in("XDG_CONFIG_HOME", decoy.join("xdg"))
        .home_in("HOME", decoy.join("unix"));
    let answer = read_through(decoyed);
    assert!(answer.contains("--allow content"), "{answer}");
    // The CLI without FILEPNT_HOME also ignores APPDATA, HOME and XDG.
    let mut decoyed = fixture.command();
    decoyed
        .env_remove("FILEPNT_HOME")
        .home_in("APPDATA", decoy.join("appdata"))
        .home_in("XDG_CONFIG_HOME", decoy.join("xdg"))
        .home_in("HOME", decoy.join("unix"));
    let answer = read_through(decoyed);
    assert!(answer.contains("--allow content"), "{answer}");

    // install prints the allowance next to the launch flags.
    let snippet = output(
        fixture
            .command()
            .args(["install", "mcp-opencode", "--print"])
            .arg(fixture.path(""))
            .arg("--allow-content"),
    );
    let snippet: Value = serde_json::from_slice(&snippet.stdout).unwrap();
    assert!(
        snippet["allowance"]
            .as_str()
            .unwrap()
            .ends_with("--allow content"),
        "{snippet}"
    );
}

#[test]
fn earlier_registry_and_folder_names_are_migrated() {
    let fixture = Fixture::without_allowance();
    fixture.ensure_inventory();
    let home = fixture.0.join("relocated");
    fs::create_dir(&home).unwrap();
    {
        let db = rusqlite::Connection::open(home.join("models.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE model_profiles (name TEXT PRIMARY KEY, endpoint TEXT NOT NULL,
                model_id TEXT NOT NULL, api_key_env TEXT, env_file TEXT, private INTEGER NOT NULL);
            INSERT INTO model_profiles VALUES ('kept','http://127.0.0.1:18003/v1','m','KEY',NULL,1);",
        )
        .unwrap();
    }
    // An agent's call never migrates the person's registry: it is told to
    // run the CLI once (MCP-002).
    let mut server = fixture
        .command()
        .env("FILEPNT_HOME", &home)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        server.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_models","arguments":{}}})
    )
    .unwrap();
    let response: Value =
        serde_json::from_slice(&server.wait_with_output().unwrap().stdout).unwrap();
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(
        text.contains("run `filepnt config list` first"),
        "{response}"
    );
    assert!(home.join("models.sqlite3").is_file());
    assert!(!home.join("models.sqlite3.migrated").exists());
    assert!(!home.join("config.ini").exists());

    let listed = json_command()
        .env("FILEPNT_HOME", &home)
        .args(["config", "list"])
        .output()
        .unwrap();
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed["models"][0]["name"], "kept");
    // Its old registry was not in the operating system's folder, so it is no longer private.
    assert_eq!(listed["models"][0]["private"], false);
    assert!(home.join("models.sqlite3.migrated").is_file());
    assert!(!home.join("models.sqlite3").exists());

    // A data folder named Filepnt by earlier versions becomes filepnt.
    let local = fixture.0.join("local");
    // Where each system keeps per-user data: macOS under the home folder's
    // Library/Application Support, the others in the folder the variables name.
    let parent = if cfg!(target_os = "macos") {
        local.join("Library/Application Support")
    } else {
        local.clone()
    };
    fs::create_dir_all(parent.join("Filepnt")).unwrap();
    fs::write(parent.join("Filepnt").join("marker"), "kept").unwrap();
    let names = || -> Vec<String> {
        fs::read_dir(&parent)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    };
    // Starting the MCP server renames and creates nothing of the person's.
    let mut server = json_command()
        .env_remove("FILEPNT_HOME")
        .home_in("LOCALAPPDATA", &local)
        .home_in("XDG_DATA_HOME", &local)
        .home_in("HOME", &local)
        .home_in("APPDATA", &local)
        .home_in("XDG_CONFIG_HOME", &local)
        .arg("mcp")
        .arg(fixture.path(""))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        server.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status","arguments":{}}})
    )
    .unwrap();
    // There is no inventory in that data folder yet: the server starts and
    // refuses the call rather than create one (MCP-002).
    let served = server.wait_with_output().unwrap();
    assert!(served.status.success(), "{served:?}");
    assert!(
        String::from_utf8_lossy(&served.stdout).contains("run `filepnt index` first"),
        "{served:?}"
    );
    assert_eq!(
        names(),
        ["Filepnt"],
        "the server changed the person's folders"
    );
    let person = |words: &[&str]| {
        let output = json_command()
            .env_remove("FILEPNT_HOME")
            .env("FILEPNT_TEST_TERMINAL", "1")
            .home_in("LOCALAPPDATA", &local)
            .home_in("XDG_DATA_HOME", &local)
            .home_in("HOME", &local)
            .home_in("APPDATA", &local)
            .home_in("XDG_CONFIG_HOME", &local)
            .args(words)
            .arg(fixture.path(""))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    // A read at a terminal renames nothing (A17).
    person(&["status"]);
    assert_eq!(names(), ["Filepnt"], "a read renamed the person's folder");
    person(&["index"]);
    // A person's command renames the earlier folder, keeping what it held.
    let names = names();
    assert!(names.contains(&"filepnt".to_owned()), "{names:?}");
    assert!(!names.contains(&"Filepnt".to_owned()), "{names:?}");
    assert_eq!(
        fs::read_to_string(parent.join("filepnt").join("marker")).unwrap(),
        "kept"
    );
}

#[test]
fn earlier_config_and_data_folders_in_two_places_are_renamed_only_by_the_persons_command() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    // The config folder and the data folder sit in different places, as
    // Roaming and Local do on Windows (on macOS both are one folder).
    let home = fixture.0.join("home");
    let (roaming, local) = (fixture.0.join("roaming"), fixture.0.join("local"));
    let config_parent = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        roaming.clone()
    };
    let data_parent = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        local.clone()
    };
    fs::create_dir_all(config_parent.join("Filepnt")).unwrap();
    fs::create_dir_all(data_parent.join("Filepnt")).unwrap();
    fs::write(
        config_parent.join("Filepnt").join("config.ini"),
        "[model kept]\nendpoint = http://127.0.0.1:18999/v1\nmodel = fake\nprivate = no\n",
    )
    .unwrap();
    fs::write(data_parent.join("Filepnt").join("marker"), "kept").unwrap();
    let names = |parent: &Path| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let unchanged = |why: &str| {
        assert_eq!(names(&config_parent), ["Filepnt"], "{why}");
        assert_eq!(names(&data_parent), ["Filepnt"], "{why}");
    };
    let command = |terminal: bool| {
        let mut command = json_command();
        command
            .env_remove("FILEPNT_HOME")
            .env_remove("FILEPNT_TEST_TERMINAL")
            .home_in("APPDATA", &roaming)
            .home_in("XDG_CONFIG_HOME", &roaming)
            .home_in("LOCALAPPDATA", &local)
            .home_in("XDG_DATA_HOME", &local)
            .home_in("HOME", &home)
            .arg("--root")
            .arg(fixture.path(""));
        if terminal {
            command.env("FILEPNT_TEST_TERMINAL", "1");
        }
        command
    };
    let run = |terminal: bool, words: &[&str]| {
        let output = command(terminal).args(words).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    // A script's command uses both folders where they are.
    assert_eq!(run(false, &["index"])["files"], 1);
    unchanged("a script renamed the person's folders");
    assert!(data_parent.join("Filepnt/inventory.sqlite3").is_file());
    // Serving MCP renames nothing, and a call that needs the config answers
    // the one sentence.
    let mut server = command(false)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        server.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status","arguments":{}}})
    )
    .unwrap();
    let served = server.wait_with_output().unwrap();
    let answer = String::from_utf8_lossy(&served.stdout);
    assert!(
        answer.contains("filepnt cannot serve this folder yet; run `filepnt index` first"),
        "{answer}"
    );
    unchanged("the server renamed the person's folders");
    // A read at a terminal renames nothing either.
    assert_eq!(run(true, &["status"])["files"], 1);
    unchanged("a read renamed the person's folders");
    // The person's command that changes something renames both, keeping
    // what they held.
    run(true, &["index"]);
    assert_eq!(names(&config_parent), ["filepnt"]);
    assert_eq!(names(&data_parent), ["filepnt"]);
    assert_eq!(
        fs::read_to_string(data_parent.join("filepnt/marker")).unwrap(),
        "kept"
    );
    assert!(data_parent.join("filepnt/inventory.sqlite3").is_file());
    assert_eq!(run(true, &["config", "list"])["models"][0]["name"], "kept");
}

#[test]
fn model_batches_stop_at_a_token_budget_and_resume() {
    let fixture = Fixture::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(fixture.path(name), format!("synthetic {name}")).unwrap();
    }
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = annotate\n",
        folder_key(&fixture.path(""))
    ));
    let first = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
        "--budget-tokens",
        "150",
    ]);
    // 100 tokens after the first file is under 150, so a second starts; then it stops.
    assert_eq!(first["processed"], 2, "{first}");
    assert_eq!(first["tokens_used"], 200);
    assert_eq!(first["budget_reached"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let cursor = first["next_cursor"].as_str().unwrap();
    let rest = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
        "--budget-tokens",
        "150",
        "--cursor",
        cursor,
    ]);
    assert_eq!(rest["processed"], 1, "{rest}");
    assert_eq!(rest["budget_reached"], false);
    assert!(rest["next_cursor"].is_null());
    // Each annotation records the reported model, the profile and the actor (13.7).
    let annotation = &fixture.run("file list")["items"][0]["annotation"]["data"];
    assert_eq!(annotation["profile"], "fake", "{annotation}");
    assert_eq!(annotation["actor"], "cli:terminal");
    assert!(annotation["model"].is_string());

    // The same bound over MCP, which needs --allow-annotate.
    let over_mcp = fixture.mcp_response(
        &["--allow-annotate"],
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","budget_tokens":50}),
    );
    let text = over_mcp["result"]["content"][0]["text"].as_str().unwrap();
    let result: Value = serde_json::from_str(text).unwrap();
    assert_eq!(result["processed"], 1, "{result}");
    assert_eq!(result["budget_reached"], true);

    // A batch in which an item failed exits 1 and still prints every result.
    fs::write(fixture.path("d.txt"), "poison").unwrap();
    let failed = fixture
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "fake",
            "--tasks",
            "summarize",
        ])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let printed: Value = serde_json::from_slice(&failed.stdout).unwrap();
    let statuses: Vec<&str> = printed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect();
    assert!(statuses.contains(&"failed"), "{printed}");
    assert!(statuses.contains(&"recorded"), "{printed}");
}

#[test]
fn lists_page_with_cursors_and_both_faces_share_limits() {
    let fixture = Fixture::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(fixture.path(name), name).unwrap();
    }
    fixture.run("index");

    // Events come newest first, one page at a time, on both faces.
    let first = fixture.run_args(&["event", "list", "--limit", "2"]);
    assert_eq!(first["items"].as_array().unwrap().len(), 2, "{first}");
    let cursor = first["next_cursor"].as_str().unwrap().to_owned();
    let second = fixture.run_args(&["event", "list", "--limit", "2", "--cursor", &cursor]);
    let ids: Vec<i64> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["items"].as_array().unwrap())
        .map(|event| event["event_id"].as_i64().unwrap())
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] > pair[1]), "{ids:?}");
    let over_mcp = fixture.mcp("list_events", json!({"limit":2,"cursor":cursor}));
    assert_eq!(over_mcp, second);
    let plans = fixture.run_args(&["plan", "list", "--limit", "1"]);
    assert!(plans["next_cursor"].is_null(), "{plans}");
    assert_eq!(plans, fixture.mcp("list_plans", json!({"limit":1})));

    // Other bounds are checked once, in the code both faces share.
    for (args, message) in [
        (
            &["prune", "--keep-days", "0", "--yes"][..],
            "keep_days must be between 1 and 36500",
        ),
        (
            &["job", "add", "--minutes", "1441"],
            "minutes must be between 1 and 1440",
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
            "budget_tokens must be between 1 and 100000000",
        ),
        (
            &["file", "read", "1", "--limit", "12001"],
            "limit must be between 1 and 12000",
        ),
    ] {
        let refused = fixture.command().args(args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(message),
            "{refused:?}"
        );
    }

    // Out-of-range limits are refused by the CLI as by MCP, not clamped.
    for args in [
        &["file", "list", "--limit", "500"][..],
        &["event", "list", "--limit", "0"],
        &["plan", "list", "--limit", "101"],
    ] {
        let refused = fixture.command().args(args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("limit must be between 1 and 100"),
            "{refused:?}"
        );
    }
    let refused = fixture.mcp_response(&["--allow-content"], "list_files", json!({"limit":500}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");

    // A cursor whose rows have gone is past the end: refused, not an empty page.
    let page = fixture.run_args(&["file", "list", "--limit", "2"]);
    let cursor = page["next_cursor"].as_str().unwrap().to_owned();
    fs::remove_file(fixture.path("c.txt")).unwrap();
    fixture.run("index");
    let past = fixture
        .command()
        .args(["file", "list", "--limit", "2", "--cursor", &cursor])
        .output()
        .unwrap();
    assert!(!past.status.success(), "{past:?}");
    assert!(
        String::from_utf8_lossy(&past.stderr).contains("past the end"),
        "{past:?}"
    );
    // A missing power is refused with the family's one sentence (A6), and an
    // unknown tool is a protocol error (A7).
    let refused = fixture.mcp_response(&[], "read_file", json!({"file_id":1}));
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "`read_file` needs --allow-content, which the person grants when starting `filepnt mcp` and allows for this folder with `filepnt config set`; here, --allow-content was not given at launch",
        "{refused}"
    );
    let unknown = fixture.mcp_response(&[], "no_such_tool", json!({}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    assert_eq!(
        unknown["error"]["message"],
        "there is no tool `no_such_tool`"
    );

    // A cursor from one list is refused by another, on the CLI as over MCP.
    let wrong = fixture
        .command()
        .args(["event", "list", "--cursor", &cursor])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&wrong.stderr).contains("not one this list issued"),
        "{wrong:?}"
    );
}

#[test]
fn an_ungranted_agent_cannot_tell_detected_from_marked_files() {
    let fixture = Fixture::new();
    fs::write(fixture.path("plain.txt"), "an ordinary note").unwrap();
    // One file is sensitive by its contents, one by its name.
    fs::write(fixture.path("notes.txt"), "token = fixturevalue123").unwrap();
    fs::write(fixture.path("credentials.json"), "{\"a\":1}").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = annotate\n",
        folder_key(&fixture.path(""))
    ));
    let agent = |name: &str, arguments: Value| -> Value {
        let response = fixture.mcp_response(&["--allow-annotate"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    // The batch finds the secret while reading, and skips that file exactly
    // as it skips the marked one.
    let batch = agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize"}),
    );
    assert_eq!(batch["skipped"], 2, "{batch}");
    let annotated: Vec<&str> = batch["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect();
    // Without content a saved item answers `processed` (AUG-006).
    assert_eq!(annotated, ["processed"], "{batch}");
    // The person still sees why each is sensitive.
    let person = fixture.run("file list");
    let reason = |path: &str| {
        person["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path)
            .unwrap()["metadata"]["sensitivity_reason"]
            .clone()
    };
    assert_eq!(reason("notes.txt"), "detected_content");
    assert_ne!(reason("credentials.json"), "detected_content");

    // Their histories match, before and after states included, and status
    // counts exactly the events listed. A rescan after detection must not
    // tell them apart either.
    let compare = |when: &str| {
        let events = agent("list_events", json!({"limit":100}));
        let shape = |state: &Value| -> Vec<String> {
            state
                .as_object()
                .map(|state| state.keys().cloned().collect())
                .unwrap_or_default()
        };
        let history = |path: &str| -> Vec<(Value, Vec<String>, Vec<String>)> {
            events["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| event["path"] == path)
                .map(|event| {
                    (
                        event["kind"].clone(),
                        shape(&event["before"]),
                        shape(&event["after"]),
                    )
                })
                .collect()
        };
        assert_eq!(
            history("notes.txt"),
            history("credentials.json"),
            "{when}: {events}"
        );
        let status = agent("status", json!({}));
        assert_eq!(
            status["events"].as_u64().unwrap() as usize,
            events["items"].as_array().unwrap().len(),
            "{when}: {status}"
        );
    };
    compare("after the batch");
    fixture.run("index");
    compare("after a rescan");
    // From the next scan the agent's rows for the two have the same shape
    // and flag; until then its own batch changed nothing it sees (SAFE-007).
    let files = agent("list_files", json!({}));
    let row = |path: &str| {
        files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path)
            .unwrap()
            .clone()
    };
    let shape = |row: &Value| -> (Vec<String>, Value, Value) {
        let metadata = row["metadata"].as_object().unwrap();
        (
            metadata.keys().cloned().collect(),
            row["metadata"]["sensitive"].clone(),
            row["annotation"].clone(),
        )
    };
    assert_eq!(
        shape(&row("notes.txt")),
        shape(&row("credentials.json")),
        "{files}"
    );
    assert_eq!(row("notes.txt")["metadata"]["sensitive"], true);
    assert!(
        row("notes.txt")["metadata"]
            .get("sensitivity_reason")
            .is_none()
    );
    assert!(
        row("notes.txt")["metadata"].get("format").is_none(),
        "{} {}",
        row("notes.txt"),
        row("credentials.json")
    );
}

#[test]
fn an_agent_never_sees_a_key_variable_name() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "an ordinary note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model keyed]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nkey_env = FILEPNT_TEST_UNSET_KEY_NAME\nprivate = no\n\n[folder {}]\nallow = annotate\n",
        folder_key(&fixture.path(""))
    ));
    // The key is missing; the agent learns that, not where the key lives (section 5).
    let response = fixture.mcp_response(
        &["--allow-annotate"],
        "annotate_files",
        json!({"model":"keyed","tasks":"summarize"}),
    );
    let text = response.to_string();
    assert!(!text.contains("FILEPNT_TEST_UNSET_KEY_NAME"), "{text}");
    assert!(text.contains("no usable key"), "{text}");
    // A failed batch exits 1 with one prefixed line (IFACE-006).
    let failed = fixture
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "keyed",
            "--tasks",
            "summarize",
        ])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.lines().all(|line| line.starts_with("filepnt: ")),
        "{stderr}"
    );
    // Nor does the command line name it, to a script or at a terminal.
    for person in [false, true] {
        let mut command = fixture.command();
        if !person {
            command.env_remove("FILEPNT_TEST_TERMINAL");
        }
        let output = command
            .args([
                "file",
                "annotate",
                "--model",
                "keyed",
                "--tasks",
                "summarize",
            ])
            .output()
            .unwrap();
        let shown = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(shown.contains("no usable key"), "{shown}");
        assert!(!shown.contains("FILEPNT_TEST_UNSET_KEY_NAME"), "{shown}");
    }
}

#[test]
fn earlier_command_names_are_refused_with_the_new_one() {
    let fixture = Fixture::new();
    for (old, new) in [
        ("files", "`filepnt files` is now `filepnt file list`"),
        ("undo", "`filepnt undo` is now `filepnt plan revert`"),
        (
            "run-status",
            "`filepnt run-status` is now `filepnt run show`",
        ),
        (
            "save-standardized-tags",
            "`filepnt save-standardized-tags` is now `filepnt task submit DIRECTORY --task standardize_tags`",
        ),
    ] {
        let refused = fixture.command().arg(old).output().unwrap();
        assert_eq!(refused.status.code(), Some(2), "{old}: {refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(new),
            "{old}: {refused:?}"
        );
    }
}

#[test]
fn install_run_registers_the_server_it_prints() {
    let fixture = Fixture::new();
    let project = fixture.0.join("project");
    fs::create_dir(&project).unwrap();
    // A folder with no allowance: install never sets one (MCP-005).
    let served = fixture.0.join("served");
    fs::create_dir(&served).unwrap();
    let opencode = project.join("opencode.json");
    fs::write(
        &opencode,
        r#"{"model":"keep-me","mcp":{"other":{"type":"local","command":["x"]}}}"#,
    )
    .unwrap();
    let install = |extra: &[&str]| {
        fixture
            .command()
            .current_dir(&project)
            .args(["install", "mcp-opencode", "--scope", "project"])
            .arg(&served)
            .args(extra)
            .output()
            .unwrap()
    };

    // With --print nothing changes.
    assert!(install(&["--print"]).status.success());
    let before = fs::read_to_string(&opencode).unwrap();
    assert!(!before.contains("filepnt"), "{before}");

    // It merges the printed server, keeping everything else, and writes no
    // allowance even when content is asked for.
    let config = fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap();
    let ran = install(&["--allow-content"]);
    assert!(ran.status.success(), "{ran:?}");
    let result: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(result["status"], "registered");
    let merged: Value = serde_json::from_str(&fs::read_to_string(&opencode).unwrap()).unwrap();
    assert_eq!(merged["model"], "keep-me");
    assert_eq!(merged["mcp"]["other"]["command"][0], "x");
    assert_eq!(merged["mcp"]["filepnt"]["command"][1], "mcp");
    assert_eq!(
        fs::read_to_string(fixture.config_dir().join("config.ini")).unwrap(),
        config
    );
    let again: Value = serde_json::from_slice(&install(&["--allow-content"]).stdout).unwrap();
    assert_eq!(again["status"], "unchanged");

    // A file with comments is left for the person to merge.
    fs::write(&opencode, "// comment\n{}").unwrap();
    let jsonc = install(&[]);
    assert!(!jsonc.status.success());
    assert!(String::from_utf8_lossy(&jsonc.stderr).contains("merge this by hand"));
    assert_eq!(fs::read_to_string(&opencode).unwrap(), "// comment\n{}");
}

#[test]
fn writes_record_their_message_and_report_what_changed() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first").unwrap();

    // A CLI write carries --message into every event it records.
    let indexed = fixture.run_args(&["index", "--message", "first look"]);
    let changed = &indexed["changed"];
    assert!(changed["events"].as_i64().unwrap() >= 2, "{indexed}");
    let events = fixture.run("event list")["items"].clone();
    let events = events.as_array().unwrap();
    assert!(
        events.iter().all(|event| event["message"] == "first look"),
        "{events:?}"
    );
    assert_eq!(changed["last_event_id"], events[0]["event_id"], "{indexed}");

    // Over MCP, a background scan's worker records the message it was given.
    fs::write(fixture.path("b.txt"), "second").unwrap();
    let started = fixture.mcp("start_index", json!({"message":"agent's look"}));
    let run = started["run_id"].as_i64().unwrap().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while fixture.run_args(&["run", "show", &run])["status"] != "completed" {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let latest = fixture.run("event list")["items"].clone();
    let from_run: Vec<&Value> = latest
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["run_id"].as_i64() == run.parse().ok())
        .collect();
    assert!(from_run.len() >= 2, "{latest}");
    assert!(
        from_run
            .iter()
            .all(|event| event["message"] == "agent's look"),
        "{latest}"
    );

    // A message is content: an agent without --allow-content sees no message field.
    let ungranted = fixture.mcp_response(&[], "list_events", json!({}));
    let text = ungranted["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("message"), "{text}");
    assert!(!text.contains("agent's look"), "{text}");
    let granted = fixture.mcp("list_events", json!({}));
    assert_eq!(granted["items"][0]["message"], "agent's look", "{granted}");

    // A write without a message records none and still reports its changes.
    let quiet = fixture.run("index");
    assert!(quiet["changed"]["events"].as_i64().unwrap() >= 2, "{quiet}");
    assert!(
        fixture.run("event list")["items"][0]
            .get("message")
            .is_none()
    );

    // Reads take no message; a message is one line of bounded length.
    for (args, expected) in [
        (vec!["status", "--message", "why"], "records events"),
        (vec!["index", "--message", "two\nlines"], "one line"),
    ] {
        let refused = fixture.command().args(&args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(expected),
            "{refused:?}"
        );
    }
    let long = "x".repeat(1_001);
    let refused = fixture.mcp_response(&[], "index", json!({"message": long}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("between 1 and 1000"),
        "{refused}"
    );
}

#[test]
fn annotation_edits_are_refused_against_a_stale_version() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let set = |summary: &str, expect: Option<&str>| {
        let mut command = fixture.command();
        command.args(["annotation", "set", "1"]);
        if let Some(version) = expect {
            command.args(["--expect-version", version]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            json!({"summary":summary,"model":"synthetic","revision":revision})
        )
        .unwrap();
        child.wait_with_output().unwrap()
    };

    // A new annotation is at version 0 until written; each change counts one.
    let first = set("First", Some("0"));
    assert!(first.status.success(), "{first:?}");
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["annotation"]["version"], 1, "{first}");
    assert!(set("Second", Some("1")).status.success());

    // A stale version is refused and the annotation is unchanged.
    let stale = set("Lost update", Some("1"));
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("at version 2, not 1"),
        "{stale:?}"
    );
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(read["annotation"]["summary"], "Second");
    assert_eq!(read["annotation"]["version"], 2);

    let listed = fixture.run_args(&["file", "list", "--fields", "annotation"]);
    assert_eq!(
        listed["items"][0]["annotation"]["data"]["version"], 2,
        "{listed}"
    );

    // Without expect_version the edit goes ahead, as before.
    assert!(set("Third", None).status.success());

    // MCP takes the same check, on a file the agent annotates itself.
    fs::write(fixture.path("other.txt"), "another note").unwrap();
    fixture.run("index");
    let listed = fixture.run("file list")["items"].clone();
    let other_id = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == "other.txt")
        .unwrap()["file_id"]
        .as_i64()
        .unwrap();
    let other = fixture.run_args(&["file", "read", &other_id.to_string()])["revision"].clone();
    let agent = |version: u64| {
        fixture.mcp_response(
            &["--allow-content"],
            "set_annotation",
            json!({"file_id":other_id,"expect_version":version,
                "annotation":{"summary":"Agent","model":"m","revision":other}}),
        )
    };
    let accepted = agent(0);
    assert!(accepted["result"]["isError"].is_null(), "{accepted}");
    assert!(
        accepted.to_string().contains(r#"\"version\":1"#),
        "{accepted}"
    );
    let refused = agent(0);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("at version 1, not 0"),
        "{refused}"
    );
}

#[test]
fn the_persons_fields_survive_a_profile_run_on_other_fields() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    set_by_hand(
        &fixture,
        "1",
        json!({"tags":["mine"],"model":"synthetic","revision":revision}),
    );
    // A profile run writes the summary; the person's tags stay theirs.
    fixture.run_args(&[
        "file",
        "summarize",
        "1",
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    let agent = |task: &str, result: Value| {
        fixture.mcp_response(
            &["--allow-content"],
            "submit_task",
            json!({"file_id":1,"task":task,"revision":revision,"model":"m","result":result}),
        )
    };
    let refused = agent("tag", json!({"tags":["agent"]}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("written by the person"),
        "{refused}"
    );
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(read["annotation"]["tags"], json!(["mine"]), "{read}");
    // The summary came from a profile, so an agent may replace it.
    let accepted = agent("summarize", json!({"summary":"An agent's summary."}));
    assert!(accepted["result"]["isError"].is_null(), "{accepted}");
}

#[test]
fn the_persons_fields_carry_forward_to_the_next_revision() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    set_by_hand(
        &fixture,
        "1",
        json!({"summary":"Written by hand.","tags":["by-hand"],"model":"synthetic","revision":revision}),
    );
    // The person edits the file; their fields carry forward as theirs.
    fs::write(fixture.path("note.txt"), "a plain note, edited later").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let refused = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":1,"task":"summarize","revision":revision,"model":"m",
            "result":{"summary":"An agent's summary."}}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    // An agent's pending batch writes no model summary over the person's.
    let batch = fixture.mcp_response(
        &["--allow-annotate", "--allow-content"],
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","pending":true}),
    );
    assert!(batch["result"]["isError"].is_null(), "{batch}");
    assert!(
        batch.to_string().contains("written by the person"),
        "{batch}"
    );
    // Without content the kept file answers as a saved one would: a
    // pending run passes it as done, and says nothing of who wrote which
    // field (AUG-006, IFACE-027).
    let without = fixture.mcp_response(
        &["--allow-annotate"],
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","pending":true}),
    );
    let items: Value =
        serde_json::from_str(without["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        items,
        json!({"budget_reached":false,"items":[],"next_cursor":null,"processed":0,"skipped":1}),
        "{items}"
    );
    let unpended = fixture.mcp_response(
        &["--allow-annotate"],
        "annotate_files",
        json!({"model":"fake","tasks":"summarize"}),
    );
    let unpended: Value =
        serde_json::from_str(unpended["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        unpended["items"][0],
        json!({"file_id":1,"status":"processed"}),
        "{unpended}"
    );
    // The person's run shows what it would replace, as for one revision.
    let plan = fixture.run_args(&["file", "tag", "1", "--model", "fake", "--plan"]);
    assert_eq!(plan["replaces_hand_written"], json!(["tags"]), "{plan}");
    // The person changes the summary; the carried tags stay theirs.
    set_by_hand(
        &fixture,
        "1",
        json!({"summary":"Rewritten by hand.","model":"synthetic","revision":revision}),
    );
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(
        read["annotation"]["summary"], "Rewritten by hand.",
        "{read}"
    );
    assert_eq!(read["annotation"]["tags"], json!(["by-hand"]), "{read}");
    assert_eq!(
        read["annotation_status"].as_str().unwrap_or("current"),
        "current"
    );
    let again = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":1,"task":"tag","revision":revision,"model":"m",
            "result":{"tags":["agent"]}}),
    );
    assert_eq!(again["result"]["isError"], true, "{again}");
}

#[test]
fn plans_built_from_embedded_tags_need_content() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.tiff"), exif_fixture()).unwrap();
    fs::write(fixture.path("letter.txt"), "a letter").unwrap();
    for scheme in ["photo-camera", "photo-date", "audio"] {
        let refused = fixture.mcp_response(&[], "plan_organization", json!({"scheme":scheme}));
        assert_eq!(refused["result"]["isError"], true, "{scheme}: {refused}");
        assert!(refused.to_string().contains("--allow-content"), "{refused}");
    }
    let documents = fixture.mcp_response(&[], "plan_organization", json!({"scheme":"documents"}));
    assert!(documents["result"]["isError"].is_null(), "{documents}");
    // A plan the person made from camera tags is not shown without content.
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "photo-camera"]);
    let shown = fixture.mcp_response(&[], "show_plan", json!({"plan_id":plan["plan_id"]}));
    assert!(!shown.to_string().contains("Maker"), "{shown}");
}

#[test]
fn env_names_never_return_a_profiles_key_variable() {
    let fixture = Fixture::new();
    fs::write(
        fixture.path(".env"),
        "FILEPNT_TEST_PROFILE_KEY=x\nOTHER_NAME=y\n",
    )
    .unwrap();
    fs::create_dir(fixture.path("app")).unwrap();
    fs::write(
        fixture.path("app/.env"),
        "FILEPNT_TEST_PROFILE_KEY=x\nAPP_NAME=y\n",
    )
    .unwrap();
    fixture.write_config(&format!(
        "[model keyed]\nendpoint = http://127.0.0.1:18999/v1\nmodel = fake\nkey_env = FILEPNT_TEST_PROFILE_KEY\nenv_file = {}\nprivate = no\n\n[folder {}]\nallow = env-names\n",
        fixture.path(".env").display(),
        folder_key(&fixture.path(""))
    ));
    // The file a profile reads its key from is not inspected at all.
    let refused = fixture.mcp_response(&["--allow-env-names"], "env_names", json!({"path":".env"}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        !refused.to_string().contains("FILEPNT_TEST_PROFILE_KEY"),
        "{refused}"
    );
    // Elsewhere, a key variable a profile names is left out.
    let other = fixture.mcp_response(
        &["--allow-env-names"],
        "env_names",
        json!({"path":"app/.env"}),
    );
    assert!(other["result"]["isError"].is_null(), "{other}");
    let text = other.to_string();
    assert!(text.contains("APP_NAME"), "{text}");
    assert!(!text.contains("FILEPNT_TEST_PROFILE_KEY"), "{text}");
    // The command line holds the same, at a terminal and from a script.
    for person in [true, false] {
        let run = |path: &str| {
            let mut command = fixture.command();
            if !person {
                command.env_remove("FILEPNT_TEST_TERMINAL");
            }
            command.args(["env-names", path]).output().unwrap()
        };
        let refused = run(".env");
        assert!(!refused.status.success(), "{refused:?}");
        let shown = format!("{refused:?}");
        assert!(!shown.contains("FILEPNT_TEST_PROFILE_KEY"), "{shown}");
        let other = run("app/.env");
        assert!(other.status.success(), "{other:?}");
        let names: Value = serde_json::from_slice(&other.stdout).unwrap();
        assert_eq!(names["names"], json!(["APP_NAME"]), "{names}");
    }
}

#[test]
fn an_agents_own_batch_does_not_change_what_it_sees() {
    let fixture = Fixture::new();
    fs::write(fixture.path("plain.txt"), "an ordinary note").unwrap();
    fs::write(fixture.path("notes.txt"), "token = fixturevalue123").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let agent = |name: &str, arguments: Value| -> Value {
        let response = fixture.mcp_response(&["--allow-annotate"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let view = || {
        let files = agent("list_files", json!({}));
        let notes = files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == "notes.txt")
            .unwrap()["metadata"]["sensitive"]
            .clone();
        (
            notes,
            agent("status", json!({}))["annotations"]["sensitive"].clone(),
        )
    };
    let before = view();
    agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize"}),
    );
    assert_eq!(view(), before);
}

#[test]
fn mcp_start_changes_nothing_of_the_persons() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "legacy content").unwrap();
    fixture.run("index");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE annotations (file INTEGER PRIMARY KEY, revision TEXT NOT NULL,
            data TEXT NOT NULL, recorded TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);",
    )
    .unwrap();
    drop(db);
    // The server starts, and every call answers with the refusal.
    let refused = fixture.mcp_response(&[], "status", json!({}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("run `filepnt index` first"),
        "{refused}"
    );
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let legacy: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='annotations')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(legacy, "the agent's start migrated the person's inventory");

    // A table this version adds is an upgrade too, and an agent's read
    // caches nothing.
    db.execute_batch("DROP TABLE annotations; DROP TABLE detected_sensitive;")
        .unwrap();
    drop(db);
    let refused = fixture.mcp_response(&[], "status", json!({}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    fixture.run("index");
    fixture.mcp("read_file", json!({"file_id":1}));
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let cached: i64 = db
        .query_row("SELECT count(*) FROM extract_cache", [], |row| row.get(0))
        .unwrap();
    assert_eq!(cached, 0, "an agent's read wrote the extract cache");
}

#[test]
fn every_list_pages_and_a_stale_read_cursor_is_refused() {
    let fixture = Fixture::new();
    fs::write(fixture.path("long.txt"), "word ".repeat(400)).unwrap();
    fixture.run("index");
    for name in ["list_tasks", "list_jobs", "list_schemes", "list_models"] {
        let result = fixture.mcp(name, json!({}));
        assert!(result["items"].is_array(), "{name}: {result}");
        assert!(result.get("next_cursor").is_some(), "{name}: {result}");
    }
    let page = fixture.mcp("read_file", json!({"file_id":1,"limit":100}));
    let cursor = page["next_cursor"].clone();
    assert!(cursor.is_string(), "{page}");
    fs::write(fixture.path("long.txt"), "short").unwrap();
    let response = fixture.mcp_response(
        &["--allow-content"],
        "read_file",
        json!({"file_id":1,"cursor":cursor}),
    );
    assert_eq!(response["result"]["isError"], true, "{response}");
}

#[test]
fn low_findings_of_audit_three_hold() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a note").unwrap();
    fixture.run("index");
    // Internal command names are not commands a person can type.
    let refused = fixture.command().arg("internal-files").output().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no command"));
    // sexual_content takes a boolean only.
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let legacy = fixture.submit(
        &["annotation", "set", "1"],
        &json!({"sexual_content":"absent","model":"m","revision":revision}),
    );
    assert!(!legacy.status.success(), "{legacy:?}");
    // A stateless request names its client (A10).
    let mut process = fixture
        .command()
        .args(["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        process.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"index",
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"stateless-client","version":"1"}}}})
    )
    .unwrap();
    assert!(process.wait_with_output().unwrap().status.success());
    let events = fixture.run_args(&["event", "list", "--limit", "5"]);
    assert!(
        events.to_string().contains("mcp:stateless-client"),
        "{events}"
    );
}

#[test]
fn a_script_is_guarded_like_an_agent() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let person = set_from(
        &fixture,
        true,
        "1",
        &json!({"tags":["mine"],"model":"synthetic","revision":revision}),
    );
    assert!(person.status.success(), "{person:?}");
    let script = set_from(
        &fixture,
        false,
        "1",
        &json!({"tags":["scripted"],"model":"synthetic","revision":revision}),
    );
    assert!(!script.status.success(), "{script:?}");
    let refusal = String::from_utf8_lossy(&script.stderr);
    assert!(refusal.contains("written by the person"), "{refusal}");
    assert!(refusal.contains("--file PATH"), "{refusal}");
    // The person gives the same data without a pipe.
    let input = fixture.0.join("annotation.json");
    fs::write(
        &input,
        json!({"tags":["mine","more"],"model":"synthetic","revision":revision}).to_string(),
    )
    .unwrap();
    let mut by_file = fixture.command();
    let by_file = as_person(&mut by_file)
        .args(["annotation", "set", "1", "--file"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(by_file.status.success(), "{by_file:?}");
    let events = fixture
        .run_args(&["event", "list", "--limit", "20"])
        .to_string();
    assert!(events.contains("cli:terminal"), "{events}");
    // A script's own field is not the person's: an agent may replace it.
    let script = set_from(
        &fixture,
        false,
        "1",
        &json!({"summary":"Scripted.","model":"synthetic","revision":revision}),
    );
    assert!(script.status.success(), "{script:?}");
    let agent = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":1,"task":"summarize","revision":revision,"model":"m",
            "result":{"summary":"An agent's."}}),
    );
    assert!(agent["result"]["isError"].is_null(), "{agent}");
}

#[test]
fn a_field_without_a_recorded_author_is_the_persons() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let read = fixture.run_args(&["file", "read", "1"]);
    let revision = read["revision"].clone();
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    // As stored: answers carry times in RFC 3339, the inventory nanoseconds.
    let metadata: Value = serde_json::from_str(
        &db.query_row("SELECT metadata FROM files LIMIT 1", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap(),
    )
    .unwrap();
    db.execute(
        "INSERT INTO file_annotations(identity,revision,data) VALUES (?1,?2,?3)",
        rusqlite::params![
            metadata["platform"]["identity"].as_str().unwrap(),
            revision.as_str().unwrap(),
            json!({"tags":["legacy"],"model":"old","observed":{"bytes":metadata["bytes"],
                "modified_ns":metadata["modified_ns"]}})
            .to_string()
        ],
    )
    .unwrap();
    drop(db);
    // A later profile run writes the summary; the legacy tags stay the person's.
    let mut run = fixture.command();
    as_person(&mut run).args([
        "file",
        "summarize",
        "1",
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    assert!(run.output().unwrap().status.success());
    let refused = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":1,"task":"tag","revision":revision,"model":"m","result":{"tags":["agent"]}}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
}

#[test]
fn the_persons_profile_run_keeps_their_text_as_history() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    let set = set_from(
        &fixture,
        true,
        "1",
        &json!({"summary":"By hand.","model":"synthetic","revision":revision}),
    );
    assert!(set.status.success(), "{set:?}");
    let summarize = |extra: &[&str]| {
        let mut run = fixture.command();
        as_person(&mut run)
            .args([
                "file",
                "summarize",
                "1",
                "--model",
                "fake",
                "--skip-indexing",
            ])
            .args(extra);
        run.output().unwrap()
    };
    // --plan lists what the run would replace and changes nothing.
    let plan = summarize(&["--plan"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(plan["replaces_hand_written"], json!(["summary"]), "{plan}");
    // At a terminal the run asks first; no answer changes nothing.
    let declined = summarize(&[]);
    assert!(!declined.status.success(), "{declined:?}");
    assert!(String::from_utf8_lossy(&declined.stderr).contains("Replace it? [y/N]"));
    assert_eq!(
        fixture.run_args(&["file", "read", "1"])["annotation"]["summary"],
        "By hand."
    );
    let output = summarize(&["--yes"]);
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["replaced_hand_written"],
        json!(["summary"]),
        "{result}"
    );
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(read["annotation"]["summary"], "A synthetic note.");
    assert_eq!(
        read["annotation"]["history"][0]["summary"], "By hand.",
        "{read}"
    );
}

#[test]
fn without_content_history_and_version_are_left_out() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            "1",
            &json!({"summary":"By hand.","model":"s","revision":revision})
        )
        .status
        .success()
    );
    fs::write(fixture.path("note.txt"), "a plain note, edited").unwrap();
    fixture.run("index");
    // The person's own profile run replaces the carried summary, keeping it
    // as history.
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    fixture.run_args(&["file", "summarize", "1", "--model", "fake", "--yes"]);
    let response = fixture.mcp_response(&[], "list_files", json!({}));
    let files: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let data = &files["items"][0]["annotation"]["data"];
    for key in ["authors", "actor", "profile", "model", "history", "version"] {
        assert!(
            data.get(key).is_none(),
            "{key} shown without content: {files}"
        );
    }
}

#[test]
fn detection_happens_at_index_and_at_once_on_a_read() {
    let fixture = Fixture::new();
    fs::write(fixture.path("plain.txt"), "an ordinary note").unwrap();
    fs::write(fixture.path("notes.txt"), "token = fixturevalue123").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let flag = |path: &str| {
        let response = fixture.mcp_response(&[], "list_files", json!({}));
        let files: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path)
            .unwrap()["metadata"]["sensitive"]
            .clone()
    };
    // Flagged before any agent sees the file, and the reason is never shown.
    assert_eq!(flag("notes.txt"), true);
    // A file changed since the scan is flagged at once when read.
    fs::write(fixture.path("plain.txt"), "password = fixturevalue456").unwrap();
    let plain = fixture.run("file list")["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "plain.txt")
        .unwrap()["file_id"]
        .clone();
    let response = fixture.mcp_response(
        &["--allow-annotate"],
        "summarize_file",
        json!({"file_id":plain,"model":"fake","skip_indexing":true}),
    );
    assert!(response.to_string().contains("sensitive"), "{response}");
    assert_eq!(flag("plain.txt"), true);
}

#[test]
fn a_tag_built_plan_shows_no_target_without_content() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.tiff"), exif_fixture()).unwrap();
    let plan = fixture.run_args(&["organization", "plan", "--scheme", "photo-camera"]);
    let id = plan["plan_id"].clone();
    let bare =
        |name: &str, arguments: Value| fixture.mcp_response(&["--allow-apply"], name, arguments);
    // Without content: counts only, and no move into tag-built paths.
    let shown = bare("show_plan", json!({"plan_id":id}));
    assert!(shown["result"]["isError"].is_null(), "{shown}");
    assert!(!shown.to_string().contains("Maker"), "{shown}");
    let plans = bare("list_plans", json!({}));
    assert!(!plans.to_string().contains("Maker"), "{plans}");
    for name in ["apply_plan", "revert_plan"] {
        let refused = bare(name, json!({"plan_id":id}));
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(refused.to_string().contains("--allow-content"), "{refused}");
    }
    assert!(fixture.path("photo.tiff").exists());
    // With content an agent may apply it; without, the record still hides it.
    let applied = fixture.mcp_response(
        &["--allow-apply", "--allow-content"],
        "apply_plan",
        json!({"plan_id":id}),
    );
    assert!(applied["result"]["isError"].is_null(), "{applied}");
    let events = bare("list_events", json!({"limit":100}));
    assert!(!events.to_string().contains("Maker"), "{events}");
    let listed: Value =
        serde_json::from_str(events["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let run = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "moved")
        .unwrap()["run_id"]
        .clone();
    let shown_run = bare("show_run", json!({"run_id":run}));
    assert!(!shown_run.to_string().contains("Maker"), "{shown_run}");
    let shown = bare("show_plan", json!({"plan_id":id}));
    assert!(!shown.to_string().contains("Maker"), "{shown}");
}

#[test]
fn mcp_creates_no_database_and_no_private_store() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    // The server starts in a folder never indexed, lists its tools, and
    // answers every call with the refusal the person's client shows.
    let mut server = fixture
        .command()
        .args(["mcp", "--allow-content"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = server.stdin.take().unwrap();
        for request in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"index","arguments":{}}}),
        ] {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let served = server.wait_with_output().unwrap();
    assert!(served.status.success(), "{served:?}");
    let responses: Vec<Value> = String::from_utf8_lossy(&served.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(responses[1]["result"]["tools"].as_array().unwrap().len() > 10);
    for call in &responses[2..4] {
        assert_eq!(call["result"]["isError"], true, "{call}");
        assert!(
            call["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("run `filepnt index` first"),
            "{call}"
        );
    }
    assert!(!fixture.0.join("inventory.sqlite3").exists());
    fs::create_dir(fixture.path("diary")).unwrap();
    fs::create_dir(fixture.path("diary/.filepnt-private")).unwrap();
    fs::write(fixture.path("diary/day.txt"), "a day").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    // A private folder with no store is skipped; the rest is done.
    let response = fixture.mcp_response(
        &["--allow-content"],
        "standardize_tags",
        json!({"model":"caller"}),
    );
    assert!(response["result"]["isError"].is_null(), "{response}");
    let batch = fixture.mcp_response(
        &["--allow-content"],
        "annotate_files",
        json!({"model":"caller","tasks":"summarize","pending":true,"recursive":true}),
    );
    assert!(batch["result"]["isError"].is_null(), "{batch}");
    let batch: Value =
        serde_json::from_str(batch["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(batch["processed"], 1, "{batch}");
    assert_eq!(batch["skipped"], 1, "{batch}");
    assert!(
        !fixture
            .path("diary/.filepnt-private/annotations.sqlite3")
            .exists(),
        "{response}"
    );
}

#[test]
fn an_agent_does_not_label_the_persons_tags() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            "1",
            &json!({"tags":["handwritten"],"model":"s","revision":revision})
        )
        .status
        .success()
    );
    let response = fixture.mcp_response(
        &["--allow-content"],
        "standardize_tags",
        json!({"model":"caller"}),
    );
    assert!(!response.to_string().contains("handwritten"), "{response}");
    let prepared: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(prepared["hand_written_tags_kept"], 1, "{prepared}");
}

#[test]
fn mcp_at_the_default_location_creates_no_folder_and_refuses_any_call() {
    let fixture = Fixture::new();
    let home = fixture.0.join("fresh-home");
    let mut server = json_command()
        .env("FILEPNT_HOME", &home)
        .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
        .arg("--root")
        .arg(fixture.path(""))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = server.stdin.take().unwrap();
        for request in [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status","arguments":{}}}),
            // Invalid arguments get the same sentence, not a validation error.
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_files","arguments":{"limit":"many"}}}),
        ] {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let served = server.wait_with_output().unwrap();
    assert!(served.status.success(), "{served:?}");
    let text = String::from_utf8_lossy(&served.stdout);
    assert_eq!(
        text.matches("run `filepnt index` first").count(),
        2,
        "{text}"
    );
    assert!(!home.exists(), "the server created the data folder");
}

#[test]
fn agent_sees_schema_changes_committed_in_a_live_wal() {
    let f = Fixture::new();
    f.run("index");
    let path = f.0.join("inventory.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE content_checked; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    let sql: String = include_str!("../src/schema.sql")
        .split(';')
        .find(|s| s.contains("CREATE TABLE IF NOT EXISTS content_checked "))
        .unwrap()
        .to_owned();
    db.execute_batch(&sql).unwrap();
    let result = f.mcp_response(&[], "status", json!({}));
    assert_ne!(result["result"]["isError"], true, "{result}");
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); DROP TABLE content_checked;")
        .unwrap();
    let refused = f.mcp_response(&[], "status", json!({}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
}

#[test]
fn an_upgrade_check_leaves_no_wal_beside_the_inventory() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fixture.run("index");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute_batch("DROP TABLE content_checked; PRAGMA journal_mode = DELETE;")
        .unwrap();
    drop(db);
    let side = |suffix: &str| fixture.0.join(format!("inventory.sqlite3{suffix}"));
    for suffix in ["-wal", "-shm"] {
        assert!(!side(suffix).exists());
    }
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    drop(db);
    let refused = fixture.mcp_response(&[], "status", json!({}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    for suffix in ["-wal", "-shm"] {
        assert!(!side(suffix).exists(), "the check left {suffix}");
    }
}

#[test]
fn the_persons_batch_plans_and_asks_before_replacing() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fs::write(fixture.path("other.txt"), "another note").unwrap();
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let note = fixture.run("file list")["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "note.txt")
        .unwrap()["file_id"]
        .to_string();
    let revision = fixture.run_args(&["file", "read", &note])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            &note,
            &json!({"summary":"By hand.","model":"s","revision":revision})
        )
        .status
        .success()
    );
    // A new file after the last scan: --plan must not index it.
    fs::write(fixture.path("later.txt"), "a later note").unwrap();
    let annotate = |extra: &[&str]| {
        let mut run = fixture.command();
        as_person(&mut run)
            .args([
                "file",
                "annotate",
                "--model",
                "fake",
                "--tasks",
                "summarize",
            ])
            .args(extra);
        run.output().unwrap()
    };
    let plan = annotate(&["--plan"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(
        plan["replaces_hand_written"][0]["path"], "note.txt",
        "{plan}"
    );
    assert_eq!(
        plan["replaces_hand_written"][0]["fields"],
        json!(["summary"])
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        !fixture.run("file list").to_string().contains("later.txt"),
        "--plan indexed"
    );
    let declined = annotate(&[]);
    assert!(!declined.status.success(), "{declined:?}");
    assert!(String::from_utf8_lossy(&declined.stderr).contains("note.txt (summary)"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(annotate(&["--yes"]).status.success());
    let read = fixture.run_args(&["file", "read", &note]);
    assert_eq!(
        read["annotation"]["history"][0]["summary"], "By hand.",
        "{read}"
    );
}

#[test]
fn a_label_mapped_before_the_person_wrote_the_tag_is_not_theirs() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first note").unwrap();
    fs::write(fixture.path("b.txt"), "second note").unwrap();
    fixture.run("index");
    let files = fixture.run("file list");
    let id = |name: &str| {
        files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()["file_id"]
            .clone()
    };
    let revision =
        fixture.run_args(&["file", "read", &id("a.txt").to_string()])["revision"].clone();
    // An agent tags a.txt "beach" and maps it.
    fixture.mcp(
        "submit_task",
        json!({"file_id":id("a.txt"),"task":"tag","revision":revision,"model":"m",
            "result":{"tags":["beach"]}}),
    );
    let prepared = fixture.mcp("standardize_tags", json!({"model":"caller"}));
    let mapped = fixture.mcp(
        "submit_task",
        json!({"task":"standardize_tags","revision":prepared["revision"],"model":"m",
            "result":{"mapping":{"beach":"Coast"}}}),
    );
    assert_eq!(mapped["hand_written_tags_kept"], 0, "{mapped}");
    // Then the person writes "beach" on b.txt by hand.
    let b = id("b.txt").to_string();
    let revision = fixture.run_args(&["file", "read", &b])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            &b,
            &json!({"tags":["beach"],"model":"s","revision":revision})
        )
        .status
        .success()
    );
    let listed = fixture.mcp("list_files", json!({}));
    let annotation = |name: &str| {
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()["annotation"]["data"]
            .clone()
    };
    assert_eq!(annotation("a.txt")["standardized_tags"], json!(["Coast"]));
    assert!(
        annotation("b.txt")["standardized_tags"].is_null(),
        "{listed}"
    );
    // The person's own run labels it, and then it is theirs.
    let mut prepare = fixture.command();
    let prepared = as_person(&mut prepare)
        .args(["tag", "standardize", "--model", "caller"])
        .output()
        .unwrap();
    let prepared: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    assert_eq!(prepared["context"]["tags"], json!(["beach"]), "{prepared}");
    let input = fixture.0.join("mapping.json");
    fs::write(
        &input,
        json!({"revision":prepared["revision"],"model":"s","result":{"mapping":{"beach":"Shore"}}})
            .to_string(),
    )
    .unwrap();
    let mut submit = fixture.command();
    let submitted = as_person(&mut submit)
        .args(["task", "submit", "--task", "standardize_tags", "--file"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(submitted.status.success(), "{submitted:?}");
    let listed = fixture.mcp("list_files", json!({}));
    assert!(listed.to_string().contains("Shore"), "{listed}");
    // An agent's run never takes up a tag the person's run labelled: it has
    // nothing to map, and a mapping naming that tag is refused.
    let again = fixture.mcp("standardize_tags", json!({"model":"caller"}));
    assert_eq!(again["status"], "current", "{again}");
    let refused = fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"task":"standardize_tags","revision":prepared["revision"],"model":"m",
            "result":{"mapping":{"beach":"Sand"}}}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let listed = fixture.mcp("list_files", json!({}));
    assert!(listed.to_string().contains("Shore"), "{listed}");
    assert!(!listed.to_string().contains("Sand"), "{listed}");
}

#[test]
fn a_script_is_guarded_in_submit_standardize_and_batch() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            "1",
            &json!({"summary":"By hand.","tags":["mine"],"model":"s","revision":revision})
        )
        .status
        .success()
    );
    let script = |args: &[&str], input: Option<&Value>| {
        let mut command = fixture.command();
        command
            .env_remove("FILEPNT_TEST_TERMINAL")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(input) = input {
            writeln!(stdin, "{input}").unwrap();
        }
        drop(stdin);
        child.wait_with_output().unwrap()
    };
    let submitted = script(
        &["task", "submit", "1", "--task", "summarize"],
        Some(&json!({"revision":revision,"model":"m","result":{"summary":"Scripted."}})),
    );
    assert!(!submitted.status.success(), "{submitted:?}");
    assert!(String::from_utf8_lossy(&submitted.stderr).contains("--file PATH"));
    let standardized = script(&["tag", "standardize", "--model", "fake"], None);
    assert!(standardized.status.success(), "{standardized:?}");
    let standardized: Value = serde_json::from_slice(&standardized.stdout).unwrap();
    assert_eq!(standardized["hand_written_tags_kept"], 1, "{standardized}");
    // The batch runs, and the person's field fails for the script.
    let batch = script(
        &[
            "file",
            "annotate",
            "--model",
            "fake",
            "--tasks",
            "summarize",
        ],
        None,
    );
    let batch: Value = serde_json::from_slice(&batch.stdout).unwrap();
    assert_eq!(batch["items"][0]["status"], "failed", "{batch}");
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(read["annotation"]["summary"], "By hand.", "{read}");
}

#[test]
fn detected_and_marked_files_look_alike_everywhere() {
    let fixture = Fixture::new();
    fs::write(fixture.path("credentials.json"), "{}").unwrap();
    fs::write(fixture.path("notes.txt"), "token = fixturevalue123").unwrap();
    fs::write(fixture.path("plain.txt"), "nothing here").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let agent = |name: &str, arguments: Value| {
        let response = fixture.mcp_response(&["--allow-annotate"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let listed = agent("list_files", json!({}));
    let entry = |name: &str| {
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()
            .clone()
    };
    let keys =
        |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
    let (marked, detected) = (entry("credentials.json"), entry("notes.txt"));
    assert_eq!(keys(&marked), keys(&detected));
    assert_eq!(keys(&marked["metadata"]), keys(&detected["metadata"]));
    assert_eq!(marked["metadata"]["sensitive"], true);
    assert_eq!(detected["metadata"]["sensitive"], true);
    assert_eq!(marked["annotation"], detected["annotation"]);
    // Reading either gives the same answer but for the file's id.
    let read = |entry: &Value| {
        let response = fixture.mcp_response(
            &["--allow-annotate"],
            "summarize_file",
            json!({"file_id":entry["file_id"],"model":"fake","skip_indexing":true}),
        );
        let mut answer: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        answer.as_object_mut().unwrap().remove("file_id");
        answer
    };
    assert_eq!(read(&marked), read(&detected));
    let read_file = |entry: &Value| {
        let response = fixture.mcp_response(
            &["--allow-annotate", "--allow-content"],
            "read_file",
            json!({"file_id":entry["file_id"]}),
        );
        assert!(response["result"]["isError"].is_null(), "{response}");
        let mut answer: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        answer.as_object_mut().unwrap().remove("file_id");
        answer
    };
    assert_eq!(read_file(&marked), read_file(&detected));
    // A batch skips both alike.
    let batch = agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","skip_indexing":true}),
    );
    assert_eq!(batch["items"].as_array().unwrap().len(), 1, "{batch}");
    let status = agent("status", json!({}));
    assert_eq!(status["annotations"]["sensitive"], 2, "{status}");
    let events = agent("list_events", json!({"limit":100}));
    assert!(!events.to_string().contains("detected"), "{events}");
    let added: Vec<&Value> = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "added" && event["path"] != "plain.txt")
        .collect();
    assert_eq!(added.len(), 2, "{events}");
    assert_eq!(keys(&added[0]["after"]), keys(&added[1]["after"]));
    // Every later event on the two files has the same shape for both:
    // changed, moved, then gone.
    fs::write(fixture.path("credentials.json"), "{\"a\":1}").unwrap();
    fs::write(fixture.path("notes.txt"), "token = fixturevalue456").unwrap();
    fixture.run("index");
    fs::create_dir(fixture.path("moved")).unwrap();
    for name in ["credentials.json", "notes.txt"] {
        fs::rename(fixture.path(name), fixture.path(&format!("moved/{name}"))).unwrap();
    }
    fixture.run_args(&["index", "--recursive"]);
    for name in ["credentials.json", "notes.txt"] {
        fs::remove_file(fixture.path(&format!("moved/{name}"))).unwrap();
    }
    fixture.run_args(&["index", "--recursive"]);
    let events = agent("list_events", json!({"limit":100}));
    assert!(!events.to_string().contains("detected"), "{events}");
    let shape = |event: &Value| -> Vec<Vec<String>> {
        let side = |side: &Value| {
            side.as_object()
                .map_or(vec![], |o| o.keys().cloned().collect())
        };
        vec![keys(event), side(&event["before"]), side(&event["after"])]
    };
    let mut kinds = std::collections::BTreeSet::new();
    for kind in ["modified", "external_move", "missing"] {
        let of_kind: Vec<&Value> = events["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == kind && !event.to_string().contains("plain.txt"))
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        assert_eq!(of_kind.len(), 2, "{kind}: {events}");
        assert_eq!(shape(of_kind[0]), shape(of_kind[1]), "{kind}: {events}");
        kinds.insert(kind);
    }
    assert_eq!(kinds.len(), 3, "{kinds:?} {events}");
}

#[test]
fn every_tag_built_plan_and_its_reversal_need_content() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.tiff"), exif_fixture()).unwrap();
    fs::write(fixture.path("song.wav"), wav_fixture()).unwrap();
    let bare =
        |name: &str, arguments: Value| fixture.mcp_response(&["--allow-apply"], name, arguments);
    let full = |name: &str, arguments: Value| {
        let response = fixture.mcp_response(&["--allow-apply", "--allow-content"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let hidden = |id: &Value, tag: &str| {
        let shown = bare("show_plan", json!({"plan_id":id}));
        assert!(shown["result"]["isError"].is_null(), "{shown}");
        assert!(!shown.to_string().contains(tag), "{shown}");
        let refused = bare("apply_plan", json!({"plan_id":id}));
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(refused.to_string().contains("--allow-content"), "{refused}");
    };
    let mut date = Value::Null;
    // photo-date last: a newer plan leaves the earlier ones stale.
    for (scheme, tag) in [
        ("photo-camera", "Maker"),
        ("audio", "Singer"),
        ("photo-date", "Maker"),
    ] {
        let plan = fixture.run_args(&["organization", "plan", "--scheme", scheme]);
        assert!(plan.to_string().contains(tag), "{scheme}: {plan}");
        hidden(&plan["plan_id"], tag);
        if scheme == "photo-date" {
            date = plan["plan_id"].clone();
        }
    }
    assert!(fixture.path("photo.tiff").exists());
    assert!(fixture.path("song.wav").exists());
    // Its reversal moves files out of tag-built paths: the same holds.
    full("apply_plan", json!({"plan_id":date}));
    assert!(!fixture.path("photo.tiff").exists());
    let reversal = full("revert_plan", json!({"plan_id":date}));
    let undo = reversal["plan_id"].clone();
    let refused = bare("revert_plan", json!({"plan_id":date}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    hidden(&undo, "Maker");
    assert!(!fixture.path("photo.tiff").exists());
    full("apply_plan", json!({"plan_id":undo}));
    assert!(fixture.path("photo.tiff").exists());
}

#[test]
fn a_failed_tag_plan_lookup_refuses_the_move() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.tiff"), exif_fixture()).unwrap();
    fs::write(fixture.path("notes.txt"), "a note").unwrap();
    let other = fixture.run_args(&["organization", "plan", "--scheme", "documents"]);
    let tagged = fixture.run_args(&["organization", "plan", "--scheme", "photo-camera"]);
    // Another plan's row cannot be read, so the lookup fails.
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute(
        "UPDATE plans SET scheme=X'00' WHERE id=?1",
        [other["plan_id"].as_i64().unwrap()],
    )
    .unwrap();
    drop(db);
    let refused = fixture.mcp_response(
        &["--allow-apply"],
        "apply_plan",
        json!({"plan_id":tagged["plan_id"]}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(fixture.path("photo.tiff").exists(), "{refused}");
}

#[test]
fn without_content_annotation_events_name_no_actor() {
    let fixture = Fixture::new();
    fs::write(fixture.path("mine.txt"), "the person's note").unwrap();
    fs::write(fixture.path("theirs.txt"), "an agent's note").unwrap();
    fixture.run("index");
    let id = |name: &str| {
        fixture.run("file list")["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()["file_id"]
            .clone()
    };
    let mine = id("mine.txt").to_string();
    let revision = fixture.run_args(&["file", "read", &mine])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            &mine,
            &json!({"summary":"Mine.","model":"s","revision":revision})
        )
        .status
        .success()
    );
    let theirs = id("theirs.txt");
    let revision = fixture.run_args(&["file", "read", &theirs.to_string()])["revision"].clone();
    fixture.mcp(
        "submit_task",
        json!({"file_id":theirs,"task":"summarize","revision":revision,"model":"m",
            "result":{"summary":"Theirs."}}),
    );
    let events = |flags: &[&str]| {
        let response = fixture.mcp_response(flags, "list_events", json!({"limit":100}));
        let listed: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "annotated")
            .map(|event| (event["path"].clone(), event.get("actor").cloned()))
            .collect::<Vec<_>>()
    };
    let bare = events(&[]);
    assert!(
        bare.contains(&(json!("mine.txt"), None)),
        "the person's actor shown: {bare:?}"
    );
    // Nor the agent's: who wrote would tell the person's fields apart.
    assert!(bare.contains(&(json!("theirs.txt"), None)), "{bare:?}");
    let full = events(&["--allow-content"]);
    assert!(
        full.contains(&(json!("mine.txt"), Some(json!("cli:terminal")))),
        "{full:?}"
    );
}

#[test]
fn the_persons_batch_plan_follows_pending_and_asks_before_any_scan() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fs::write(fixture.path("other.txt"), "another note").unwrap();
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let id = |name: &str| {
        fixture.run("file list")["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == name)
            .unwrap()["file_id"]
            .to_string()
    };
    // other.txt has its summary, by hand; note.txt has only tags.
    for (name, annotation) in [
        ("other.txt", json!({"summary":"By hand."})),
        ("note.txt", json!({"tags":["kept"]})),
    ] {
        let file = id(name);
        let revision = fixture.run_args(&["file", "read", &file])["revision"].clone();
        let mut annotation = annotation;
        annotation["model"] = json!("s");
        annotation["revision"] = revision;
        assert!(
            set_from(&fixture, true, &file, &annotation)
                .status
                .success()
        );
    }
    let annotate = |extra: &[&str]| {
        let mut run = fixture.command();
        as_person(&mut run)
            .args([
                "file",
                "annotate",
                "--model",
                "fake",
                "--tasks",
                "summarize",
            ])
            .args(extra);
        run.output().unwrap()
    };
    let plan = |extra: &[&str]| {
        let output = annotate(&[&["--plan"], extra].concat());
        assert!(output.status.success(), "{output:?}");
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        let paths: Vec<Value> = plan["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["path"].clone())
            .collect();
        (plan, paths)
    };
    // With --pending only note.txt lacks a summary: nothing is replaced.
    let (pending, paths) = plan(&["--pending"]);
    assert_eq!(paths, vec![json!("note.txt")], "{pending}");
    assert!(
        pending["replaces_hand_written"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{pending}"
    );
    let (all, paths) = plan(&[]);
    assert_eq!(paths, vec![json!("note.txt"), json!("other.txt")], "{all}");
    assert_eq!(all["replaces_hand_written"][0]["path"], "other.txt");
    // A declined run indexes nothing: it asks before any scan.
    fs::write(fixture.path("later.txt"), "a later note").unwrap();
    let declined = annotate(&[]);
    assert!(!declined.status.success(), "{declined:?}");
    assert!(String::from_utf8_lossy(&declined.stderr).contains("other.txt (summary)"));
    assert!(
        !fixture.run("file list").to_string().contains("later.txt"),
        "a declined run indexed"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn an_inventory_without_the_persons_label_table_refuses_agents() {
    let fixture = Fixture::new();
    fs::write(fixture.path("b.txt"), "a note").unwrap();
    fixture.run("index");
    let b = fixture.run("file list")["items"][0]["file_id"].to_string();
    let revision = fixture.run_args(&["file", "read", &b])["revision"].clone();
    assert!(
        set_from(
            &fixture,
            true,
            &b,
            &json!({"tags":["beach"],"model":"s","revision":revision})
        )
        .status
        .success()
    );
    let mut prepare = fixture.command();
    let prepared = as_person(&mut prepare)
        .args(["tag", "standardize", "--model", "caller"])
        .output()
        .unwrap();
    let prepared: Value = serde_json::from_slice(&prepared.stdout).unwrap();
    let input = fixture.0.join("mapping.json");
    fs::write(
        &input,
        json!({"revision":prepared["revision"],"model":"s","result":{"mapping":{"beach":"Shore"}}})
            .to_string(),
    )
    .unwrap();
    let mut submit = fixture.command();
    let submitted = as_person(&mut submit)
        .args(["task", "submit", "--task", "standardize_tags", "--file"])
        .arg(&input)
        .output()
        .unwrap();
    assert!(submitted.status.success(), "{submitted:?}");
    assert!(
        fixture
            .mcp("list_files", json!({}))
            .to_string()
            .contains("Shore")
    );
    // An inventory from before the person's marks: an agent is refused
    // outright rather than shown a label no one can vouch for.
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute("DROP TABLE tag_vocabulary_person", []).unwrap();
    drop(db);
    for (name, arguments) in [
        ("list_files", json!({})),
        ("read_file", json!({"file_id":b.parse::<i64>().unwrap()})),
    ] {
        let refused = fixture.mcp_response(&["--allow-content"], name, arguments);
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(!refused.to_string().contains("Shore"), "{refused}");
        assert!(refused.to_string().contains("filepnt index"), "{refused}");
    }
}
