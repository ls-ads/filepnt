#![cfg(feature = "test-trust")]
//! Proofs for content, privacy and model clauses the broader suite in
//! tests/inventory.rs does not hold on its own: what a read returns for each
//! kind of file, where private results go, which converters read what, and
//! what a model endpoint receives.

use std::{
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Output, Stdio},
};

use serde_json::{Value, json};

mod common;
use common::*;

/// Every power allowed on the fixture's root, as `Fixture::new` writes it.
fn allowance(fixture: &Fixture) -> String {
    format!(
        "[folder {}]\nallow = content annotate env-names prune vision apply schedule\n",
        folder_key(&fixture.path(""))
    )
}

/// The fixture's allowance plus `extra` sections.
fn configure(fixture: &Fixture, extra: &str) {
    fixture.write_config(&format!("{}\n{extra}", allowance(fixture)));
}

fn model_section(name: &str, endpoint: &str, model: &str, private: bool) -> String {
    format!(
        "[model {name}]\nendpoint = {endpoint}\nmodel = {model}\nprivate = {}\n",
        if private { "yes" } else { "no" }
    )
}

fn converter_section(name: &str, path: &Path) -> String {
    format!("[converter {name}]\npath = {}\n", path.display())
}

/// A folder with nothing in it, to stand in for a PATH with no converters.
fn empty_path(fixture: &Fixture) -> OsString {
    let dir = fixture.0.join("empty-path");
    fs::create_dir_all(&dir).unwrap();
    dir.into_os_string()
}

/// filepnt with only `on_path` on PATH, a folder of stand-ins in the fixture.
fn output_with(
    fixture: &Fixture,
    on_path: &OsString,
    env: &[(&str, &OsString)],
    args: &[&str],
) -> Output {
    let mut command = fixture.command();
    set_path(&mut command, &fixture.0, &[Path::new(on_path)]);
    for (name, value) in env {
        set_env(&mut command, name, value);
    }
    command.args(args).output().unwrap()
}

fn run_with(
    fixture: &Fixture,
    on_path: &OsString,
    env: &[(&str, &OsString)],
    args: &[&str],
) -> Value {
    let output = output_with(fixture, on_path, env, args);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The file ID of the indexed file at `path` (forward slashes).
fn id_of(fixture: &Fixture, path: &str) -> i64 {
    let files = fixture.run_args(&["file", "list", "--limit", "100"]);
    files["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"].as_str().unwrap().replace('\\', "/") == path)
        .unwrap_or_else(|| panic!("{path} is not indexed: {files}"))["file_id"]
        .as_i64()
        .unwrap()
}

fn metadata_of(fixture: &Fixture, path: &str) -> Value {
    let files = fixture.run_args(&["file", "list", "--limit", "100"]);
    files["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"].as_str().unwrap().replace('\\', "/") == path)
        .unwrap()["metadata"]
        .clone()
}

/// A stand-in converter registered by path: prints `output` and leaves a
/// marker beside itself when it runs.
struct StandIn {
    path: PathBuf,
    marker: PathBuf,
}

impl StandIn {
    fn ran(&self) -> bool {
        self.marker.exists()
    }
}

fn stand_in(dir: &Path, name: &str, output: &str) -> StandIn {
    fs::create_dir_all(dir).unwrap();
    let marker = dir.join(format!("{name}.ran"));
    let path = if cfg!(windows) {
        let path = dir.join(format!("{name}.cmd"));
        fs::write(
            &path,
            format!(
                "@echo off\r\necho ran> \"{}\"\r\necho {output}\r\n",
                marker.display()
            ),
        )
        .unwrap();
        path
    } else {
        let path = dir.join(name);
        fs::write(
            &path,
            format!(
                "#!/bin/sh\n/bin/cat > /dev/null\n: > '{}'\nprintf '%s\\n' '{output}'\n",
                marker.display()
            ),
        )
        .unwrap();
        executable(&path);
        path
    };
    StandIn { path, marker }
}

#[cfg(unix)]
fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn executable(_: &Path) {}

/// A converter found on PATH as `name`. Elsewhere a script prints
/// `PATH_TEXT`; on Windows, where PATH lookup wants `name.exe`, it is a copy
/// of cmd.exe, which runs the file it is given: files meant for it hold
/// `path_script()`, which prints the same text.
const PATH_TEXT: &str = "path-converter-text";

fn path_converter(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    if cfg!(windows) {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        fs::copy(
            system.join("System32").join("cmd.exe"),
            dir.join(format!("{name}.exe")),
        )
        .unwrap();
    } else {
        let path = dir.join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\n/bin/cat > /dev/null\nprintf '%s\\n' '{PATH_TEXT}'\n"),
        )
        .unwrap();
        executable(&path);
    }
}

fn path_script() -> String {
    format!("@echo off\r\necho {PATH_TEXT}\r\n")
}

fn png() -> Vec<u8> {
    let image = image::RgbImage::from_pixel(16, 16, image::Rgb([200, 30, 30]));
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// A zip container with these entries, as office documents are.
fn zip_file(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// Run one MCP server over `calls` after an initialize naming the client
/// `proof-client`; return each call's raw response.
fn mcp_session(
    fixture: &Fixture,
    env: &[(&str, &OsString)],
    flags: &[&str],
    calls: &[(&str, Value)],
) -> Vec<Value> {
    fixture.ensure_inventory();
    let mut command = fixture.command();
    for (name, value) in env {
        set_env(&mut command, name, value);
    }
    let mut server = command
        .arg("mcp")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // These agents confirm each run of a registered model (MCP-004).
    let calls: Vec<(&str, Value)> = calls
        .iter()
        .map(|(name, arguments)| {
            let mut arguments = arguments.clone();
            if SPENDING.contains(name) && arguments["model"] != "caller" {
                arguments["confirm"] = json!(true);
            }
            (*name, arguments)
        })
        .collect();
    {
        let mut stdin = server.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"proof-client","version":"1"}}})
        )
        .unwrap();
        for (index, (name, arguments)) in calls.iter().enumerate() {
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc":"2.0","id":index + 1,"method":"tools/call",
                    "params":{"name":name,"arguments":arguments}})
            )
            .unwrap();
        }
    }
    let output = server.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .skip(1)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The decoded result of a successful tool call.
