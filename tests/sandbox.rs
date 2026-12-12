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

#[test]
fn every_test_starts_filepnt_through_the_sandbox() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    // Outside the shared helper no test starts a program, names the binary,
    // sets PATH or an editor, or clears the environment: those go through
    // the helper, which keeps them inside the sandbox.
    let forbidden = [
        concat!("Command", "::new"),
        concat!("CARGO_BIN_", "EXE_filepnt"),
        concat!("BINA", "RY"),
        concat!("\"PA", "TH\""),
        concat!("VIS", "UAL"),
        concat!("EDI", "TOR"),
        concat!("env_", "clear"),
    ];
    let mut checked = 0;
    for entry in fs::read_dir(&tests).unwrap() {
        let path = entry.unwrap().path();
        if path.extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for pattern in forbidden {
            assert!(!text.contains(pattern), "{path:?} uses {pattern}");
        }
        checked += 1;
    }
    assert!(checked >= 6, "only {checked} test files read");
}
