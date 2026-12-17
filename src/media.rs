//! Revision-bound media observations. No file paths or metadata in the model request.
use crate::{annotations, content, fs_scope, inventory::Inventory, policy};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

fn is_tiff(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("tif") || s.eq_ignore_ascii_case("tiff"))
}

// Never hand a general-purpose movie demuxer an arbitrary upload for VLM use.
// Check the still container before selecting a registered image converter.
fn still_preview(data: &[u8], path: &Path, tools: &Tools) -> Result<Value> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let tiff = data.starts_with(b"II*\0") || data.starts_with(b"MM\0*");
    let brand = if data.get(4..8) == Some(b"ftyp") {
        data.get(8..12)
    } else {
        None
    };
    let raw = (tiff && matches!(ext.as_str(), "dng" | "cr2" | "nef" | "arw"))
        || (ext == "raf" && data.starts_with(b"FUJIFILMCCD-RAW "))
        || (ext == "cr3" && brand == Some(b"crx "));
    let heif = matches!(ext.as_str(), "heic" | "heif" | "avif")
        && matches!(brand, Some(b"heic" | b"heix" | b"mif1" | b"avif"));
    if raw {
        let exe = tools
            .exif
            .as_ref()
            .context("RAW preview extractor unavailable")?;
        for tag in ["-JpgFromRaw", "-PreviewImage", "-OtherImage"] {
            if let Ok(jpeg) = content::pipe(data, exe, ["-b", tag, "-"], 32 * 1024 * 1024, 30)
                && jpeg.starts_with(&[255, 216, 255])
                && let Ok(sample) = content::image_sample(&jpeg, 1280, 85)
            {
                return Ok(sample);
            }
        }
        anyhow::bail!("no supported embedded RAW preview");
    }
    let webp = ext == "webp" && data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP");
    ensure!(
        heif || webp || (tiff && matches!(ext.as_str(), "tif" | "tiff")),
        "unsupported image header"
    );
    let ffmpeg = tools.ffmpeg.as_ref().context("image decoder unavailable")?;
    let png = content::pipe(
        data,
        ffmpeg,
        [
            "-v",
            "error",
            "-protocol_whitelist",
            "pipe",
            "-threads",
            "1",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-vf",
            "scale=1280:1280:force_original_aspect_ratio=decrease",
            "-an",
            "-map_metadata",
            "-1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ],
        12 * 1024 * 1024,
        35,
    )?;
    content::image_sample(&png, 1280, 85)
}

pub(crate) fn photo(inv: &Inventory, id: i64) -> Result<Value> {
    let (name, meta) = inv.indexed_path(id)?;
    let path = Path::new(&name);
    ensure!(
        content::kind(path) == "image" && meta["kind"] == "image",
        "still images only"
    );
    if policy::private_storage(path) || inv.is_sensitive(path, &meta)? {
        return Ok(json!({"status":"sensitive"}));
    }
    let Some((data, revision)) = fs_scope::read_with_revision(&inv.root, path, 64 * 1024 * 1024)?
    else {
        return Ok(json!({"status":"oversized"}));
    };
    let native = if is_tiff(path) {
        content::decode_tiff(Cursor::new(&data))
            .and_then(|image| content::encode_sample(image, 1280, 85))
    } else {
        content::image_sample(&data, 1280, 85)
    };
    let Ok(sample) =
        native.or_else(|_| still_preview(&data, path, &Tools::load(inv.is_private_path(path)?)?))
    else {
        return Ok(json!({"status":"unavailable"}));
    };
    Ok(json!({"status":"ok","revision":revision,"text":"","image":sample}))
}

use rusqlite::{OptionalExtension, params};
use std::io::{BufReader, Cursor, Read};
use std::path::PathBuf;

