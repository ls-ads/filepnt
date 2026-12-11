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

pub fn revision(root: &Path, path: &Path) -> Result<String> {
    let file = open(root, path)?;
    let before = file.metadata()?;
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut &file, &mut hash)?;
    let after = file.metadata()?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        bail!("file changed while computing its revision");
    }
    Ok(format!(
        "{}:{}:{}:{:?}:{}",
        before.dev(),
        before.ino(),
        before.len(),
        before.modified()?,
        hash.finalize()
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
