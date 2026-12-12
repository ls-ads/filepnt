// Proofs for indexing, history, jobs and moves: each test holds one clause
// of a requirement and fails if that behaviour breaks. They need the test
// seam: run them with `--features test-trust`.
#![cfg(feature = "test-trust")]

mod common;
use common::*;

use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

/// Every ledger event, newest first.
fn events(fixture: &Fixture) -> Vec<Value> {
    fixture.run_args(&["event", "list", "--limit", "100"])["items"]
        .as_array()
        .unwrap()
        .clone()
}

/// The paths in a list or search result, sorted, with `/` separators.
fn paths(result: &Value) -> Vec<String> {
    let mut paths: Vec<String> = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    paths.sort();
    paths
}

fn file_id(fixture: &Fixture, path: &str) -> String {
    let files = fixture.run("file list");
    files["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"].as_str().unwrap().replace('\\', "/") == path)
        .unwrap_or_else(|| panic!("{path} not in {files}"))["file_id"]
        .to_string()
}

fn set_modified(path: &Path, time: SystemTime) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// Noon UTC on a day given as days since 1970-01-01.
fn noon(days: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(days * 86_400 + 12 * 3_600)
}

fn database(fixture: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap()
}

fn organize(fixture: &Fixture) -> Value {
    fixture.run_args(&[
        "organization",
        "plan",
        "--scheme",
        "documents",
        "--order",
        "extension",
    ])
}

fn annotate(fixture: &Fixture, id: &str, summary: &str) {
    let read = fixture.run_args(&["file", "read", id]);
    set_by_hand(
        fixture,
        id,
        json!({"summary":summary,"model":"synthetic","revision":read["revision"]}),
    );
}

// IDX-003

#[test]
fn a_failed_scan_is_recorded_and_implies_no_deletion() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    fs::create_dir(fixture.path("sub")).unwrap();
    fs::write(fixture.path("sub/c.txt"), "c").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let before = events(&fixture).len();

    // b.txt goes, then a rule file the walk cannot read stops the scan.
    fs::remove_file(fixture.path("b.txt")).unwrap();
    fs::write(fixture.path("sub/.gitignore"), b"\x80\xff\n").unwrap();
    let failed = fixture
        .command()
        .args(["index", "--recursive"])
        .output()
        .unwrap();
    assert!(!failed.status.success(), "{failed:?}");

    let ledger = events(&fixture);
    let new: Vec<&Value> = ledger[..ledger.len() - before].iter().collect();
    let kinds: Vec<&str> = new.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["scan_failed", "scan_started"], "{ledger:?}");
    let run = new[0]["run_id"].as_i64().unwrap();
    assert_eq!(new[1]["run_id"], run);
    assert!(
        new[0]["path"].as_str().unwrap().contains(".gitignore"),
        "{}",
        new[0]
    );
    assert!(ledger.iter().all(|event| event["kind"] != "missing"));
    assert_eq!(
        fixture.run_args(&["run", "show", &run.to_string()])["status"],
        "failed"
    );
    // The row of the file the failed scan did not see is still there.
    assert_eq!(
        paths(&fixture.run("file list")),
        ["a.txt", "b.txt", "sub/c.txt"]
    );
}

