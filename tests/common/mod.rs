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

    /// filepnt sandboxed in this fixture's folder, without `--json`.
    pub fn plain_command(&self) -> Command {
        filepnt_in(&self.0)
    }

    pub fn command(&self) -> Command {
        let mut command = self.plain_command();
        command
            .arg("--json")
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
    pub fn mcp_response(&self, flags: &[&str], name: &str, mut arguments: Value) -> Value {
        // An agent's server opens only an inventory the person made (MCP-002).
        self.ensure_inventory();
        // These agents confirm each run of a registered model, as every
        // spend must (MCP-004); tests/default_powers.rs proves the refusal
        // without it.
        if SPENDING.contains(&name)
            && arguments["model"].is_string()
            && arguments["model"] != "caller"
            && let Some(object) = arguments.as_object_mut()
        {
            object.entry("confirm").or_insert(json!(true));
        }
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

    /// `filepnt mcp` as a registration made once for the person starts it
    /// (A19): no folder on the launch line, run from `folder`. Each call is
    /// one `tools/call`; the answers come back in order.
    pub fn unpinned(&self, folder: &Path, flags: &[&str], calls: &[(&str, Value)]) -> Vec<Value> {
        self.unpinned_with(folder, flags, calls, |_| {})
    }

    /// As `unpinned`, with the command changed first by `adjust`.
    pub fn unpinned_with(
        &self,
        folder: &Path,
        flags: &[&str],
        calls: &[(&str, Value)],
        adjust: impl FnOnce(&mut Command),
    ) -> Vec<Value> {
        let requests: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(id, (name, arguments))| {
                json!({"jsonrpc":"2.0","id":id + 1,"method":"tools/call",
                    "params":{"name":name,"arguments":arguments}})
            })
            .collect();
        self.unpinned_raw(folder, flags, &requests, adjust)
    }

    /// As `unpinned`, sending each JSON-RPC request as it is.
    pub fn unpinned_raw(
        &self,
        folder: &Path,
        flags: &[&str],
        requests: &[Value],
        adjust: impl FnOnce(&mut Command),
    ) -> Vec<Value> {
        let mut command = self.plain_command();
        command
            .arg("--json")
            .env("FILEPNT_HOME", self.config_dir())
            .env("FILEPNT_TEST_OS_HOME", self.0.join("os"))
            // Jobs register here, never in this machine's scheduler.
            .env("FILEPNT_TEST_SCHEDULER", self.scheduler_dir())
            .arg("--db")
            .arg(self.0.join("inventory.sqlite3"))
            .arg("mcp")
            .args(flags)
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        adjust(&mut command);
        let mut process = command.spawn().unwrap();
        {
            let mut stdin = process.stdin.take().unwrap();
            for request in requests {
                writeln!(stdin, "{request}").unwrap();
            }
        }
        let output = process.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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

/// Tools that run a registered model, and so may spend (MCP-004).
pub const SPENDING: [&str; 5] = [
    "summarize_file",
    "tag_file",
    "classify_file",
    "annotate_files",
    "standardize_tags",
];

/// filepnt with JSON output, which these tests parse.
/// The filepnt binary under test: only this helper starts it.
const BINARY: &str = env!("CARGO_BIN_EXE_filepnt");

/// The binary's path, for a test that passes it as a value, never to run.
pub fn binary_path() -> &'static Path {
    Path::new(BINARY)
}

/// Variables only the helper sets: each could lead a program to the
/// person's own programs, settings or folders. Windows ignores case in them.
pub const PROTECTED: &[&str] = &[
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "SHELL",
    "VISUAL",
    "EDITOR",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// Whether `name` is one of the variables only the helper sets.
pub fn protected(name: &str) -> bool {
    PROTECTED
        .iter()
        .any(|protected| protected.eq_ignore_ascii_case(name))
}

/// Variables that name the person's folders: a test may point them only at
/// a folder of its own, through `home_in`.
pub const FOLDERS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// Point one of the person's folder variables at a folder inside a test's
/// own temporary folder, never anywhere of the person's (CORE-003).
pub trait HomeIn {
    fn home_in(&mut self, name: &str, folder: impl AsRef<Path>) -> &mut Self;
}

impl HomeIn for Command {
    fn home_in(&mut self, name: &str, folder: impl AsRef<Path>) -> &mut Self {
        let folder = folder.as_ref();
        assert!(
            FOLDERS.iter().any(|known| known.eq_ignore_ascii_case(name)),
            "{name} is not a folder variable"
        );
        let temporary = std::env::temp_dir();
        let own = folder
            .strip_prefix(&temporary)
            .ok()
            .and_then(|rest| rest.components().next())
            .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with("filepnt-"));
        assert!(own, "{folder:?} is not inside a test's own folder");
        self.env(name, folder)
    }
}

/// Set a variable a test names at run time; never one the helper keeps
/// inside the sandbox (CORE-003).
pub fn set_env(command: &mut Command, name: &str, value: impl AsRef<std::ffi::OsStr>) {
    assert!(!protected(name), "{name} is set only by the sandbox helper");
    command.env(name, value);
}

/// Put `entries` on the command's PATH in place of the sandbox's own: each
/// is a folder inside `sandbox`, or relative with no `..` and resolved
/// against a current folder the test set inside `sandbox`, so no test can
/// reach a program of the person's (CORE-003).
pub fn set_path(command: &mut Command, sandbox: &Path, entries: &[&Path]) {
    for entry in entries {
        if entry.is_absolute() {
            assert!(
                entry.starts_with(sandbox),
                "{entry:?} is outside the sandbox"
            );
        } else {
            assert!(
                !entry
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)),
                "{entry:?} leaves the sandbox"
            );
            assert!(
                command
                    .get_current_dir()
                    .is_some_and(|folder| folder.is_absolute() && folder.starts_with(sandbox)),
                "a relative PATH entry needs a current folder set inside the sandbox first"
            );
        }
    }
    command.env("PATH", std::env::join_paths(entries).unwrap());
}

