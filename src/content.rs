use std::{
    collections::BTreeMap,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    annotations, fs_scope,
    inventory::{Inventory, path_key},
    policy,
};

const MAX_INPUT: u64 = 16 * 1024 * 1024;
const MAX_TEXT: usize = 512 * 1024;

pub(crate) type Adapters = BTreeMap<String, Adapter>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Adapter {
    executable: PathBuf,
    #[serde(default)]
    args: Vec<String>,
}

pub(crate) fn load_adapters(path: &Path) -> Result<Adapters> {
    if policy::sensitivity(path).is_some() || policy::sensitivity(&path.canonicalize()?).is_some() {
        bail!("converter configuration path is sensitive");
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(32769).read_to_end(&mut bytes)?;
    if bytes.len() > 32768 {
        bail!("converter configuration exceeds size limit");
    }
    let adapters: Adapters = serde_json::from_slice(&bytes)?;
    for (extension, adapter) in &adapters {
        if extension.is_empty()
            || extension.len() > 16
            || !extension
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            || !adapter.executable.is_absolute()
            || !adapter.executable.is_file()
            || adapter.args.len() > 32
        {
            bail!(
                "converter configuration requires lowercase extensions, absolute executable paths, and bounded arguments"
            );
        }
    }
    Ok(adapters)
}
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?im)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b|\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,})\b|\b(?:[a-z0-9_]*(?:password|passwd|api[_-]?key|secret|token)[a-z0-9_]*|authorization)[`"']?\s*[:=]\s*[`"']?[^\s`"'<>]{4,}|\b[a-z][a-z0-9+.-]*://[^/\s:@]+:[^/\s@]+@"#
).expect("valid secret patterns")
});

/// Largest file a scan reads to look for secrets (SAFE-008).
pub(crate) const SCAN_DETECT_BYTES: u64 = 4 * 1024 * 1024;

