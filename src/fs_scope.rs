use std::{
    ffi::OsStr,
    io,
    path::{Component, Path},
};

use anyhow::{Context, Result, bail};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, File},
};

use crate::policy;

pub fn parent(root: &Path, path: &Path, create: bool) -> Result<Dir> {
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        bail!("expected a root-relative path");
    }
    let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
    for part in path.parent().context("expected a file path")?.components() {
        let name = Path::new(part.as_os_str());
        dir = match dir.open_dir_nofollow(name) {
            Err(err) if create && err.kind() == io::ErrorKind::NotFound => {
                match dir.create_dir(name) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err.into()),
                }
                dir.open_dir_nofollow(name)?
            }
            result => result?,
        };
    }
    Ok(dir)
}

pub fn filename(path: &Path) -> Result<&OsStr> {
    path.file_name().context("expected a filename")
}

pub fn open(root: &Path, path: &Path) -> Result<File> {
    Ok(policy::open_regular(
        &parent(root, path, false)?,
        Path::new(filename(path)?),
    )?)
}

/// Seconds and nanoseconds since the Unix epoch, stable across Rust versions.
fn stamp(time: std::time::SystemTime) -> String {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => format!("{}.{:09}", since.as_secs(), since.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            format!("-{}.{:09}", before.as_secs(), before.subsec_nanos())
        }
    }
}

fn identity(metadata: &cap_std::fs::Metadata) -> Result<String> {
    Ok(format!(
        "{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        stamp(metadata.modified()?.into_std())
    ))
}

/// Cheap revision for moves: file identity, size and modification time.
pub fn quick_revision(root: &Path, path: &Path) -> Result<String> {
    identity(&open(root, path)?.metadata()?)
}

/// A quick hash of a file `len` bytes long: BLAKE3 of its length, its first
/// 64 KiB and its last 64 KiB, so a change in place at either end shows
/// without reading the whole file (JOB-002).
pub fn quick_hash(root: &Path, path: &Path, len: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    const PART: u64 = 64 * 1024;
    let mut file = open(root, path)?;
    let mut hash = blake3::Hasher::new();
    hash.update(&len.to_le_bytes());
    std::io::copy(&mut (&mut file).take(PART), &mut hash)?;
    if len > 2 * PART {
        file.seek(SeekFrom::Start(len - PART))?;
        std::io::copy(&mut (&mut file).take(PART), &mut hash)?;
    } else if len > PART {
        std::io::copy(&mut file, &mut hash)?;
    }
    Ok(hash.finalize().to_hex()[..32].to_owned())
}

/// Content revision: quick revision plus a BLAKE3 digest of the bytes.
pub fn revision(root: &Path, path: &Path) -> Result<String> {
    let file = open(root, path)?;
    let before = file.metadata()?;
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut &file, &mut hash)?;
    finish(before, file.metadata()?, hash.finalize())
}

/// Read a file once and return its bytes with the content revision, or `None`
/// when it exceeds `max` bytes.
pub fn read_with_revision(root: &Path, path: &Path, max: u64) -> Result<Option<(Vec<u8>, String)>> {
    use std::io::Read;
    let file = open(root, path)?;
    let before = file.metadata()?;
    if before.len() > max {
        return Ok(None);
    }
    let mut data = Vec::new();
    (&file).take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Ok(None);
    }
    let revision = finish(before, file.metadata()?, blake3::hash(&data))?;
    Ok(Some((data, revision)))
}

fn finish(
    before: cap_std::fs::Metadata,
    after: cap_std::fs::Metadata,
    hash: blake3::Hash,
) -> Result<String> {
    if before.len() != after.len() || before.modified()? != after.modified()? {
        bail!("file changed while computing its revision");
    }
    Ok(format!("{}:{}", identity(&before)?, hash.to_hex()))
}

/// Convert a revision written by earlier versions, which embedded the
/// platform debug format of `SystemTime`, into the stable format.
pub fn upgrade_revision(old: &str) -> Option<String> {
    let start = old.find("SystemTime {")?;
    let end = old[start..].find('}')? + start;
    let (prefix, debug, suffix) = (&old[..start], &old[start..=end], &old[end + 1..]);
    let number = |key: &str| -> Option<i128> {
        let rest = &debug[debug.find(key)? + key.len()..];
        let digits: String = rest
            .trim_start_matches([':', ' '])
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        digits.parse().ok()
    };
    let nanos = if let Some(intervals) = number("intervals") {
        (intervals - 116_444_736_000_000_000) * 100
    } else {
        number("tv_sec")? * 1_000_000_000 + number("tv_nsec")?
    };
    let sign = if nanos < 0 { "-" } else { "" };
    let nanos = nanos.unsigned_abs();
    Some(format!(
        "{prefix}{sign}{}.{:09}{suffix}",
        nanos / 1_000_000_000,
        nanos % 1_000_000_000
    ))
}

pub fn exists(root: &Path, path: &Path) -> Result<bool> {
    let name = filename(path)?;
    let result = parent(root, path, false).and_then(|parent| Ok(parent.symlink_metadata(name)?));
    match result {
        Ok(_) => Ok(true),
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|err| err.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

pub fn rename(root: &Path, source: &Path, target: &Path) -> Result<()> {
    let source_dir = parent(root, source, false)?;
    let target_dir = parent(root, target, true)?;
    let source_name = filename(source)?;
    let target_name = filename(target)?;
    #[cfg(target_os = "linux")]
    rustix::fs::renameat_with(
        &source_dir,
        source_name,
        &target_dir,
        target_name,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    #[cfg(target_os = "macos")]
    {
        use std::{
            ffi::CString,
            os::{fd::AsRawFd, unix::ffi::OsStrExt},
        };
        let source_name = CString::new(source_name.as_bytes())?;
        let target_name = CString::new(target_name.as_bytes())?;
        // Both strings are NUL terminated and both directory handles remain live.
        let result = unsafe {
            libc::renameatx_np(
                source_dir.as_raw_fd(),
                source_name.as_ptr(),
                target_dir.as_raw_fd(),
                target_name.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let (source_dir, target_dir) = (source_dir.into_std_file(), target_dir.into_std_file());
        let source = root
            .join(source)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let target = root
            .join(target)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let _ = (source_name, target_name);
        // The NUL-terminated paths and pinned directory handles live through the call.
        let result = unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) };
        drop((source_dir, target_dir));
        if result == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}