fn decoded(response: &Value) -> Value {
    assert!(response["result"]["isError"].is_null(), "{response}");
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn inventory_db(fixture: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap()
}

fn count(db: &rusqlite::Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// A write's answer without its write report (`changed`), which may hold
/// only the count and IDs of the events the write recorded.
fn item(mut answer: Value) -> Value {
    if let Some(changed) = answer.as_object_mut().unwrap().remove("changed") {
        for key in changed.as_object().unwrap().keys() {
            assert!(
                ["events", "first_event_id", "last_event_id"].contains(&key.as_str()),
                "{changed}"
            );
        }
    }
    answer
}

/// The answer to a sensitive file, without its ID.
fn without_id(mut answer: Value) -> Value {
    answer.as_object_mut().unwrap().remove("file_id");
    answer
}

// SAFE-003 ---------------------------------------------------------------

#[test]
fn a_dotenv_file_reads_as_sensitive_with_no_values_on_both_faces() {
    let fixture = Fixture::new();
    fs::write(
        fixture.path(".env"),
        // Values no secret pattern matches: the file's name alone makes it sensitive.
        "GREETING=test-dotenv-value-one\nCOLOR=test-dotenv-value-two\n",
    )
    .unwrap();
    fixture.run("index");
    let id = id_of(&fixture, ".env");
    let cli = fixture.run_args(&["file", "read", &id.to_string()]);
    assert_eq!(
        cli,
        json!({"status":"sensitive","sensitive":true,"file_id":id,"next_cursor":null})
    );
    let mcp = fixture.mcp("read_file", json!({"file_id":id}));
    assert_eq!(
        mcp,
        json!({"status":"sensitive","sensitive":true,"file_id":id,"next_cursor":null})
    );
    for answer in [cli.to_string(), mcp.to_string()] {
        assert!(!answer.contains("test-dotenv-value"), "{answer}");
    }
}

// SAFE-005 ---------------------------------------------------------------

#[test]
fn no_image_sample_is_attached_for_a_sensitive_image() {
    let fixture = Fixture::new();
    fs::write(fixture.path("photo.png"), png()).unwrap();
    let tools = fixture.0.join("tools");
    let plain = stand_in(&tools.join("plain"), "tesseract", "a plain caption");
    configure(&fixture, &converter_section("tesseract", &plain.path));
    fixture.run("index");
    let id = id_of(&fixture, "photo.png");
    let read = |fixture: &Fixture| {
        mcp_session(
            fixture,
            &[],
            &["--allow-content", "--allow-vision"],
            &[("read_file", json!({"file_id":id,"image":true}))],
        )
        .remove(0)
    };
    // The same image with harmless OCR text comes with its sample.
    let allowed = read(&fixture);
    let content = allowed["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{allowed}");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/jpeg");
    assert!(
        decoded(&allowed)["text"]
            .as_str()
            .unwrap()
            .contains("a plain caption")
    );

    // OCR that finds a secret withholds the sample, then and on every later read.
    let secret = stand_in(
        &tools.join("secret"),
        "tesseract",
        "password = fixturevalue123",
    );
    configure(&fixture, &converter_section("tesseract", &secret.path));
    for _ in 0..2 {
        let refused = read(&fixture);
        let content = refused["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "{refused}");
        assert_eq!(
            decoded(&refused),
            json!({"status":"sensitive","sensitive":true,"file_id":id,"next_cursor":null})
        );
        assert!(!refused.to_string().contains("fixturevalue123"));
    }
    assert!(secret.ran());
}

// SAFE-007 ---------------------------------------------------------------

const DETECT_BYTES: usize = 4 * 1024 * 1024;

/// A text file of exactly `size` bytes whose secret is its last line.
fn text_with_trailing_secret(size: usize) -> Vec<u8> {
    let secret = b"\npassword = fixturevalue123";
    let mut text = vec![b'a'; size - secret.len()];
    text.extend_from_slice(secret);
    text
}

#[test]
fn a_scan_detects_secrets_up_to_its_bound_and_a_read_beyond_it() {
    let fixture = Fixture::new();
    fs::write(
        fixture.path("under.txt"),
        text_with_trailing_secret(DETECT_BYTES - 1),
    )
    .unwrap();
    fs::write(
        fixture.path("at.txt"),
        text_with_trailing_secret(DETECT_BYTES),
    )
    .unwrap();
    fs::write(
        fixture.path("over.txt"),
        text_with_trailing_secret(DETECT_BYTES + 1),
    )
    .unwrap();
    fixture.run("index");
    assert_eq!(metadata_of(&fixture, "under.txt")["sensitive"], true);
    assert_eq!(metadata_of(&fixture, "at.txt")["sensitive"], true);
    // Past the bound the scan does not look; the file is not flagged yet.
    assert_ne!(metadata_of(&fixture, "over.txt")["sensitive"], true);
    // Reading it finds the secret, answers as for a marked file and flags it.
    let id = id_of(&fixture, "over.txt");
    assert_eq!(
        fixture.run_args(&["file", "read", &id.to_string()]),
        json!({"status":"sensitive","sensitive":true,"file_id":id,"next_cursor":null})
    );
    assert_eq!(metadata_of(&fixture, "over.txt")["sensitive"], true);
}

#[test]
fn a_scan_detects_a_secret_inside_an_office_document() {
    let fixture = Fixture::new();
    zip_file(
        &fixture.path("report.docx"),
        &[(
            "word/document.xml",
            "<w:p><w:r><w:t>password = fixturevalue123</w:t></w:r></w:p>",
        )],
    );
    zip_file(
        &fixture.path("plain.docx"),
        &[(
            "word/document.xml",
            "<w:p><w:r><w:t>an ordinary report</w:t></w:r></w:p>",
        )],
    );
    fixture.run("index");
    // Flagged by the scan itself, before anything reads it.
    assert_eq!(metadata_of(&fixture, "report.docx")["sensitive"], true);
    assert_ne!(metadata_of(&fixture, "plain.docx")["sensitive"], true);
}

#[test]
fn a_file_found_sensitive_on_read_answers_as_a_marked_file() {
    let fixture = Fixture::new();
    fs::write(fixture.path("server.pem"), "marked by its name").unwrap();
    fs::write(fixture.path("note.txt"), "an ordinary note").unwrap();
    fixture.run("index");
    let marked = id_of(&fixture, "server.pem");
    let changed = id_of(&fixture, "note.txt");
    fs::write(fixture.path("note.txt"), "password = fixturevalue456").unwrap();
    let cli = |id: i64| fixture.run_args(&["file", "read", &id.to_string()]);
    let mcp = |id: i64| fixture.mcp("read_file", json!({"file_id":id}));
    let (cli_changed, mcp_changed) = (cli(changed), mcp(changed));
    assert_eq!(cli_changed["file_id"], changed);
    assert_eq!(without_id(cli_changed), without_id(cli(marked)));
    assert_eq!(mcp_changed["file_id"], changed);
    assert_eq!(without_id(mcp_changed), without_id(mcp(marked)));
    // And again once it is flagged.
    assert_eq!(without_id(cli(changed)), without_id(cli(marked)));
}

// READ-001 ---------------------------------------------------------------

#[test]
fn office_documents_archives_pdfs_and_images_read_as_text() {
    let fixture = Fixture::new();
    zip_file(
        &fixture.path("letter.docx"),
        &[(
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>Docx </w:t><w:t>body</w:t></w:r></w:p></w:body></w:document>",
        )],
    );
    zip_file(
        &fixture.path("sheet.xlsx"),
        &[
            (
                "xl/sharedStrings.xml",
                "<sst><si><t>Cell one</t></si><si><t>Cell two</t></si></sst>",
            ),
            ("xl/styles.xml", "<styleSheet><t>not text</t></styleSheet>"),
        ],
    );
    zip_file(
        &fixture.path("deck.pptx"),
        &[(
            "ppt/slides/slide1.xml",
            "<p:sld><a:p><a:r><a:t>Slide text</a:t></a:r></a:p></p:sld>",
        )],
    );
    zip_file(
        &fixture.path("essay.odt"),
        &[(
            "content.xml",
            "<office:document-content><text:p>Odt text</text:p></office:document-content>",
        )],
    );
    zip_file(
        &fixture.path("bundle.zip"),
        &[("notes/a.txt", "inside a"), ("b.txt", "inside b")],
    );
    fs::write(fixture.path("paper.pdf"), "%PDF-1.4 stand-in").unwrap();
    fs::write(fixture.path("scan.png"), png()).unwrap();
    let tools = fixture.0.join("tools");
    let pdf = stand_in(&tools, "pdftotext", "pdf converted text");
    let ocr = stand_in(&tools, "tesseract", "image converted text");
    configure(
        &fixture,
        &format!(
            "{}{}",
            converter_section("pdftotext", &pdf.path),
            converter_section("tesseract", &ocr.path)
        ),
    );
    fixture.run("index");
    let text = |path: &str| {
        let read = run_with(
            &fixture,
            &empty_path(&fixture),
            &[],
            &["file", "read", &id_of(&fixture, path).to_string()],
        );
        assert_eq!(read["status"], "ok", "{path}: {read}");
        read["text"].as_str().unwrap().to_owned()
    };
    assert_eq!(text("letter.docx"), "Docx body\n");
    assert_eq!(text("sheet.xlsx"), "Cell one\nCell two\n");
    assert_eq!(text("deck.pptx"), "Slide text\n");
    assert_eq!(text("essay.odt"), "Odt text\n");
    // An archive reads as the names it holds, not their contents.
    assert_eq!(text("bundle.zip"), "notes/a.txt\nb.txt\n");
    assert_eq!(text("paper.pdf").trim_end(), "pdf converted text");
    assert_eq!(text("scan.png").trim_end(), "image converted text");
    assert!(pdf.ran() && ocr.ran());
}

// READ-002 ---------------------------------------------------------------

#[test]
fn unreadable_files_get_a_structured_fallback() {
    let fixture = Fixture::new();
    fs::write(fixture.path("blob.bin"), [0u8, 1, 2, 3, 0xff, 0xfe]).unwrap();
    fs::write(fixture.path("broken.docx"), "this is not a zip container").unwrap();
    fs::write(fixture.path("paper.pdf"), "%PDF-1.4 stand-in").unwrap();
    fs::write(fixture.path("huge.txt"), vec![b'a'; 16 * 1024 * 1024 + 1]).unwrap();
    fixture.run("index");
    let path = empty_path(&fixture);
    let read = |name: &str| {
        let id = id_of(&fixture, name);
        let read = run_with(&fixture, &path, &[], &["file", "read", &id.to_string()]);
        assert_eq!(read["file_id"], id);
        assert!(read.get("text").is_none(), "{read}");
        read
    };
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    for name in ["blob.bin", "broken.docx"] {
        let answer = read(name);
        assert_eq!(answer["status"], "unavailable", "{name}: {answer}");
        assert_eq!(
            answer["reason"],
            "unsupported, encrypted, malformed, or converter failed"
        );
        assert_eq!(answer["metadata"], metadata_of(&fixture, name));
        assert!(!answer["revision"].as_str().unwrap().is_empty(), "{answer}");
        assert_eq!(
            keys(&answer),
            [
                "file_id",
                "metadata",
                "next_cursor",
                "reason",
                "revision",
                "status"
            ]
        );
    }
    let pdf = read("paper.pdf");
    assert_eq!(pdf["status"], "unavailable");
    assert_eq!(pdf["reason"], "pdftotext is not installed");
    assert_eq!(
        keys(&pdf),
        [
            "file_id",
            "metadata",
            "next_cursor",
            "reason",
            "revision",
            "status"
        ]
    );
    let huge = read("huge.txt");
    assert_eq!(huge["status"], "oversized");
    assert_eq!(huge["metadata"], metadata_of(&fixture, "huge.txt"));
    assert_eq!(
        keys(&huge),
        ["file_id", "metadata", "next_cursor", "status"]
    );
}

// READ-003 ---------------------------------------------------------------

/// A fixture whose `diary` folder is private and whose `fake` profile is
/// private, with `extra` configuration.
fn private_fixture(model: &RecordingModel, extra: &str) -> Fixture {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.path("diary/.filepnt-private")).unwrap();
    configure(
        &fixture,
        &format!(
            "{}{extra}",
            model_section("fake", &model.endpoint, "fake", true)
        ),
    );
    fixture
}

#[test]
fn a_private_read_by_a_private_profile_caches_no_extract() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    fs::write(fixture.path("diary/day.txt"), "a private day").unwrap();
    fs::write(fixture.path("open.txt"), "an open note").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let private = id_of(&fixture, "diary/day.txt");
    let summarized = fixture.run_args(&[
        "file",
        "summarize",
        &private.to_string(),
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    assert_eq!(summarized["status"], "recorded", "{summarized}");
    // The model did read it ...
    assert!(model.completions()[0].body.contains("a private day"));
    // ... and nothing of it was kept in the inventory's cache.
    let db = inventory_db(&fixture);
    assert_eq!(count(&db, "SELECT count(*) FROM extract_cache"), 0);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM extract_cache WHERE text LIKE '%private day%'"
        ),
        0
    );
    // A public read is cached, so the cache was in use.
    fixture.run_args(&["file", "read", &id_of(&fixture, "open.txt").to_string()]);
    assert_eq!(count(&db, "SELECT count(*) FROM extract_cache"), 1);
}

#[test]
fn the_extract_cache_keeps_only_the_most_recently_used_entries() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "fresh text").unwrap();
    fixture.run("index");
    let db = inventory_db(&fixture);
    for used in 1000..1064 {
        db.execute(
            "INSERT INTO extract_cache(revision,extractor,text,used) VALUES (?1,'builtin:1','old',?2)",
            rusqlite::params![format!("old-{used}"), used],
        )
        .unwrap();
    }
    fixture.run_args(&["file", "read", &id_of(&fixture, "a.txt").to_string()]);
    // Bounded at 64: the least recently used entry made room for the new one.
    assert_eq!(count(&db, "SELECT count(*) FROM extract_cache"), 64);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM extract_cache WHERE revision='old-1000'"
        ),
        0
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM extract_cache WHERE revision='old-1001'"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM extract_cache WHERE text='fresh text'"
        ),
        1
    );
}