struct Tools {
    probe: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    exif: Option<PathBuf>,
}
impl Tools {
    fn load(private: bool) -> Result<Self> {
        let get = |name| crate::models::converter(name, private);
        Ok(Self {
            probe: get("ffprobe")?,
            ffmpeg: get("ffmpeg")?,
            exif: get("exiftool")?,
        })
    }
    fn key(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(b"media-5");
        for tool in [&self.probe, &self.ffmpeg, &self.exif] {
            h.update(
                format!(
                    "{:?}:{:?}",
                    tool,
                    tool.as_ref()
                        .and_then(|p| p.metadata().ok()?.modified().ok())
                )
                .as_bytes(),
            );
        }
        h.finalize().to_hex().to_string()
    }
}

fn fingerprint(gray: &[u8]) -> Value {
    let mut bits = 0u64;
    let mut gradient = 0u32;
    for row in gray.as_chunks::<9>().0 {
        for pair in row.windows(2) {
            bits = (bits << 1) | u64::from(pair[0] > pair[1]);
            gradient += u32::from(pair[0].abs_diff(pair[1]));
        }
    }
    json!({"dhash":format!("{bits:016x}"),"horizontal_contrast":gradient,"mean_luma":gray.iter().map(|&x|u32::from(x)).sum::<u32>()/72})
}

fn native_image(input: &[u8], path: &Path, tools: &Tools) -> Result<Value> {
    let image = if let Ok(decoded) = content::decode_image(input) {
        decoded
    } else {
        let sample = still_preview(input, path, tools)?;
        use base64::Engine;
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(sample["data"].as_str().context("JPEG")?)?;
        image::load_from_memory(&jpeg)?
    };
    Ok(image_metrics(image))
}
fn image_metrics(image: image::DynamicImage) -> Value {
    let preview = image.thumbnail(320, 320).to_luma8();
    let mut fp = fingerprint(image::imageops::thumbnail(&preview, 9, 8).as_raw());
    // A comparable preview metric, not an automatic keeper decision.
    let width = preview.width() as usize;
    let pixels = preview.as_raw();
    let mut edges = 0u64;
    let mut low = 0u64;
    let mut high = 0u64;
    for (index, &v) in pixels.iter().enumerate() {
        low += u64::from(v <= 4);
        high += u64::from(v >= 251);
        if index >= width {
            edges += u64::from(v.abs_diff(pixels[index - width]));
        }
        if index % width != 0 {
            edges += u64::from(v.abs_diff(pixels[index - 1]));
        }
    }
    let n = pixels.len().max(1) as f64;
    fp["quality"] = json!({"dark_fraction":low as f64/n,"bright_fraction":high as f64/n,"edge_contrast":edges as f64/(2.0*n)});
    fp
}