/// Whether a file a built-in reader handles holds a secret. A scan asks this
/// so the flag exists before any agent sees the file (SAFE-008). Files the
/// built-in readers do not handle, larger files and unreadable ones are left
/// to the read-time check.
pub(crate) fn holds_secret(root: &Path, relative: &Path) -> bool {
    let extension = extension(relative);
    if matches!(
        extension.as_str(),
        "pdf" | "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp"
    ) {
        return false;
    }
    let Ok(Some((data, _))) = fs_scope::read_with_revision(root, relative, SCAN_DETECT_BYTES)
    else {
        return false;
    };
    match extract(&data, &extension) {
        Ok(text) => SECRET.is_match(&text),
        Err(error) => error.to_string() == "archive contains a known sensitive path",
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn kind(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "tiff" | "tif" | "heic" | "heif" | "cr2" | "cr3"
        | "dng" | "nef" | "arw" | "raf" | "avif" | "gif" | "bmp" => "image",
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "opus" | "aac" => "audio",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "3gp" | "3g2" => "video",
        "xmp" | "aae" => "sidecar",
        "zip" | "tar" | "gz" | "bz2" | "xz" | "rar" | "7z" => "archive",
        "pdf" | "docx" | "odt" | "pptx" | "xlsx" | "epub" | "txt" | "md" | "csv" | "rtf"
        | "html" | "htm" | "rst" | "tsv" => "document",
        _ => "other",
    }
}

pub fn format_metadata(root: &Path, path: &Path, sensitive: bool) -> Value {
    if sensitive {
        return Value::Null;
    }
    let Ok(file) = fs_scope::open(root, path) else {
        return Value::Null;
    };
    if kind(path) == "audio" {
        return audio_metadata(file).unwrap_or(Value::Null);
    }
    let Ok(exif) =
        exif::Reader::new().read_from_container(&mut BufReader::new(file.take(2 * 1024 * 1024)))
    else {
        return Value::Null;
    };
    exif_summary(&exif)
}

pub(crate) fn exif_summary(exif: &exif::Exif) -> Value {
    let text = |tag| {
        let field = exif.get_field(tag, exif::In::PRIMARY)?;
        let exif::Value::Ascii(values) = &field.value else {
            return None;
        };
        let value = std::str::from_utf8(values.first()?)
            .ok()?
            .trim_matches([' ', '\0']);
        (value.len() <= 128 && !SECRET.is_match(value)).then(|| value.to_owned())
    };
    let date = text(exif::Tag::DateTimeOriginal).or_else(|| text(exif::Tag::DateTime));
    let number = |tag| {
        exif.get_field(tag, exif::In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
    };
    json!({"make": text(exif::Tag::Make), "model": text(exif::Tag::Model),
           "capture_date": date, "width": number(exif::Tag::PixelXDimension),
           "height": number(exif::Tag::PixelYDimension), "source": "exif"})
}

fn audio_metadata(file: cap_std::fs::File) -> Option<Value> {
    use lofty::{
        file::{AudioFile, TaggedFileExt},
        tag::{Accessor, ItemKey},
    };
    if file.metadata().ok()?.len() > MAX_INPUT {
        return None;
    }
    let tagged = lofty::probe::Probe::new(BufReader::new(file))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let safe = |value: Option<&str>| {
        value
            .filter(|value| value.len() <= 128 && !SECRET.is_match(value))
            .map(str::to_owned)
    };
    let artist = tag.and_then(|tag| {
        safe(tag.get_string(ItemKey::AlbumArtist)).or_else(|| safe(tag.artist().as_deref()))
    });
    Some(
        json!({"artist":artist,"album":tag.and_then(|tag|safe(tag.album().as_deref())),
        "disc":tag.and_then(|tag|tag.disk()).map(|disk|disk.to_string()),
        "duration_ms":tagged.properties().duration().as_millis(),"source":"audio_tags"}),
    )
}

fn archive_text(data: &[u8], ext: &str) -> Result<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))?;
    if archive.len() > 2048 {
        bail!("archive has too many entries");
    }
    let mut result = String::new();
    let mut expanded = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.enclosed_name().context("unsafe archive entry path")?;
        if policy::sensitivity(&name).is_some() {
            bail!("archive contains a known sensitive path");
        }
        let name = entry.name()?.into_owned();
        let name = name.as_str();
        let selected = match ext {
            "docx" => name == "word/document.xml",
            "odt" => name == "content.xml",
            "pptx" => name.starts_with("ppt/slides/slide") && name.ends_with(".xml"),
            "xlsx" => {
                name == "xl/sharedStrings.xml"
                    || (name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml"))
            }
            "epub" => name.ends_with(".xhtml") || name.ends_with(".html"),
            _ => false,
        };
        if ext == "zip" {
            result.push_str(name);
            result.push('\n');
        }
        if selected {
            expanded = expanded.saturating_add(entry.size());
            if expanded > MAX_INPUT {
                bail!("archive extraction exceeds expanded size limit");
            }
            let mut xml = Vec::new();
            Read::by_ref(&mut entry)
                .take(MAX_INPUT + 1)
                .read_to_end(&mut xml)?;
            if xml.len() as u64 > MAX_INPUT {
                bail!("archive extraction exceeds expanded size limit");
            }
            let mut reader = Reader::from_reader(xml.as_slice());
            loop {
                match reader.read_event()? {
                    Event::Text(text) => result.push_str(&text.xml10_content()),
                    Event::CData(text) => result.push_str(&text.xml10_content()),
                    Event::GeneralRef(reference) => {
                        if let Some(character) = reference.resolve_char_ref()? {
                            result.push(character);
                        } else {
                            let name = reference.xml10_content();
                            result.push_str(
                                quick_xml::escape::resolve_xml_entity(&name)
                                    .context("unsupported document entity")?,
                            );
                        }
                    }
                    Event::DocType(_) => bail!("document type declarations are unsupported"),
                    Event::End(tag)
                        if matches!(
                            tag.local_name().as_ref(),
                            "p" | "row" | "c" | "si" | "tr" | "div" | "li" | "title"
                        ) =>
                    {
                        result.push('\n')
                    }
                    Event::Eof => break,
                    _ => {}
                }
                if result.len() > MAX_TEXT {
                    bail!("archive extraction exceeds text limit");
                }
            }
        }
        if result.len() > MAX_TEXT {
            bail!("archive extraction exceeds text limit");
        }
    }
    Ok(result)
}

fn extract(data: &[u8], extension: &str) -> Result<String> {
    if matches!(extension, "docx" | "odt" | "xlsx" | "pptx" | "epub" | "zip") {
        return archive_text(data, extension);
    }
    let text = std::str::from_utf8(data).context("format requires a separate converter")?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t' | '\u{c}'))
    {
        bail!("format requires a separate converter");
    }
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

fn convert_with(
    data: Vec<u8>,
    executable: &Path,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
) -> Result<String> {
    let output = pipe(std::io::Cursor::new(data), executable, args, MAX_TEXT, 15)?;
    Ok(String::from_utf8(output)?)
}
pub(crate) fn pipe(
    data: impl Read + Send,
    executable: &Path,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    max: usize,
    seconds: u64,
) -> Result<Vec<u8>> {
    let mut command = Command::new(executable);
    command.env_clear().current_dir(std::env::temp_dir());
    for name in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "TESSDATA_PREFIX",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let mut process = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("converter unavailable")?;
    let mut input = process
        .stdin
        .take()
        .context("converter input unavailable")?;
    let output = process
        .stdout
        .take()
        .context("converter output unavailable")?;
    let started = Instant::now();
    std::thread::scope(|scope| {
        let send = scope.spawn(move || std::io::copy(&mut { data }, &mut input));
        let receive = scope.spawn(move || {
            let mut output = output.take(max as u64 + 1);
            let mut text = Vec::new();
            output.read_to_end(&mut text).map(|_| text)
        });
        let status = loop {
            match process.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if started.elapsed() < Duration::from_secs(seconds) => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                _ => {
                    let _ = process.kill();
                    let _ = process.wait();
                    break Err(anyhow::anyhow!(
                        "converter exceeded its time budget or could not be polled"
                    ));
                }
            }
        };
        let _ = send.join();
        let output = receive
            .join()
            .map_err(|_| anyhow::anyhow!("converter output failed"))??;
        if !status?.success() || output.len() > max {
            bail!("converter failed or exceeded its output budget");
        }
        Ok(output)
    })
}

