use std::{
    collections::BTreeSet,
    fs::Metadata,
    io::{self, BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

const MAX_ENV_BYTES: u64 = 256 * 1024;

pub fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub(crate) const PRIVATE_DIR: &str = ".filepnt-private";

pub(crate) fn private_storage(path: &Path) -> bool {
    path.ancestors().any(|part| name(part) == PRIVATE_DIR)
}

pub(crate) fn mark_private(root: &Path) -> Result<serde_json::Value> {
    let root = root.canonicalize().context("resolve folder to mark")?;
    if !root.is_dir() || private_storage(&root) {
        bail!("select an existing directory outside private result storage");
    }
    let marker = root.join(PRIVATE_DIR);
    match std::fs::create_dir(&marker) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).context("create private marker"),
    }
    let metadata = std::fs::symlink_metadata(&marker).context("inspect private marker")?;
    if !metadata.is_dir() || linked(&metadata) {
        bail!("private marker must be a regular directory");
    }
    Ok(serde_json::json!({"status":"private"}))
}

/// Whether `directory` itself holds a private marker.
pub(crate) fn has_marker(directory: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(directory.join(PRIVATE_DIR)) {
        Ok(metadata) if metadata.is_dir() && !linked(&metadata) => Ok(true),
        Ok(_) => bail!("private marker must be a regular directory"),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).context("inspect private marker"),
    }
}

pub(crate) fn private_root(directory: &Path) -> Result<Option<PathBuf>> {
    for ancestor in directory.ancestors() {
        if has_marker(ancestor)? {
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

/// Whether the person is at a terminal to type an answer. In a test build
/// `FILEPNT_TEST_TYPED` stands one in, the typed line piped on stdin (test
/// seam; a release build cannot carry it, CORE-003).
pub(crate) fn typing_terminal() -> bool {
    use std::io::IsTerminal;
    #[cfg(all(feature = "test-trust", debug_assertions))]
    if std::env::var_os("FILEPNT_TEST_TYPED").is_some() {
        return true;
    }
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Ask the person at the keyboard to confirm a change that widens what can
/// read private documents. Agents and harnesses have no terminal, so they
/// cannot grant this themselves.
pub(crate) fn confirm(action: &str, expected: &str) -> Result<()> {
    use std::io::Write;
    if !typing_terminal() {
        bail!("{action} must be confirmed in an interactive terminal; run this command yourself");
    }
    eprint!("{action}\nType {expected} to confirm: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != expected {
        bail!("not confirmed");
    }
    Ok(())
}

pub(crate) fn check_config_path(path: &Path) -> Result<()> {
    let path = path.canonicalize().context("resolve configuration path")?;
    let parent = path.parent().context("expected a configuration file")?;
    if private_storage(&path) || private_root(parent)?.is_some() {
        bail!("private documents cannot be used as configuration files");
    }
    Ok(())
}

pub fn excluded(path: &Path, metadata: &Metadata) -> bool {
    linked(metadata)
        || name(path) == ".git"
        || name(path) == PRIVATE_DIR
        || (metadata.is_dir() && (excluded_directory(path) || path.join("pyvenv.cfg").is_file()))
}

/// Directories that only ever hold tool output or environments.
const TOOL_DIRECTORIES: &[&str] = &[
    ".venv",
    "venv",
    "virtualenv",
    ".tox",
    ".nox",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "node_modules",
    "bower_components",
    ".pnpm-store",
    ".next",
    ".nuxt",
    ".gradle",
    ".dart_tool",
    ".pub-cache",
    ".build",
    ".bundle",
    ".git",
];

/// Common names that are build output inside a project but can be ordinary
/// folders elsewhere (a "Build" folder of photos, say).
const OUTPUT_DIRECTORIES: &[&str] = &[
    "target", "dist", "build", "obj", "vendor", "pods", "carthage",
];

/// Files that mark the folder beside an output directory as a project.
const PROJECT_MARKERS: &[&str] = &[
    "cargo.toml",
    "package.json",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "go.mod",
    "composer.json",
    "gemfile",
    "podfile",
    "cartfile",
    "makefile",
    "cmakelists.txt",
    "package.swift",
    "meson.build",
];

const PROJECT_EXTENSIONS: &[&str] = &[".csproj", ".fsproj", ".vbproj", ".vcxproj", ".sln"];

fn excluded_directory(path: &Path) -> bool {
    let name = name(path);
    TOOL_DIRECTORIES.contains(&name.as_str())
        || (OUTPUT_DIRECTORIES.contains(&name.as_str()) && in_project(path))
}

/// Whether a directory sits beside a project marker or inside a Git checkout.
fn in_project(directory: &Path) -> bool {
    let Some(parent) = directory.parent() else {
        return false;
    };
    let marked = std::fs::read_dir(parent).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let file = entry.file_name().to_string_lossy().to_ascii_lowercase();
            PROJECT_MARKERS.contains(&file.as_str())
                || PROJECT_EXTENSIONS
                    .iter()
                    .any(|suffix| file.ends_with(suffix))
        })
    });
    marked
        || parent
            .ancestors()
            .any(|ancestor| ancestor.join(".git").exists())
}