fn observe(root: &Path, path: &Path, tools: &Tools, buffer: Option<&[u8]>) -> Result<Value> {
    let video = content::kind(path) == "video";
    let mut out = json!({"version":1,"kind":content::kind(path),"verification":"unavailable"});
    let open = || fs_scope::open(root, path);
    let extract = |exe: &Path, args: &[&str]| -> Result<Value> {
        Ok(serde_json::from_slice(&content::pipe(
            open()?,
            exe,
            args,
            2 * 1024 * 1024,
            60,
        )?)?)
    };
    if let Some(exe) = &tools.exif {
        match extract(exe, &["-json", "-G1", "-a", "-n", "-struct", "-"]) {
            Ok(v) => out["tags"] = v[0].clone(),
            Err(_) => out["tags_status"] = json!("failed"),
        }
    }
    if video {
        if let Some(exe) = &tools.probe {
            match extract(
                exe,
                &[
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "pipe",
                    "-show_format",
                    "-show_streams",
                    "-of",
                    "json",
                    "pipe:0",
                ],
            ) {
                Ok(raw) => {
                    out["duration_seconds"] = json!(
                        raw["format"]["duration"]
                            .as_str()
                            .and_then(|s| s.parse::<f64>().ok())
                            .filter(|n| n.is_finite() && *n >= 0.0)
                    );
                    out["capture"] = raw["format"]["tags"]["creation_time"].clone();
                    out["container"] = raw;
                }
                Err(_) => out["probe_status"] = json!("failed"),
            }
        }
    } else {
        let exif_reader = exif::Reader::new();
        let exif = match buffer {
            Some(data) => exif_reader
                .read_from_container(&mut Cursor::new(&data[..data.len().min(4 * 1024 * 1024)])),
            None => {
                exif_reader.read_from_container(&mut BufReader::new(open()?.take(4 * 1024 * 1024)))
            }
        };
        if let Ok(exif) = exif {
            out["exif"] = content::exif_summary(&exif);
            for field in exif.fields().filter(|f| f.ifd_num == exif::In::PRIMARY) {
                let key = field.tag.to_string();
                if matches!(
                    key.as_str(),
                    "DateTimeOriginal"
                        | "BodySerialNumber"
                        | "OffsetTimeOriginal"
                        | "SubSecTimeOriginal"
                ) && let exif::Value::Ascii(values) = &field.value
                    && let Some(value) = values.first().and_then(|v| std::str::from_utf8(v).ok())
                {
                    out["primary"][key] = json!(value.trim_matches([' ', '\0']));
                }
            }
            out["fields"]=Value::Array(exif.fields().take(2048).map(|f|json!({"tag":f.tag.to_string(),"ifd":f.ifd_num.index(),"value":f.display_value().to_string()})).collect());
        }
        out["capture"] = out["exif"]["capture_date"].clone();
        // TIFF directories may occur at the end. A seekable scoped file
        // also handles large originals without buffering the entire input.
        if is_tiff(path) {
            let decoded = match buffer {
                Some(input) => content::decode_tiff(Cursor::new(input)),
                None => content::decode_tiff(BufReader::new(open()?)),
            };
            match decoded {
                Ok(image) => {
                    out["samples"] = json!([image_metrics(image)]);
                    out["verification"] = json!("decoded");
                }
                Err(err) => {
                    out["verification"] = json!("failed");
                    out["reason"] = json!(match err.downcast_ref::<image::ImageError>() {
                        Some(image::ImageError::Limits(_)) => "tiff_limits",
                        Some(image::ImageError::Unsupported(_)) => "tiff_unsupported",
                        Some(image::ImageError::IoError(_)) => "tiff_read",
                        _ => "tiff_decode",
                    });
                }
            }
        } else if let Some(input) = buffer
            && let Ok(fp) = native_image(input, path, tools)
        {
            out["samples"] = json!([fp]);
            out["verification"] = json!("decoded");
        }
    }
    if out["samples"].is_null()
        && !is_tiff(path)
        && let Some(exe) = &tools.ffmpeg
    {
        let filter = if video {
            "select=isnan(prev_selected_t)+gte(t-prev_selected_t\\,10),scale=9:8:flags=area"
        } else {
            "scale=9:8:flags=area"
        };
        let frames = if video { "12" } else { "1" };
        if let Ok(bytes) = content::pipe(
            open()?,
            exe,
            [
                "-v",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-threads",
                "1",
                "-i",
                "pipe:0",
                "-an",
                "-vf",
                filter,
                "-fps_mode",
                "vfr",
                "-frames:v",
                frames,
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "pipe:1",
            ],
            12 * 72,
            90,
        ) && !bytes.is_empty()
            && bytes.len() % 72 == 0
        {
            out["samples"] = Value::Array(
                bytes
                    .as_chunks::<72>()
                    .0
                    .iter()
                    .map(|frame| fingerprint(frame))
                    .collect(),
            );
            out["verification"] = json!("sampled");
        } else {
            out["verification"] = json!("failed");
            out["reason"] = json!(if video {
                "video_sample"
            } else {
                "image_decode"
            });
        }
    }
    if out["verification"] == "unavailable" {
        out["reason"] = json!(if !video && buffer.is_none() {
            "image_buffer_limit"
        } else {
            "converter_unavailable"
        });
    }
    for (key, tags) in [
        (
            "burst",
            &[
                "Apple:BurstUUID",
                "MakerNotes:BurstUUID",
                "ExifIFD:BurstUUID",
            ][..],
        ),
        (
            "companion",
            &[
                "Apple:ContentIdentifier",
                "Keys:ContentIdentifier",
                "QuickTime:ContentIdentifier",
            ][..],
        ),
        (
            "device",
            &[
                "ExifIFD:BodySerialNumber",
                "Canon:SerialNumber",
                "Nikon:SerialNumber",
            ][..],
        ),
        (
            "capture",
            &[
                "ExifIFD:DateTimeOriginal",
                "Keys:CreationDate",
                "QuickTime:CreateDate",
            ][..],
        ),
    ] {
        if let Some(value) = tags.iter().find_map(|k| {
            out["tags"][*k]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        }) {
            out[key] = json!(value);
        }
    }
    if !video
        && let Some(input) = buffer
        && let Ok(reader) = image::ImageReader::new(Cursor::new(input)).with_guessed_format()
        && let Ok((width, height)) = reader.into_dimensions()
    {
        out["dimensions"] = json!({"width":width,"height":height});
    }
    crate::capture::normalize(&mut out);
    crate::properties::normalize(&mut out);
    Ok(out)
}