fn find_converter(program: &str) -> Result<std::path::PathBuf> {
    let name = if cfg!(windows) {
        format!("{program}.exe")
    } else {
        program.to_owned()
    };
    let paths = std::env::var_os("PATH").context("converter unavailable")?;
    std::env::split_paths(&paths)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(&name))
        .find(|path| path.is_file())
        .context("converter unavailable")
}

pub(crate) fn contains_secret(text: &str) -> bool {
    SECRET.is_match(text)
}

/// Fields a task or caller may set on an annotation. Absent fields keep their
/// previous value for the same revision.
#[derive(Default)]
pub(crate) struct Update {
    pub photo_recipe: Option<String>,
    pub summary: Option<String>,
    pub tags: Option<Vec<String>>,
    pub sexual_content: Option<bool>,
    pub private_info: Option<bool>,
    /// Refuse unless the annotation is at this version (convention 7.10).
    pub expect_version: Option<u64>,
    /// For a model run: the person's fields it may replace, those it found
    /// before it sent anything. One the person writes while it runs is kept,
    /// checked under the writer lock (AUG-006).
    pub replaceable: Option<Vec<&'static str>>,
}

/// A caller-supplied annotation (`annotate` / MCP `annotate_file`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    sexual_content: Option<bool>,
    #[serde(default)]
    private_info: Option<bool>,
    model: String,
    revision: String,
}

impl Annotation {
    fn into_update(self) -> Result<(String, String, Update)> {
        let sexual_content = self.sexual_content;
        Ok((
            self.revision,
            self.model,
            Update {
                summary: self.summary.filter(|summary| !summary.trim().is_empty()),
                tags: self.tags,
                sexual_content,
                private_info: self.private_info,
                expect_version: None,
                photo_recipe: None,
                replaceable: None,
            },
        ))
    }
}

