//! Text output for people (convention 6.1): the same result `--json` prints,
//! laid out as labelled lines and aligned tables, never coloured. Times are
//! shown in UTC as `YYYY-MM-DD HH:MM:SS` (convention 6.5).

use serde_json::Value;

/// Fields meant for agents only.
const HIDDEN: &[&str] = &["data_note"];
/// Widest a table cell may be before it is shortened.
const CELL: usize = 60;

pub(crate) fn render(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Object(_) => object(value, 0, &mut out),
        Value::Array(items) => table(items, 0, &mut out),
        other => {
            out.push_str(&scalar(other));
            out.push('\n');
        }
    }
    out
}

/// Ids first, then what a person recognises a row by, then the rest.
fn rank(key: &str) -> u8 {
    match key {
        _ if key.ends_with("_id") => 0,
        "name" | "path" | "status" => 1,
        _ => 2,
    }
}

fn object(value: &Value, indent: usize, out: &mut String) {
    let Some(map) = value.as_object() else { return };
    let pad = " ".repeat(indent);
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    entries.sort_by_key(|(key, _)| rank(key));
    for (key, item) in entries {
        if item.is_null() || HIDDEN.contains(&key.as_str()) {
            continue;
        }
        let label = key.replace('_', " ");
        match item {
            Value::Object(inner) if inner.is_empty() => {}
            Value::Object(_) => {
                out.push_str(&format!("{pad}{label}:\n"));
                object(item, indent + 2, out);
            }
            Value::Array(items) if items.iter().any(Value::is_object) => {
                out.push_str(&format!("{pad}{label}:\n"));
                table(items, indent + 2, out);
            }
            Value::Array(items) if items.is_empty() => {
                out.push_str(&format!("{pad}{label}: none\n"));
            }
            _ => out.push_str(&format!("{pad}{label}: {}\n", scalar(item))),
        }
    }
}

/// Rows of objects as an aligned table; columns are the fields any row has.
fn table(items: &[Value], indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    let mut columns: Vec<&str> = Vec::new();
    for item in items {
        for (key, value) in item.as_object().into_iter().flatten() {
            if !value.is_null()
                && !HIDDEN.contains(&key.as_str())
                && !columns.contains(&key.as_str())
            {
                columns.push(key);
            }
        }
    }
    columns.sort_by_key(|column| rank(column));
    if columns.is_empty() {
        for item in items {
            out.push_str(&format!("{pad}{}\n", scalar(item)));
        }
        return;
    }
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| columns.iter().map(|column| cell(&item[*column])).collect())
        .collect();
    let headers: Vec<String> = columns
        .iter()
        .map(|column| column.replace('_', " "))
        .collect();
    let widths: Vec<usize> = (0..columns.len())
        .map(|index| {
            rows.iter()
                .map(|row| row[index].chars().count())
                .chain([headers[index].chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |cells: &[String]| {
        let joined = cells
            .iter()
            .zip(&widths)
            .map(|(text, width)| format!("{text:<width$}"))
            .collect::<Vec<_>>()
            .join("  ");
        format!("{pad}{}\n", joined.trim_end())
    };
    out.push_str(&line(&headers));
    for row in &rows {
        out.push_str(&line(row));
    }
}

fn cell(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::Object(_) => value.to_string(),
        Value::Array(items)
            if items
                .iter()
                .all(|item| !item.is_object() && !item.is_array()) =>
        {
            items.iter().map(scalar).collect::<Vec<_>>().join(", ")
        }
        Value::Array(_) => value.to_string(),
        other => scalar(other),
    };
    let text = text.replace(['\n', '\r', '\t'], " ");
    if text.chars().count() > CELL {
        format!("{}…", text.chars().take(CELL - 1).collect::<String>())
    } else {
        text
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => time(text).unwrap_or_else(|| text.clone()),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        Value::Array(items) => items.iter().map(scalar).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `2026-12-11T21:16:32Z` shown as `2026-12-11 21:16:32`.
pub(crate) fn time(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let digits =
        |range: std::ops::Range<usize>| range.into_iter().all(|i| bytes[i].is_ascii_digit());
    (bytes.len() == 20
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
        && bytes[19] == b'Z')
        .then(|| format!("{} {}", &text[..10], &text[11..19]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn objects_tables_and_times_render_as_text() {
        let text = super::render(&json!({
            "files": [{"file_id": 1, "path": "a.txt", "sensitive": false},
                      {"file_id": 12, "path": "b/c.txt", "tags": ["x", "y"]}],
            "last_scan": {"run_id": 3, "time": "2026-12-11T21:16:32Z"},
            "next_cursor": null,
            "data_note": "for agents"
        }));
        assert_eq!(
            text,
            "files:\n  file id  path     sensitive  tags\n  1        a.txt    no\n  12       b/c.txt             x, y\nlast scan:\n  run id: 3\n  time: 2026-12-11 21:16:32\n"
        );
    }
}
