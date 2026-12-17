//! Normalize selected fields without discarding the source container or vendor namespaces.
use crate::{annotations, fs_scope, inventory::Inventory, policy};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| {
            let s = v.as_str()?;
            if let Some((n, d)) = s.split_once('/') {
                Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?)
            } else {
                s.parse().ok()
            }
        })
        .filter(|v| v.is_finite())
}

fn add(fields: &mut Value, name: &str, source: &str, value: &Value, unit: &str) {
    let normalized = if unit == "text" {
        let Some(s) = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !crate::content::contains_secret(s))
        else {
            return;
        };
        json!(s)
    } else {
        let Some(n) = number(value) else { return };
        json!(n)
    };
    if fields[name].is_null() {
        fields[name] = json!({"value":normalized,"source":source,"unit":unit});
    } else if fields[name]["value"] != normalized {
        fields[name]["conflict"] = json!(true);
    }
}

pub(crate) fn normalize(v: &mut Value) {
    let mut f = json!({});
    for (field, unit, tags) in [
        (
            "make",
            "text",
            &["IFD0:Make", "Keys:Make", "QuickTime:Make"][..],
        ),
        (
            "model",
            "text",
            &["IFD0:Model", "Keys:Model", "QuickTime:Model"][..],
        ),
        ("lens", "text", &["ExifIFD:LensModel", "XMP-aux:Lens"][..]),
        (
            "width",
            "px",
            &[
                "ExifIFD:ExifImageWidth",
                "File:ImageWidth",
                "IFD0:ImageWidth",
            ][..],
        ),
        (
            "height",
            "px",
            &[
                "ExifIFD:ExifImageHeight",
                "File:ImageHeight",
                "IFD0:ImageHeight",
            ][..],
        ),
        ("iso", "ISO", &["ExifIFD:ISO"][..]),
        ("exposure", "s", &["ExifIFD:ExposureTime"][..]),
        ("aperture", "f-number", &["ExifIFD:FNumber"][..]),
        ("focal_length", "mm", &["ExifIFD:FocalLength"][..]),
        ("orientation", "EXIF", &["IFD0:Orientation"][..]),
        ("latitude", "degrees", &["Composite:GPSLatitude"][..]),
        ("longitude", "degrees", &["Composite:GPSLongitude"][..]),
        ("altitude", "m", &["Composite:GPSAltitude"][..]),
        ("rating", "stars", &["XMP-xmp:Rating", "IFD0:Rating"][..]),
        (
            "sequence",
            "index",
            &[
                "Canon:SequenceNumber",
                "Nikon:SequenceNumber",
                "Sony:SequenceNumber",
            ][..],
        ),
    ] {
        for tag in tags {
            add(&mut f, field, tag, &v["tags"][*tag], unit);
        }
    }
    for (key, unit) in [
        ("make", "text"),
        ("model", "text"),
        ("width", "px"),
        ("height", "px"),
    ] {
        add(&mut f, key, "native EXIF", &v["exif"][key], unit);
    }
    for key in ["width", "height"] {
        add(&mut f, key, "image header", &v["dimensions"][key], "px");
    }
    add(
        &mut f,
        "duration",
        "format.duration",
        &v["duration_seconds"],
        "s",
    );
    add(
        &mut f,
        "bit_rate",
        "format.bit_rate",
        &v["container"]["format"]["bit_rate"],
        "bit/s",
    );
    if let Some(streams) = v["container"]["streams"].as_array() {
        for kind in ["video", "audio"] {
            if let Some((index, s)) = streams
                .iter()
                .enumerate()
                .find(|(_, s)| s["codec_type"] == kind && s["disposition"]["attached_pic"] != 1)
            {
                let source = format!("streams[{index}]");
                add(
                    &mut f,
                    &format!("{kind}_codec"),
                    &source,
                    &s["codec_name"],
                    "text",
                );
                for (key, unit) in [
                    ("width", "px"),
                    ("height", "px"),
                    ("avg_frame_rate", "fps"),
                    ("sample_rate", "Hz"),
                    ("channels", "count"),
                    ("pix_fmt", "text"),
                    ("color_space", "text"),
                    ("color_transfer", "text"),
                ] {
                    add(&mut f, key, &source, &s[key], unit);
                }
                if kind == "video" {
                    for side in s["side_data_list"].as_array().into_iter().flatten() {
                        add(&mut f, "rotation", &source, &side["rotation"], "degrees");
                    }
                    add(&mut f, "rotation", &source, &s["tags"]["rotate"], "degrees");
                }
            }
        }
    }
    v["canonical"] = f;
}

// The viewer may inspect the person's protected observations. Neither the
// scriptable CLI nor a content-enabled MCP caller receives private metadata.
pub(crate) fn summary(inv: &Inventory, id: i64, viewer: bool) -> Result<Option<Value>> {
    let (name, meta) = inv.indexed_path(id)?;
    let path = Path::new(&name);
    if !matches!(meta["kind"].as_str(), Some("image" | "video"))
        || policy::private_storage(path)
        || inv.is_sensitive(path, &meta)?
    {
        return Ok(None);
    }
    let mut privacy = annotations::Privacy::default();
    if let Some(root) = privacy.file_root(&inv.root.join(path))?
        && (!viewer || inv.agent || !annotations::private_store_exists(&root))
    {
        return Ok(None);
    }
    let store = inv.store_for(&mut privacy, path)?;
    if !annotations::has_table(&store, "media_observations")? {
        return Ok(None);
    }
    let Ok(stamp) = fs_scope::quick_revision(inv.root(), path) else {
        return Ok(None);
    };
    let data:Option<String>=store.query_row("SELECT json_object('properties',json_extract(observation,'$.canonical'),'capture',json_extract(observation,'$.capture_time'),'verification',json_extract(observation,'$.verification'),'reason',json_extract(observation,'$.reason')) FROM media_observations WHERE root=?1 AND file=?2 AND stamp=?3",params![inv.root_key,id,stamp],|row|row.get(0)).optional()?;
    let Some(data) = data else { return Ok(None) };
    let mut value: Value = serde_json::from_str(&data)?;
    let mut q=store.prepare("SELECT m.kind,count(*) FROM media_members m JOIN media_members peers USING(root,kind,evidence) WHERE m.root=?1 AND m.file=?2 GROUP BY m.kind HAVING count(*)>1")?;
    let mut rows = q.query(params![inv.root_key, id])?;
    while let Some(r) = rows.next()? {
        value["candidate_groups"][r.get::<_, String>(0)?] = json!(r.get::<_, i64>(1)?);
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalized_streams_and_conflicts() {
        let mut v = json!({"tags":{"ExifIFD:ExposureTime":"1/125","IFD0:Make":" Canon "},"exif":{"make":"Nikon"},"container":{"streams":[{"codec_type":"video","avg_frame_rate":"30000/1001","width":1920},{"codec_type":"audio","sample_rate":"48000"}]}});
        normalize(&mut v);
        let f = &v["canonical"];
        assert_eq!(f["make"]["conflict"], true);
        assert_eq!(f["exposure"]["value"], 0.008);
        assert_eq!(f["sample_rate"]["value"], 48000.0);
        assert_eq!(f["avg_frame_rate"]["value"], 30000.0 / 1001.0);
        assert!(number(&json!("1/0")).is_none());
    }
}