// PRIV-003 ---------------------------------------------------------------

#[test]
fn a_private_files_annotation_and_tag_labels_stay_in_its_folders_store() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    fs::write(fixture.path("diary/day.txt"), "a private day").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let batch = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize,tag",
        "--recursive",
        "--skip-indexing",
    ]);
    assert_eq!(batch["processed"], 1, "{batch}");
    let standardized = fixture.run_args(&["tag", "standardize", "--model", "fake"]);
    assert_eq!(standardized["private"], "recorded", "{standardized}");

    let db = inventory_db(&fixture);
    let identity: String = db
        .query_row(
            "SELECT json_extract(metadata,'$.platform.identity') FROM files WHERE path LIKE '%day.txt'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let store =
        rusqlite::Connection::open(fixture.path("diary/.filepnt-private/annotations.sqlite3"))
            .unwrap();
    let data: String = store
        .query_row(
            "SELECT data FROM file_annotations WHERE identity=?1",
            [&identity],
            |row| row.get(0),
        )
        .unwrap();
    let data: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["summary"], "A synthetic note.");
    assert_eq!(data["tags"], json!(["synthetic"]));
    let label: String = store
        .query_row(
            "SELECT label FROM tag_vocabulary WHERE tag='synthetic'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(label, "standard-label");
    // The inventory database holds neither.
    assert_eq!(count(&db, "SELECT count(*) FROM file_annotations"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM tag_vocabulary"), 0);
}

// PRIV-005 and PRIV-006 ----------------------------------------------------

#[test]
fn converters_configured_outside_the_os_config_folder_never_read_private_files() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    let tools = fixture.0.join("tools");
    let adapter = stand_in(&tools.join("adapter"), "convert", "adapter text");
    let adapters = fixture.0.join("adapters.json");
    fs::write(
        &adapters,
        json!({"pdf":{"executable":adapter.path,"args":[]}}).to_string(),
    )
    .unwrap();
    fs::write(fixture.path("diary/secret-plans.pdf"), "%PDF-1.4 private").unwrap();
    fs::write(fixture.path("open.pdf"), "%PDF-1.4 public").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let path = empty_path(&fixture);
    let adapters = adapters.into_os_string();
    let with_adapters = |args: &[&str]| {
        let mut all = vec!["--adapters", adapters.to_str().unwrap()];
        all.extend_from_slice(args);
        run_with(&fixture, &path, &[], &all)
    };
    // A converter given with --adapters reads public files ...
    let public = with_adapters(&["file", "read", &id_of(&fixture, "open.pdf").to_string()]);
    assert_eq!(public["text"].as_str().unwrap().trim_end(), "adapter text");
    fs::remove_file(&adapter.marker).unwrap();
    // ... but never a private one, even for a private profile.
    let private = id_of(&fixture, "diary/secret-plans.pdf").to_string();
    let refused = with_adapters(&[
        "file",
        "summarize",
        &private,
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    assert_eq!(
        item(refused),
        json!({"status":"unavailable","file_id":private.parse::<i64>().unwrap()})
    );
    assert!(!adapter.ran());
    assert!(model.received().is_empty());

    // A configuration FILEPNT_HOME points at, with its own private profile
    // and pdftotext, is not trusted with private files: its converter never runs.
    let relocated = fixture.0.join("relocated");
    fs::create_dir_all(&relocated).unwrap();
    let converter = stand_in(&tools.join("relocated"), "pdftotext", "relocated text");
    fs::write(
        relocated.join("config.ini"),
        format!(
            "{}\n{}{}",
            allowance(&fixture),
            model_section("fake", &model.endpoint, "fake", true),
            converter_section("pdftotext", &converter.path)
        ),
    )
    .unwrap();
    let relocated = relocated.into_os_string();
    let output = output_with(
        &fixture,
        &path,
        &[("FILEPNT_HOME", &relocated)],
        &[
            "file",
            "summarize",
            &private,
            "--model",
            "fake",
            "--skip-indexing",
        ],
    );
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("operating system's per-user config folder"),
        "{output:?}"
    );
    assert!(!converter.ran());
    assert!(model.received().is_empty());
}

#[test]
fn private_pdfs_and_images_need_a_registered_converter_not_one_on_path() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    let on_path = fixture.0.join("on-path");
    path_converter(&on_path, "pdftotext");
    path_converter(&on_path, "tesseract");
    for name in ["diary/page.pdf", "diary/photo.png", "open.pdf"] {
        fs::write(fixture.path(name), path_script()).unwrap();
    }
    fixture.run_args(&["index", "--recursive"]);
    let path = on_path.into_os_string();
    // The converters on PATH work: a public PDF is read with one.
    let public = run_with(
        &fixture,
        &path,
        &[],
        &["file", "read", &id_of(&fixture, "open.pdf").to_string()],
    );
    assert!(
        public["text"].as_str().unwrap().contains(PATH_TEXT),
        "{public}"
    );
    let summarize = |fixture: &Fixture, name: &str| {
        let id = id_of(fixture, name);
        let result = run_with(
            fixture,
            &path,
            &[],
            &[
                "file",
                "summarize",
                &id.to_string(),
                "--model",
                "fake",
                "--skip-indexing",
            ],
        );
        (id, result)
    };
    for name in ["diary/page.pdf", "diary/photo.png"] {
        let (id, result) = summarize(&fixture, name);
        assert_eq!(
            item(result),
            json!({"status":"unavailable","file_id":id}),
            "{name}"
        );
    }
    assert!(model.received().is_empty(), "{:?}", model.received());

    // Registered converters are used for them.
    let tools = fixture.0.join("tools");
    let pdf = stand_in(&tools, "pdftotext", "registered pdf text");
    let ocr = stand_in(&tools, "tesseract", "registered image text");
    configure(
        &fixture,
        &format!(
            "{}{}{}",
            model_section("fake", &model.endpoint, "fake", true),
            converter_section("pdftotext", &pdf.path),
            converter_section("tesseract", &ocr.path)
        ),
    );
    for (name, text) in [
        ("diary/page.pdf", "registered pdf text"),
        ("diary/photo.png", "registered image text"),
    ] {
        let (id, result) = summarize(&fixture, name);
        assert_eq!(
            item(result),
            json!({"status":"recorded","file_id":id}),
            "{name}"
        );
        let sent = model.completions().last().unwrap().json();
        let excerpt: Value =
            serde_json::from_str(sent["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(excerpt["excerpt"].as_str().unwrap().trim_end(), text);
    }
    assert!(pdf.ran() && ocr.ran());
    assert!(
        model
            .completions()
            .iter()
            .all(|request| !request.body.contains(PATH_TEXT))
    );
}

// MODEL-001 --------------------------------------------------------------

#[test]
fn daily_budget_persists_between_mcp_processes_but_leaves_cli_available() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = Fixture::new();
    configure(
        &fixture,
        &model_section("fake", &model.endpoint, "fake", false),
    );
    fs::write(fixture.path("note.txt"), "a note for the model").unwrap();
    fixture.run("index");
    let file = id_of(&fixture, "note.txt");
    let limit = fixture.0.join("os/config/filepnt/daily-budget.json");
    fs::create_dir_all(limit.parent().unwrap()).unwrap();
    fs::write(&limit, r#"{"tokens":50000}"#).unwrap();
    let summarize = || {
        fixture.mcp_response(
            &["--allow-annotate", "--allow-content"],
            "summarize_file",
            json!({"file_id":file, "model":"fake"}),
        )
    };
    let first = summarize();
    assert_eq!(model.completions().len(), 1, "{first}");
    let db =
        rusqlite::Connection::open(fixture.0.join("os/data/filepnt/daily-usage.sqlite3")).unwrap();
    let tokens: i64 = db
        .query_row("SELECT tokens FROM daily", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tokens, 100);
    fs::write(&limit, r#"{"tokens":100}"#).unwrap();
    let blocked = summarize();
    assert!(
        blocked.to_string().contains("daily token budget"),
        "{blocked}"
    );
    assert_eq!(model.completions().len(), 1);
    fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
    ]);
    assert_eq!(model.completions().len(), 2);
}

#[test]
fn an_endpoint_receives_only_the_tasks_predefined_prompt() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = Fixture::new();
    configure(
        &fixture,
        &model_section("fake", &model.endpoint, "fake", false),
    );
    fs::write(fixture.path("note.txt"), "a note about the harbour").unwrap();
    fixture.run("index");
    let id = id_of(&fixture, "note.txt").to_string();
    fixture.run_args(&["file", "summarize", &id, "--model", "fake"]);
    fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize,tag",
    ]);
    let sent = model.completions();
    assert_eq!(sent.len(), 2);
    for (request, task) in sent.iter().zip(["summarize", "summarize,tag"]) {
        let body = request.json();
        let shown = fixture.run_args(&["task", "show", task]);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2, "{body}");
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], shown["prompt"], "{task}");
        assert_eq!(messages[1]["role"], "user");
        let context: Value =
            serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            context,
            json!({"excerpt":"a note about the harbour","partial":false})
        );
    }
}

/// String arguments the MCP tools take, each naming data or a choice, never
/// an instruction for a model.
const STRING_ARGUMENTS: &[&str] = &[
    "cursor",
    "job_id",
    "kind",
    "label",
    "message",
    "model",
    "modified_after",
    "modified_before",
    "order",
    "path",
    "queue",
    "retry",
    "revision",
    "scheme",
    "status",
    "tag",
    "task",
    "tasks",
    "text",
];

