use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("filepnt-{}-{stamp}", std::process::id()));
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
        let output = self.command().arg(name).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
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
