//! A camera wall clock without an offset is never silently treated as UTC.
use serde_json::{Value, json};
use std::sync::LazyLock;
use time::{Date, Month};

static DATE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
 r"^([0-9]{4})[:-]([0-9]{2})[:-]([0-9]{2})[ T]([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.([0-9]{1,9}))?(Z|[+-][0-9]{2}:?[0-9]{2})?$"
).unwrap()
});

fn parse(raw: &str, sub: Option<&str>, zone: Option<&str>) -> Option<Value> {
    let c = DATE.captures(raw.trim())?;
    let date = Date::from_calendar_date(
        c[1].parse().ok()?,
        Month::try_from(c[2].parse::<u8>().ok()?).ok()?,
        c[3].parse().ok()?,
    )
    .ok()?;
    let fraction = c.get(7).map(|v| v.as_str()).or(sub).unwrap_or("");
    if fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let nanos = format!("{fraction:0<9}").parse().ok()?;
    let dt = date
        .with_hms_nano(
            c[4].parse().ok()?,
            c[5].parse().ok()?,
            c[6].parse().ok()?,
            nanos,
        )
        .ok()?;
    let offset = match c.get(8).map(|v| v.as_str()).or(zone) {
        None => None,
        Some("Z") => Some(0),
        Some(z) => {
            let z = z.replace(':', "");
            if z.len() != 5
                || !z.is_ascii()
                || !matches!(z.as_bytes()[0], b'+' | b'-')
                || !z[1..].bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let h = z[1..3].parse::<i32>().ok()?;
            let m = z[3..].parse::<i32>().ok()?;
            if h > 23 || m > 59 {
                return None;
            }
            Some((h * 60 + m) * if z.starts_with('-') { -1 } else { 1 })
        }
    };
    let wall_ms = (dt.assume_utc().unix_timestamp_nanos().div_euclid(1_000_000)) as i64;
    let utc_ms = offset.map(|minutes| wall_ms - i64::from(minutes) * 60_000);
    Some(
        json!({"calendar_date":date.to_string(),"local_ms":wall_ms,"utc_ms":utc_ms,"offset_minutes":offset,"fraction_digits":fraction.len()}),
    )
}

fn tag(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match &v["tags"][*k] {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

pub(crate) fn normalize(v: &mut Value) {
    let exif = &v["primary"];
    let original = exif["DateTimeOriginal"].as_str();
    let (raw, source) = if let Some(d) = original {
        (Some(d.to_owned()), "EXIF.DateTimeOriginal")
    } else if let Some(d) = tag(v, &["ExifIFD:DateTimeOriginal"]) {
        (Some(d), "ExifIFD:DateTimeOriginal")
    } else if let Some(d) = tag(v, &["Keys:CreationDate"]) {
        (Some(d), "Keys:CreationDate")
    } else if let Some(d) = v["container"]["format"]["tags"]["creation_time"].as_str() {
        (Some(d.to_owned()), "format.creation_time")
    } else if let Some(d) = tag(v, &["QuickTime:CreateDate"]) {
        (Some(d), "QuickTime:CreateDate")
    } else {
        (None, "unknown")
    };
    let device = exif["BodySerialNumber"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            tag(
                v,
                &[
                    "ExifIFD:BodySerialNumber",
                    "ExifIFD:SerialNumber",
                    "Canon:SerialNumber",
                    "Nikon:SerialNumber",
                ],
            )
        });
    let sub = exif["SubSecTimeOriginal"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| tag(v, &["ExifIFD:SubSecTimeOriginal"]));
    let offset = exif["OffsetTimeOriginal"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| tag(v, &["ExifIFD:OffsetTimeOriginal"]));
    let is_original = source.ends_with("DateTimeOriginal");
    let mut capture = raw
        .as_deref()
        .and_then(|s| {
            parse(
                s,
                if is_original { sub.as_deref() } else { None },
                if is_original { offset.as_deref() } else { None },
            )
        })
        .unwrap_or(Value::Null);
    if capture.is_object() {
        capture["source"] = json!(source);
    }
    v["capture_time"] = capture;
    v["device"] = json!(device.filter(|d| !d.is_empty() && d != "0"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offsets() {
        let local = parse("2024:02:29 23:30:00", Some("023"), None).unwrap();
        assert!(local["utc_ms"].is_null());
        assert_eq!(local["fraction_digits"], 3);
        let utc = parse("2024-03-01T04:30:00.023Z", None, None).unwrap();
        assert_eq!(
            utc["utc_ms"],
            parse("2024:02:29 23:30:00", Some("023"), Some("-05:00")).unwrap()["utc_ms"]
        );
        assert!(parse("2023:02:29 23:30:00", None, None).is_none());
        assert!(parse("2024:02:29 23:30:00", None, Some("+15:60")).is_none());
    }
}