const SCHEMA:&str="CREATE TABLE IF NOT EXISTS media_observations(
 root BLOB NOT NULL,file INTEGER NOT NULL,stamp TEXT NOT NULL,digest TEXT NOT NULL,extractor TEXT NOT NULL,
 observation TEXT NOT NULL,PRIMARY KEY(root,file));
 CREATE INDEX IF NOT EXISTS media_by_date ON media_observations(root,json_extract(observation,'$.capture_time.calendar_date'));
 CREATE INDEX IF NOT EXISTS media_digest ON media_observations(root,digest);
 CREATE TABLE IF NOT EXISTS media_members(
 root BLOB NOT NULL,file INTEGER NOT NULL,kind TEXT NOT NULL,evidence TEXT NOT NULL,
 PRIMARY KEY(root,file,kind));
 CREATE INDEX IF NOT EXISTS media_group ON media_members(root,kind,evidence);";

// Never copy untrusted metadata, paths or converter messages into the ledger.
fn verification_reason(value: Option<&str>) -> &str {
    match value {
        Some(
            s @ ("tiff_decode"
            | "tiff_unsupported"
            | "tiff_limits"
            | "tiff_read"
            | "video_sample"
            | "image_decode"
            | "converter_unavailable"
            | "image_buffer_limit"),
        ) => s,
        _ => "unknown",
    }
}

enum Work<'a> {
    Finished(&'static str),
    Reading {
        path: PathBuf,
        private: Option<PathBuf>,
        stamp: String,
        key: String,
        store: Box<annotations::Store<'a>>,
        handle: std::thread::ScopedJoinHandle<'a, Result<(String, Value)>>,
    },
}

fn prepare<'a, 'env: 'a>(
    inv: &'env Inventory,
    id: i64,
    scope: &'a std::thread::Scope<'a, 'env>,
) -> Result<Work<'a>> {
    let (name, meta) = inv.indexed_path(id)?;
    let path = Path::new(&name);
    if policy::private_storage(path) || inv.is_sensitive(path, &meta)? {
        return Ok(Work::Finished("skipped"));
    }
    let mut privacy = annotations::Privacy::default();
    let private = privacy.file_root(&inv.root().join(path))?;
    if inv.agent
        && private
            .as_deref()
            .is_some_and(annotations::private_store_missing)
    {
        return Ok(Work::Finished("setup_required"));
    }
    let tools = Tools::load(private.is_some())?;
    let key = tools.key();
    let store = inv.store_for(&mut privacy, path)?;
    if inv.agent {
        if !annotations::has_table(&store, "media_observations")? {
            return Ok(Work::Finished("setup_required"));
        }
    } else {
        store.execute_batch(SCHEMA)?;
    }
    let stamp = fs_scope::quick_revision(inv.root(), path)?;
    let cached=store.query_row("SELECT json_extract(observation,'$.verification') FROM media_observations WHERE root=?1 AND file=?2 AND stamp=?3 AND extractor=?4",
    params![inv.root_key,id,stamp,key],|r|r.get::<_,String>(0)).optional()?;
    if let Some(status) = cached
        && status != "failed"
    {
        return Ok(Work::Finished(if status == "unavailable" {
            "unavailable"
        } else {
            "cached"
        }));
    }
    let root = inv.root();
    let input = path.to_owned();
    let expected = stamp.clone();
    let handle = scope.spawn(move || {
        let (data, revision) = if content::kind(&input) == "image"
            && let Some((data, revision)) =
                fs_scope::read_with_revision(root, &input, 64 * 1024 * 1024)?
        {
            (Some(data), revision)
        } else {
            (None, fs_scope::revision(root, &input)?)
        };
        let (prefix, digest) = revision.rsplit_once(':').context("invalid revision")?;
        ensure!(prefix == expected, "changed during hash");
        Ok((
            digest.to_owned(),
            observe(root, &input, &tools, data.as_deref())?,
        ))
    });
    Ok(Work::Reading {
        path: path.to_owned(),
        private,
        stamp,
        key,
        store: Box::new(store),
        handle,
    })
}