#[test]
fn an_interrupted_scan_is_recorded_and_implies_no_deletion() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    fixture.run("index");
    // A scan killed mid-walk leaves its start and nothing else: its
    // snapshot is one transaction that never committed.
    let db = database(&fixture);
    db.execute(
        "INSERT INTO events(root,actor,kind) SELECT root,'cli:terminal','scan_started'
         FROM events LIMIT 1",
        [],
    )
    .unwrap();
    let interrupted = db.last_insert_rowid();
    fs::remove_file(fixture.path("b.txt")).unwrap();
    assert_eq!(paths(&fixture.run("file list")), ["a.txt", "b.txt"]);

    let next = fixture.run("index")["run_id"].as_i64().unwrap();
    let ledger = events(&fixture);
    let of_run = |run: i64| -> Vec<(String, String)> {
        ledger
            .iter()
            .filter(|event| event["run_id"] == run)
            .map(|event| {
                (
                    event["kind"].as_str().unwrap().to_owned(),
                    event["actor"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(
        of_run(interrupted),
        [
            ("scan_interrupted".to_owned(), "recovery".to_owned()),
            ("scan_started".to_owned(), "cli:terminal".to_owned())
        ]
    );
    assert_eq!(
        fixture.run_args(&["run", "show", &interrupted.to_string()])["status"],
        "interrupted"
    );
    // Only the completed scan after it records the file as missing.
    let missing: Vec<&Value> = ledger.iter().filter(|e| e["kind"] == "missing").collect();
    assert_eq!(missing.len(), 1, "{ledger:?}");
    assert_eq!(missing[0]["run_id"], next);
    assert_eq!(missing[0]["path"], "b.txt");
}

// IDX-005

#[test]
fn an_enclosing_repositorys_gitignore_applies_above_the_indexed_folder() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join(".git")).unwrap();
    fs::write(
        fixture.0.join(".gitignore"),
        "*.skip\nroot/ignored-folder/\n",
    )
    .unwrap();
    fs::write(fixture.path("kept.txt"), "kept").unwrap();
    fs::write(fixture.path("notes.skip"), "skipped").unwrap();
    fs::create_dir_all(fixture.path("nested")).unwrap();
    fs::write(fixture.path("nested/deep.skip"), "skipped").unwrap();
    fs::write(fixture.path("nested/deep.txt"), "kept").unwrap();
    fs::create_dir(fixture.path("ignored-folder")).unwrap();
    fs::write(fixture.path("ignored-folder/inside.txt"), "skipped").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    assert_eq!(
        paths(&fixture.run("file list")),
        ["kept.txt", "nested/deep.txt"]
    );
}

#[test]
fn cache_and_environment_directories_are_skipped_by_default() {
    let fixture = Fixture::new();
    let tools = [
        ".venv",
        "venv",
        "virtualenv",
        ".tox",
        ".nox",
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        "node_modules",
        "bower_components",
        ".pnpm-store",
        ".next",
        ".nuxt",
        ".gradle",
        ".dart_tool",
        ".pub-cache",
        ".build",
        ".bundle",
    ];
    for directory in tools {
        fs::create_dir(fixture.path(directory)).unwrap();
        fs::write(fixture.path(&format!("{directory}/cached.txt")), "x").unwrap();
    }
    fs::create_dir(fixture.path("cache-free")).unwrap();
    fs::write(fixture.path("cache-free/kept.txt"), "kept").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    assert_eq!(paths(&fixture.run("file list")), ["cache-free/kept.txt"]);
}

#[test]
fn build_output_names_are_skipped_inside_a_git_checkout_without_a_project_file() {
    let outputs = [
        "target", "dist", "build", "obj", "vendor", "pods", "carthage",
    ];
    let layout = |fixture: &Fixture| {
        fs::write(fixture.path("kept.txt"), "kept").unwrap();
        for directory in outputs {
            fs::create_dir(fixture.path(directory)).unwrap();
            fs::write(fixture.path(&format!("{directory}/output.txt")), "x").unwrap();
        }
        fixture.run_args(&["index", "--recursive"]);
        paths(&fixture.run("file list"))
    };
    // Outside any checkout and beside no project file, they are ordinary folders.
    let plain = Fixture::new();
    assert_eq!(layout(&plain).len(), outputs.len() + 1);
    // Inside a Git checkout they are build output, project file or not.
    let checkout = Fixture::new();
    fs::create_dir(checkout.0.join(".git")).unwrap();
    assert_eq!(layout(&checkout), ["kept.txt"]);
}

// IDX-008

#[test]
fn search_finds_files_by_kind_and_by_modification_date() {
    let fixture = Fixture::new();
    fs::write(fixture.path("notes.txt"), "notes").unwrap();
    fs::write(fixture.path("song.wav"), wav_fixture()).unwrap();
    fs::write(fixture.path("photo.png"), "not really a png").unwrap();
    // 2020-01-15, 2022-03-03 and 2024-06-01.
    set_modified(&fixture.path("notes.txt"), noon(18_276));
    set_modified(&fixture.path("song.wav"), noon(19_054));
    set_modified(&fixture.path("photo.png"), noon(19_875));
    fixture.run("index");
    let search = |args: &[&str]| paths(&fixture.run_args(&[&["search"], args].concat()));
    assert_eq!(search(&["--kind", "image"]), ["photo.png"]);
    assert_eq!(search(&["--kind", "audio"]), ["song.wav"]);
    assert_eq!(search(&["--kind", "document"]), ["notes.txt"]);
    assert!(search(&["--kind", "video"]).is_empty());
    assert_eq!(search(&["--modified-before", "2021-12-31"]), ["notes.txt"]);
    assert_eq!(search(&["--modified-after", "2022-03-04"]), ["photo.png"]);
    // Both bounds hold the day they name.
    assert_eq!(
        search(&[
            "--modified-after",
            "2022-03-03",
            "--modified-before",
            "2022-03-03"
        ]),
        ["song.wav"]
    );
    assert_eq!(
        search(&["--kind", "document", "--modified-after", "2021-01-01"]),
        Vec::<String>::new()
    );
    let row = &fixture.run_args(&["search", "--kind", "audio"])["items"][0];
    assert_eq!(row["kind"], "audio");
    assert_eq!(row["modified_date"], "2022-03-03");
    // The agent's face filters the same way.
    assert_eq!(
        paths(&fixture.mcp("search", json!({"kind":"image"}))),
        ["photo.png"]
    );
    assert_eq!(
        paths(&fixture.mcp(
            "search",
            json!({"modified_after":"2020-01-15","modified_before":"2022-03-03"})
        )),
        ["notes.txt", "song.wav"]
    );
}

// IDX-009

#[test]
fn status_reports_scheduled_jobs_and_model_profiles() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fixture.run("index");
    let configured = fixture
        .command()
        .args([
            "config",
            "set",
            "status-profile",
            "--endpoint",
            "http://127.0.0.1:18000/v1",
            "--model",
            "status-model",
        ])
        .output()
        .unwrap();
    assert!(configured.status.success(), "{configured:?}");
    let job = fixture.run_args(&["job", "add", "--minutes", "30"])["job_id"].clone();
    let status = fixture.run("status");
    assert_eq!(status["jobs"].as_array().unwrap().len(), 1, "{status}");
    assert_eq!(status["jobs"][0]["job_id"], job);
    assert_eq!(status["jobs"][0]["minutes"], 30);
    assert_eq!(status["jobs"][0]["status"], "installed");
    assert_eq!(status["jobs"][0]["mode"], "observe");
    let models = status["models"]["items"].as_array().unwrap_or_else(|| {
        panic!("{status}");
    });
    assert_eq!(models.len(), 1, "{status}");
    assert_eq!(models[0]["name"], "status-profile");
    assert_eq!(models[0]["model_id"], "status-model");
    // An agent sees both too.
    let agent = fixture.mcp("status", json!({}));
    assert_eq!(agent["jobs"][0]["job_id"], job);
    assert_eq!(agent["models"]["items"][0]["name"], "status-profile");
    fixture.run_args(&["job", "remove", job.as_str().unwrap()]);
}

// HIST-002

#[test]
fn prune_keeps_the_scan_an_unapplied_plan_refers_to() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "sample").unwrap();
    let first = fixture.run("index")["run_id"].as_i64().unwrap();
    let plan = organize(&fixture);
    let planned = plan["scan_id"].as_i64().unwrap();
    assert!(planned > first);
    fs::write(fixture.path("later.txt"), "later").unwrap();
    let latest = fixture.run("index")["run_id"].as_i64().unwrap();
    database(&fixture)
        .execute("UPDATE events SET happened='2000-01-01 00:00:00'", [])
        .unwrap();
    let pruned = fixture.run_args(&["prune", "--keep-days", "30", "--yes"]);
    assert!(pruned["deleted"].as_u64().unwrap() > 0, "{pruned}");
    let kept = events(&fixture);
    let runs: BTreeSet<i64> = kept.iter().map(|e| e["run_id"].as_i64().unwrap()).collect();
    assert!(!runs.contains(&first), "{kept:?}");
    assert!(
        kept.iter()
            .any(|e| e["run_id"] == planned && e["kind"] == "scan_completed"),
        "{kept:?}"
    );
    assert!(runs.contains(&latest));
    assert_eq!(
        fixture.run_args(&["plan", "show", &plan["plan_id"].to_string()])["status"],
        "preview"
    );
}

