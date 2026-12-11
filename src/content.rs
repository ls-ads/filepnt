use std::{
    collections::BTreeMap,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use quick_xml::{Reader, events::Event};
use regex::Regex;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    fs_scope,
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

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn kind(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "tiff" | "tif" | "heic" | "avif" | "gif" | "bmp" => {
            "image"
        }
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "opus" | "aac" => "audio",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" => "video",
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
        let name = entry.name();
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
                    Event::Text(text) => result.push_str(&text.xml_content()?),
                    Event::CData(text) => result.push_str(&text.decode()?),
                    Event::GeneralRef(reference) => {
                        if let Some(character) = reference.resolve_char_ref()? {
                            result.push(character);
                        } else {
                            let name = reference.decode()?;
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
                            b"p" | b"row" | b"c" | b"si" | b"tr" | b"div" | b"li" | b"title"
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

fn convert(data: Vec<u8>, program: &str, args: &[&str]) -> Result<String> {
    let executable = find_converter(program)?;
    convert_with(data, &executable, args)
}

fn convert_with(
    data: Vec<u8>,
    executable: &Path,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
) -> Result<String> {
    use std::io::Write;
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
        let send = scope.spawn(move || input.write_all(&data));
        let receive = scope.spawn(move || {
            let mut output = output.take(MAX_TEXT as u64 + 1);
            let mut text = String::new();
            output.read_to_string(&mut text).map(|_| text)
        });
        let status = loop {
            match process.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if started.elapsed() < Duration::from_secs(15) => {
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
        if !status?.success() || output.len() > MAX_TEXT {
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    summary: String,
    tags: Vec<String>,
    sexual_content: String,
    model: String,
    revision: String,
}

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
        let _lock = self.writer_lock()?;
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        if self.is_sensitive(path, &metadata)? {
            return Ok(json!({"status":"sensitive", "sensitive":true, "file_id":file}));
        }
        let input = fs_scope::open(&self.root, path)?;
        if input.metadata()?.len() > MAX_INPUT {
            return Ok(json!({"status":"oversized","file_id":file,"metadata":metadata}));
        }
        let revision = fs_scope::revision(&self.root, path)?;
        let mut data = Vec::new();
        input.take(MAX_INPUT + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_INPUT {
            return Ok(json!({"status":"oversized","file_id":file,"metadata":metadata}));
        }
        let digest = blake3::hash(&data).to_hex();
        if revision.rsplit(':').next() != Some(digest.as_str())
            || fs_scope::revision(&self.root, path)? != revision
        {
            bail!("file changed during extraction");
        }
        let extension = extension(path);
        let image_sample = if vision
            && !self.adapters.contains_key(&extension)
            && matches!(extension.as_str(), "jpg" | "jpeg" | "png")
        {
            make_image(&data).ok()
        } else {
            None
        };
        let extracted = if let Some(adapter) = self.adapters.get(&extension) {
            convert_with(data, &adapter.executable, &adapter.args)
        } else {
            match extension.as_str() {
                "pdf" => convert(
                    data,
                    "pdftotext",
                    &["-f", "1", "-l", "50", "-enc", "UTF-8", "-", "-"],
                ),
                "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" => {
                    convert(data, "tesseract", &["stdin", "stdout"])
                }
                _ => extract(&data, &extension),
            }
        };
        let text = match extracted {
            Ok(text) => text,
            Err(err) if err.to_string() == "archive contains a known sensitive path" => {
                return self.flag_sensitive(file, path);
            }
            Err(_) => {
                return Ok(
                    json!({"status":"unavailable","file_id":file,"metadata":metadata,
                    "revision":revision,"reason":"unsupported, encrypted, malformed, or converter unavailable"}),
                );
            }
        };
        if SECRET.is_match(&text) {
            return self.flag_sensitive(file, path);
        }
        let total = text.chars().count();
        let page: String = text
            .chars()
            .skip(offset)
            .take(limit.clamp(1, 12_000))
            .collect();
        let next = offset.saturating_add(page.chars().count());
        let stored = self.db.query_row(
            "SELECT data FROM annotations WHERE file=?1 AND revision=?2",
            params![file, revision],
            |row| row.get::<_, String>(0),
        );
        let annotation = match stored {
            Ok(text) => {
                let mut annotation = serde_json::from_str::<Value>(&text)?;
                if let Some(object) = annotation.as_object_mut() {
                    object.remove("observed");
                }
                annotation
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Value::Null,
            Err(error) => return Err(error.into()),
        };
        Ok(
            json!({"status":"ok","file_id":file,"revision":revision,"text":page,
            "next_offset": (next < total).then_some(next), "annotation":annotation,
            "image":image_sample}),
        )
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
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO detected_sensitive VALUES (?1,?2)",
            params![self.root_key, path_key(path)],
        )?;
        tx.execute(
            "UPDATE files SET metadata=json_set(metadata,'$.sensitive',json('true'),
             '$.sensitivity_reason','detected_content') WHERE id=?1",
            [file],
        )?;
        tx.execute("INSERT INTO events(root,actor,kind,path,after) VALUES (?1,'extract','sensitive_detected',?2,
             '{\"sensitive\":true,\"sensitivity_reason\":\"detected_content\"}')",
             params![self.root_key, path.to_string_lossy()])?;
        tx.commit()?;
        Ok(json!({"status":"sensitive", "sensitive":true, "file_id":file}))
    }

    pub fn annotate_file(&self, file: i64, annotation: Annotation, actor: &str) -> Result<Value> {
        let _lock = self.writer_lock()?;
        let (path, metadata) = self.indexed_path(file)?;
        let path = Path::new(&path);
        if self.is_sensitive(path, &metadata)? {
            bail!("sensitive files are ineligible for annotations");
        }
        if annotation.summary.len() > 4096
            || annotation.tags.len() > 32
            || annotation.tags.iter().any(|tag| tag.len() > 80)
            || annotation.model.is_empty()
            || annotation.model.len() > 128
            || !matches!(
                annotation.sexual_content.as_str(),
                "unknown" | "present" | "absent"
            )
        {
            bail!("annotation exceeds limits or has invalid provenance or indicator");
        }
        if SECRET.is_match(&annotation.summary)
            || annotation.tags.iter().any(|tag| SECRET.is_match(tag))
        {
            return self.flag_sensitive(file, path);
        }
        if fs_scope::revision(&self.root, path)? != annotation.revision {
            bail!("annotation revision is stale or invalid");
        }
        let data = json!({"summary":annotation.summary,"tags":annotation.tags,
            "sexual_content":annotation.sexual_content,"model":annotation.model,"actor":actor});
        let tx = self.db.unchecked_transaction()?;
        let mut stored = data.clone();
        let file_metadata = fs_scope::open(&self.root, path)?.into_std().metadata()?;
        stored["observed"] = json!({"bytes":file_metadata.len(),"modified_ns":crate::inventory::timestamp(file_metadata.modified())});
        tx.execute("INSERT INTO annotations(file,revision,data) VALUES (?1,?2,?3)
            ON CONFLICT(file) DO UPDATE SET revision=excluded.revision, data=excluded.data, recorded=CURRENT_TIMESTAMP",
            params![file, annotation.revision, stored.to_string()])?;
        tx.execute(
            "INSERT INTO events(root,actor,kind,path) VALUES (?1,?2,'annotated',?3)",
            params![self.root_key, actor, path.to_string_lossy()],
        )?;
        tx.commit()?;
        Ok(json!({"status":"recorded","file_id":file,"annotation":data}))
    }
}

fn make_image(input: &[u8]) -> Result<Value> {
    use base64::Engine;
    use image::{ImageReader, codecs::jpeg::JpegEncoder};
    let mut reader = ImageReader::new(std::io::Cursor::new(input)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(768, 768).to_rgb8();
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, 75).encode_image(&image)?;
    if output.len() > 512 * 1024 {
        bail!("image sample exceeds size limit");
    }
    Ok(json!({"type":"image","mimeType":"image/jpeg",
        "data":base64::engine::general_purpose::STANDARD.encode(output)}))
}