/// How a file's text is obtained; also the extract cache key.
enum Extractor<'a> {
    Adapter(&'a Adapter),
    Program(&'static str, PathBuf, &'static [&'static str]),
    Builtin,
}

impl Extractor<'_> {
    fn key(&self) -> String {
        match self {
            Self::Adapter(adapter) => format!(
                "adapter:{}:{}",
                adapter.executable.display(),
                adapter.args.join("\u{1f}")
            ),
            Self::Program(name, path, _) => format!("{name}:{}", path.display()),
            Self::Builtin => "builtin:1".into(),
        }
    }

    fn run(&self, data: Vec<u8>, extension: &str) -> Result<String> {
        match self {
            Self::Adapter(adapter) => convert_with(data, &adapter.executable, &adapter.args),
            Self::Program(_, path, args) => convert_with(data, path, args.iter()),
            Self::Builtin => extract(&data, extension),
        }
    }
}

const PDF_ARGS: &[&str] = &["-f", "1", "-l", "50", "-enc", "UTF-8", "-", "-"];
const OCR_ARGS: &[&str] = &["stdin", "stdout"];
const CACHE_ENTRIES: i64 = 64;

impl Inventory {
    pub(crate) fn indexed_path(&self, file: i64) -> Result<(String, Value)> {
        let (path, key, metadata): (String, Vec<u8>, String) = self
            .db
            .query_row(
                "SELECT path, native_path, metadata FROM files WHERE root=?1 AND id=?2",
                params![self.root_key, file],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .context("file ID is not in the current inventory")?;
        if path_key(Path::new(&path)) != key {
            bail!("this operation requires a path that round-trips through UTF-8");
        }
        Ok((path, serde_json::from_str(&metadata)?))
    }

    pub fn read_file(&self, file: i64, offset: usize, limit: usize, vision: bool) -> Result<Value> {
        crate::limits::check("offset", offset as u64, 0, crate::limits::READ_OFFSET)?;
        crate::limits::check("limit", limit as u64, 1, crate::limits::READ_LIMIT)?;
        self.read_file_with_access(file, offset, limit, vision, false)
    }

    /// Pick the extractor for a file type. Private files never use converter
    /// configs or `PATH`; only converters registered with `config set NAME --path`.
    fn extractor(&self, extension: &str, private: bool) -> Result<Result<Extractor<'_>, String>> {
        if !private && let Some(adapter) = self.adapters.get(extension) {
            return Ok(Ok(Extractor::Adapter(adapter)));
        }
        let (name, args) = match extension {
            "pdf" => ("pdftotext", PDF_ARGS),
            "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" => ("tesseract", OCR_ARGS),
            _ => return Ok(Ok(Extractor::Builtin)),
        };
        let registered = crate::models::converter(name, private)?;
        let path = match registered {
            Some(path) => path,
            None if private => {
                return Ok(Err(format!(
                    "private files need a registered {name}; run filepnt config set {name} --path PATH in a terminal"
                )));
            }
            None => match find_converter(name) {
                Ok(path) => path,
                Err(_) => return Ok(Err(format!("{name} is not installed"))),
            },
        };
        Ok(Ok(Extractor::Program(name, path, args)))
    }

    fn cached_extract(&self, revision: &str, extractor: &str) -> Option<String> {
        let text = self
            .db
            .query_row(
                "SELECT text FROM extract_cache WHERE revision=?1 AND extractor=?2",
                params![revision, extractor],
                |row| row.get::<_, String>(0),
            )
            .ok()?;
        let _ = self.db.execute(
            "UPDATE extract_cache SET used=unixepoch() WHERE revision=?1 AND extractor=?2",
            params![revision, extractor],
        );
        Some(text)
    }

    fn cache_extract(&self, revision: &str, extractor: &str, text: &str) {
        // An agent's read writes nothing but its answer (MCP-002).
        if self.agent {
            return;
        }
        // Best effort: a busy database only costs a future re-extraction.
        let _ = self.db.execute(
            "INSERT OR REPLACE INTO extract_cache(revision,extractor,text,used)
            VALUES (?1,?2,?3,unixepoch())",
            params![revision, extractor, text],
        );
        let _ = self.db.execute(
            "DELETE FROM extract_cache WHERE rowid NOT IN
            (SELECT rowid FROM extract_cache ORDER BY used DESC LIMIT ?1)",
            [CACHE_ENTRIES],
        );
    }

    pub(crate) fn read_file_with_access(
        &self,
        file: i64,
        offset: usize,
        limit: usize,
        vision: bool,
        private_content: bool,
    ) -> Result<Value> {
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        let private = self.is_private_path(path)?;
        if policy::private_storage(path) || (!private_content && private) {
            return Ok(json!({"status":"private","file_id":file}));
        }
        if self.is_sensitive(path, &metadata)? {
            return Ok(json!({"status":"sensitive", "sensitive":true, "file_id":file}));
        }
        let Some((data, revision)) = fs_scope::read_with_revision(&self.root, path, MAX_INPUT)?
        else {
            return Ok(json!({"status":"oversized","file_id":file,"metadata":metadata}));
        };
        let extension = extension(path);
        let image_sample = if vision
            && !self.adapters.contains_key(&extension)
            && matches!(extension.as_str(), "jpg" | "jpeg" | "png")
        {
            make_image(&data).ok()
        } else {
            None
        };
        let extractor = match self.extractor(&extension, private)? {
            Ok(extractor) => extractor,
            Err(reason) => {
                return Ok(
                    json!({"status":"unavailable","file_id":file,"metadata":metadata,
                    "revision":revision,"reason":reason}),
                );
            }
        };
        let key = extractor.key();
        let cached = (!private)
            .then(|| self.cached_extract(&revision, &key))
            .flatten();
        let text = match cached {
            Some(text) => text,
            None => {
                let text = match extractor.run(data, &extension) {
                    Ok(text) => text,
                    Err(err) if err.to_string() == "archive contains a known sensitive path" => {
                        return self.flag_sensitive(file, path);
                    }
                    Err(_) => {
                        return Ok(
                            json!({"status":"unavailable","file_id":file,"metadata":metadata,
                            "revision":revision,"reason":"unsupported, encrypted, malformed, or converter failed"}),
                        );
                    }
                };
                if SECRET.is_match(&text) {
                    return self.flag_sensitive(file, path);
                }
                if !private {
                    self.cache_extract(&revision, &key, &text);
                }
                text
            }
        };
        let total = text.chars().count();
        // A page that starts past the end means the file shrank since the
        // cursor or offset was given: refuse rather than return nothing (A11).
        ensure!(
            offset == 0 || offset < total,
            "this file is now {total} characters, so offset {offset} is past its end; it changed since that page, so read it again from the start"
        );
        let page: String = text.chars().skip(offset).take(limit).collect();
        let next = offset.saturating_add(page.chars().count());
        let mut annotation = Value::Null;
        if !private && let Ok(identity) = annotations::identity(&metadata) {
            let store = annotations::Store::Main(&self.db);
            if let Some(kept) = store.own(&identity, &self.root.join(path), &self.root)?
                && kept.revision == revision
            {
                annotation = annotations::public_view(&kept.data, &store.vocabulary()?);
            }
        }
        Ok(
            json!({"status":"ok","file_id":file,"revision":revision,"text":page,
            "next_after": (next < total).then_some(next), "annotation":annotation,
            "image":image_sample}),
        )
    }

    /// Whether a write's answer concerns a file in a private folder: its own
    /// `file_id`, or any of its items'.
    pub(crate) fn touches_private(&self, result: &Value) -> Result<bool> {
        let items = result["items"].as_array().into_iter().flatten();
        for id in std::iter::once(&result["file_id"])
            .chain(items.map(|item| &item["file_id"]))
            .filter_map(Value::as_i64)
        {
            let path: Option<String> = self
                .db
                .query_row(
                    "SELECT path FROM files WHERE root=?1 AND id=?2",
                    params![self.root_key, id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(path) = path
                && self.is_private_path(Path::new(&path))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn is_private_path(&self, path: &Path) -> Result<bool> {
        let parent = path.parent().context("expected an indexed file path")?;
        Ok(policy::private_root(&self.root.join(parent))?.is_some())
    }

    pub(crate) fn is_sensitive(&self, path: &Path, metadata: &Value) -> Result<bool> {
        Ok(policy::sensitivity(path).is_some()
            || metadata["sensitive"] == true
            || self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM detected_sensitive WHERE root=?1 AND native_path=?2)",
                params![self.root_key, path_key(path)],
                |row| row.get::<_, bool>(0),
            )?)
    }

    fn flag_sensitive(&self, file: i64, path: &Path) -> Result<Value> {
        // A file that changed since the scan and is found sensitive while
        // read is flagged at once, for everyone, as a marked file is: format
        // withheld, no event of its own, and the same answer (SAFE-008).
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO detected_sensitive VALUES (?1,?2)",
            params![self.root_key, path_key(path)],
        )?;
        tx.execute(
            "UPDATE files SET metadata=json_set(metadata,'$.sensitive',json('true'),
             '$.sensitivity_reason','detected_content','$.format',NULL) WHERE id=?1",
            [file],
        )?;
        tx.commit()?;
        Ok(json!({"status":"sensitive", "sensitive":true, "file_id":file}))
    }

    /// The person, at a terminal, says whose a waiting record is: without
    /// `release`, the one record of the person's fields that could be this
    /// file's becomes its own; with it, this file is no longer one of the
    /// files any waiting record could be (AUG-007).
    pub fn settle(&self, file: i64, release: bool, actor: &str) -> Result<Value> {
        ensure!(
            actor == "cli:terminal",
            "only the person, at a terminal, says which file a waiting record belongs to"
        );
        let _lock = self.writer_lock()?;
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        let mut privacy = annotations::Privacy::default();
        let store = self.store_for(&mut privacy, path)?;
        let identity = annotations::identity(&metadata)?;
        let absolute = self.root.join(path);
        let text = annotations::path_text(&absolute);
        let naming = "(identity=?1 OR path=?2 OR lower(path)=lower(?2))";
        if release {
            let released = store.execute(
                &format!("DELETE FROM file_annotation_waiting WHERE {naming}"),
                params![identity, text],
            )?;
            return Ok(json!({"status":"released","file_id":file,"records":released}));
        }
        let revision = fs_scope::revision(&self.root, path)?;
        let (found, _) = self.kept_for(&store, &identity, path, &revision)?;
        if found.own.as_ref().is_some_and(annotations::Kept::persons) {
            bail!(
                "this file already holds fields the person wrote; to keep it as it is, run `filepnt annotation settle {file} --release`"
            );
        }
        let theirs: Vec<&annotations::Kept> =
            found.others.iter().filter(|kept| kept.persons()).collect();
        let kept = match theirs.as_slice() {
            [] => bail!("no record of the person's fields could be this file's"),
            [kept] => *kept,
            _ => bail!(
                "{} records of the person's fields could be this file's; release this file from them with `filepnt annotation settle {file} --release`, or settle the other files first",
                theirs.len()
            ),
        };
        store.follow(&kept.identity, &identity, &absolute)?;
        self.db.execute(
            "INSERT INTO events(root,actor,kind,path) VALUES (?1,?2,'annotation_settled',?3)",
            params![self.root_key, actor, path.to_string_lossy()],
        )?;
        Ok(json!({"status":"settled","file_id":file}))
    }

    pub fn annotate_file(
        &self,
        file: i64,
        annotation: Annotation,
        actor: &str,
        expect_version: Option<u64>,
    ) -> Result<Value> {
        let (revision, model, mut update) = annotation.into_update()?;
        update.expect_version = expect_version;
        self.merge_annotation(
            file,
            revision,
            (model, crate::models::CALLER),
            update,
            actor,
            false,
        )
    }

    /// Merge an update into the file's annotation for this exact revision.
    /// Which of these fields the person wrote by hand for the file's current
    /// revision: what a profile run over them would replace.
    /// For a guarded actor (`guarded`), the person's fields of every record
    /// that could be the file's count; for the person, those of the record
    /// their write would replace (AUG-007).
    pub(crate) fn hand_written(
        &self,
        file: i64,
        fields: &[&'static str],
        guarded: bool,
    ) -> Result<Vec<&'static str>> {
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        let mut privacy = annotations::Privacy::default();
        // Looking creates nothing: a private folder without a store has no
        // hand-written fields.
        if privacy
            .file_root(&self.root.join(path))?
            .is_some_and(|root| !annotations::private_store_exists(&root))
        {
            return Ok(Vec::new());
        }
        let store = self.store_for(&mut privacy, path)?;
        let identity = annotations::identity(&metadata)?;
        let revision = fs_scope::revision(&self.root, path)?;
        let (found, adoptable) = self.kept_for(&store, &identity, path, &revision)?;
        Ok(if guarded {
            found.held(&revision, fields)
        } else {
            found
                .own
                .as_ref()
                .or(adoptable.as_ref())
                .map(|kept| kept.held(&revision, fields))
                .unwrap_or_default()
        })
    }

    /// What `store` keeps that concerns the file at `path` (relative) with
    /// `identity` and `revision`, and the one other record the person's own
    /// write may take over: when the file has no record of its own and
    /// exactly one other could be its, not waiting for the person, whose
    /// file is gone from its path and whose identity no other file of the
    /// inventory has (AUG-007).
    pub(crate) fn kept_for(
        &self,
        store: &annotations::Store,
        identity: &str,
        path: &Path,
        revision: &str,
    ) -> Result<(annotations::Found, Option<annotations::Kept>)> {
        let absolute = self.root.join(path);
        let found = store.lookup(
            identity,
            &absolute,
            Some(annotations::content_hash(revision)),
            &self.root,
        )?;
        let adoptable = match (&found.own, found.others.as_slice()) {
            (None, [other]) => {
                let waiting: bool = annotations::has_table(store, "file_annotation_waiting")?
                    && store.query_row(
                        "SELECT EXISTS(SELECT 1 FROM file_annotation_waiting WHERE record=?1)",
                        [&other.identity],
                        |row| row.get(0),
                    )?;
                let elsewhere: bool = self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM files WHERE root=?1
                        AND json_extract(metadata,'$.platform.identity')=?2 AND path<>?3)",
                    params![self.root_key, other.identity, path.to_string_lossy()],
                    |row| row.get(0),
                )?;
                let gone = other.path.as_deref().is_none_or(|old| {
                    annotations::same_path(old, &annotations::path_text(&absolute))
                        || !Path::new(old).exists()
                });
                (!waiting && !elsewhere && gone).then(|| other.clone())
            }
            _ => None,
        };
        Ok((found, adoptable))
    }

    /// Record that `actor`'s result was not saved over the person's `held`
    /// fields, as an `annotated` event like a saved one, so the history reads
    /// alike either way to anyone without content (AUG-006); return the
    /// refusal to answer with.
    pub(crate) fn keep(&self, path: &Path, actor: &str, held: &[&str]) -> Result<anyhow::Error> {
        self.db.execute(
            "INSERT INTO events(root,actor,kind,path,after) VALUES (?1,?2,'annotated',?3,?4)",
            params![
                self.root_key,
                actor,
                path.to_string_lossy(),
                json!({"kept":held}).to_string()
            ],
        )?;
        Ok(if actor == "cli:script" {
            anyhow::anyhow!(
                "this file's annotation was written by the person for this revision and is kept; a script's result does not replace it. Data piped on stdin counts as a script: at a terminal, give it with `--file PATH` instead"
            )
        } else {
            anyhow::anyhow!(
                "this file's annotation was written by the person for this revision and is kept; an agent's result does not replace it"
            )
        })
    }

    pub(crate) fn merge_annotation(
        &self,
        file: i64,
        revision: String,
        // The model reported and the profile that ran it, or `caller`.
        (model, profile): (String, &str),
        update: Update,
        actor: &str,
        private_access: bool,
    ) -> Result<Value> {
        let _lock = self.writer_lock()?;
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        let mut privacy = annotations::Privacy::default();
        let store = self.store_for(&mut privacy, path)?;
        if store.is_private() && !private_access {
            bail!("private documents require the configured model");
        }
        if self.is_sensitive(path, &metadata)? {
            bail!("sensitive files are ineligible for annotations");
        }
        let identity = annotations::identity(&metadata)?;
        if update
            .summary
            .as_ref()
            .is_some_and(|summary| summary.trim().is_empty() || summary.len() > 4096)
            || update.tags.as_ref().is_some_and(|tags| {
                tags.len() > 32
                    || tags.iter().any(|tag| {
                        tag.trim().is_empty() || tag.len() > 80 || tag.chars().any(char::is_control)
                    })
            })
            || model.is_empty()
            || model.len() > 128
        {
            bail!("annotation exceeds limits or has invalid provenance");
        }
        // Reject secret-looking model output instead of flagging the source
        // file: the text came from the model, not necessarily the file.
        if update
            .summary
            .as_ref()
            .is_some_and(|text| SECRET.is_match(text))
            || update.tags.iter().flatten().any(|tag| SECRET.is_match(tag))
        {
            bail!("annotation text looks like a credential, so it was not saved");
        }
        if fs_scope::revision(&self.root, path)? != revision {
            bail!("annotation revision is stale or invalid");
        }
        let absolute = self.root.join(path);
        let person = annotations::is_person(actor);
        let (found, adoptable) = self.kept_for(&store, &identity, path, &revision)?;
        // A guarded actor writes only the file's own record and takes over
        // none; the person's write may take over the one record that can
        // only be this file's (AUG-007).
        let base = found
            .own
            .clone()
            .or(if person { adoptable.clone() } else { None });
        let adopted = adoptable
            .filter(|_| person && found.own.is_none())
            .map(|kept| kept.identity);
        let mut data = match &base {
            Some(kept) if kept.revision == revision => kept.data.clone(),
            // A new revision starts again, but what the person wrote for the
            // earlier one carries forward as theirs (AUG-007).
            Some(kept) => annotations::carry_forward(&kept.data),
            None => json!({}),
        };
        // Each change to a revision's annotation counts one version; a new
        // revision starts again (convention 7.10).
        let version = data["version"].as_u64().unwrap_or(0);
        if let Some(expected) = update.expect_version
            && expected != version
        {
            bail!(
                "this annotation is at version {version}, not {expected}; read it again before changing it"
            );
        }
        // What the person wrote by hand is theirs, field by field: an agent's
        // result never replaces it (convention 13.8, section 9).
        let touched_fields: Vec<&str> = [
            ("summary", update.summary.is_some()),
            ("tags", update.tags.is_some()),
            ("sexual_content", update.sexual_content.is_some()),
            ("private_info", update.private_info.is_some()),
        ]
        .into_iter()
        .filter(|(_, set)| *set)
        .map(|(field, _)| field)
        .collect();
        let replaced: Vec<&str> = touched_fields
            .iter()
            .copied()
            .filter(|field| annotations::by_person(&data, field))
            .collect();
        if !person {
            // Any record that could be this file's guards the person's
            // fields it holds, until the person says which file it is.
            let all: Vec<&'static str> = annotations::FIELDS.to_vec();
            let guarded = found.held(&revision, &all);
            let held: Vec<&str> = touched_fields
                .iter()
                .copied()
                .filter(|field| guarded.contains(field))
                .collect();
            if !held.is_empty() {
                return Err(self.keep(path, actor, &held)?);
            }
        }
        // A record kept under this identity that is not this file's own, as
        // when a later file reuses a freed inode, would be written over: a
        // guarded actor never does that to the person's fields, and the
        // person settles it first unless their write takes it over (AUG-007).
        if found.own.is_none()
            && let Some(other) = found
                .others
                .iter()
                .find(|kept| kept.identity == identity && adopted.as_deref() != Some(&identity))
        {
            let theirs: Vec<&str> = annotations::FIELDS
                .iter()
                .copied()
                .filter(|field| annotations::by_person(&other.data, field))
                .collect();
            if !person && !theirs.is_empty() {
                return Err(self.keep(path, actor, &theirs)?);
            }
            if person && other.persons() {
                bail!(
                    "another file's record is kept under this file's identity; run `filepnt annotation settle` for this file first"
                );
            }
        }
        if let Some(allowed) = &update.replaceable
            && let Some(field) = replaced.iter().find(|field| !allowed.contains(field))
        {
            bail!(
                "the person wrote this file's {field} while this run was going; it is kept. Run again to replace it"
            );
        }
        // The person replacing their own hand-written text with a profile's
        // result keeps it as history first (convention 13.8).
        if profile != crate::models::CALLER {
            annotations::keep_history(&mut data, &replaced);
        }
        annotations::normalize(&mut data);
        let fields = data
            .as_object_mut()
            .context("annotation must be an object")?;
        let mut author = json!({"actor":actor,"profile":profile,"model":model});
        if let Some(recipe) = update.photo_recipe {
            author["photo_recipe"] = json!(recipe);
        }
        let mut written = Vec::new();
        if let Some(summary) = update.summary {
            fields.insert("summary".into(), json!(summary.trim()));
            written.push("summary");
        }
        if let Some(tags) = update.tags {
            fields.insert("tags".into(), json!(tags));
            written.push("tags");
        }
        if let Some(flag) = update.sexual_content {
            fields.insert("sexual_content".into(), json!(flag));
            written.push("sexual_content");
        }
        if let Some(flag) = update.private_info {
            fields.insert("private_info".into(), json!(flag));
            written.push("private_info");
        }
        annotations::record_authors(fields, &written, &author);
        // The model the endpoint or caller reported, the profile that ran it
        // (or `caller`), and who asked (convention 13.7).
        fields.insert("model".into(), json!(model));
        fields.insert("profile".into(), json!(profile));
        fields.insert("actor".into(), json!(actor));
        fields.insert("version".into(), json!(version + 1));
        let file_metadata = fs_scope::open(&self.root, path)?.into_std().metadata()?;
        // The creation time tells the file from a later one that reuses its
        // identity (AUG-007).
        fields.insert(
            "observed".into(),
            json!({"bytes":file_metadata.len(),"modified_ns":crate::inventory::timestamp(file_metadata.modified()),
                "created_ns":crate::inventory::timestamp(file_metadata.created())}),
        );
        store.put_at(&identity, &absolute, &revision, &data, adopted.as_deref())?;
        self.db.execute(
            "INSERT INTO events(root,actor,kind,path) VALUES (?1,?2,'annotated',?3)",
            params![self.root_key, actor, path.to_string_lossy()],
        )?;
        if store.is_private() {
            return Ok(json!({"status":"recorded","file_id":file}));
        }
        let vocabulary = store.vocabulary()?;
        let mut result = json!({"status":"recorded","file_id":file,
            "annotation":annotations::public_view(&data, &vocabulary)});
        if profile != crate::models::CALLER && !replaced.is_empty() {
            result["replaced_hand_written"] = json!(replaced);
        }
        Ok(result)
    }
}

