include!("runtime.rs");

#[path = "../src/policy/path_rules.rs"]
mod path_rules;
#[path = "../src/tui/mod.rs"]
#[allow(dead_code)]
mod tui;
use tui::Browser;

// The native viewer formats timestamps with crate::text::time.
#[path = "../src/text.rs"]
#[allow(dead_code)]
mod native_text;
pub mod text {
    pub(crate) use crate::native_text::time;
    pub use ui::text::*;
}

mod inventory {
    use serde_json::{Value, json};
    use std::path::Path;

    // Keep the native viewer's read interface. Snapshots contain metadata
    // only. Never request browser filesystem or network access.
    pub struct Inventory {
        pub root: String,
        pub files: Vec<Value>,
        pub activity: Vec<Value>,
        pub plans: Vec<Value>,
    }

    fn rows(data: &mut Value, name: &str) -> Vec<Value> {
        match data.get_mut(name).map(Value::take) {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        }
    }

    impl Inventory {
        pub fn new(mut data: Value) -> Self {
            let mut files = Vec::new();
            for mut row in rows(&mut data, "files") {
                if row.is_string() {
                    row = json!({"path":row});
                }
                let Some(path) = row["path"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let normalized = path.replace('\\', "/");
                let path = Path::new(&normalized);
                let sensitive = crate::path_rules::sensitivity(path).is_some();
                let kind = path.extension().and_then(|s| s.to_str()).unwrap_or("file");
                if !row["metadata"].is_object() {
                    row["metadata"] = json!({});
                }
                if row["metadata"]["bytes"].is_null() {
                    row["metadata"]["bytes"] = row["bytes"]
                        .as_u64()
                        .or_else(|| row["size"].as_u64())
                        .into();
                }
                if row["metadata"]["kind"].is_null() {
                    row["metadata"]["kind"] = Value::String(kind.to_ascii_lowercase());
                }
                if sensitive {
                    row["metadata"]["sensitive"] = true.into();
                }
                if row["file_id"].is_null() {
                    row["file_id"] = (files.len() + 1).into();
                }
                files.push(row);
            }
            let mut activity = rows(&mut data, "activity");
            if activity.is_empty() {
                activity.extend(files.iter().map(|file| {
                    json!({
                        "run_id":1, "actor":"browser", "kind":"import",
                        "path":file["path"], "after":file["metadata"]
                    })
                }));
            }
            Self {
                root: data["root"].as_str().unwrap_or("Local files").to_owned(),
                files,
                activity,
                plans: rows(&mut data, "plans"),
            }
        }
    }
}