#[test]
fn no_tool_or_command_takes_a_free_prompt() {
    let fixture = Fixture::new();
    fixture.ensure_inventory();
    let mut server = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        server.stdin.take().unwrap(),
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    )
    .unwrap();
    let listed: Value = serde_json::from_slice(&server.wait_with_output().unwrap().stdout).unwrap();
    let mut strings = std::collections::BTreeSet::new();
    for tool in listed["result"]["tools"].as_array().unwrap() {
        for (name, schema) in tool["inputSchema"]["properties"].as_object().unwrap() {
            if name == "retry" {
                assert_eq!(tool["name"], "analyze_file");
                assert_eq!(schema["enum"], json!(["failed", "tiff"]));
            }
            if name == "queue" {
                assert_eq!(tool["name"], "analyze_file");
                assert_eq!(
                    schema["enum"],
                    json!(["step", "run", "pause", "cancel", "report"])
                );
            }
            let lower = name.to_ascii_lowercase();
            assert!(
                !["prompt", "instruction", "system", "question"]
                    .iter()
                    .any(|word| lower.contains(word)),
                "{} takes {name}",
                tool["name"]
            );
            if schema["type"] == "string" || schema.get("enum").is_some() {
                strings.insert(name.clone());
            }
        }
    }
    assert_eq!(
        strings.into_iter().collect::<Vec<_>>(),
        STRING_ARGUMENTS,
        "a new string argument must not carry a free prompt"
    );

    // Walk every command's help: no option or argument is a prompt.
    let mut pending = vec![Vec::<String>::new()];
    let mut seen = 0;
    while let Some(path) = pending.pop() {
        let output = filepnt().args(&path).arg("--help").output().unwrap();
        let help = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
        assert!(output.status.success(), "{path:?}: {output:?}");
        seen += 1;
        for word in [
            "--prompt",
            "<prompt>",
            "--instruction",
            "--system",
            "--question",
        ] {
            assert!(!help.contains(word), "{path:?} takes {word}:\n{help}");
        }
        let mut in_commands = false;
        for line in help.lines() {
            if line.starts_with("commands:") {
                in_commands = true;
                continue;
            }
            if in_commands {
                let Some(name) = line
                    .strip_prefix("  ")
                    .and_then(|line| line.split_whitespace().next())
                else {
                    in_commands = false;
                    continue;
                };
                if name != "help" {
                    let mut next = path.clone();
                    next.push(name.to_owned());
                    pending.push(next);
                }
            }
        }
    }
    assert!(seen > 30, "walked only {seen} commands");
}

// MODEL-005 --------------------------------------------------------------

#[test]
fn an_ipv6_loopback_endpoint_gets_the_key_read_when_called() {
    let Some(model) = recording_model("[::1]", "fake", None) else {
        eprintln!("skipped: this machine has no IPv6 loopback");
        return;
    };
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a note").unwrap();
    fixture.run("index");
    let id = id_of(&fixture, "note.txt").to_string();
    let summarize = |env: &[(&str, &OsString)]| {
        let result = run_with(
            &fixture,
            &empty_path(&fixture),
            env,
            &[
                "file",
                "summarize",
                &id,
                "--model",
                "fake",
                "--skip-indexing",
            ],
        );
        assert_eq!(result["status"], "recorded", "{result}");
    };
    let keys = |model: &RecordingModel| -> Vec<String> {
        model
            .received()
            .iter()
            .map(|request| request.header("authorization").unwrap_or("none").to_owned())
            .collect()
    };
    // From the named variable, as it is when the task runs.
    configure(
        &fixture,
        &format!(
            "{}key_env = PROOF_TEST_MODEL_KEY\n",
            model_section("fake", &model.endpoint, "fake", false)
        ),
    );
    assert!(model.endpoint.starts_with("http://[::1]:"));
    summarize(&[("PROOF_TEST_MODEL_KEY", &"test-key-one".into())]);
    summarize(&[("PROOF_TEST_MODEL_KEY", &"test-key-two".into())]);
    assert_eq!(
        keys(&model),
        [
            "Bearer test-key-one",
            "Bearer test-key-one",
            "Bearer test-key-two",
            "Bearer test-key-two"
        ]
    );
    // From the registered env file, read again on each run.
    let env_file = fixture.0.join("model.env");
    configure(
        &fixture,
        &format!(
            "{}key_env = PROOF_TEST_MODEL_KEY\nenv_file = {}\n",
            model_section("fake", &model.endpoint, "fake", false),
            env_file.display()
        ),
    );
    fs::write(
        &env_file,
        "OTHER=x\nPROOF_TEST_MODEL_KEY=\"test-key-from-file\"\n",
    )
    .unwrap();
    summarize(&[("PROOF_TEST_MODEL_KEY", &"test-key-not-used".into())]);
    fs::write(&env_file, "PROOF_TEST_MODEL_KEY='test-key-changed'\n").unwrap();
    summarize(&[]);
    assert_eq!(
        keys(&model)[4..],
        [
            "Bearer test-key-from-file",
            "Bearer test-key-from-file",
            "Bearer test-key-changed",
            "Bearer test-key-changed"
        ]
    );
}

// MODEL-006 --------------------------------------------------------------

#[test]
fn a_result_for_a_revision_other_than_the_prepared_one_is_refused() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "first words").unwrap();
    fixture.run("index");
    let id = id_of(&fixture, "note.txt");
    let prepared = fixture.run_args(&[
        "file",
        "summarize",
        &id.to_string(),
        "--model",
        "caller",
        "--skip-indexing",
    ]);
    let stale = prepared["revision"].as_str().unwrap().to_owned();
    fs::write(fixture.path("note.txt"), "changed words").unwrap();
    let invented = "0".repeat(64);
    for revision in [stale.as_str(), invented.as_str(), "invented"] {
        let submission = json!({"revision":revision,"model":"synthetic",
            "result":{"summary":"A summary."}});
        let output = fixture.submit(
            &["task", "submit", &id.to_string(), "--task", "summarize"],
            &submission,
        );
        assert!(!output.status.success(), "{revision}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("revision is stale or invalid"),
            "{output:?}"
        );
        let response = fixture.mcp_response(
            &["--allow-content"],
            "submit_task",
            json!({"file_id":id,"task":"summarize","revision":revision,
                "model":"synthetic","result":{"summary":"A summary."}}),
        );
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert!(
            response
                .to_string()
                .contains("revision is stale or invalid"),
            "{response}"
        );
    }
    let db = inventory_db(&fixture);
    assert_eq!(count(&db, "SELECT count(*) FROM file_annotations"), 0);
    // The revision prepared now is accepted.
    let current = fixture.run_args(&[
        "file",
        "summarize",
        &id.to_string(),
        "--model",
        "caller",
        "--skip-indexing",
    ]);
    let output = fixture.submit(
        &["task", "submit", &id.to_string(), "--task", "summarize"],
        &json!({"revision":current["revision"],"model":"synthetic",
            "result":{"summary":"A summary."}}),
    );
    assert!(output.status.success(), "{output:?}");
}

// MODEL-009 and IFACE-015 (limit) -----------------------------------------

#[test]
fn a_batch_connects_once_indexes_once_and_asks_once_per_file() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = Fixture::new();
    configure(
        &fixture,
        &model_section("fake", &model.endpoint, "fake", false),
    );
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(fixture.path(name), format!("synthetic {name}")).unwrap();
    }
    fixture.run("index");
    let db = inventory_db(&fixture);
    let scans = || {
        count(
            &db,
            "SELECT count(*) FROM events WHERE kind='scan_completed'",
        )
    };
    let before = scans();
    let batch = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize,tag",
    ]);
    assert_eq!(batch["processed"], 3, "{batch}");
    assert_eq!(scans(), before + 1);
    assert_eq!(model.model_lists(), 1);
    // Both tasks for a file go in one request.
    assert_eq!(model.completions().len(), 3);
    let annotation = &fixture.run("file list")["items"][0]["annotation"]["data"];
    assert_eq!(annotation["summary"], "A synthetic note.");
    assert_eq!(annotation["tags"], json!(["synthetic"]));

    // --limit bounds the files a registered model is asked about.
    let limited = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
        "--limit",
        "2",
        "--skip-indexing",
    ]);
    assert_eq!(limited["processed"], 2, "{limited}");
    assert_eq!(model.completions().len(), 5);
    assert_eq!(model.model_lists(), 2);
    assert_eq!(scans(), before + 1);
    let cursor = limited["next_cursor"].as_str().unwrap();
    let rest = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
        "--limit",
        "2",
        "--skip-indexing",
        "--cursor",
        cursor,
    ]);
    assert_eq!(rest["processed"], 1, "{rest}");
    assert!(rest["next_cursor"].is_null());
    assert_eq!(model.completions().len(), 6);
}

// IFACE-027 --------------------------------------------------------------

#[test]
fn annotations_and_mappings_record_the_reported_model_profile_and_actor() {
    let model = recording_model("127.0.0.1", "fake", Some("fake-build-2026")).unwrap();
    let fixture = Fixture::new();
    configure(
        &fixture,
        &model_section("fake", &model.endpoint, "fake", false),
    );
    fs::write(fixture.path("a.txt"), "first note").unwrap();
    fs::write(fixture.path("b.txt"), "second note").unwrap();
    fixture.run("index");
    let a = id_of(&fixture, "a.txt");
    let b = id_of(&fixture, "b.txt");
    let annotation = |id: i64| {
        fixture.run("file list")["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["file_id"] == id)
            .unwrap()["annotation"]["data"]
            .clone()
    };
    fixture.run_args(&[
        "file",
        "tag",
        &a.to_string(),
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    let profiled = annotation(a);
    assert_eq!(profiled["model"], "fake-build-2026", "{profiled}");
    assert_eq!(profiled["profile"], "fake");
    assert_eq!(profiled["actor"], "cli:terminal");

    // A caller's result records the model it names, profile caller and the agent.
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-content"],
        &[(
            "tag_file",
            json!({"file_id":b,"model":"caller","skip_indexing":true}),
        )],
    );
    let prepared = decoded(&responses[0]);
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-content"],
        &[(
            "submit_task",
            json!({"file_id":b,"task":"tag","revision":prepared["revision"],
                "model":"harness-model","result":{"tags":["harbour"]}}),
        )],
    );
    decoded(&responses[0]);
    let caller = annotation(b);
    assert_eq!(caller["model"], "harness-model", "{caller}");
    assert_eq!(caller["profile"], "caller");
    assert_eq!(caller["actor"], "mcp:proof-client");

    // A mapping's event records who ran it, and with what.
    let events = |fixture: &Fixture| -> Vec<Value> {
        fixture.run("event list")["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "tags_standardized")
            .cloned()
            .collect()
    };
    let standardized = fixture.run_args(&["tag", "standardize", "--model", "fake"]);
    assert_eq!(standardized["status"], "recorded", "{standardized}");
    let recorded = events(&fixture);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["actor"], "cli:terminal");
    assert_eq!(recorded[0]["after"]["model"], "fake-build-2026");
    assert_eq!(recorded[0]["after"]["profile"], "fake");
    // A new tag, mapped by an agent as caller.
    fs::write(fixture.path("a.txt"), "first note, changed").unwrap();
    fixture.run("index");
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-content"],
        &[(
            "tag_file",
            json!({"file_id":a,"model":"caller","skip_indexing":true}),
        )],
    );
    let prepared = decoded(&responses[0]);
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-content"],
        &[
            (
                "submit_task",
                json!({"file_id":a,"task":"tag","revision":prepared["revision"],
                "model":"harness-model","result":{"tags":["lighthouse"]}}),
            ),
            ("standardize_tags", json!({"model":"caller"})),
        ],
    );
    decoded(&responses[0]);
    let mapping = decoded(&responses[1]);
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-content"],
        &[(
            "submit_task",
            json!({"task":"standardize_tags","revision":mapping["revision"],
                "model":"harness-model","result":{"mapping":{"lighthouse":"Coast"}}}),
        )],
    );
    decoded(&responses[0]);
    let recorded = events(&fixture);
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_eq!(recorded[0]["actor"], "mcp:proof-client");
    assert_eq!(recorded[0]["after"]["model"], "harness-model");
    assert_eq!(recorded[0]["after"]["profile"], "caller");
}

