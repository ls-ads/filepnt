// Build from repository root with the wasm32-unknown-unknown Rust target installed.
// rustc --edition 2024 --crate-type cdylib --target wasm32-unknown-unknown -C opt-level=z -C panic=abort -C lto=yes -C strip=symbols browser/lib.rs -o filepnt.wasm
// node browser/smoke.mjs filepnt.wasm
#[path = "../src/policy/path_rules.rs"]
mod path_rules;

use std::{collections::BTreeMap, path::Path};

fn analyze(input: &str) -> String {
    let mut seen = BTreeMap::new();
    let mut total = 0;
    let mut review = 0;
    let mut findings = Vec::new();
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        total += 1;
        let number = index + 1;
        let path = line.replace('\\', "/");
        let mut issues = Vec::new();
        if path.starts_with('/')
            || path.ends_with('/')
            || path.contains(':')
            || path.chars().any(char::is_control)
            || path.split('/').any(|part| part == "..")
        {
            issues.push("expected a relative file path".to_string());
        } else {
            let name = path
                .split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/");
            if name.is_empty() || path.ends_with("/.") {
                issues.push("missing file name".to_string());
            } else {
                if let Some(reason) = path_rules::sensitivity(Path::new(&name)) {
                    issues.push(reason.replace('_', " "));
                }
                let first = seen.entry(name.to_ascii_lowercase()).or_insert(number);
                if *first != number {
                    issues.push(format!("matches line {first} ignoring ASCII case"));
                }
            }
        }
        if !issues.is_empty() {
            review += 1;
            if findings.len() < 32 {
                findings.push(format!("Line {number}  {}", issues.join(" · ")));
            }
        }
    }
    if total == 0 {
        return "Paste relative file paths, one per line.".into();
    }
    if review > findings.len() {
        findings.push(format!("… and {} more lines", review - findings.len()));
    }
    if review == 0 {
        findings.push("No matching path rules or name collisions.".into());
    }
    format!(
        "Paths checked   {total}\nReview lines    {review}\n\n{}\n\nNames only. File contents, permissions and private folder markers were not checked.",
        findings.join("\n")
    )
}

#[cfg(test)]
mod browser_tests {
    use super::*;

    #[test]
    fn sensitive_paths_and_collisions_are_not_echoed() {
        let out = analyze("src/.env.local\r\n.ssh\\config\n\nA/one.txt\na/./one.txt\n../x");
        assert!(out.contains("Paths checked   5"));
        assert!(out.contains("Review lines    4"));
        assert!(out.contains("Line 1  environment configuration"));
        assert!(out.contains("Line 2  credential or key path"));
        assert!(out.contains("Line 5  matches line 4"));
        assert!(!out.contains(".env"));
    }
}
use std::cell::RefCell;

const LIMIT: usize = 16_384;

thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

// SAFETY: This standalone Wasm module owns these four unique export names.
// All arguments are integers. Input and output stay in Rust-owned storage.
#[unsafe(no_mangle)]
pub extern "C" fn clear() {
    INPUT.with_borrow_mut(Vec::clear);
    OUTPUT.with_borrow_mut(Vec::clear);
}

// SAFETY: Unique standalone export as above. No caller pointers.
#[unsafe(no_mangle)]
pub extern "C" fn push(byte: u32) {
    INPUT.with_borrow_mut(|input| {
        if input.len() <= LIMIT {
            // One byte past the limit signals overflow without silently truncating.
            input.push(u8::try_from(byte).unwrap_or(0xff));
        }
    });
}

// SAFETY: Unique standalone export as above. No caller pointers.
#[unsafe(no_mangle)]
pub extern "C" fn run() -> u32 {
    let result = INPUT.with_borrow(|bytes| {
        if bytes.len() > LIMIT {
            return "Keep the input to 16,384 UTF-8 bytes or fewer.".to_owned();
        }
        match std::str::from_utf8(bytes) {
            Ok(input) => analyze(input),
            Err(_) => "Input must be valid UTF-8.".to_owned(),
        }
    });
    let len = result.len();
    OUTPUT.with_borrow_mut(|bytes| *bytes = result.into_bytes());
    len as u32
}

// SAFETY: Unique standalone export as above. Indexing is bounds checked.
#[unsafe(no_mangle)]
pub extern "C" fn get(index: u32) -> u32 {
    OUTPUT.with_borrow(|bytes| bytes.get(index as usize).copied().unwrap_or(0).into())
}
