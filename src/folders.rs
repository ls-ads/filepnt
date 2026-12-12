//! Where filepnt keeps its own files (convention 10): config in the per-user
//! config folder, the inventory database in the per-user data folder, both
//! lower case. `FILEPNT_HOME` puts both in one folder, and environment
//! variables such as `APPDATA` or `XDG_CONFIG_HOME` move them, but trust is
//! taken only from the folders the operating system reports (convention 8.9).

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

const NAME: &str = "filepnt";

fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn home() -> Result<PathBuf> {
    absolute_env("HOME").context("set HOME to locate filepnt's per-user folders")
}

fn relocated() -> Option<PathBuf> {
    if let Some(home) = unit_test_home() {
        return Some(home);
    }
    absolute_env("FILEPNT_HOME")
}

/// In unit tests every per-user folder, the operating system's included, is
/// one of this test process's own, whatever the environment says: no unit
/// test reads or changes the person's settings, allowances or data
/// (CORE-003).
#[cfg(test)]
pub(crate) fn unit_test_home() -> Option<PathBuf> {
    Some(env::temp_dir().join(format!("filepnt-unit-{}", std::process::id())))
}

/// Outside unit tests there is no such folder, and its name is not in the
/// program at all.
#[cfg(not(test))]
pub(crate) fn unit_test_home() -> Option<PathBuf> {
    None
}

/// Per-user config folder, honouring `FILEPNT_HOME` and environment overrides.
pub(crate) fn config_dir() -> Result<PathBuf> {
    let directory = match relocated() {
        Some(home) => home,
        None if cfg!(windows) => absolute_env("APPDATA")
            .context("set APPDATA to locate filepnt's per-user config")?
            .join(NAME),
        None if cfg!(target_os = "macos") => home()?.join("Library/Application Support").join(NAME),
        None => absolute_env("XDG_CONFIG_HOME")
            .map_or_else(|| home().map(|home| home.join(".config")), Ok)?
            .join(NAME),
    };
    let directory = if relocated().is_some() {
        directory
    } else {
        settle(directory, Some(RUN_INDEX_FIRST))?
    };
    if !is_read_only() {
        fs::create_dir_all(&directory).context("create the per-user filepnt config folder")?;
    }
    Ok(directory)
}

/// Set when the person runs a command that changes something at a
/// terminal: only then is a folder an earlier version named `Filepnt`
/// renamed (A17). Serving MCP or running a read leaves it as it is.
static MIGRATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn allow_migration() {
    MIGRATE.store(true, std::sync::atomic::Ordering::SeqCst);
    // Both folders at once, whether or not this command uses them; one
    // that cannot be located is left for the command to report.
    let _ = config_dir();
    let _ = data_dir();
}

fn may_migrate() -> bool {
    MIGRATE.load(std::sync::atomic::Ordering::SeqCst) && !is_read_only()
}

/// Where a per-user folder is, given the name an earlier version used. When
/// only `Filepnt` is there, the person's command renames it; anything else
/// uses it where it is, except serving MCP when `refusal` is given.
fn settle(directory: PathBuf, refusal: Option<&str>) -> Result<PathBuf> {
    if !only_earlier_name(&directory) {
        return Ok(directory);
    }
    if may_migrate() {
        lower_case(&directory);
        return Ok(directory);
    }
    if let Some(refusal) = refusal
        && is_read_only()
    {
        bail!("{refusal}");
    }
    Ok(directory
        .parent()
        .map_or(directory.clone(), |parent| parent.join("Filepnt")))
}

/// Whether the folder's parent holds `Filepnt` and not `filepnt`, as the
/// names are listed, so a case-insensitive file system answers too.
fn only_earlier_name(directory: &Path) -> bool {
    let Some(entries) = directory
        .parent()
        .and_then(|parent| fs::read_dir(parent).ok())
    else {
        return false;
    };
    let names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    !names.iter().any(|name| name == NAME) && names.iter().any(|name| name == "Filepnt")
}