fn finish(inv: &Inventory, id: i64, work: Work<'_>) -> Result<Value> {
    let (path, private, stamp, key, store, handle) = match work {
        Work::Finished(status) => return Ok(json!({"file_id":id,"status":status})),
        Work::Reading {
            path,
            private,
            stamp,
            key,
            store,
            handle,
        } => (path, private, stamp, key, store, handle),
    };
    let (digest, value) = handle
        .join()
        .map_err(|_| anyhow::anyhow!("media worker failed"))??;
    let path = path.as_path();
    let (name, meta) = inv.indexed_path(id)?;
    ensure!(
        Path::new(&name) == path && !inv.is_sensitive(path, &meta)?,
        "index changed"
    );
    ensure!(
        stamp == fs_scope::quick_revision(inv.root(), path)?
            && private == annotations::Privacy::default().file_root(&inv.root().join(path))?,
        "changed during extraction"
    );
    let tx = store.unchecked_transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO media_observations VALUES(?1,?2,?3,?4,?5,?6)",
        params![inv.root_key, id, stamp, digest, key, value.to_string()],
    )?;
    tx.execute(
        "DELETE FROM media_members WHERE root=?1 AND file=?2",
        params![inv.root_key, id],
    )?;
    for (kind, evidence) in [
        ("exact", Some(digest.as_str())),
        ("burst", value["burst"].as_str()),
        ("companion", value["companion"].as_str()),
    ] {
        if let Some(evidence) = evidence {
            tx.execute(
                "INSERT INTO media_members VALUES(?1,?2,?3,?4)",
                params![inv.root_key, id, kind, evidence],
            )?;
        }
    }
    tx.commit()?;
    let mut item = json!({"file_id":id,"status":"recorded"});
    if matches!(
        value["verification"].as_str(),
        Some("failed" | "unavailable")
    ) {
        item["status"] = value["verification"].clone();
        item["reason"] = json!(verification_reason(value["reason"].as_str()));
    }
    Ok(item)
}

fn root_store(inv: &Inventory) -> Result<Option<annotations::Store<'_>>> {
    let private = policy::private_root(inv.root())?;

    let db = match private {
        Some(root) if annotations::private_store_exists(&root) => {
            annotations::Store::Private(annotations::private_store(&root)?)
        }
        Some(_) => return Ok(None),
        None => annotations::Store::Main(&inv.db),
    };
    if !annotations::has_table(&db, "media_observations")? {
        return Ok(None);
    }

    Ok(Some(db))
}