fn make_image(input: &[u8]) -> Result<Value> {
    image_sample(input, 768, 75)
}

pub(crate) fn decode_image(input: &[u8]) -> Result<image::DynamicImage> {
    let reader = image::ImageReader::new(std::io::Cursor::new(input)).with_guessed_format()?;
    // TIFF-based RAW containers still require the registered preview path.
    ensure!(
        reader.format() != Some(image::ImageFormat::Tiff),
        "TIFF requires a matching still extension"
    );
    decode_bounded(reader)
}

pub(crate) fn decode_tiff<R: std::io::BufRead + std::io::Seek>(
    input: R,
) -> Result<image::DynamicImage> {
    decode_bounded(image::ImageReader::with_format(
        input,
        image::ImageFormat::Tiff,
    ))
}

fn decode_bounded<R: std::io::BufRead + std::io::Seek>(
    mut reader: image::ImageReader<R>,
) -> Result<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits.clone());
    use image::ImageDecoder;
    let mut decoder = reader.into_decoder()?;
    limits.check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
    limits.reserve(decoder.total_bytes())?;
    let orientation = decoder.orientation()?;
    let mut decoded = image::DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}
pub(crate) fn image_sample(input: &[u8], edge: u32, quality: u8) -> Result<Value> {
    encode_sample(decode_image(input)?, edge, quality)
}
pub(crate) fn encode_sample(decoded: image::DynamicImage, edge: u32, quality: u8) -> Result<Value> {
    use base64::Engine;
    use image::codecs::jpeg::JpegEncoder;
    let image = decoded.thumbnail(edge, edge).to_rgb8();
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, quality).encode_image(&image)?;
    if output.len()
        > if edge > 768 {
            2 * 1024 * 1024
        } else {
            512 * 1024
        }
    {
        bail!("image sample exceeds size limit");
    }
    Ok(json!({"type":"image","mimeType":"image/jpeg",
        "data":base64::engine::general_purpose::STANDARD.encode(output)}))
}