// IFACE-028 --------------------------------------------------------------

#[test]
fn a_private_item_gives_only_its_id_and_status() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    fs::write(fixture.path("diary/day.txt"), "a private day").unwrap();
    fs::write(fixture.path("diary/night.txt"), "a private night").unwrap();
    fs::write(fixture.path("open.txt"), "an open note").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let day = id_of(&fixture, "diary/day.txt");
    let night = id_of(&fixture, "diary/night.txt");
    let open = id_of(&fixture, "open.txt");
    let single = fixture.run_args(&[
        "file",
        "summarize",
        &day.to_string(),
        "--model",
        "fake",
        "--skip-indexing",
    ]);
    assert_eq!(item(single), json!({"status":"recorded","file_id":day}));
    let batch = fixture.run_args(&[
        "file",
        "annotate",
        "--model",
        "fake",
        "--tasks",
        "summarize",
        "--recursive",
        "--skip-indexing",
    ]);
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{batch}");
    for item in items {
        if item["file_id"] == day || item["file_id"] == night {
            assert_eq!(
                item,
                &json!({"status":"recorded","file_id":item["file_id"]})
            );
        } else {
            assert_eq!(item["file_id"], open);
            assert_eq!(item["annotation"]["summary"], "A synthetic note.", "{item}");
        }
    }
    // An agent's batch, once the person made the folder's store.
    let responses = mcp_session(
        &fixture,
        &[],
        &["--allow-annotate"],
        &[(
            "annotate_files",
            json!({"model":"fake","tasks":"tag","recursive":true,"skip_indexing":true}),
        )],
    );
    let agent = decoded(&responses[0]);
    for item in agent["items"].as_array().unwrap() {
        // Without content every saved item answers `processed` (AUG-006).
        if item["file_id"] != open {
            assert_eq!(
                item,
                &json!({"status":"processed","file_id":item["file_id"]})
            );
        }
    }
    assert_eq!(agent["processed"], 3, "{agent}");
}

#[test]
fn without_content_a_private_write_answers_alike_whether_or_not_it_changed_anything() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = private_fixture(&model, "");
    fs::write(fixture.path("diary/day.txt"), "a private day").unwrap();
    fs::write(fixture.path("diary/night.txt"), "a private night").unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let day = id_of(&fixture, "diary/day.txt");
    let night = id_of(&fixture, "diary/night.txt");
    // The person makes the folder's store by annotating another file.
    fixture.run_args(&["file", "summarize", &night.to_string(), "--model", "fake"]);
    let db = inventory_db(&fixture);
    let events = || count(&db, "SELECT COUNT(*) FROM events");
    // An agent without content summarizes `day` twice: the first stores a
    // new summary, the second one equal to what is stored. Whatever each
    // recorded, the two answers must not tell them apart.
    let call = || {
        vec![(
            "summarize_file",
            json!({"file_id":day,"model":"fake","skip_indexing":true}),
        )]
    };
    let start = events();
    let first = mcp_session(&fixture, &[], &["--allow-annotate"], &call());
    let middle = events();
    let second = mcp_session(&fixture, &[], &["--allow-annotate"], &call());
    let end = events();
    assert!(middle > start && end > middle, "both calls are writes");
    assert_eq!(
        first[0]["result"].to_string(),
        second[0]["result"].to_string(),
        "a private write's answer told whether it changed anything"
    );
    assert_eq!(
        decoded(&first[0]),
        json!({"status":"processed","file_id":day})
    );
    // With content the write report stays.
    let with = mcp_session(
        &fixture,
        &[],
        &["--allow-annotate", "--allow-content"],
        &call(),
    );
    assert!(decoded(&with[0])["changed"].is_object(), "{}", with[0]);
}

#[test]
fn mcp_read_file_pages_by_offset_and_continues_with_its_cursor() {
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "hello world").unwrap();
    fixture.run("index");
    let id = id_of(&fixture, "a.txt");
    let first = fixture.mcp("read_file", json!({"file_id":id,"limit":5}));
    assert_eq!(first["text"], "hello");
    let cursor = first["next_cursor"].as_str().unwrap();
    let next = fixture.mcp("read_file", json!({"file_id":id,"limit":5,"cursor":cursor}));
    assert_eq!(next["text"], " worl");
    let last = fixture.mcp(
        "read_file",
        json!({"file_id":id,"limit":5,"cursor":next["next_cursor"]}),
    );
    assert_eq!(last["text"], "d");
    assert!(last["next_cursor"].is_null(), "{last}");
    let offset = fixture.mcp("read_file", json!({"file_id":id,"offset":6,"limit":20}));
    assert_eq!(offset["text"], "world");
    assert!(offset["next_cursor"].is_null(), "{offset}");
    let both = fixture.mcp_response(
        &["--allow-content"],
        "read_file",
        json!({"file_id":id,"offset":1,"cursor":cursor}),
    );
    assert_eq!(both["result"]["isError"], true, "{both}");
}

// IFACE-015 --------------------------------------------------------------

#[test]
fn tag_standardization_stops_at_a_token_budget() {
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    let fixture = Fixture::new();
    configure(
        &fixture,
        &model_section("fake", &model.endpoint, "fake", false),
    );
    // Eight files of 32 long tags each: three batches of tags.
    for file in 0..8 {
        fs::write(
            fixture.path(&format!("f{file}.txt")),
            format!("file {file}"),
        )
        .unwrap();
    }
    fixture.run("index");
    for file in 0..8 {
        let id = id_of(&fixture, &format!("f{file}.txt"));
        let read = fixture.mcp("read_file", json!({"file_id":id}));
        let tags: Vec<String> = (0..32)
            .map(|tag| format!("topic-{file}-{tag:02}-{}", "x".repeat(55)))
            .collect();
        fixture.mcp(
            "set_annotation",
            json!({"file_id":id,"annotation":{"revision":read["revision"],
                "model":"synthetic","tags":tags}}),
        );
    }
    let first = fixture.run_args(&[
        "tag",
        "standardize",
        "--model",
        "fake",
        "--budget-tokens",
        "50",
    ]);
    assert_eq!(first["status"], "budget_reached", "{first}");
    assert_eq!(first["tokens_used"], 100);
    assert_eq!(model.completions().len(), 1);
    let response = fixture.mcp_response(
        &["--allow-annotate"],
        "standardize_tags",
        json!({"model":"fake","budget_tokens":50}),
    );
    let second = decoded(&response);
    assert_eq!(second["status"], "budget_reached", "{second}");
    assert_eq!(second["tokens_used"], 100);
    assert_eq!(model.completions().len(), 2);
    let last = fixture.run_args(&["tag", "standardize", "--model", "fake"]);
    assert_eq!(last["status"], "recorded", "{last}");
    assert!(model.completions().len() > 2);
    let db = inventory_db(&fixture);
    assert_eq!(count(&db, "SELECT count(*) FROM tag_vocabulary"), 256);
}

#[test]
fn a_confirmed_batch_covers_the_files_listed_never_a_count() {
    let fixture = Fixture::new();
    // Found sensitive only on read: past the scan's bound.
    fs::write(
        fixture.path("a_over.txt"),
        text_with_trailing_secret(DETECT_BYTES + 1),
    )
    .unwrap();
    fs::write(fixture.path("b_plain.txt"), "a plain note").unwrap();
    fs::write(fixture.path("c_mine.txt"), "the person's note").unwrap();
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    fixture.run("index");
    let mine = id_of(&fixture, "c_mine.txt");
    let revision = fixture.run_args(&["file", "read", &mine.to_string()])["revision"].clone();
    set_by_hand(
        &fixture,
        &mine.to_string(),
        json!({"summary":"Mine.","model":"s","revision":revision}),
    );
    let batch = |extra: &[&str]| {
        fixture.run_args(
            &[
                &[
                    "file",
                    "annotate",
                    "--model",
                    "fake",
                    "--tasks",
                    "summarize",
                ][..],
                extra,
            ]
            .concat(),
        )
    };
    // The person is shown two files; neither holds a hand-written field.
    let plan = batch(&["--limit", "2", "--plan"]);
    let listed: Vec<i64> = plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["file_id"].as_i64().unwrap())
        .collect();
    assert!(!listed.contains(&mine), "{plan}");
    // One of them is skipped as sensitive; the run does not go on to a
    // third file the person was never shown.
    let run = batch(&["--limit", "2"]);
    assert_eq!(run["skipped"], 1, "{run}");
    assert_eq!(run["kept_unconfirmed"], 1, "{run}");
    assert!(
        !run.to_string().contains(&format!("\"file_id\":{mine}")),
        "{run}"
    );
    let read = fixture.run_args(&["file", "read", &mine.to_string()]);
    assert_eq!(read["annotation"]["summary"], "Mine.", "{read}");
}

