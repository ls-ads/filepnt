//! Helpers the integration tests share: a fixture folder with its own
//! trusted configuration, a fake model endpoint and sample files.
#![allow(dead_code)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

pub struct Fixture(pub PathBuf);

impl Fixture {
    /// A fixture whose own isolated, trusted configuration allows every
    /// power on its root.
    pub fn new() -> Self {
        let fixture = Self::without_allowance();
        fixture.write_config(&format!(
            "[folder {}]\nallow = content annotate env-names prune vision apply schedule\n",
            folder_key(&fixture.0.join("root"))
        ));
        fixture
    }

    /// The fixture's trusted per-user config folder.
    pub fn config_dir(&self) -> PathBuf {
        self.0.join("os").join("config").join("filepnt")
    }

    /// The folder the test scheduler seam registers jobs in.
    pub fn scheduler_dir(&self) -> PathBuf {
        self.0.join("scheduler")
    }

    pub fn write_config(&self, text: &str) {
        fs::create_dir_all(self.config_dir()).unwrap();
        fs::write(self.config_dir().join("config.ini"), text).unwrap();
    }

    pub fn without_allowance() -> Self {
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

    pub fn command(&self) -> Command {
        let mut command = json_command();
        command
            .env("FILEPNT_HOME", self.config_dir())
            .env("FILEPNT_TEST_OS_HOME", self.0.join("os"))
            // The person at a terminal, unless a test says it is a script.
            .env("FILEPNT_TEST_TERMINAL", "1")
            // Jobs register here, never in this machine's scheduler.
            .env("FILEPNT_TEST_SCHEDULER", self.scheduler_dir())
            .arg("--root")
            .arg(self.0.join("root"))
            .arg("--db")
            .arg(self.0.join("inventory.sqlite3"));
        command
    }

    pub fn path(&self, file: &str) -> PathBuf {
        self.0.join(Path::new("root")).join(file)
    }

    pub fn run(&self, command: &str) -> Value {
        self.run_args(&command.split(' ').collect::<Vec<_>>())
    }

    pub fn run_args(&self, args: &[&str]) -> Value {
        let output = self.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    pub fn submit(&self, args: &[&str], json: &Value) -> std::process::Output {
        let mut process = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(process.stdin.take().unwrap(), "{json}").unwrap();
        process.wait_with_output().unwrap()
    }
}

pub fn exif_fixture() -> Vec<u8> {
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

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    /// Call one MCP tool on a server started with `flags`; return the JSON-RPC response.
    pub fn mcp_response(&self, flags: &[&str], name: &str, arguments: Value) -> Value {
        // An agent's server opens only an inventory the person made (MCP-002).
        self.ensure_inventory();
        let mut process = self
            .command()
            .arg("mcp")
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            process.stdin.take().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}})
        )
        .unwrap();
        let output = process.wait_with_output().unwrap();
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Index once, as the person, if there is no inventory yet.
    pub fn ensure_inventory(&self) {
        if !self.0.join("inventory.sqlite3").exists() {
            self.run("index");
        }
    }

    /// Call one MCP tool with content granted and return its decoded result.
    pub fn mcp(&self, name: &str, arguments: Value) -> Value {
        let response = self.mcp_response(&["--allow-content"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    pub fn summarize_as_caller(&self, id: &str, summary: &str) {
        let prepared = self.run_args(&[
            "file",
            "summarize",
            id,
            "--model",
            "caller",
            "--skip-indexing",
        ]);
        let output = self.submit(
            &["task", "submit", id, "--task", "summarize"],
            &json!({"revision":prepared["revision"],"model":"synthetic","result":{"summary":summary}}),
        );
        assert!(output.status.success(), "{:?}", output);
    }
}

/// filepnt with JSON output, which these tests parse.
pub fn json_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_filepnt"));
    command.arg("--json");
    command
}

pub fn folder_key(folder: &Path) -> String {
    let text = fs::canonicalize(folder)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    text.strip_prefix("//?/").unwrap_or(&text).to_owned()
}

/// A loopback OpenAI-compatible endpoint that answers every task with the
/// same summary and reports 100 tokens per answer.
pub fn fake_model() -> (u16, std::sync::Arc<AtomicU64>) {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls = std::sync::Arc::new(AtomicU64::new(0));
    let counted = calls.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let reply = if request.starts_with("GET") {
                json!({"data":[{"id":"fake"}]})
            } else {
                counted.fetch_add(1, Ordering::SeqCst);
                // A file that says "poison" gets an answer that is not JSON.
                let content = if String::from_utf8_lossy(&body).contains("poison") {
                    "not json"
                } else {
                    "{\"summary\":\"A synthetic note.\"}"
                };
                json!({"choices":[{"finish_reason":"stop","message":{"content":content}}],
                    "usage":{"total_tokens":100}})
            }
            .to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (port, calls)
}

/// Write an annotation by hand, as the person does with `annotation set`.
pub fn set_by_hand(fixture: &Fixture, id: &str, annotation: Value) {
    let output = fixture.submit(&["annotation", "set", id], &annotation);
    assert!(output.status.success(), "{output:?}");
}

/// The person at a terminal, as the test seam stands one in (cli:terminal).
pub fn as_person(command: &mut Command) -> &mut Command {
    command.env("FILEPNT_TEST_TERMINAL", "1")
}

pub fn set_from(
    fixture: &Fixture,
    person: bool,
    id: &str,
    annotation: &Value,
) -> std::process::Output {
    let mut command = fixture.command();
    if person {
        as_person(&mut command);
    } else {
        command.env_remove("FILEPNT_TEST_TERMINAL");
    }
    let mut child = command
        .args(["annotation", "set", id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{annotation}").unwrap();
    child.wait_with_output().unwrap()
}

pub fn wav_fixture() -> Vec<u8> {
    let mut info = b"INFO".to_vec();
    for (id, text) in [
        (b"IART", b"Singer\0\0".as_slice()),
        (b"IPRD", b"Record\0\0"),
    ] {
        info.extend(id);
        info.extend((text.len() as u32).to_le_bytes());
        info.extend(text);
    }
    let mut body = b"WAVE".to_vec();
    body.extend(b"fmt ");
    body.extend(16u32.to_le_bytes());
    body.extend(1u16.to_le_bytes()); // PCM
    body.extend(1u16.to_le_bytes()); // mono
    body.extend(8000u32.to_le_bytes());
    body.extend(16000u32.to_le_bytes());
    body.extend(2u16.to_le_bytes());
    body.extend(16u16.to_le_bytes());
    body.extend(b"data");
    body.extend(8u32.to_le_bytes());
    body.extend([0; 8]);
    body.extend(b"LIST");
    body.extend((info.len() as u32).to_le_bytes());
    body.extend(info);
    let mut wav = b"RIFF".to_vec();
    wav.extend((body.len() as u32).to_le_bytes());
    wav.extend(body);
    wav
}
