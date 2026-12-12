//! IDX-004: a scan's memory stays bounded as the folder grows. Measured on
//! Linux only, where the kernel reports a process's peak resident memory
//! (`VmHWM` in /proc/PID/status).
#![cfg(all(feature = "test-trust", target_os = "linux"))]

mod common;
use common::*;

use std::{fs, time::Duration};

/// The bound a scan of tens of thousands of files must stay under.
const BOUND_KIB: u64 = 64 * 1024;
/// How much more the peak may grow for each file added: far less than a
/// path, so memory kept per file fails the test.
const GROWTH_BYTES_PER_FILE: u64 = 96;
/// What each file holds: the scan reads it for secrets (SAFE-008).
const CONTENT: &str = "a line of ordinary text that a scan reads for secrets and lets go\n";

/// Index `folders` folders of 1,000 small files each; return the scan's
/// peak resident memory in KiB, read from the kernel while it runs.
fn peak_scan_kib(folders: usize) -> u64 {
    let fixture = Fixture::new();
    for folder in 0..folders {
        let dir = fixture.path(&format!("d{folder:03}"));
        fs::create_dir(&dir).unwrap();
        for file in 0..1000 {
            fs::write(dir.join(format!("f{file:04}.txt")), CONTENT).unwrap();
        }
    }
    let mut child = fixture
        .command()
        .args(["index", "--recursive"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let status_file = format!("/proc/{}/status", child.id());
    let mut peak = 0;
    loop {
        if let Ok(status) = fs::read_to_string(&status_file)
            && let Some(kib) = status
                .lines()
                .find_map(|line| line.strip_prefix("VmHWM:"))
                .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
        {
            peak = peak.max(kib);
        }
        if let Some(exit) = child.try_wait().unwrap() {
            assert!(exit.success(), "index failed: {exit}");
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let indexed = fixture.run("status")["files"].as_u64().unwrap();
    assert_eq!(indexed, folders as u64 * 1000);
    assert!(peak > 0, "no peak read from {status_file}");
    peak
}

#[test]
fn a_scan_keeps_memory_flat_as_the_folder_grows() {
    let small = peak_scan_kib(3);
    let large = peak_scan_kib(30);
    eprintln!("peak resident memory: 3,000 files {small} KiB, 30,000 files {large} KiB");
    assert!(
        large < BOUND_KIB,
        "a scan of 30,000 files peaked at {large} KiB, over {BOUND_KIB}"
    );
    let added = 27_000;
    assert!(
        large.saturating_sub(small) * 1024 < added * GROWTH_BYTES_PER_FILE,
        "the peak grew from {small} to {large} KiB for {added} more files, over {GROWTH_BYTES_PER_FILE} bytes a file"
    );
}