// Count only fixed categories. Never emit metadata, paths or converter diagnostics.
// This reads cached evidence in the root's own store, without re-opening originals.
fn report(inv: &Inventory) -> Result<Value> {
    let key = Tools::load(policy::private_root(inv.root())?.is_some())?.key();
    let Some(db) = root_store(inv)? else {
        return Ok(json!({"state":"needs_analysis"}));
    };
    let mut result = json!({"scope":"root_store","observations":0});
    let mut query = db.prepare("SELECT
        CASE json_extract(observation,'$.kind') WHEN 'video' THEN 'videos' ELSE 'stills' END,
        count(*),
        count(*) FILTER(WHERE json_extract(observation,'$.verification')='failed'),
        count(*) FILTER(WHERE json_extract(observation,'$.verification')='unavailable'),
        count(*) FILTER(WHERE json_extract(observation,'$.tags_status')='failed' OR json_extract(observation,'$.tags.\"ExifTool:Error\"') IS NOT NULL),
        count(*) FILTER(WHERE json_extract(observation,'$.probe_status')='failed'),
        CASE WHEN json_extract(observation,'$.verification')='failed' THEN json_extract(observation,'$.reason') END
        FROM media_observations WHERE root=?1 AND extractor=?2 GROUP BY 1,7")?;
    let mut rows = query.query(params![inv.root_key, key])?;
    result["failure_reasons"] = json!({});
    let mut total = 0i64;
    while let Some(row) = rows.next()? {
        let kind = row.get_ref(0)?.as_str()?;
        total += row.get::<_, i64>(1)?;
        for (i, field) in [
            "observations",
            "verification_failed",
            "unavailable",
            "tags_failed",
            "probe_failed",
        ]
        .into_iter()
        .enumerate()
        {
            let old = result[kind][field].as_i64().unwrap_or(0);
            result[kind][field] = json!(old + row.get::<_, i64>(i + 1)?);
        }
        let failed = row.get::<_, i64>(2)?;
        if failed > 0 {
            let reason = verification_reason(row.get_ref(6)?.as_str_or_null()?);
            let n = result["failure_reasons"][reason].as_i64().unwrap_or(0);
            result["failure_reasons"][reason] = json!(n + failed);
        }
    }
    result["observations"] = json!(total);
    Ok(result)
}

pub(crate) fn version() -> Result<String> {
    Ok(Tools::load(false)?.key())
}

// The legacy worker saved verification failures without individual events.
// New per-file events also cover errors before an observation could be saved.
fn retry_ids(inv: &Inventory, after: i64, limit: u32, tiff: bool) -> Result<Vec<i64>> {
    let mut failed = std::collections::BTreeSet::new();
    if let Some(db) = root_store(inv)? {
        let mut q=db.prepare("SELECT file FROM media_observations WHERE root=?1 AND file>?2 AND json_extract(observation,'$.verification')='failed'")?;
        for id in q.query_map(params![inv.root_key, after], |r| r.get::<_, i64>(0))? {
            failed.insert(id?);
        }
    }
    let mut events = inv.db.prepare(
        "SELECT json_extract(after,'$.file_id'),json_extract(after,'$.status')
        FROM events WHERE root=?1 AND kind IN ('media_analysis','media_retry')
          AND json_extract(after,'$.file_id')>?2 ORDER BY id",
    )?;
    let mut rows = events.query(params![inv.root_key, after])?;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        if row.get_ref(1)?.as_str_or_null()? == Some("failed") {
            failed.insert(id);
        } else {
            failed.remove(&id);
        }
    }
    let mut select=inv.db.prepare("SELECT path FROM files WHERE root=?1 AND id=?2 AND json_extract(metadata,'$.kind') IN ('image','video')")?;
    let mut ids = Vec::new();
    for id in failed {
        let path: Option<String> = select
            .query_row(params![inv.root_key, id], |r| r.get(0))
            .optional()?;
        if path.is_some_and(|p| !tiff || is_tiff(Path::new(&p))) {
            ids.push(id);
            if ids.len() > limit as usize {
                break;
            }
        }
    }
    Ok(ids)
}

