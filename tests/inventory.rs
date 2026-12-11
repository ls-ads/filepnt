use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("filepnt-{}-{stamp}-{serial}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("root")).unwrap();
        Self(dir)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_filepnt"));
        command
            .arg("--root")
            .arg(self.0.join("root"))
            .arg("--db")
            .arg(self.0.join("inventory.sqlite3"));
        command
    }

    fn path(&self, file: &str) -> PathBuf {
        self.0.join(Path::new("root")).join(file)
    }

    fn run(&self, name: &str) -> Value {
        self.run_args(&[name])
    }

    fn run_args(&self, args: &[&str]) -> Value {
        let output = self.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn exif_fixture() -> Vec<u8> {
    let tags = [
        (0x010f_u16, b"Maker\0".as_slice()),
        (0x0110, b"Model\0".as_slice()),
        (0x0132, b"2024:03:19 11:12:13\0".as_slice()),
    ];
    let mut offset = 8 + 2 + tags.len() as u32 * 12 + 4;
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend((tags.len() as u16).to_le_bytes());
    for (tag, text) in tags {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(2u16.to_le_bytes());
        tiff.extend((text.len() as u32).to_le_bytes());
        tiff.extend(offset.to_le_bytes());
        offset += text.len() as u32;
    }
    tiff.extend([0; 4]);
    for (_, text) in tags {
        tiff.extend(text);
    }
    tiff
}

#[test]
fn photo_presets_move_and_restore_the_original_path() {
    let fixture = Fixture::new();
    let photo = exif_fixture();
    fs::write(fixture.path("photo.tiff"), &photo).unwrap();
    let camera = fixture.run_args(&["plan", "--scheme", "photo-camera"]);
    assert_eq!(
        Path::new(camera["items"][0]["target"].as_str().unwrap()),
        Path::new("Maker/Model/2024/03/19/photo.tiff")
    );
    let date = fixture.run_args(&["plan", "--scheme", "photo-date"]);
    assert_eq!(
        Path::new(date["items"][0]["target"].as_str().unwrap()),
        Path::new("2024/03/19/Maker/Model/photo.tiff")
    );
    let plan = date["plan_id"].as_i64().unwrap().to_string();
    assert_eq!(fixture.run_args(&["apply", &plan])["status"], "applied");
    assert!(!fixture.path("photo.tiff").exists());
    assert_eq!(
        fs::read(fixture.path("2024/03/19/Maker/Model/photo.tiff")).unwrap(),
        photo
    );
    let undo = fixture.run_args(&["undo", &plan])["plan_id"]
        .as_i64()
        .unwrap()
        .to_string();
    assert_eq!(fixture.run_args(&["apply", &undo])["status"], "applied");
    assert_eq!(fs::read(fixture.path("photo.tiff")).unwrap(), photo);
}

#[test]
fn changed_and_occupied_move_destinations_are_rejected() {
    let fixture = Fixture::new();
    fs::write(fixture.path("sample.txt"), "initial").unwrap();
    let plan = fixture.run_args(&["plan", "--scheme", "documents", "--order", "extension"]);
    let id = plan["plan_id"].as_i64().unwrap().to_string();
    fs::write(fixture.path("sample.txt"), "changed").unwrap();
    assert!(
        !fixture
            .command()
            .args(["apply", &id])
            .output()
            .unwrap()
            .status
            .success()
    );
    let plan = fixture.run_args(&["plan", "--scheme", "documents", "--order", "extension"]);
    let id = plan["plan_id"].as_i64().unwrap().to_string();
    fs::create_dir(fixture.path("txt")).unwrap();
    fs::write(fixture.path("txt/sample.txt"), "occupied").unwrap();
    assert!(
        !fixture
            .command()
            .args(["apply", &id])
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
    let plan = fixture.run_args(&["plan", "--scheme", "documents", "--order", "extension"]);
    let id = plan["plan_id"].as_i64().unwrap();
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    db.execute("UPDATE plans SET status='applying' WHERE id=?1", [id])
        .unwrap();
    db.execute("UPDATE moves SET status='intent' WHERE plan=?1", [id])
        .unwrap();
    fs::create_dir(fixture.path("txt")).unwrap();
    fs::rename(fixture.path("sample.txt"), fixture.path("txt/sample.txt")).unwrap();
    assert_eq!(
        fixture.run_args(&["apply", &id.to_string()])["counts"]["moved"],
        1
    );
    assert_eq!(fixture.run("history")[0]["actor"], "recovery");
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
        fixture.run_args(&["run-job", "test-job"])["changes"]["job_added"],
        1
    );
    fs::write(fixture.path("sample.txt"), "changed after job").unwrap();
    fixture.run("index");
    assert_eq!(
        fixture.run_args(&["run-job", "test-job"])["changes"]["job_modified"],
        1
    );
    assert_eq!(
        fixture.run_args(&["run-job", "test-job"])["changes"],
        json!({})
    );
}

#[test]
fn external_rename_preserves_file_identity_and_sensitive_classification() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".env"), "TOKEN=fixture-value").unwrap();
    fixture.run("index");
    let original = fixture.run("files")["files"][0]["id"].clone();
    fs::rename(fixture.path(".env"), fixture.path("renamed.txt")).unwrap();
    fixture.run("index");
    let inventory = fixture.run("files");
    assert_eq!(inventory["files"][0]["id"], original);
    assert_eq!(inventory["files"][0]["metadata"]["sensitive"], true);
    assert!(
        fixture
            .run("history")
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "external_move" && event["before"]["path"] == ".env")
    );
}

