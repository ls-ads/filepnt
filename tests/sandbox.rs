//! Every filepnt a test starts runs in a sandbox: no real host program or
//! editor is on its PATH, and no home or app-data variable reaches the
//! person's own folders, so not even a mistaken test can change them.

mod common;

use std::{collections::BTreeSet, ffi::OsStr, fs, path::Path};

use common::*;

/// Names the guard below forbids in a test, spelled so this file passes it.
const PATH: &str = concat!("PA", "TH");
const OPENERS: [&str; 2] = [concat!("VIS", "UAL"), concat!("EDI", "TOR")];

const EXTENSIONS: &[&str] = &["", ".exe", ".cmd", ".bat", ".com", ".ps1"];

#[test]
fn no_test_can_reach_a_real_host_program_or_the_persons_settings() {
    let sandbox = std::env::temp_dir().join(format!("filepnt-guard-{}", std::process::id()));
    let command = filepnt_in(&sandbox);
    let envs: Vec<(&OsStr, &OsStr)> = command
        .get_envs()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
    // The environment starts empty: nothing of the person's is inherited.
    let names: BTreeSet<String> = envs
        .iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    let ours = [
        PATH,
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "FILEPNT_TEST_OS_HOME",
        OPENERS[0],
        OPENERS[1],
    ];
    for name in &names {
        assert!(
            ours.contains(&name.as_str()) || KEPT_VARIABLES.contains(&name.as_str()),
            "{name} reaches a test's filepnt"
        );
    }
    let value = |wanted: &str| {
        envs.iter()
            .find(|(name, _)| *name == OsStr::new(wanted))
            .map(|(_, value)| *value)
            .unwrap_or_else(|| panic!("{wanted} is not set"))
    };
    for name in ours.iter().filter(|name| **name != PATH) {
        assert!(Path::new(value(name)).starts_with(&sandbox), "{name}");
    }
    // PATH holds only the sandbox's stand-ins, and no host is among them.
    let path = value(PATH);
    for folder in std::env::split_paths(path) {
        assert!(folder.starts_with(&sandbox), "{folder:?} is on PATH");
        for program in HOST_PROGRAMS {
            for extension in EXTENSIONS {
                let candidate = folder.join(format!("{program}{extension}"));
                assert!(!candidate.exists(), "{candidate:?} can be found");
            }
        }
    }
    let _ = fs::remove_dir_all(&sandbox);
}

/// The part of a source file inside `mod tests { ... }`, by its braces,
/// skipping string literals and comments.
fn test_modules(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    // Line ends may be CRLF where the checkout converts them.
    while let Some(at) = text[from..].find("#[cfg(test)]") {
        if !text[from + at + "#[cfg(test)]".len()..]
            .trim_start()
            .starts_with("mod ")
        {
            from += at + 1;
            continue;
        }
        let start = from + at;
        let Some(open) = text[start..].find('{') else {
            break;
        };
        let bytes = text.as_bytes();
        let (mut depth, mut index) = (0usize, start + open);
        while index < bytes.len() {
            match bytes[index] {
                b'"' => {
                    index += 1;
                    while index < bytes.len() && bytes[index] != b'"' {
                        if bytes[index] == b'\\' {
                            index += 1;
                        }
                        index += 1;
                    }
                }
                b'/' if bytes.get(index + 1) == Some(&b'/') => {
                    while index < bytes.len() && bytes[index] != b'\n' {
                        index += 1;
                    }
                }
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        found.push(&text[start..index.min(text.len())]);
        from = index.min(text.len());
    }
    found
}

/// Every Rust file under `folder`, subfolders included.
fn rust_files(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(rust_files(&path));
        } else if path.extension() == Some(OsStr::new("rs")) {
            found.push(path);
        }
    }
    found
}

#[test]
fn every_test_starts_filepnt_through_the_sandbox() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    // Outside the shared helper no test starts a program (under any name),
    // names the binary, sets a protected variable (in any case) or one named
    // at run time, or clears the environment: those go through the helper,
    // which keeps them inside the sandbox.
    let protected: Vec<String> = PROTECTED.iter().map(|name| regex::escape(name)).collect();
    let forbidden = [
        regex::Regex::new(r"Command\s*::\s*new").unwrap(),
        regex::Regex::new(r"\bCommand\s+as\b").unwrap(),
        regex::Regex::new(concat!("CARGO_BIN_", "EXE")).unwrap(),
        regex::Regex::new(concat!(r"\bBINA", r"RY\b")).unwrap(),
        regex::Regex::new(concat!("env_", "clear")).unwrap(),
        regex::Regex::new(r"\.envs\s*\(").unwrap(),
        regex::Regex::new(r#"\.env\s*\(\s*[^"\s]"#).unwrap(),
        regex::Regex::new(&format!(r#"(?i)\.env\s*\(\s*"({})""#, protected.join("|"))).unwrap(),
        regex::Regex::new(&format!("({}|{})", OPENERS[0], OPENERS[1])).unwrap(),
    ];
    let mut checked = 0;
    for path in rust_files(&manifest.join("tests")) {
        let text = fs::read_to_string(&path).unwrap();
        if path.ends_with(Path::new("common").join("mod.rs")) {
            // The helper itself: one program start, one cleared environment,
            // and variables named at run time only where it checks them.
            let count =
                |pattern: &str| regex::Regex::new(pattern).unwrap().find_iter(&text).count();
            assert_eq!(
                count(r"Command\s*::\s*new"),
                1,
                "the helper starts a new program"
            );
            assert_eq!(count(concat!("env_", "clear")), 1, "{path:?}");
            assert_eq!(
                count(r#"\.env\s*\(\s*[^"\s]"#),
                3,
                "the helper sets a new variable"
            );
            assert_eq!(count(r"\bCommand\s+as\b"), 0, "{path:?}");
            checked += 1;
            continue;
        }
        if path.ends_with("sandbox.rs") {
            continue;
        }
        for pattern in &forbidden {
            assert!(
                !pattern.is_match(&text),
                "{path:?} matches {pattern}: {:?}",
                pattern.find(&text).map(|found| found.as_str())
            );
        }
        checked += 1;
    }
    assert!(checked >= 7, "only {checked} test files read");
    // Unit tests in the source start no program and change no variable.
    let mut modules = 0;
    for path in rust_files(&manifest.join("src")) {
        let text = fs::read_to_string(&path).unwrap();
        for module in test_modules(&text) {
            for pattern in [
                r"Command\s*::\s*new",
                r"\bCommand\s+as\b",
                r"set_var",
                r"remove_var",
                r"\.envs?\s*\(",
            ] {
                assert!(
                    !regex::Regex::new(pattern).unwrap().is_match(module),
                    "a unit test in {path:?} matches {pattern}"
                );
            }
            modules += 1;
        }
    }
    assert!(modules >= 5, "only {modules} unit test modules read");
}

/// The guard finds what it looks for, so its passing means something.
#[test]
fn the_guard_finds_a_test_module_and_its_end() {
    let text =
        "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn b() { let s = \"}\"; }\n}\nfn after() {}\n";
    let modules = test_modules(text);
    assert_eq!(modules.len(), 1);
    assert!(modules[0].contains("fn b"));
    assert!(!modules[0].contains("after"));
    let crlf = text.replace('\n', "\r\n");
    assert_eq!(test_modules(&crlf).len(), 1, "a CRLF checkout");
    assert!(protected("Path") && protected("path") && protected("UserProfile"));
    assert!(!protected("FILEPNT_HOME"));
}