#[test]
fn prune_keeps_the_scan_a_jobs_last_run_refers_to() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "sample").unwrap();
    let first = fixture.run("index")["run_id"].as_i64().unwrap();
    let job = fixture.run_args(&["job", "add", "--minutes", "60"])["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ran = fixture.run_args(&["job", "run", &job])["run_id"]
        .as_i64()
        .unwrap();
    assert!(ran > first);
    fs::write(fixture.path("later.txt"), "later").unwrap();
    let latest = fixture.run("index")["run_id"].as_i64().unwrap();
    database(&fixture)
        .execute("UPDATE events SET happened='2000-01-01 00:00:00'", [])
        .unwrap();
    let pruned = fixture.run_args(&["prune", "--keep-days", "30", "--yes"]);
    assert!(pruned["deleted"].as_u64().unwrap() > 0, "{pruned}");
    let kept = events(&fixture);
    let runs: BTreeSet<i64> = kept.iter().map(|e| e["run_id"].as_i64().unwrap()).collect();
    assert!(!runs.contains(&first), "{kept:?}");
    assert!(
        kept.iter()
            .any(|e| e["run_id"] == ran && e["kind"] == "scan_completed"),
        "{kept:?}"
    );
    assert!(runs.contains(&latest));
    fixture.run_args(&["job", "remove", &job]);
}

// JOB-004, IFACE-036