/// Set when serving MCP: starting the server renames, migrates and creates
/// nothing of the person's, beyond the data folder it cannot work without.
static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn read_only() {
    READ_ONLY.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn is_read_only() -> bool {
    READ_ONLY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Per-user data folder, honouring `FILEPNT_HOME` and environment overrides.
/// The one sentence an agent gets wherever the person's first command must
/// come first: a folder never indexed, an inventory or folders an earlier
/// filepnt made (MCP-002).
pub(crate) const RUN_INDEX_FIRST: &str =
    "filepnt cannot serve this folder yet; run `filepnt index` first";

pub(crate) fn data_dir() -> Result<PathBuf> {
    let directory = match relocated() {
        Some(home) => home,
        None if cfg!(windows) => absolute_env("LOCALAPPDATA")
            .context("set LOCALAPPDATA to locate filepnt's per-user data")?
            .join(NAME),
        None if cfg!(target_os = "macos") => home()?.join("Library/Application Support").join(NAME),
        None => absolute_env("XDG_DATA_HOME")
            .map_or_else(|| home().map(|home| home.join(".local/share")), Ok)?
            .join(NAME),
    };
    // Serving MCP uses a data folder an earlier version named `Filepnt`
    // where it is; the person's command renames it.
    let directory = if relocated().is_some() {
        directory
    } else {
        settle(directory, None)?
    };
    // Starting the MCP server creates nothing of the person's (A17).
    if !is_read_only() {
        fs::create_dir_all(&directory).context("create the per-user filepnt data folder")?;
    }
    Ok(directory)
}

/// Rename a `Filepnt` folder left by earlier versions to `filepnt`.
fn lower_case(directory: &Path) {
    let Some(parent) = directory.parent() else {
        return;
    };
    // Two steps, so a case-insensitive file system sees a real rename.
    let step = parent.join("filepnt-renaming");
    if fs::rename(parent.join("Filepnt"), &step).is_ok() && fs::rename(&step, directory).is_err() {
        let _ = fs::rename(&step, parent.join("Filepnt"));
    }
}

/// The config folder the operating system reports, ignoring every
/// environment variable. Trust is honoured only from here.
pub(crate) fn os_config_dir() -> Result<PathBuf> {
    if let Some(home) = unit_test_home() {
        return Ok(home.join("os").join("config").join(NAME));
    }
    #[cfg(all(feature = "test-trust", debug_assertions))]
    if let Some(home) = absolute_env("FILEPNT_TEST_OS_HOME") {
        return Ok(home.join("config").join(NAME));
    }
    #[cfg(windows)]
    {
        Ok(known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_RoamingAppData)?.join(NAME))
    }
    #[cfg(unix)]
    {
        Ok(if cfg!(target_os = "macos") {
            account_home()?
                .join("Library/Application Support")
                .join(NAME)
        } else {
            account_home()?.join(".config").join(NAME)
        })
    }
}

/// The data folder the operating system reports, ignoring every
/// environment variable.
pub(crate) fn os_data_dir() -> Result<PathBuf> {
    if let Some(home) = unit_test_home() {
        return Ok(home.join("os").join("data").join(NAME));
    }
    #[cfg(all(feature = "test-trust", debug_assertions))]
    if let Some(home) = absolute_env("FILEPNT_TEST_OS_HOME") {
        return Ok(home.join("data").join(NAME));
    }
    #[cfg(windows)]
    {
        Ok(known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)?.join(NAME))
    }
    #[cfg(unix)]
    {
        Ok(if cfg!(target_os = "macos") {
            account_home()?
                .join("Library/Application Support")
                .join(NAME)
        } else {
            account_home()?.join(".local/share").join(NAME)
        })
    }
}

/// Whether `directory` is the operating system's own folder `os`.
pub(crate) fn same_folder(directory: &Path, os: &Path) -> bool {
    match (directory.canonicalize(), os.canonicalize()) {
        (Ok(directory), Ok(os)) => directory == os,
        _ => false,
    }
}

#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    let mut raw = std::ptr::null_mut();
    // The out pointer is valid; the returned buffer is freed below.
    let status = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) };
    if status != 0 || raw.is_null() {
        bail!("cannot locate the per-user application data folder");
    }
    // SHGetKnownFolderPath returns a NUL-terminated wide string.
    let path = unsafe {
        let length = (0..).take_while(|&i| *raw.add(i) != 0).count();
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, length));
        CoTaskMemFree(raw.cast());
        path
    };
    Ok(PathBuf::from(path))
}

#[cfg(unix)]
fn account_home() -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = vec![0u8; 16 * 1024];
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    // Buffers outlive the call and getuid has no preconditions.
    let status = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() || entry.pw_dir.is_null() {
        bail!("cannot locate the home directory");
    }
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    Ok(Path::new(std::ffi::OsStr::from_bytes(home.to_bytes())).to_owned())
}