/// A server that answers every request with `reply` and counts requests.
fn answering(reply: &'static str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicU64>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buffer = [0; 4096];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (port, count)
}

#[test]
fn the_endpoint_is_reached_directly_and_its_redirects_are_not_followed() {
    use std::sync::atomic::Ordering;
    let fixture = Fixture::new();
    fs::write(fixture.path("a.txt"), "a note").unwrap();
    // Where a redirect points: it must never be asked.
    let (target, target_asked) = answering(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 27\r\nConnection: close\r\n\r\n{\"data\":[{\"id\":\"fake\"}]}  ",
    );
    let redirect: &'static str = Box::leak(
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target}/v1/models\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_boxed_str(),
    );
    let (port, endpoint_asked) = answering(redirect);
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    // A proxy in the environment: it must never be asked either.
    let (proxy, proxy_asked) = answering("HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
    let proxy_url = format!("http://127.0.0.1:{proxy}");
    let output = fixture
        .command()
        .env("HTTP_PROXY", &proxy_url)
        .env("http_proxy", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .args(["file", "summarize", "1", "--model", "fake", "--yes"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        endpoint_asked.load(Ordering::SeqCst) >= 1,
        "the endpoint was not reached"
    );
    assert_eq!(proxy_asked.load(Ordering::SeqCst), 0, "a proxy was used");
    assert_eq!(
        target_asked.load(Ordering::SeqCst),
        0,
        "a redirect was followed"
    );
}

/// How a file at a path comes to have a new identity.
#[derive(Clone, Copy, Debug)]
enum Replaced {
    /// An editor writes a new file and renames it over the old one.
    AtomicSave,
    /// The file is deleted and written again.
    Recreated,
    /// The file moves where a rename cannot take it: copied, then removed.
    MovedAcrossVolumes,
}

#[test]
fn the_persons_fields_follow_the_file_through_a_new_identity() {
    for how in [
        Replaced::AtomicSave,
        Replaced::Recreated,
        Replaced::MovedAcrossVolumes,
    ] {
        let fixture = Fixture::new();
        // Content is matched only from CONTENT_MATCH_MIN bytes up.
        fs::write(fixture.path("note.txt"), "a plain note. ".repeat(8)).unwrap();
        fs::create_dir(fixture.path("elsewhere")).unwrap();
        let (port, _) = fake_model();
        fixture.write_config(&format!(
            "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
            folder_key(&fixture.path(""))
        ));
        fixture.run("index");
        let id = id_of(&fixture, "note.txt").to_string();
        let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
        set_by_hand(
            &fixture,
            &id,
            json!({"summary":"Written by hand.","tags":["mine"],"model":"s","revision":revision}),
        );
        let path = match how {
            Replaced::AtomicSave => {
                fs::write(fixture.path("note.txt.tmp"), "a plain note, saved again").unwrap();
                fs::rename(fixture.path("note.txt.tmp"), fixture.path("note.txt")).unwrap();
                "note.txt"
            }
            Replaced::Recreated => {
                fs::remove_file(fixture.path("note.txt")).unwrap();
                fixture.run("index");
                fs::write(fixture.path("note.txt"), "a plain note, written again").unwrap();
                "note.txt"
            }
            Replaced::MovedAcrossVolumes => {
                fs::copy(fixture.path("note.txt"), fixture.path("elsewhere/note.txt")).unwrap();
                fs::remove_file(fixture.path("note.txt")).unwrap();
                "elsewhere/note.txt"
            }
        };
        fixture.run_args(&["index", "--recursive"]);
        let id = id_of(&fixture, path).to_string();
        let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
        // The person's run lists their carried fields, as for an edit in place.
        let plan = fixture.run_args(&["file", "summarize", &id, "--model", "fake", "--plan"]);
        assert_eq!(
            plan["replaces_hand_written"],
            json!(["summary"]),
            "{how:?}: {plan}"
        );
        // An agent's result does not replace them.
        let refused = fixture.mcp_response(
            &["--allow-content"],
            "submit_task",
            json!({"file_id":id.parse::<i64>().unwrap(),"task":"summarize","revision":revision,
                "model":"m","result":{"summary":"An agent's summary."}}),
        );
        assert_eq!(refused["result"]["isError"], true, "{how:?}: {refused}");
    }
}

/// An agent's answer with `file_id`, ids, paths and times taken out.
fn without_ids(mut value: Value) -> Value {
    match &mut value {
        Value::Object(object) => {
            for key in ["file_id", "event_id", "run_id", "path", "time", "id"] {
                object.remove(key);
            }
            for child in object.values_mut() {
                *child = without_ids(child.take());
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = without_ids(item.take());
            }
        }
        _ => {}
    }
    value
}

#[test]
fn without_content_an_agent_cannot_tell_the_persons_fields_and_none_are_sent() {
    use std::sync::atomic::Ordering;
    let fixture = Fixture::new();
    fs::write(fixture.path("a_mine.txt"), "the person's note").unwrap();
    fs::write(fixture.path("b_other.txt"), "another note").unwrap();
    let (port, calls) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    fixture.run("index");
    let mine = id_of(&fixture, "a_mine.txt");
    let other = id_of(&fixture, "b_other.txt");
    let revision = fixture.run_args(&["file", "read", &mine.to_string()])["revision"].clone();
    set_by_hand(
        &fixture,
        &mine.to_string(),
        json!({"summary":"Mine.","model":"s","revision":revision}),
    );
    let agent = |name: &str, arguments: Value| -> Value {
        let response = fixture.mcp_response(&["--allow-annotate"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    // One file at a time: the person's file is not sent to the model, and
    // both answers are the same.
    let before = calls.load(Ordering::SeqCst);
    let kept = agent("summarize_file", json!({"file_id":mine,"model":"fake"}));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        before,
        "the person's file was sent"
    );
    let recorded = agent("summarize_file", json!({"file_id":other,"model":"fake"}));
    assert_eq!(calls.load(Ordering::SeqCst), before + 1);
    assert_eq!(
        without_ids(kept.clone()),
        without_ids(recorded.clone()),
        "{kept} {recorded}"
    );
    // A batch over both: alike item for item, no per-file counts or tokens.
    fs::write(fixture.path("b_other.txt"), "another note, changed").unwrap();
    fixture.run("index");
    let batch = agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize"}),
    );
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{batch}");
    assert_eq!(
        without_ids(items[0].clone()),
        without_ids(items[1].clone()),
        "{batch}"
    );
    assert!(batch.get("tokens_used").is_none(), "{batch}");
    assert!(batch.get("changed").is_none(), "{batch}");
    assert_eq!(calls.load(Ordering::SeqCst), before + 2, "{batch}");
    // The events of both files read alike, and so do their annotations.
    let events = agent("list_events", json!({}));
    let annotated: Vec<Value> = events["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "annotated")
        .cloned()
        .collect();
    let of = |name: &str| -> Vec<Value> {
        annotated
            .iter()
            .filter(|event| event["path"].as_str().unwrap_or_default().ends_with(name))
            .map(|event| without_ids(event.clone()))
            .collect()
    };
    let (of_mine, of_other) = (of("a_mine.txt"), of("b_other.txt"));
    assert_eq!(of_mine.len(), 3, "{events}");
    assert_eq!(of_mine[1..], of_other[..], "{events}");
    let files = agent("list_files", json!({}));
    let annotations: Vec<Value> = files["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| without_ids(file["annotation"].clone()))
        .collect();
    assert_eq!(annotations[0], annotations[1], "{files}");
    // With content, the person still sees what happened.
    let with = fixture.mcp_response(
        &["--allow-annotate", "--allow-content"],
        "summarize_file",
        json!({"file_id":mine,"model":"fake"}),
    );
    assert!(with.to_string().contains("written by the person"), "{with}");
}

#[test]
fn a_field_the_person_writes_while_the_model_runs_is_kept() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a plain note").unwrap();
    fixture.run("index");
    let revision = fixture.run_args(&["file", "read", "1"])["revision"].clone();
    // While the model works, the person writes the summary by hand.
    let dir = fixture.0.clone();
    let (port, _) = fake_model_with(move || {
        let person = Fixture(dir.clone());
        set_by_hand(
            &person,
            "1",
            json!({"summary":"Written meanwhile.","model":"s","revision":revision}),
        );
        std::mem::forget(person);
    });
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
    // The person's own run had nothing of theirs to replace when it began,
    // so it asked nothing; it does not replace what they wrote meanwhile.
    let run = fixture
        .command()
        .args([
            "file",
            "summarize",
            "1",
            "--model",
            "fake",
            "--skip-indexing",
        ])
        .output()
        .unwrap();
    assert!(!run.status.success(), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("while this run"),
        "{run:?}"
    );
    let read = fixture.run_args(&["file", "read", "1"]);
    assert_eq!(
        read["annotation"]["summary"], "Written meanwhile.",
        "{read}"
    );
}

/// The person's batch at a terminal: start it, wait for its question, run
/// `meanwhile`, then answer `answer`.
fn batch_answering(fixture: &Fixture, answer: &str, meanwhile: impl FnOnce()) -> Output {
    use std::io::Read;
    let mut child = fixture
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "fake",
            "--tasks",
            "summarize",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut asked = Vec::new();
    let mut byte = [0];
    while !String::from_utf8_lossy(&asked).contains("[y/N]") {
        assert_eq!(stderr.read(&mut byte).unwrap(), 1, "no question asked");
        asked.push(byte[0]);
    }
    meanwhile();
    writeln!(child.stdin.take().unwrap(), "{answer}").unwrap();
    let mut output = child.wait_with_output().unwrap();
    stderr.read_to_end(&mut asked).unwrap();
    output.stderr = asked;
    output
}

#[test]
fn the_person_confirms_the_pairs_asked_and_a_changed_index_replaces_nothing() {
    let fixture = Fixture::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(fixture.path(name), format!("the note {name}")).unwrap();
    }
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    fixture.run("index");
    let by_hand = |name: &str, summary: &str| {
        let id = id_of(&fixture, name).to_string();
        let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
        set_by_hand(
            &fixture,
            &id,
            json!({"summary":summary,"model":"s","revision":revision}),
        );
    };
    let summary = |name: &str| {
        fixture.run_args(&["file", "read", &id_of(&fixture, name).to_string()])["annotation"]
            ["summary"]
            .clone()
    };
    by_hand("a.txt", "Mine, a.");
    // Asked about a.txt and answering yes, the person's run replaces it,
    // keeping their text as history, and annotates the others.
    let run = batch_answering(&fixture, "y", || {});
    assert!(run.status.success(), "{run:?}");
    let asked = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(asked.contains("a.txt (summary)"), "{asked}");
    for name in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(summary(name), "A synthetic note.", "{name}");
    }
    let a = fixture.run_args(&["file", "read", &id_of(&fixture, "a.txt").to_string()]);
    assert_eq!(a["annotation"]["history"][0]["summary"], "Mine, a.", "{a}");
    // Asked about a.txt only, the person writes b.txt by hand before they
    // answer: the run would now replace that too, so it replaces nothing.
    by_hand("a.txt", "Mine again, a.");
    let run = batch_answering(&fixture, "y", || by_hand("b.txt", "Mine, b."));
    assert!(!run.status.success(), "{run:?}");
    let said = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(
        said.contains("the index changed since you were asked"),
        "{said}"
    );
    assert!(!said.contains("b.txt (summary)"), "{said}");
    assert_eq!(summary("a.txt"), "Mine again, a.");
    assert_eq!(summary("b.txt"), "Mine, b.");
}

/// An inventory made before records kept their file's path: the person's
/// upgrade gives each record whose file is still there its path, so an
/// edit in place keeps the fields; a record whose file is gone keeps none
/// and never attaches by identity alone (AUG-007).
#[test]
fn the_upgrade_records_the_path_of_every_record_it_can_still_find() {
    let fixture = Fixture::new();
    for name in ["kept.txt", "gone.txt", "edited.txt"] {
        fs::write(fixture.path(name), format!("the note {name}")).unwrap();
    }
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n"
    ));
    fixture.run("index");
    for name in ["kept.txt", "gone.txt", "edited.txt"] {
        let id = id_of(&fixture, name).to_string();
        let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
        set_by_hand(
            &fixture,
            &id,
            json!({"summary":format!("Mine, {name}."),"model":"s","revision":revision}),
        );
    }
    // The store as the previous format kept it: no path column.
    let database = fixture.0.join("inventory.sqlite3");
    {
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch(
            "DROP INDEX file_annotations_path;
             ALTER TABLE file_annotations DROP COLUMN path;
             DROP TABLE store_marks;
             DROP TABLE file_annotation_waiting;",
        )
        .unwrap();
    }
    fs::remove_file(fixture.path("gone.txt")).unwrap();
    // Edited since: its identity agrees and its content does not, so the
    // upgrade does not take it for the record's file.
    append(&fixture.path("edited.txt"), ", edited before the upgrade");
    // An agent cannot upgrade it; the person's index does.
    let refused = fixture.mcp_response(&[], "list_files", json!({}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    fixture.run("index");
    let paths: Vec<(String, Option<String>)> = {
        let db = rusqlite::Connection::open(&database).unwrap();
        let mut statement = db
            .prepare("SELECT data, path FROM file_annotations ORDER BY data")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(paths.len(), 3, "{paths:?}");
    for (data, path) in &paths {
        if data.contains("Mine, kept.txt.") {
            assert!(
                path.as_deref()
                    .is_some_and(|path| path.ends_with("kept.txt")),
                "{paths:?}"
            );
        } else {
            assert_eq!(path, &None, "{paths:?}");
        }
    }
    // Edited in place, the file keeps its identity and changes its content:
    // its recorded path is what keeps the person's fields.
    {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(fixture.path("kept.txt"))
            .unwrap();
        file.write_all(b", edited").unwrap();
    }
    fixture.run("index");
    let id = id_of(&fixture, "kept.txt").to_string();
    let plan = fixture.run_args(&["file", "summarize", &id, "--model", "fake", "--plan"]);
    assert_eq!(plan["replaces_hand_written"], json!(["summary"]), "{plan}");
}

/// The paths of the records holding `text`, as the shared store keeps them.
fn kept_paths(fixture: &Fixture, text: &str) -> Vec<Option<String>> {
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let mut statement = db
        .prepare("SELECT path FROM file_annotations WHERE instr(data, ?1) > 0")
        .unwrap();
    statement
        .query_map([text], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// An agent's result for the file at `name`, as `submit_task`.
fn agent_submits(fixture: &Fixture, name: &str, task: &str, result: Value) -> Value {
    let id = id_of(fixture, name);
    let revision = fixture.run_args(&["file", "read", &id.to_string()])["revision"].clone();
    fixture.mcp_response(
        &["--allow-content"],
        "submit_task",
        json!({"file_id":id,"task":task,"revision":revision,"model":"m","result":result}),
    )
}

fn agent_indexes(fixture: &Fixture) {
    let indexed = fixture.mcp_response(&[], "index", json!({"recursive":true}));
    assert!(indexed["result"]["isError"].is_null(), "{indexed}");
}

/// A fake model, and the folder allowed to agents granted content.
fn with_fake_model(fixture: &Fixture) {
    let (port, _) = fake_model();
    fixture.write_config(&format!(
        "[model fake]\nendpoint = http://127.0.0.1:{port}/v1\nmodel = fake\nprivate = no\n\n[folder {}]\nallow = content annotate\n",
        folder_key(&fixture.path(""))
    ));
}

fn by_hand_at(fixture: &Fixture, name: &str, summary: &str) {
    let id = id_of(fixture, name).to_string();
    let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
    set_by_hand(
        fixture,
        &id,
        json!({"summary":summary,"model":"s","revision":revision}),
    );
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

#[derive(Debug, Clone, Copy)]
enum Renamed {
    File,
    Folder,
    CaseOnly,
}

/// A rename, of the file or its folder or only its case, and then an edit:
/// neither the path nor the content agree with the record any more, yet the
/// file is the person's. No agent replaces their fields meanwhile, and the
/// person's index moves the record to the file (AUG-007).
#[test]
fn a_renamed_and_edited_file_keeps_the_persons_fields() {
    let mut cases = vec![Renamed::File, Renamed::Folder];
    if cfg!(any(windows, target_os = "macos")) {
        cases.push(Renamed::CaseOnly);
    }
    for how in cases {
        let fixture = Fixture::new();
        fs::create_dir(fixture.path("d")).unwrap();
        fs::write(fixture.path("d/note.txt"), "a note to rename").unwrap();
        with_fake_model(&fixture);
        fixture.run_args(&["index", "--recursive"]);
        by_hand_at(&fixture, "d/note.txt", "Mine, renamed.");
        let now = match how {
            Renamed::File => {
                fs::rename(fixture.path("d/note.txt"), fixture.path("d/renamed.txt")).unwrap();
                "d/renamed.txt"
            }
            Renamed::Folder => {
                fs::rename(fixture.path("d"), fixture.path("e")).unwrap();
                "e/note.txt"
            }
            Renamed::CaseOnly => {
                fs::rename(fixture.path("d/note.txt"), fixture.path("d/NOTE.txt")).unwrap();
                "d/NOTE.txt"
            }
        };
        append(&fixture.path(now), ", and edited");
        // Before the person's index: an agent's scan sees the file, and its
        // result does not replace the person's summary.
        agent_indexes(&fixture);
        let refused = agent_submits(&fixture, now, "summarize", json!({"summary":"An agent's."}));
        assert_eq!(refused["result"]["isError"], true, "{how:?}: {refused}");
        // The person's index moves the record with the file.
        fixture.run_args(&["index", "--recursive"]);
        let paths = kept_paths(&fixture, "Mine, renamed.");
        assert_eq!(paths.len(), 1, "{how:?}: {paths:?}");
        assert!(
            paths[0]
                .as_deref()
                .is_some_and(|path| path.replace('\\', "/").ends_with(now)),
            "{how:?}: {paths:?}"
        );
        let id = id_of(&fixture, now).to_string();
        let plan = fixture.run_args(&["file", "summarize", &id, "--model", "fake", "--plan"]);
        assert_eq!(
            plan["replaces_hand_written"],
            json!(["summary"]),
            "{how:?}: {plan}"
        );
        let refused = agent_submits(&fixture, now, "summarize", json!({"summary":"An agent's."}));
        assert_eq!(refused["result"]["isError"], true, "{how:?}: {refused}");
    }
}

/// A file moved away and another put at its old path, or copied away and
/// its old path given to another: neither the file at the old path nor an
/// agent's write detaches the person's record. The person's index cannot
/// tell which file it is, so it waits for the person, guarding both, until
/// the person says (AUG-007).
#[test]
fn a_decoy_at_the_old_path_detaches_nothing_and_the_person_settles_it() {
    for copied in [false, true] {
        let fixture = Fixture::new();
        let text = "the person's own note, long enough to be told apart by content. ";
        fs::write(fixture.path("note.txt"), text).unwrap();
        with_fake_model(&fixture);
        fixture.run("index");
        by_hand_at(&fixture, "note.txt", "Mine, the original.");
        if copied {
            fs::copy(fixture.path("note.txt"), fixture.path("moved.txt")).unwrap();
            fs::remove_file(fixture.path("note.txt")).unwrap();
        } else {
            fs::rename(fixture.path("note.txt"), fixture.path("moved.txt")).unwrap();
        }
        fs::write(fixture.path("note.txt"), "a different file at the old path").unwrap();
        agent_indexes(&fixture);
        // The agent's tags on the decoy never displace the person's record:
        // saved as the decoy's own, or refused where the decoy took the
        // original's freed identity (an inode reused, as on ext4). The
        // person's summary is kept whichever file the agent names.
        let tagged = agent_submits(&fixture, "note.txt", "tag", json!({"tags":["decoy"]}));
        assert_eq!(
            kept_paths(&fixture, "Mine, the original.").len(),
            1,
            "copied {copied}: {tagged}"
        );
        for name in ["note.txt", "moved.txt"] {
            let refused = agent_submits(
                &fixture,
                name,
                "summarize",
                json!({"summary":"An agent's."}),
            );
            assert_eq!(
                refused["result"]["isError"], true,
                "copied {copied}, {name}: {refused}"
            );
        }
        assert_eq!(kept_paths(&fixture, "Mine, the original.").len(), 1);
        // The person's index waits for the person: both files stay guarded.
        fixture.run("index");
        let status = fixture.run("status");
        assert_eq!(
            status["annotations_waiting"], 1,
            "copied {copied}: {status}"
        );
        let agents = fixture.mcp("status", json!({}));
        assert!(agents.get("annotations_waiting").is_none(), "{agents}");
        for name in ["note.txt", "moved.txt"] {
            let refused = agent_submits(
                &fixture,
                name,
                "summarize",
                json!({"summary":"An agent's."}),
            );
            assert_eq!(
                refused["result"]["isError"], true,
                "copied {copied}, {name}: {refused}"
            );
        }
        // An agent cannot settle it; the person does.
        let moved = id_of(&fixture, "moved.txt").to_string();
        let script = fixture
            .command()
            .env_remove("FILEPNT_TEST_TERMINAL")
            .args(["annotation", "settle", &moved])
            .output()
            .unwrap();
        assert!(!script.status.success(), "{script:?}");
        let settled = fixture.run_args(&["annotation", "settle", &moved]);
        assert_eq!(settled["status"], "settled", "{settled}");
        assert_eq!(fixture.run("status")["annotations_waiting"], 0);
        let plan = fixture.run_args(&["file", "summarize", &moved, "--model", "fake", "--plan"]);
        assert_eq!(plan["replaces_hand_written"], json!(["summary"]), "{plan}");
        let refused = agent_submits(&fixture, "moved.txt", "summarize", json!({"summary":"No."}));
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        let saved = agent_submits(
            &fixture,
            "note.txt",
            "summarize",
            json!({"summary":"Decoy."}),
        );
        assert!(
            saved["result"]["isError"].is_null(),
            "copied {copied}: {saved}"
        );
        assert_eq!(kept_paths(&fixture, "Mine, the original.").len(), 1);
    }
}

/// Empty and tiny files share their content too often to be told apart by
/// it: a record of one never guards or follows another (AUG-007).
#[test]
fn empty_and_tiny_files_are_never_matched_by_content() {
    for text in ["", "tiny"] {
        let fixture = Fixture::new();
        fs::write(fixture.path("first.txt"), text).unwrap();
        with_fake_model(&fixture);
        fixture.run("index");
        by_hand_at(&fixture, "first.txt", "Mine, small.");
        // The second file is made before the first goes, so it cannot take
        // the first's freed identity (as ext4 would) and only its content
        // could match; a reused identity has its own test.
        fs::create_dir(fixture.path("other")).unwrap();
        fs::write(fixture.path("other/second.txt"), text).unwrap();
        fs::remove_file(fixture.path("first.txt")).unwrap();
        agent_indexes(&fixture);
        let saved = agent_submits(
            &fixture,
            "other/second.txt",
            "summarize",
            json!({"summary":"An agent's."}),
        );
        assert!(saved["result"]["isError"].is_null(), "{text:?}: {saved}");
        fixture.run_args(&["index", "--recursive"]);
        let id = id_of(&fixture, "other/second.txt").to_string();
        let plan = fixture.run_args(&["file", "summarize", &id, "--model", "fake", "--plan"]);
        assert!(
            plan["replaces_hand_written"]
                .as_array()
                .is_none_or(Vec::is_empty),
            "{text:?}: {plan}"
        );
    }
}

/// An upgrade cut short leaves its store unmarked: the column alone does
/// not make an agent's server serve it, and the person's next command
/// finishes it (AUG-007, MCP-002).
#[test]
fn an_unfinished_upgrade_keeps_agents_refused_until_the_person_finishes_it() {
    let fixture = Fixture::new();
    fs::write(fixture.path("note.txt"), "a note").unwrap();
    fixture.run("index");
    by_hand_at(&fixture, "note.txt", "Mine, upgraded.");
    {
        let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
        db.execute_batch("UPDATE file_annotations SET path=NULL; DELETE FROM store_marks;")
            .unwrap();
    }
    let refused = fixture.mcp_response(&[], "list_files", json!({}));
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "filepnt cannot serve this folder yet; run `filepnt index` first",
        "{refused}"
    );
    fixture.run("status");
    assert!(kept_paths(&fixture, "Mine, upgraded.")[0].is_some());
    let served = fixture.mcp_response(&[], "list_files", json!({}));
    assert!(served["result"]["isError"].is_null(), "{served}");
}

/// Without content, a file kept from the person's fields answers as a
/// processed one in every answer: a budget runs out on it alike, `pending`
/// passes it alike, `list_files` shows it alike, and only files the run
/// took up count toward the ten that give totals (IFACE-027).
#[test]
fn without_content_a_kept_file_is_alike_in_budget_pending_status_and_totals() {
    let made = |by_hand: bool| -> Fixture {
        let fixture = Fixture::new();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            fs::write(fixture.path(name), format!("the note {name}")).unwrap();
        }
        with_fake_model(&fixture);
        fixture.run("index");
        if by_hand {
            by_hand_at(&fixture, "a.txt", "Mine, a.");
        }
        fixture
    };
    let agent_in = |fixture: &Fixture, name: &str, arguments: Value| -> Value {
        let response = fixture.mcp_response(&["--allow-annotate"], name, arguments);
        assert!(response["result"]["isError"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    // A budget of one token: the kept file a.txt spends it as a sent a.txt
    // does, so both runs take up one file and stop alike.
    let budget = json!({"model":"fake","tasks":"summarize","budget_tokens":1,"limit":2});
    let sent = made(false);
    let from_sent = agent_in(&sent, "annotate_files", budget.clone());
    let fixture = made(true);
    let from_kept = agent_in(&fixture, "annotate_files", budget);
    assert_eq!(
        without_ids(from_kept.clone()),
        without_ids(from_sent.clone()),
        "{from_kept} {from_sent}"
    );
    assert_eq!(from_kept["budget_reached"], true, "{from_kept}");
    let agent = |name: &str, arguments: Value| agent_in(&fixture, name, arguments);
    let after_a = id_of(&fixture, "a.txt");
    agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","limit":2}),
    );
    // The kept file is done for `pending`, as the processed one is.
    let pending = agent(
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","pending":true}),
    );
    let ids: Vec<i64> = pending["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["file_id"].as_i64())
        .collect();
    assert!(!ids.contains(&after_a), "{pending}");
    assert!(!ids.contains(&id_of(&fixture, "b.txt")), "{pending}");
    // And shown as current, as the processed one is, even once its file
    // changes the person's record to an earlier revision.
    append(&fixture.path("a.txt"), ", edited");
    fixture.run("index");
    let files = agent("list_files", json!({"fields":["path","annotation_status"]}));
    let status = |name: &str| -> Value {
        files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == name)
            .map(|item| item["annotation_status"].clone())
            .unwrap()
    };
    assert_eq!(status("a.txt"), status("b.txt"), "{files}");
    assert_eq!(status("a.txt"), "current", "{files}");
}

/// Private items do not pad the ten files that give a run's totals: one
/// file taken up among ten private ones gives none (IFACE-027).
#[test]
fn without_content_private_items_do_not_count_toward_totals() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("private")).unwrap();
    for index in 0..10 {
        fs::write(fixture.path(&format!("private/p{index}.txt")), "private").unwrap();
    }
    fs::write(fixture.path("open.txt"), "an open note").unwrap();
    with_fake_model(&fixture);
    let private = fixture.path("private");
    fixture.run_args(&["folder", "private", private.to_str().unwrap()]);
    // The folder has its store, as once the person annotated in it, so an
    // agent's run lists its files instead of skipping them.
    rusqlite::Connection::open(private.join(".filepnt-private/annotations.sqlite3"))
        .unwrap()
        .execute_batch("PRAGMA user_version=0;")
        .unwrap();
    fixture.run_args(&["index", "--recursive"]);
    let response = fixture.mcp_response(
        &["--allow-annotate"],
        "annotate_files",
        json!({"model":"fake","tasks":"summarize","recursive":true}),
    );
    let batch: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(batch["items"].as_array().unwrap().len(), 11, "{batch}");
    assert!(batch.get("tokens_used").is_none(), "{batch}");
    assert!(batch.get("changed").is_none(), "{batch}");
}

/// A later file that takes a freed identity at the same path, as ext4 gives
/// a new file the inode just freed, is told apart by its creation time: an
/// agent's write to it never writes over the person's record, and the
/// person settles it before their own write does (AUG-007). The reuse is
/// made here by recording an earlier creation time, since NTFS and APFS do
/// not hand a freed identity straight back.
#[test]
fn a_file_reusing_a_freed_identity_never_writes_over_the_persons_record() {
    let fixture = Fixture::new();
    fs::write(
        fixture.path("note.txt"),
        "the person's own note, long enough to be told apart by content. ",
    )
    .unwrap();
    with_fake_model(&fixture);
    fixture.run("index");
    by_hand_at(&fixture, "note.txt", "Mine, the original.");
    let db = rusqlite::Connection::open(fixture.0.join("inventory.sqlite3")).unwrap();
    let changed = db
        .execute(
            "UPDATE file_annotations SET data=json_set(data,'$.observed.created_ns','1')",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    for (task, result) in [
        ("tag", json!({"tags":["decoy"]})),
        ("summarize", json!({"summary":"An agent's."})),
    ] {
        let refused = agent_submits(&fixture, "note.txt", task, result);
        assert_eq!(refused["result"]["isError"], true, "{task}: {refused}");
        assert_eq!(kept_paths(&fixture, "Mine, the original.").len(), 1);
    }
    // The person's own write is theirs to make: it takes the record over,
    // as its next version.
    let id = id_of(&fixture, "note.txt").to_string();
    let revision = fixture.run_args(&["file", "read", &id])["revision"].clone();
    let output = set_from(
        &fixture,
        true,
        &id,
        &json!({"summary":"Mine, again.","model":"s","revision":revision}),
    );
    assert!(output.status.success(), "{output:?}");
    let written: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(written["annotation"]["version"], 2, "{written}");
    assert_eq!(kept_paths(&fixture, "Mine, again.").len(), 1);
}