#[test]
fn a_job_is_added_listed_run_and_removed_and_only_observes() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "sample").unwrap();
    fixture.run("index");
    let id = file_id(&fixture, "sample.txt");
    annotate(&fixture, &id, "A sample.");
    // A reviewed plan is waiting; a job must neither apply it nor annotate.
    let plan = organize(&fixture);
    assert_eq!(plan["counts"]["ready"], 1, "{plan}");

    let added = fixture.run_args(&["job", "add", "--minutes", "15"]);
    let job = added["job_id"].as_str().unwrap().to_owned();
    assert!(job.starts_with("filepnt-"), "{added}");
    assert_eq!(added["minutes"], 15);
    assert_eq!(added["status"], "installed");
    assert_eq!(added["mode"], "observe");
    // What the scheduler runs: this binary's `job run` for this job.
    let registered: Value =
        serde_json::from_slice(&fs::read(fixture.scheduler_dir().join(&job)).unwrap()).unwrap();
    assert_eq!(registered["minutes"], 15);
    let command: Vec<&str> = registered["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap())
        .collect();
    assert_eq!(command[command.len() - 3..], ["job", "run", job.as_str()]);

    let listed = fixture.run("job list");
    let rows = listed
        .as_array()
        .or_else(|| listed["items"].as_array())
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["job_id"], job);
    assert_eq!(rows[0]["minutes"], 15);
    assert_eq!(rows[0]["mode"], "observe");
    assert!(rows[0]["last_run_id"].is_null());

    fs::write(fixture.path("new.txt"), "new").unwrap();
    let before = events(&fixture)[0]["event_id"].as_i64().unwrap();
    let ran = fixture.run_args(&["job", "run", &job]);
    assert_eq!(ran["status"], "completed");
    assert_eq!(ran["job_id"], job);
    let run = ran["run_id"].clone();
    let listed = fixture.run("job list");
    let rows = listed
        .as_array()
        .or_else(|| listed["items"].as_array())
        .unwrap();
    assert_eq!(rows[0]["last_run_id"], run);
    // The job's events only observe: a scan and its result.
    let kinds: BTreeSet<String> = events(&fixture)
        .iter()
        .filter(|e| e["event_id"].as_i64().unwrap() > before)
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        ["added", "job_completed", "scan_completed", "scan_started"]
            .map(String::from)
            .into()
    );
    assert!(fixture.path("sample.txt").is_file());
    assert!(!fixture.path("txt").exists());
    assert_eq!(
        fixture.run_args(&["plan", "show", &plan["plan_id"].to_string()])["status"],
        "preview"
    );
    let annotated = fixture.run_args(&["file", "list", "--fields", "path,annotation_status"]);
    for item in annotated["items"].as_array().unwrap() {
        let expected = if item["path"] == "sample.txt" {
            "current"
        } else {
            "missing"
        };
        assert_eq!(item["annotation_status"], expected, "{item}");
    }

    let removed = fixture.run_args(&["job", "remove", &job]);
    assert_eq!(removed["job_id"], job);
    assert_eq!(removed["status"], "removed");
    assert!(!fixture.scheduler_dir().join(&job).exists());
    let listed = fixture.run("job list");
    assert!(
        listed
            .as_array()
            .or_else(|| listed["items"].as_array())
            .unwrap()
            .is_empty(),
        "{listed}"
    );
    let ledger = events(&fixture);
    for kind in ["job_installed", "job_uninstalled"] {
        assert!(
            ledger.iter().any(|e| e["kind"] == kind && e["path"] == job),
            "{kind}: {ledger:?}"
        );
    }
}

// IFACE-035