#[test]
fn background_mcp_scan_has_a_pollable_ledger_run() {
    let fixture = Fixture::new();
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
        let status = fixture.run_args(&["run-status", &run]);
        if status["status"] == "completed" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fixture.run("files")["files"][0]["path"], "a.txt");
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
    let id = fixture.run("files")["files"][0]["id"]
        .as_i64()
        .unwrap()
        .to_string();
    let read = fixture.run_args(&["read", &id]);
    assert_eq!(read["status"], "sensitive");
    assert!(read["text"].is_null());
}

#[test]
fn annotations_bind_to_a_revision_and_secret_text_never_leaves_extraction() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "hello world").unwrap();
    fixture.run("index");
    let id = fixture.run("files")["files"][0]["id"]
        .as_i64()
        .unwrap()
        .to_string();
    let read = fixture.run_args(&["read", &id, "--limit", "5"]);
    assert_eq!(read["text"], "hello");
    assert_eq!(read["next_offset"], 5);
    let mut annotate = fixture
        .command()
        .args(["annotate", &id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        annotate.stdin.take().unwrap(),
        "{}",
        json!({"summary":"Small greeting","tags":["greeting"],
        "sexual_content":"absent","model":"synthetic","revision":read["revision"]})
    )
    .unwrap();
    assert!(annotate.wait_with_output().unwrap().status.success());
    assert_eq!(
        fixture.run_args(&["read", &id])["annotation"]["summary"],
        "Small greeting"
    );
    fs::write(fixture.path("a.txt"), "ordinary replacement").unwrap();
    assert!(fixture.run_args(&["read", &id])["annotation"].is_null());
    fs::write(fixture.path("a.txt"), "api_key=synthetic-redaction-test").unwrap();
    let secret = fixture.run_args(&["read", &id]);
    assert_eq!(secret["status"], "sensitive");
    assert!(!secret.to_string().contains("synthetic-redaction-test"));
    fixture.run("index");
    assert_eq!(
        fixture.run("files")["files"][0]["metadata"]["sensitive"],
        true
    );
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn records_changes_without_skipping_siblings_of_git_worktree_marker() {
    let fixture = Fixture::new();
    fs::write(fixture.path(".git"), "gitdir: ignored").unwrap();
    fs::write(fixture.path("a.txt"), "a").unwrap();
    fs::write(fixture.path("b.txt"), "b").unwrap();
    assert_eq!(fixture.run("index")["files"], 2);
    assert_eq!(fixture.run("files")["files"].as_array().unwrap().len(), 2);

    fs::write(fixture.path("a.txt"), "longer").unwrap();
    fs::remove_file(fixture.path("b.txt")).unwrap();
    let run = fixture.run("index")["run_id"].clone();
    let events = fixture.run("history");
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
    let events = fixture.run("history");
    assert_eq!(events[0]["actor"], "mcp");
    assert_eq!(events[0]["kind"], "scan_completed");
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
    fixture.run("index");
    let inventory = fixture.run("files");
    let files = inventory["files"].as_array().unwrap();
    assert_eq!(files.len(), 6, "{inventory}");
    for file in files {
        let path = file["path"].as_str().unwrap();
        assert_eq!(
            file["metadata"]["sensitive"],
            matches!(path, ".env" | ".npmrc")
        );
    }
    assert!(
        !fixture
            .run("history")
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
