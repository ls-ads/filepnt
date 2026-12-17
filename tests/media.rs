mod common;
use common::{Fixture, recording_model};
use serde_json::json;
use std::fs;
#[test]
fn native_tiff_and_private_retry_preserve_the_queue() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    image::RgbImage::new(320, 240)
        .save(f.path("private-1.tif"))
        .unwrap();
    image::DynamicImage::new_luma16(65, 32)
        .save(f.path("private-2.TIFF"))
        .unwrap();
    image::RgbImage::new(16, 16).save(f.path("ok.png")).unwrap();
    image::RgbImage::new(16, 16)
        .save(f.path("ok.tiff"))
        .unwrap();
    f.run("index");
    let q = f.run("file analyze --queue run");
    assert_eq!(q["counts"]["recorded"], 4, "{q}");
    let db = rusqlite::Connection::open(f.0.join("inventory.sqlite3")).unwrap();
    let cache = rusqlite::Connection::open(f.path(".filepnt-private/annotations.sqlite3")).unwrap();
    let state = || {
        db.query_row("SELECT progress FROM media_queue", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    let before = state();
    let n:i64=cache.query_row("SELECT count(*) FROM media_observations WHERE json_extract(observation,'$.verification')='decoded' AND json_type(observation,'$.samples[0].quality')='object'",[],|r|r.get(0)).unwrap();
    assert_eq!(n, 4);
    // Simulate the older worker's totals-only failures, without a reason.
    db.execute("DELETE FROM events WHERE kind='media_analysis'", [])
        .unwrap();
    let mut query = db
        .prepare("SELECT id FROM files WHERE path LIKE 'private-%'")
        .unwrap();
    for id in query.query_map([], |r| r.get::<_, i64>(0)).unwrap() {
        cache.execute("UPDATE media_observations SET observation=json_set(observation,'$.verification','failed') WHERE file=?1",[id.unwrap()]).unwrap();
    }
    let report = f.run("file analyze --queue report");
    assert_eq!(report["failure_reasons"]["unknown"], 2, "{report}");
    let lease = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(f.0.join("inventory.sqlite3.media.lock"))
        .unwrap();
    lease.try_lock().unwrap();
    let blocked = f
        .command()
        .args(["file", "analyze", "--retry", "tiff"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("already active"));
    drop(lease);
    let first = f.run("file analyze --retry tiff --limit 1");
    assert_eq!(first["processed"], 1, "{first}");
    assert_eq!(first["items"][0]["status"], "recorded");
    let cursor = first["next_cursor"].as_str().unwrap();
    let next = f.mcp("analyze_file", json!({"retry":"tiff","cursor":cursor}));
    assert_eq!(next["processed"], 1, "{next}");
    assert_eq!(next["items"][0]["status"], "recorded");
    assert_ne!(next["items"][0]["file_id"], first["items"][0]["file_id"]);
    assert!(!next.to_string().contains("private-"));
    assert_eq!(f.run("file analyze --retry failed")["processed"], 0);
    assert_eq!(
        f.run("file analyze --queue report")["stills"]["verification_failed"],
        0
    );
    assert_eq!(state(), before);
}

#[test]
fn failure_codes_and_selective_retries_are_bounded() {
    let f = Fixture::new();
    fs::write(f.path("secret-name.tif"), b"II*\0broken").unwrap();
    image::RgbImage::new(16385, 1)
        .save(f.path("wide.tiff"))
        .unwrap();
    image::RgbImage::new(16, 16)
        .save(f.path("good.png"))
        .unwrap();
    f.run("index");
    let q = f.run("file analyze --queue run");
    assert_eq!(q["counts"]["failed"], 2, "{q}");
    let report = f.mcp("analyze_file", json!({"queue":"report"}));
    assert_eq!(report["failure_reasons"]["tiff_limits"], 1, "{report}");
    let result = f
        .command()
        .args(["file", "analyze", "--retry", "tiff"])
        .output()
        .unwrap();
    let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["processed"], 2, "{data}");
    assert!(
        data["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["reason"].as_str().unwrap().starts_with("tiff_"))
    );
    assert!(!data.to_string().contains("secret-name"));
    let events = f.run("event list");
    assert_eq!(events["items"][0]["kind"], "media_retry");
    assert!(events["items"][0]["after"]["reason"].is_string());
    // A failure before observation storage is retryable, but outside TIFF selection.
    let db = rusqlite::Connection::open(f.0.join("inventory.sqlite3")).unwrap();
    db.execute("INSERT INTO events(root,actor,kind,after) SELECT root,'cli:terminal','media_analysis',json_object('file_id',id,'status','failed','reason','file_io') FROM files WHERE path='good.png'",[]).unwrap();
    fs::remove_file(f.path("good.png")).unwrap();
    for (mode, count) in [("tiff", 2), ("failed", 3)] {
        let result = f
            .command()
            .args(["file", "analyze", "--retry", mode])
            .output()
            .unwrap();
        let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(data["processed"], count, "{data}");
    }
    assert!(
        !f.command()
            .args(["file", "analyze", "--queue", "run", "--retry", "failed"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn private_cache_and_still_inference() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    f.write_config(&format!("[model fake]\nendpoint = {}\nmodel = fake\nprivate = yes\n\n[folder {}]\nallow = annotate\n",model.endpoint,common::folder_key(&f.path(""))));
    image::RgbImage::new(64, 32)
        .save(f.path("private-name.png"))
        .unwrap();
    fs::write(f.path("movie.3gp"), b"not a real video").unwrap();
    fs::write(f.path("other.txt"), b"other").unwrap();
    f.run("index");
    let first = f.run("file analyze --limit 1");
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = f.run_args(&["file", "analyze", "--cursor", cursor]);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    let next = f.mcp("analyze_file", json!({}));
    assert!(
        next["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["status"] == "cached"),
        "{next}"
    );
    assert!(!next.to_string().contains("private-name"));
    let db = rusqlite::Connection::open(f.path(".filepnt-private/annotations.sqlite3")).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM media_observations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    let result = f.run("file annotate --model fake --photos --skip-indexing");
    assert_eq!(result["processed"], 1, "{result}");
    let requests = model.completions();
    assert_eq!(requests.len(), 1, "{result}");
    let request = requests[0].json();
    assert!(
        request["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert!(!request.to_string().contains("private-name"));
    fs::copy(f.path("private-name.png"), f.path("exact-copy.png")).unwrap();
    let duplicate = f.run("file annotate --model fake --photos --pending");
    assert_eq!(duplicate["processed"], 1, "{duplicate}");
    assert_eq!(model.completions().len(), 1);
    assert_eq!(
        f.run("file annotate --model fake --photos --pending --skip-indexing")["processed"],
        0
    );
}
#[test]
fn mixed_groups_are_private_and_revalidated() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    image::RgbImage::new(40, 20).save(f.path("a.png")).unwrap();
    fs::copy(f.path("a.png"), f.path("copy.png")).unwrap();
    fs::hard_link(f.path("a.png"), f.path("link.png")).unwrap();
    fs::write(f.path("movie.mov"), b"movie").unwrap();
    f.run("index");
    f.run("file analyze --limit 1");
    assert_eq!(f.run("file group")["needs_analysis"], 3);
    f.run("file analyze --workers 3");
    let r = f.mcp("group_file", json!({}));
    assert_eq!(r["timing"]["burst_gap_ms"], 2000);
    let adjusted = f.mcp(
        "group_file",
        json!({"burst_gap_ms":500,"burst_span_ms":4000,"session_gap_s":120}),
    );
    assert_eq!(
        adjusted["timing"],
        f.run("file group --burst-gap-ms 500 --burst-span-ms 4000 --session-gap-s 120")["timing"]
    );
    assert_eq!(adjusted["timing"]["burst_span_ms"], 4000);
    assert_eq!(r["duplicate_copies"], 1, "{r}");
    assert_eq!(r["hard_link_paths"], 1, "{r}");
    assert_eq!(r["groups"]["exact"], 1);
    assert_eq!(
        r["candidate_bytes"],
        fs::metadata(f.path("a.png")).unwrap().len()
    );
    assert!(!r.to_string().contains("a.png"));
    fs::write(f.path("copy.png"), b"changed").unwrap();
    let next = f.run("file group");
    assert_eq!(next["duplicate_copies"], 0);
    assert_eq!(next["skipped"], 1);
}
#[test]
fn modelpnt_key_requires_private_grant() {
    let f = Fixture::new();
    let base = [
        "config",
        "set",
        "vision",
        "--endpoint",
        "http://127.0.0.1:8004/v1",
        "--model",
        "fixture",
        "--modelpnt-key",
    ];
    let refused = f.command().args(base).output().unwrap();
    assert!(!refused.status.success());
    let mut options = base.to_vec();
    options.push("--private");
    let granted = f
        .command()
        .args(&options)
        .arg("--key-env")
        .arg("SOME_KEY")
        .output()
        .unwrap();
    assert!(!granted.status.success());
    f.write_config("[model vision]\nendpoint = http://127.0.0.1:8004/v1\nmodel = fixture\nmodelpnt_key = yes\nprivate = yes\n");
    assert_eq!(f.run("config show vision")["model"]["modelpnt_key"], true);
    f.run("config set vision --public");
    assert!(f.run("config show vision")["model"]["modelpnt_key"].is_null());
}
#[test]
fn private_video_adapters() {
    let (Some(encoder), Some(probe)) = (
        std::env::var_os("FILEPNT_FIXTURE_FFMPEG"),
        std::env::var_os("FILEPNT_FIXTURE_FFPROBE"),
    ) else {
        return;
    };
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    let video = f.path("short.mp4");
    fs::write(&video, include_bytes!("fixtures/green.mp4")).unwrap();
    fs::copy(&video, f.path("movie.heic")).unwrap();
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    f.write_config(&format!("[converter ffmpeg]\npath = {}\n[converter ffprobe]\npath = {}\n[model fake]\nendpoint = {}\nmodel = fake\nprivate = yes\n",encoder.to_string_lossy(),probe.to_string_lossy(),model.endpoint));
    f.run("index");
    f.run("file analyze");
    let db = rusqlite::Connection::open(f.path(".filepnt-private/annotations.sqlite3")).unwrap();
    let s:String=db.query_row("SELECT observation FROM media_observations WHERE json_extract(observation,'$.kind')='video'",[],|row|row.get(0)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["verification"], "sampled", "{v}");
    assert_eq!(v["duration_seconds"], 2.0);
    assert_eq!(v["capture_time"]["calendar_date"], "2024-03-01");
    let r = f.run("file annotate --model fake --photos --skip-indexing");
    assert_eq!(r["items"][0]["status"], "unavailable", "{r}");
    assert!(model.received().is_empty());
}
#[test]
fn media_fields_follow_privacy() {
    let f = Fixture::new();
    image::RgbImage::new(32, 16)
        .save(f.path("preview.png"))
        .unwrap();
    f.run("index");
    f.run("file analyze");
    let r = f.run("file list --fields media");
    assert_eq!(
        r["items"][0]["media"]["properties"]["width"]["value"], 32.0,
        "{r}"
    );
    let m = f.mcp("list_files", json!({"fields":["media"]}));
    assert_eq!(m["items"][0]["media"]["properties"]["width"]["value"], 32.0);
    let blind = f.mcp_response(&[], "list_files", json!({"fields":["media"]}));
    assert!(blind["result"]["isError"].is_null());
    assert!(!blind.to_string().contains("properties"));
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    assert!(f.run("file list --fields media")["items"][0]["media"].is_null());
    assert!(f.mcp("list_files", json!({"fields":["media"]}))["items"][0]["media"].is_null());
}
#[test]
fn private_follow_publishes_counts_without_moving_queue_or_exposing_evidence() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    for i in 0..3 {
        image::RgbImage::new(32, 16)
            .save(f.path(&format!("private-{i}.png")))
            .unwrap();
    }
    f.run("index");
    let q = f.run("file analyze --queue step --limit 2");
    assert_eq!(q["preview"]["duplicate_copies"], 1, "{q}");
    let db = rusqlite::Connection::open(f.0.join("inventory.sqlite3")).unwrap();
    let state = || {
        db.query_row("SELECT progress FROM media_queue", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    let before = state();
    db.execute("DELETE FROM media_preview", []).unwrap();
    let stats = f.run("file group --follow");
    assert_eq!(stats["current"], 2, "{stats}");
    assert_eq!(stats["duplicate_copies"], 1);
    assert_eq!(f.mcp("group_file", json!({"follow":true}))["current"], 2);
    assert_eq!(state(), before);
    let s = f.mcp("status", json!({}));
    assert_eq!(s["media_queue"]["preview"]["current"], 2, "{s}");
    let summary = db
        .query_row("SELECT summary FROM media_preview", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    for key in [
        "private-",
        "digest",
        "stamp",
        "capture_time",
        "device",
        "samples",
        "cursor",
    ] {
        assert!(!summary.contains(key), "{key}");
    }
    let finished = f.run("file analyze --queue run");
    assert_eq!(finished["preview"]["current"], 3, "{finished}");
    assert_eq!(finished["preview"]["duplicate_copies"], 2);
    assert_eq!(finished["preview"]["catching_up"], false);
}

#[test]
fn resume_and_cancel_media_pass() {
    let f = Fixture::new();
    for i in 0..4 {
        image::RgbImage::new(32, 16)
            .save(f.path(&format!("{i}.png")))
            .unwrap();
    }
    f.run("index");
    let first = f.run("file analyze --queue step --limit 1");
    assert_eq!(first["state"], "paused", "{first}");
    assert_eq!(first["processed"], 1);
    let next = f.mcp("analyze_file", json!({"queue":"step","limit":1}));
    assert_eq!(next["processed"], 2, "{next}");
    assert!(next.get("cursor").is_none());
    assert_eq!(f.run("status")["media_queue"]["processed"], 2);
    assert_eq!(f.run("file analyze --queue cancel")["state"], "cancelled");
    let done = f.run("file analyze --queue run --workers 2 --limit 2");
    assert_eq!(done["counts"]["cached"], 2, "{done}");
    assert_eq!(done["counts"]["recorded"], 2);
    assert_eq!(done["state"], "completed");
}
#[test]
fn private_parallel_annotations_share_exact_copies() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    let model = recording_model("127.0.0.1", "fake", None).unwrap();
    f.write_config(&format!(
        "[model fake]\nendpoint = {}\nmodel = fake\nprivate = yes\n",
        model.endpoint
    ));
    for (id, size) in [24, 24, 36, 48].iter().enumerate() {
        image::RgbImage::new(*size, 16)
            .save(f.path(&format!("{id}.png")))
            .unwrap();
    }
    let r = f.run("file annotate --model fake --photos --concurrency 4 --pending");
    assert_eq!(r["processed"], 4, "{r}");
    assert_eq!(model.completions().len(), 3);
    assert!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["status"] == "recorded" && item.get("annotation").is_none())
    );
    assert_eq!(
        f.run("file annotate --model fake --photos --concurrency 4 --pending --skip-indexing")["processed"],
        0
    );
    let denied = f
        .command()
        .args([
            "file",
            "annotate",
            "--model",
            "fake",
            "--photos",
            "--concurrency",
            "2",
            "--budget-tokens",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!denied.status.success());
}
#[test]
fn private_exif_burst_uses_device_precision_and_offset() {
    let f = Fixture::new();
    fs::create_dir(f.path(".filepnt-private")).unwrap();
    let exe = std::env::var_os("FILEPNT_FIXTURE_EXIFTOOL");
    if let Some(path) = exe.as_ref() {
        f.write_config(&format!(
            "[converter exiftool]\npath = {}\n",
            path.to_string_lossy()
        ));
    }
    let original = include_bytes!("fixtures/camera.jpg");
    let mut copy = original.to_vec();
    let idx = copy
        .windows(19)
        .position(|s| s == b"2024:02:29 23:30:00")
        .unwrap();
    copy[idx + 18] = b'1';
    fs::write(f.path("1.jpg"), original).unwrap();
    fs::write(f.path("2.jpg"), copy).unwrap();
    f.run("index");
    f.run("file analyze --workers 2");
    let grouped = f.run("file group");
    assert_eq!(grouped["groups"]["inferred_burst"], 1, "{grouped}");
    assert_eq!(grouped["groups"]["session"], 1);
    let report = f.mcp("analyze_file", json!({"queue":"report"}));
    assert_eq!(report["stills"]["observations"], 2, "{report}");
    assert_eq!(report["stills"]["tags_failed"], 0);
    assert!(!report.to_string().contains("fixture-device"));
    for tighter in [
        f.run("file group --burst-gap-ms 500"),
        f.mcp("group_file", json!({"burst_span_ms":500})),
    ] {
        assert!(tighter["groups"]["inferred_burst"].is_null(), "{tighter}");
        assert_eq!(tighter["groups"]["session"], 1);
    }
    let db = rusqlite::Connection::open(f.path(".filepnt-private/annotations.sqlite3")).unwrap();
    let s: String = db
        .query_row(
            "SELECT observation FROM media_observations ORDER BY file LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["capture_time"]["offset_minutes"], -300);
    assert_eq!(v["capture_time"]["fraction_digits"], 3);
    assert_eq!(v["device"], "fixture-device");
    if exe.is_some() {
        assert_eq!(v["canonical"]["iso"]["value"], 400.0, "{v}");
        assert_eq!(v["canonical"]["rating"]["value"], 3.0);
    }
    assert!(!grouped.to_string().contains("fixture-device"));
}
#[test]
fn media_kinds() {
    let f = Fixture::new();
    for ext in [
        "heif", "dng", "cr2", "cr3", "nef", "arw", "raf", "3gp", "aae", "xmp",
    ] {
        fs::write(f.path(&format!("x.{ext}")), b"fixture").unwrap();
    }
    f.run("index");
    for (kind, n) in [("image", 7), ("video", 1), ("sidecar", 2)] {
        let r = f.run_args(&["search", "--kind", kind]);
        assert_eq!(r["items"].as_array().unwrap().len(), n, "{r}");
    }
}