#[test]
fn mcp_shows_a_task_and_names_jobs_by_job_id() {
    let fixture = Fixture::new();
    let shown = fixture.mcp("show_task", json!({"task":"summarize"}));
    assert_eq!(shown, fixture.run_args(&["task", "show", "summarize"]));
    assert_eq!(shown["task"], "summarize");
    assert!(!shown["prompt"].as_str().unwrap().is_empty());
    assert_eq!(shown["output_schema"]["required"], json!(["summary"]));

    let call = |name: &str, arguments: Value| -> Value {
        let response = fixture.mcp_response(&["--allow-schedule"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let added = call("add_job", json!({"minutes":20}));
    let job = added["job_id"].as_str().unwrap().to_owned();
    assert!(job.starts_with("filepnt-"), "{added}");
    assert!(fixture.scheduler_dir().join(&job).is_file());
    let listed = call("list_jobs", json!({}));
    assert_eq!(listed["items"][0]["job_id"], job, "{listed}");
    assert_eq!(listed["items"][0]["minutes"], 20, "{listed}");
    let removed = call("remove_job", json!({"job_id":job}));
    assert_eq!(removed["job_id"], job);
    assert_eq!(removed["status"], "removed");
    assert!(
        call("list_jobs", json!({}))["items"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert!(!fixture.scheduler_dir().join(&job).exists());
}

// IFACE-005

#[test]
fn status_records_nothing_and_changes_nothing() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fixture.run("index");
    let database = fixture.0.join("inventory.sqlite3");
    let ledger = events(&fixture);
    let bytes = fs::read(&database).unwrap();
    let status = fixture.run("status");
    assert_eq!(status["files"], 1);
    fixture.mcp("status", json!({}));
    fixture.mcp_response(&[], "status", json!({}));
    assert_eq!(events(&fixture), ledger);
    assert_eq!(fs::read(&database).unwrap(), bytes);
    assert_eq!(fixture.run("status")["events"], status["events"]);
    let tools = fixture.run("tools");
    let status_tool = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "status")
        .unwrap();
    assert_eq!(status_tool["annotations"]["readOnlyHint"], true);
    assert_eq!(status_tool["annotations"]["destructiveHint"], false);
}

// AUG-002

#[test]
fn an_annotation_is_reported_stale_after_its_file_changes() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "first text").unwrap();
    fs::write(fixture.path("b.txt"), "other text").unwrap();
    fixture.run("index");
    let a = file_id(&fixture, "a.txt");
    let b = file_id(&fixture, "b.txt");
    annotate(&fixture, &a, "First.");
    annotate(&fixture, &b, "Other.");
    let statuses = || -> Vec<(String, String)> {
        fixture.run_args(&["file", "list", "--fields", "path,annotation_status"])["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["path"].as_str().unwrap().to_owned(),
                    item["annotation_status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(
        statuses(),
        [
            ("a.txt".into(), "current".into()),
            ("b.txt".into(), "current".into())
        ]
    );
    fs::write(fixture.path("a.txt"), "first text, changed").unwrap();
    fixture.run("index");
    assert_eq!(
        statuses(),
        [
            ("a.txt".into(), "stale".into()),
            ("b.txt".into(), "current".into())
        ]
    );
    let stale = fixture.run_args(&["search", "--status", "stale"]);
    assert_eq!(paths(&stale), ["a.txt"]);
    assert_eq!(stale["items"][0]["status"], "stale");
    // A stale summary is not shown as the file's.
    assert!(stale["items"][0].get("summary").is_none(), "{stale}");
    assert_eq!(
        paths(&fixture.run_args(&["search", "--status", "current"])),
        ["b.txt"]
    );
    assert_eq!(fixture.run("status")["annotations"]["stale"], 1);
}

// AUG-003

#[test]
fn an_annotated_file_renamed_on_the_same_volume_keeps_its_annotation() {
    let fixture = Fixture::new();
    fs::write(fixture.path("before.txt"), "renamed later").unwrap();
    fixture.run("index");
    let id = file_id(&fixture, "before.txt");
    annotate(&fixture, &id, "Renamed note.");
    fs::create_dir(fixture.path("moved")).unwrap();
    fs::rename(fixture.path("before.txt"), fixture.path("moved/after.txt")).unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let files = fixture.run_args(&["file", "list", "--fields", "path,annotation_status,summary"]);
    assert_eq!(files["items"].as_array().unwrap().len(), 1, "{files}");
    let item = &files["items"][0];
    assert_eq!(item["file_id"].to_string(), id);
    assert_eq!(
        item["path"].as_str().unwrap().replace('\\', "/"),
        "moved/after.txt"
    );
    assert_eq!(item["annotation_status"], "current");
    assert_eq!(item["summary"], "Renamed note.");
}

// AUG-005

#[test]
fn moves_check_only_identity_size_and_modification_time() {
    let fixture = Fixture::new();
    let file = fixture.path("sample.txt");
    let apply = |plan: &Value| {
        fixture
            .command()
            .args(["plan", "apply", &plan["plan_id"].to_string()])
            .output()
            .unwrap()
    };
    let refused = |output: std::process::Output| {
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("move precondition changed"),
            "{output:?}"
        );
    };
    fs::write(&file, "original").unwrap();
    // Same size and time, new content: the quick revision cannot tell.
    let plan = organize(&fixture);
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, "replaced").unwrap();
    set_modified(&file, modified);
    let applied = apply(&plan);
    assert!(applied.status.success(), "{applied:?}");
    let moved = fixture.path("txt/sample.txt");
    assert_eq!(fs::read_to_string(&moved).unwrap(), "replaced");
    fs::rename(&moved, &file).unwrap();
    fs::remove_dir(fixture.path("txt")).unwrap();

    // A size change with the time kept is a change.
    let plan = organize(&fixture);
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, "replaced, longer").unwrap();
    set_modified(&file, modified);
    refused(apply(&plan));
    assert!(file.is_file());

    // So is a new time with the same bytes.
    let plan = organize(&fixture);
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    set_modified(&file, modified + Duration::from_secs(60));
    refused(apply(&plan));
    assert!(file.is_file());
}