pub(crate) fn analyze(
    inv: &Inventory,
    after: i64,
    limit: u32,
    workers: u32,
    queue: Option<&str>,
    retry: Option<&str>,
    actor: &str,
) -> Result<Value> {
    crate::limits::check("workers", workers.into(), 1, crate::limits::MEDIA_WORKERS)?;
    crate::limits::check("limit", limit.into(), 1, crate::limits::BATCH)?;
    if let Some(mode) = retry {
        ensure!(queue.is_none(), "retry and queue are mutually exclusive");
        ensure!(
            matches!(mode, "tiff" | "failed"),
            "retry must be failed or tiff"
        );
        let _lease = crate::media_queue::lease(inv)?;
        let _writer = inv.writer_lock()?;
        let ids = retry_ids(inv, after, limit, mode == "tiff")?;
        return process(
            inv,
            &ids,
            limit,
            workers,
            actor,
            Some(crate::progress::Job::Retry),
        );
    }
    if let Some(mode) = queue {
        ensure!(after == 0, "queue owns its cursor");
        if mode == "report" {
            return report(inv);
        }
        return crate::media_queue::run(inv, mode, limit, workers, actor);
    }
    let _lock = inv.writer_lock()?;
    page(inv, after, limit, workers, actor, false)
}

pub(crate) fn page(
    inv: &Inventory,
    after: i64,
    limit: u32,
    workers: u32,
    actor: &str,
    queued: bool,
) -> Result<Value> {
    crate::limits::check("workers", workers.into(), 1, crate::limits::MEDIA_WORKERS)?;

    crate::limits::check("limit", limit.into(), 1, crate::limits::BATCH)?;
    let mut query=inv.db.prepare("SELECT id FROM files WHERE root=?1 AND id>?2 AND json_extract(metadata,'$.kind') IN ('image','video') ORDER BY id LIMIT ?3")?;
    let ids = query
        .query_map(params![inv.root_key, after, limit + 1], |r| {
            r.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    process(
        inv,
        &ids,
        limit,
        workers,
        actor,
        (!queued).then_some(crate::progress::Job::Analyze),
    )
}

fn process(
    inv: &Inventory,
    ids: &[i64],
    limit: u32,
    workers: u32,
    actor: &str,
    job: Option<crate::progress::Job>,
) -> Result<Value> {
    let started = std::time::Instant::now();
    let next = (ids.len() > limit as usize).then(|| ids[limit as usize - 1]);
    let retry = job == Some(crate::progress::Job::Retry);
    let mut progress = job.map(|j| {
        crate::progress::Progress::start(inv, j, Some(ids.len().min(limit as usize) as u64))
    });
    let mut items = Vec::new();
    for chunk in ids[..ids.len().min(limit as usize)].chunks(workers as usize) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = chunk
                .iter()
                .map(|&id| (id, prepare(inv, id, scope)))
                .collect();
            for (id, work) in jobs {
                let outcome = work.map_err(|_| "prepare").and_then(|job| {
                    finish(inv, id, job).map_err(|err| {
                        if err.is::<std::io::Error>() {
                            "file_io"
                        } else if err.is::<rusqlite::Error>() {
                            "storage"
                        } else if err.to_string().starts_with("changed during")
                            || err.to_string() == "index changed"
                        {
                            "revision_changed"
                        } else {
                            "extraction"
                        }
                    })
                });
                if let Some(p) = progress.as_mut() {
                    p.step(!outcome.as_ref().is_ok_and(|i| i["status"] != "failed"));
                }
                items.push(outcome.unwrap_or_else(
                    |reason| json!({"file_id":id,"status":"failed","reason":reason}),
                ));
            }
        });
    }
    // Preserve each result with its file ID. One transaction per page keeps
    // event recording cheap and doesn't copy private paths into the ledger.
    let tx = inv.db.unchecked_transaction()?;
    {
        let mut put =
            tx.prepare("INSERT INTO events(root,actor,kind,after) VALUES(?1,?2,?4,?3)")?;
        for item in &items {
            put.execute(params![
                inv.root_key,
                actor,
                item.to_string(),
                if retry {
                    "media_retry"
                } else {
                    "media_analysis"
                }
            ])?;
        }
    }
    if retry && items.iter().any(|i| i["status"] == "recorded") {
        // Successful replacements can change visual links behind the preview cursor.
        tx.execute("DELETE FROM media_preview WHERE root=?1", [&inv.root_key])?;
    }
    tx.commit()?;
    Ok(
        json!({"items":items,"next_after":next,"processed":items.len(),"elapsed_ms":started.elapsed().as_millis()}),
    )
}