/// Make `editor`, a stand-in inside `sandbox` named by its absolute path,
/// the editor `config edit` opens.
pub fn set_editor(command: &mut Command, sandbox: &Path, editor: &Path) {
    assert!(
        editor.is_absolute() && editor.starts_with(sandbox),
        "{editor:?} is not a stand-in in the sandbox"
    );
    command.env("VISUAL", editor).env("EDITOR", editor);
}

/// Variables a Windows process needs to run at all; they name the system
/// folder and temporary folders, never a program or a setting of the person.
pub const KEPT_VARIABLES: &[&str] = &[
    "SystemRoot",
    "SYSTEMROOT",
    "windir",
    "SystemDrive",
    "ComSpec",
    "PATHEXT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "RUST_BACKTRACE",
];

/// Programs a test must never be able to start: hosts `install` registers
/// filepnt with, and editors `config edit` opens.
pub const HOST_PROGRAMS: &[&str] = &[
    "claude", "codex", "opencode", "gemini", "cursor", "code", "goose", "vim", "nano", "notepad",
];

/// The folder a sandbox lets a test put stand-ins in: the only one on PATH.
pub fn stand_ins(sandbox: &Path) -> PathBuf {
    sandbox.join("stand-ins")
}

/// filepnt with an environment that cannot reach the person's programs or
/// settings, even by mistake: it starts from an empty environment, PATH
/// holds only `sandbox/stand-ins`, and every home and app-data variable
/// points into `sandbox`, and it starts in `sandbox`, so nothing it writes
/// in its current folder lands in the person's. A test that needs more sets
/// it after this.
pub fn filepnt_in(sandbox: &Path) -> Command {
    let user = sandbox.join("user");
    for folder in [stand_ins(sandbox), user.join("roaming"), user.join("local")] {
        fs::create_dir_all(folder).unwrap();
    }
    let mut command = Command::new(BINARY);
    command.current_dir(sandbox).env_clear();
    for name in KEPT_VARIABLES {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("PATH", stand_ins(sandbox))
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .env("APPDATA", user.join("roaming"))
        .env("LOCALAPPDATA", user.join("local"))
        .env("XDG_CONFIG_HOME", user.join("config"))
        .env("XDG_DATA_HOME", user.join("data"))
        .env("XDG_STATE_HOME", user.join("state"))
        .env("XDG_CACHE_HOME", user.join("cache"))
        // An editor that is not there, by absolute path: `config edit` never
        // falls back to one the system finds (notepad on Windows).
        .env("VISUAL", stand_ins(sandbox).join("no-editor"))
        .env("EDITOR", stand_ins(sandbox).join("no-editor"))
        // In a build with the seam, the operating system's config folder is
        // the sandbox's too; a build without it looks the folder up itself.
        .env("FILEPNT_TEST_OS_HOME", sandbox.join("os"));
    command
}

/// A sandbox for commands that belong to no fixture, one per test process.
pub fn shared_sandbox() -> PathBuf {
    std::env::temp_dir().join(format!("filepnt-sandbox-{}", std::process::id()))
}

/// filepnt in the shared sandbox.
pub fn filepnt() -> Command {
    filepnt_in(&shared_sandbox())
}

pub fn json_command() -> Command {
    let mut command = filepnt();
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
    fake_model_with(|| {})
}

/// A fake model that runs `during` while each completion is in flight,
/// before it answers.
pub fn fake_model_with(during: impl Fn() + Send + 'static) -> (u16, std::sync::Arc<AtomicU64>) {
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
                during();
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

/// One HTTP request a recording fake model received.
#[derive(Clone, Debug)]
pub struct Received {
    pub method: String,
    pub path: String,
    /// Header names in lower case, as sent.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// A loopback OpenAI-compatible endpoint that records every request.
pub struct RecordingModel {
    pub port: u16,
    pub endpoint: String,
    received: std::sync::Arc<std::sync::Mutex<Vec<Received>>>,
}

impl RecordingModel {
    pub fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }

    /// The chat completion requests, in order.
    pub fn completions(&self) -> Vec<Received> {
        self.received()
            .into_iter()
            .filter(|request| request.method == "POST")
            .collect()
    }

    /// How many times a client connected and asked for the model list.
    pub fn model_lists(&self) -> usize {
        self.received()
            .iter()
            .filter(|request| request.method == "GET")
            .count()
    }
}

/// Like `fake_model`, but listening on `host` (`127.0.0.1` or `[::1]`),
/// listing `listed` under /models, reporting `reported` (if given) as the
/// model of each completion, and recording every request. It answers each
/// file task with the fields its schema requires, and each tag mapping with
/// one label for every tag. Returns None if `host` cannot be bound here.
pub fn recording_model(host: &str, listed: &str, reported: Option<&str>) -> Option<RecordingModel> {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind(format!("{host}:0")).ok()?;
    let port = listener.local_addr().unwrap().port();
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = received.clone();
    let listed = listed.to_owned();
    let reported = reported.map(str::to_owned);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            let mut headers = Vec::new();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    let name = name.trim().to_ascii_lowercase();
                    let value = value.trim().to_owned();
                    if name == "content-length" {
                        length = value.parse().unwrap();
                    }
                    headers.push((name, value));
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8_lossy(&body).into_owned();
            let reply = if method == "GET" {
                json!({"data":[{"id":listed}]})
            } else {
                let mut reply = json!({"choices":[{"finish_reason":"stop",
                    "message":{"content":fake_answer(&body).to_string()}}],
                    "usage":{"total_tokens":100}});
                if let Some(reported) = &reported {
                    reply["model"] = json!(reported);
                }
                reply
            }
            .to_string();
            recorded.lock().unwrap().push(Received {
                method,
                path,
                headers,
                body,
            });
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    Some(RecordingModel {
        port,
        endpoint: format!("http://{host}:{port}/v1"),
        received,
    })
}

/// The answer a recording fake gives a chat completion request.
fn fake_answer(body: &str) -> Value {
    let request: Value = serde_json::from_str(body).unwrap_or_default();
    let system = request["messages"][0]["content"]
        .as_str()
        .unwrap_or_default();
    let user = request["messages"][1]["content"]
        .as_str()
        .unwrap_or_default();
    if system.starts_with("Assign a standardized label") {
        let context: Value = serde_json::from_str(user).unwrap_or_default();
        let mapping: serde_json::Map<String, Value> = context["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|tag| (tag.to_owned(), json!("standard-label")))
            .collect();
        return json!({ "mapping": mapping });
    }
    let schema: Value = system
        .split_once("matching this schema: ")
        .and_then(|(_, schema)| serde_json::from_str(schema).ok())
        .unwrap_or_default();
    let mut answer = serde_json::Map::new();
    for field in schema["required"].as_array().into_iter().flatten() {
        let field = field.as_str().unwrap_or_default();
        let value = match field {
            "summary" => json!("A synthetic note."),
            "tags" => json!(["synthetic"]),
            _ => json!(false),
        };
        answer.insert(field.to_owned(), value);
    }
    Value::Object(answer)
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