// SAFE-002

/// Mark a plan's moves as started but not committed, as a crash leaves them.
fn interrupt(fixture: &Fixture, plan: i64) {
    let db = database(fixture);
    db.execute("UPDATE plans SET status='applying' WHERE id=?1", [plan])
        .unwrap();
    db.execute("UPDATE moves SET status='intent' WHERE plan=?1", [plan])
        .unwrap();
}

#[test]
fn an_interrupted_move_that_cannot_be_verified_is_flagged_ambiguous() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "content").unwrap();
    let plan = organize(&fixture);
    let id = plan["plan_id"].as_i64().unwrap();
    interrupt(&fixture, id);
    // The rename happened, then the file changed: neither end matches.
    fs::create_dir(fixture.path("txt")).unwrap();
    fs::rename(fixture.path("sample.txt"), fixture.path("txt/sample.txt")).unwrap();
    fs::write(fixture.path("txt/sample.txt"), "content, then edited").unwrap();
    let output = fixture
        .command()
        .args(["plan", "apply", &id.to_string()])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("plan cannot be applied"),
        "{output:?}"
    );
    let shown = fixture.run_args(&["plan", "show", &id.to_string()]);
    assert_eq!(shown["status"], "attention");
    assert_eq!(shown["counts"], json!({"ambiguous":1}));
    assert_eq!(shown["items"][0]["status"], "ambiguous");
    let flagged: Vec<Value> = events(&fixture)
        .into_iter()
        .filter(|e| e["kind"] == "move_ambiguous")
        .collect();
    assert_eq!(flagged.len(), 1);
    assert_eq!(flagged[0]["actor"], "recovery");
    assert_eq!(flagged[0]["path"], "sample.txt");
    assert_eq!(flagged[0]["after"]["plan_id"], id);
    // check reports it, and exits 1 because it found something.
    let check = fixture.command().arg("check").output().unwrap();
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    let findings = serde_json::from_slice::<Value>(&check.stdout).unwrap()["findings"].clone();
    assert!(
        findings
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["check"] == "moves"),
        "{findings}"
    );
    // Nothing was moved back or forward by the recovery.
    assert_eq!(
        fs::read_to_string(fixture.path("txt/sample.txt")).unwrap(),
        "content, then edited"
    );
}

#[test]
fn an_interrupted_move_that_never_happened_is_made_ready_again() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "content").unwrap();
    let plan = organize(&fixture);
    let id = plan["plan_id"].as_i64().unwrap();
    interrupt(&fixture, id);
    // The file is still at its source: the move never started on disk.
    let applied = fixture.run_args(&["plan", "apply", &id.to_string()]);
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["counts"], json!({"moved":1}));
    assert!(!fixture.path("sample.txt").exists());
    assert_eq!(
        fs::read_to_string(fixture.path("txt/sample.txt")).unwrap(),
        "content"
    );
    let ledger = events(&fixture);
    assert!(ledger.iter().all(|e| e["kind"] != "move_ambiguous"));
    // The apply itself moved it, not the recovery.
    let moved: Vec<&Value> = ledger.iter().filter(|e| e["kind"] == "moved").collect();
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0]["actor"], "cli:terminal");
}

/// The `modified` events for `path` in the ledger.
fn modified_events(fixture: &Fixture, path: &str) -> usize {
    events(fixture)
        .iter()
        .filter(|event| event["kind"] == "modified" && event["path"] == path)
        .count()
}