pub fn target_excluded(root: &Path, target: &Path) -> Result<bool> {
    if name(target) == ".git" || sensitivity(target).is_some() || private_storage(target) {
        return Ok(true);
    }
    let mut rules = inherited_rules(root)?;
    let mut current = root.to_owned();
    let mut components = target.components().peekable();
    while let Some(Component::Normal(part)) = components.next() {
        rules.extend(gitignore(&current)?);
        current.push(part);
        let directory = components.peek().is_some();
        let decision = rules
            .iter()
            .rev()
            .map(|rules| rules.matched(&current, directory))
            .find(|rule| !rule.is_none());
        if decision.is_some_and(|rule| rule.is_ignore())
            || (directory && (excluded_directory(&current) || current.join("pyvenv.cfg").is_file()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn inherited_rules(root: &Path) -> Result<Vec<Gitignore>> {
    if root.join(".git").exists() {
        return Ok(Vec::new());
    }
    let mut ancestors = Vec::new();
    for ancestor in root.ancestors().skip(1) {
        ancestors.push(ancestor);
        if ancestor.join(".git").exists() {
            let mut rules = Vec::new();
            for directory in ancestors.into_iter().rev() {
                rules.extend(gitignore(directory)?);
            }
            return Ok(rules);
        }
    }
    Ok(Vec::new())
}

fn matches_suffix(path: &Path, parts: &[&str]) -> bool {
    path.components()
        .rev()
        .zip(parts.iter().rev())
        .all(|(component, part)| component.as_os_str().eq_ignore_ascii_case(part))
        && path.components().count() >= parts.len()
}

fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn dotenv(path: &Path) -> bool {
    let name = name(path);
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env")
}

pub fn sensitivity(path: &Path) -> Option<&'static str> {
    let filename = name(path);
    if dotenv(path) || filename == ".envrc" {
        return Some("environment_configuration");
    }
    if matches!(
        filename.as_str(),
        ".netrc"
            | "_netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | "credentials.json"
            | "credentials.yml"
            | "credentials.yaml"
            | "secrets.json"
            | "secrets.yml"
            | "secrets.yaml"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | ".htpasswd"
            | "wallet.dat"
    ) || [
        ".key",
        ".pem",
        ".pfx",
        ".p12",
        ".p8",
        ".ppk",
        ".ovpn",
        ".kdbx",
        ".keystore",
        ".jks",
        ".tfstate",
        ".tfstate.backup",
    ]
    .iter()
    .any(|suffix| filename.ends_with(suffix))
        || (filename.starts_with("service-account") && filename.ends_with(".json"))
        || path.components().any(|part| {
            [".ssh", ".aws", ".gnupg", ".kube"]
                .iter()
                .any(|directory| part.as_os_str().eq_ignore_ascii_case(directory))
        })
        || matches_suffix(path, &[".docker", "config.json"])
    {
        return Some("credential_or_key_path");
    }
    None
}

pub(crate) fn open_regular(dir: &Dir, filename: &Path) -> io::Result<File> {
    let metadata = dir.symlink_metadata(filename)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = dir.open_with(filename, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    Ok(file)
}

pub fn gitignore(directory: &Path) -> Result<Option<Gitignore>> {
    let path = directory.join(".gitignore");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !linked(&metadata) && metadata.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    }
    let dir = Dir::open_ambient_dir(directory, ambient_authority())?;
    let file = open_regular(&dir, Path::new(".gitignore"))
        .with_context(|| format!("open {}", path.display()))?;
    let mut builder = GitignoreBuilder::new(directory);
    builder.case_insensitive(cfg!(windows))?;
    for line in BufReader::new(file).lines() {
        let line = line.with_context(|| format!("read {}", path.display()))?;
        // A malformed rule can include private text. Keep it out of the ledger.
        builder
            .add_line(None, line.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow::anyhow!("invalid rule in {}", path.display()))?;
    }
    Ok(Some(builder.build().map_err(|_| {
        anyhow::anyhow!("invalid rules in {}", path.display())
    })?))
}

pub fn env_names(root: &Path, path: &Path) -> Result<serde_json::Value> {
    if !dotenv(path)
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        bail!("select a root-relative .env file");
    }
    let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let parent = path.parent().context("expected a file path")?;
    if private_storage(path) || private_root(&root.join(parent))?.is_some() {
        bail!("private paths cannot be inspected through env-names");
    }
    for part in parent.components() {
        dir = dir
            .open_dir_nofollow(Path::new(part.as_os_str()))
            .context("open environment file directory")?;
    }
    let filename = Path::new(
        path.file_name()
            .context("expected an environment filename")?,
    );
    // A model profile's key file is not inspected, and no profile's key
    // variable is named, whichever file holds it (A14).
    let profiles = crate::config::load()?;
    let target = std::fs::canonicalize(root.join(path)).ok();
    if profiles.models.iter().any(|model| {
        model
            .env_file
            .as_deref()
            .is_some_and(|file| target.is_some() && std::fs::canonicalize(file).ok() == target)
    }) {
        bail!("this file holds a model profile's key, so env-names does not inspect it");
    }
    let file = open_regular(&dir, filename).context("open environment file")?;
    let mut text = String::new();
    file.take(MAX_ENV_BYTES + 1)
        .read_to_string(&mut text)
        .context("read environment file as UTF-8")?;
    if text.len() as u64 > MAX_ENV_BYTES {
        bail!("environment file exceeds the inspection size limit");
    }
    let mut names = variable_names(&text)?;
    names.retain(|name| {
        !profiles
            .models
            .iter()
            .any(|model| model.key_env.as_deref() == Some(*name))
    });
    Ok(
        serde_json::json!({"sensitive": true, "sensitivity_reason": "environment_configuration", "names": names}),
    )
}

fn variable_names(text: &str) -> Result<BTreeSet<&str>> {
    let mut names = BTreeSet::new();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    while let Some(line) = lines.next() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = match line.strip_prefix("export") {
            Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
            _ => line,
        };
        let (key, value) = line
            .split_once('=')
            .context("unsupported environment assignment")?;
        let key = key.trim_end();
        let mut chars = key.bytes();
        if !chars
            .next()
            .is_some_and(|ch| ch == b'_' || ch.is_ascii_alphabetic())
            || !chars.all(|ch| ch == b'_' || ch.is_ascii_alphanumeric())
        {
            bail!("invalid environment variable name");
        }

        let value = value.trim_start();
        if let Some(quote @ (b'\'' | b'"')) = value.as_bytes().first().copied() {
            let mut rest = &value[1..];
            loop {
                if let Some(end) = closing_quote(rest.as_bytes(), quote) {
                    let tail = rest[end + 1..].trim_start();
                    if !tail.is_empty() && !tail.starts_with('#') {
                        bail!("unsupported text after quoted environment value");
                    }
                    break;
                }
                rest = lines
                    .next()
                    .context("unterminated quoted environment value")?;
            }
        } else if value.contains(['\'', '"', '`']) || value.contains("$(") || value.ends_with('\\')
        {
            // Reject ambiguous syntax so continuation lines cannot become names.
            bail!("unsupported unquoted environment value; use a quoted assignment");
        }
        names.insert(key);
    }
    Ok(names)
}

fn closing_quote(bytes: &[u8], quote: u8) -> Option<usize> {
    let mut escaped = false;
    for (offset, &byte) in bytes.iter().enumerate() {
        if byte == quote && !escaped {
            return Some(offset);
        }
        escaped = !escaped && byte == b'\\';
    }
    None
}