#[test]
fn quick_hashes_see_content_changed_in_place_with_size_and_time_kept() {
    let fixture = Fixture::new();
    let file = fixture.path("notes.txt");
    fs::write(&file, "alpha beta").unwrap();
    let time = noon(20_000);
    set_modified(&file, time);
    // The first scan with the option records a baseline, not a change.
    fixture.run_args(&["index", "--quick-hash"]);
    fixture.run_args(&["index", "--quick-hash"]);
    assert_eq!(modified_events(&fixture, "notes.txt"), 0);
    // New bytes, the same size, the modification time put back.
    let rewrite = |text: &str| {
        fs::write(&file, text).unwrap();
        set_modified(&file, time);
    };
    rewrite("gamma delt");
    // Off by default: metadata alone sees no change, and keeps the baseline.
    fixture.run("index");
    assert_eq!(modified_events(&fixture, "notes.txt"), 0);
    // With the option the change shows, on both faces.
    fixture.run_args(&["index", "--quick-hash"]);
    assert_eq!(modified_events(&fixture, "notes.txt"), 1);
    rewrite("alpha beta");
    let response = fixture.mcp("index", json!({"quick_hash":true}));
    assert!(response["files"].is_number(), "{response}");
    assert_eq!(modified_events(&fixture, "notes.txt"), 2);
    // No answer carries the hash.
    let listed = fixture.run_args(&["file", "list", "--fields", "metadata"]);
    assert!(!listed.to_string().contains("quick_hash"), "{listed}");
    let ledger = fixture.run_args(&["event", "list", "--limit", "100"]);
    assert!(!ledger.to_string().contains("quick_hash"), "{ledger}");

    // A job added with the option runs with it.
    let added = fixture.run_args(&["job", "add", "--minutes", "15", "--quick-hash"]);
    assert_eq!(added["quick_hash"], true, "{added}");
    let job = added["job_id"].as_str().unwrap().to_owned();
    let registered: Value =
        serde_json::from_slice(&fs::read(fixture.scheduler_dir().join(&job)).unwrap()).unwrap();
    let command: Vec<&str> = registered["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap())
        .collect();
    assert_eq!(
        command[command.len() - 4..],
        ["job", "run", job.as_str(), "--quick-hash"]
    );
    fixture.run_args(&["job", "run", &job, "--quick-hash"]);
    rewrite("gamma delt");
    let run = fixture.run_args(&["job", "run", &job, "--quick-hash"]);
    assert_eq!(run["changes"]["job_modified"], 1, "{run}");
    assert_eq!(modified_events(&fixture, "notes.txt"), 3);
}

/// Whether `text` is an RFC 3339 time in UTC: `YYYY-MM-DDTHH:MM:SS`, an
/// optional fraction, then `Z`.
fn is_rfc3339_utc(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    bytes.len() >= 20
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
        && text.ends_with('Z')
        && (bytes.len() == 20
            || (bytes[19] == b'.' && digits(20..bytes.len() - 1) && bytes.len() > 21))
}

/// Every time in an answer, by the key it sits under; fails on a key that
/// names a count since 1970 (`*_ns`, `*_epoch`) or a number under a time key.
fn times(value: &Value, found: &mut Vec<(String, String)>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                assert!(
                    !key.ends_with("_ns") && !key.ends_with("epoch"),
                    "a time left as a count: {key} = {value}"
                );
                if ["time", "last_finished", "modified", "created"].contains(&key.as_str()) {
                    assert!(!value.is_number(), "{key} is a number: {value}");
                    if let Some(text) = value.as_str() {
                        found.push((key.clone(), text.to_owned()));
                    }
                }
                times(value, found);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| times(item, found)),
        _ => {}
    }
}

#[test]
fn every_time_that_leaves_the_tool_is_rfc_3339_in_utc_or_the_text_form() {
    let fixture = Fixture::new();
    let file = fixture.path("notes.txt");
    fs::write(&file, "one").unwrap();
    fixture.run("index");
    fs::write(&file, "two two").unwrap();
    fixture.run("index");
    let job = fixture.run_args(&["job", "add", "--minutes", "15"])["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.run_args(&["job", "run", &job]);
    // Every JSON answer that carries a time, from the command line and MCP.
    let answers = [
        fixture.run("status"),
        fixture.run_args(&["event", "list", "--limit", "100"]),
        fixture.run_args(&["job", "list"]),
        fixture.run_args(&["file", "list", "--fields", "metadata"]),
        fixture.run_args(&["file", "read", &file_id(&fixture, "notes.txt")]),
        fixture.run_args(&["run", "show", "1"]),
        fixture.mcp("status", json!({})),
        fixture.mcp("list_events", json!({"limit":100})),
        fixture.mcp("list_jobs", json!({})),
        fixture.mcp("list_files", json!({"fields":["metadata"]})),
    ];
    let mut found = Vec::new();
    for answer in &answers {
        times(answer, &mut found);
    }
    for (key, text) in &found {
        assert!(is_rfc3339_utc(text), "{key} is not RFC 3339 in UTC: {text}");
    }
    let keys: std::collections::BTreeSet<&str> =
        found.iter().map(|(key, _)| key.as_str()).collect();
    // The scan's time, the job's last run, events, and a file's own times.
    assert_eq!(
        keys,
        ["created", "last_finished", "modified", "time"].into()
    );
    let status = &answers[0];
    assert!(is_rfc3339_utc(
        status["last_scan"]["time"].as_str().unwrap()
    ));
    assert!(is_rfc3339_utc(
        answers[2]["items"][0]["last_finished"].as_str().unwrap()
    ));
    assert!(is_rfc3339_utc(
        status["jobs"][0]["last_finished"].as_str().unwrap()
    ));
    // The same instants in text are `YYYY-MM-DD HH:MM:SS`.
    let text = |words: &[&str]| {
        let output = fixture
            .plain_command()
            .env("FILEPNT_HOME", fixture.config_dir())
            .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
            .env("FILEPNT_TEST_SCHEDULER", fixture.scheduler_dir())
            .arg("--root")
            .arg(fixture.0.join("root"))
            .arg("--db")
            .arg(fixture.0.join("inventory.sqlite3"))
            .args(words)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let text_form = |time: &Value| time.as_str().unwrap()[..19].replace('T', " ");
    let shown = text(&["status"]);
    assert!(
        shown.contains(&text_form(&status["last_scan"]["time"])),
        "{shown}"
    );
    let shown = text(&["job", "list"]);
    assert!(
        shown.contains(&text_form(&answers[2]["items"][0]["last_finished"])),
        "{shown}"
    );
    let shown = text(&["event", "list", "--limit", "1"]);
    assert!(
        shown.contains(&text_form(&answers[1]["items"][0]["time"])),
        "{shown}"
    );
    for shown in [text(&["status"]), text(&["job", "list"])] {
        assert!(!shown.contains('Z'), "an RFC 3339 time in text: {shown}");
    }
}

#[test]
fn a_folders_first_index_is_the_persons_even_when_the_database_exists() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    // The shared database exists: the person indexed another folder.
    fixture.run("index");
    let other = fixture.0.join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("b.txt"), "b").unwrap();
    let in_other = |words: &[&str]| {
        let mut command = fixture.plain_command();
        command
            .arg("--json")
            .env("FILEPNT_HOME", fixture.config_dir())
            .env("FILEPNT_TEST_OS_HOME", fixture.0.join("os"))
            .env("FILEPNT_TEST_SCHEDULER", fixture.scheduler_dir())
            .env("FILEPNT_TEST_TERMINAL", "1")
            .arg("--root")
            .arg(&other)
            .arg("--db")
            .arg(fixture.0.join("inventory.sqlite3"))
            .args(words);
        command
    };
    let send = |requests: &[Value]| -> Vec<Value> {
        let mut server = in_other(&["mcp"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = server.stdin.take().unwrap();
            for request in requests {
                writeln!(stdin, "{request}").unwrap();
            }
        }
        let output = server.wait_with_output().unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let serve = |calls: &[(&str, Value)]| -> Vec<Value> {
        let requests: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(id, (name, arguments))| {
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                    "params":{"name":name,"arguments":arguments}})
            })
            .collect();
        send(&requests)
    };
    // What is on disk, but for the shared database, which other folders use.
    let on_disk = || -> Vec<(String, u64)> {
        let mut found = Vec::new();
        let mut pending = vec![fixture.0.clone()];
        while let Some(folder) = pending.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let name = path.strip_prefix(&fixture.0).unwrap().display().to_string();
                if name.starts_with("inventory.sqlite3") {
                    continue;
                }
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push((name, entry.metadata().unwrap().len()));
                }
            }
        }
        found.sort();
        found
    };
    let before = on_disk();
    let listed = send(&[json!({"jsonrpc":"2.0","id":0,"method":"tools/list"})]);
    let tools: Vec<String> = listed[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(tools.len() > 20, "{listed:?}");
    // Every tool, with no arguments and with arguments it would refuse,
    // answers the one sentence.
    let calls: Vec<(&str, Value)> = tools
        .iter()
        .flat_map(|name| {
            [
                (name.as_str(), json!({})),
                (name.as_str(), json!({"file_id":1,"unknown":true})),
            ]
        })
        .collect();
    let refused = serve(&calls);
    assert_eq!(refused.len(), calls.len());
    for (call, reply) in calls.iter().zip(&refused) {
        assert_eq!(reply["result"]["isError"], true, "{call:?}: {reply}");
        assert_eq!(
            reply["result"]["content"][0]["text"],
            "filepnt cannot serve this folder yet; run `filepnt index` first",
            "{call:?}"
        );
    }
    // Nothing changed on disk, and the database holds nothing of the folder.
    assert_eq!(on_disk(), before, "an agent's call changed what is on disk");
    let events = in_other(&["event", "list"]).output().unwrap();
    let events: Value = serde_json::from_slice(&events.stdout).unwrap();
    assert_eq!(events["items"], json!([]), "{events}");
    let status = in_other(&["status"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(status["last_scan"].is_null(), "{status}");
    // Once the person indexes it, the agent may use it.
    assert!(in_other(&["index"]).output().unwrap().status.success());
    let served = serve(&[("status", json!({}))]);
    assert!(served[0]["result"]["isError"].is_null(), "{}", served[0]);
}
