//! Per-user configuration (convention 4 and 10): model profiles, converters
//! and the folders on which an agent's granted powers take effect, in one INI
//! file a person can read and edit, outside any project.
//!
//! ```ini
//! [model local]
//! endpoint = http://127.0.0.1:8000/v1
//! model = MODEL_ID
//! key_env = MODEL_API_KEY
//! private = no
//!
//! [converter pdftotext]
//! path = C:\Program Files\poppler\bin\pdftotext.exe
//!
//! [folder C:/Users/me/Documents]
//! allow = content
//! deny = apply
//! budget_tokens = 50000
//! ```
//!
//! Anything that grants trust (a private profile, a converter, a folder
//! allowance) is honoured only from the file in the folder the operating
//! system reports, never from one `FILEPNT_HOME` or an environment variable
//! points at (convention 8.9), and is added only after the person types its
//! name on a terminal (convention 8.7).

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{folders, models, policy};

const FILE: &str = "config.ini";
const LEGACY_REGISTRY: &str = "models.sqlite3";

/// Powers on for every agent unless the person denies them, at launch with
/// `--deny-NAME` or for a folder with `deny = NAME` (convention A20). `spend`
/// is a registered model's run, the power `--allow-annotate` names.
pub(crate) const DEFAULT_ON: &[&str] = &["apply", "prune", "schedule", "spend"];

/// Powers an MCP server can be granted (convention 8), named as in
/// `--allow-NAME`. Those not on by default need the per-user half
/// (convention 8.3).
pub(crate) const POWERS: &[&str] = &[
    "content",
    "annotate",
    "env-names",
    "prune",
    "vision",
    "apply",
    "schedule",
];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Model {
    pub name: String,
    pub endpoint: String,
    pub model_id: String,
    pub key_env: Option<String>,
    pub modelpnt_key: bool,
    pub env_file: Option<String>,
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Converter {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Folder {
    /// Absolute, forward slashes, no `\\?\` prefix.
    pub folder: String,
    pub allow: Vec<String>,
    /// Default-on powers the person turned off for this folder (A20).
    pub deny: Vec<String>,
    /// The most tokens one agent's model run may use here, a ceiling no
    /// agent can raise (A20).
    pub budget_tokens: Option<u64>,
}

/// A denied power by its one name: `annotate` and `spend` are the same.
fn deny_name(power: &str) -> Option<&'static str> {
    let power = power.trim().trim_start_matches("--deny-");
    let power = if power == "annotate" { "spend" } else { power };
    DEFAULT_ON.iter().copied().find(|known| *known == power)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Config {
    pub models: Vec<Model>,
    pub converters: Vec<Converter>,
    pub folders: Vec<Folder>,
}

pub(crate) fn path() -> Result<PathBuf> {
    Ok(folders::config_dir()?.join(FILE))
}

/// Whether the file in use is the one in the operating system's own folder.
pub(crate) fn trusted() -> Result<bool> {
    Ok(folders::same_folder(
        &folders::config_dir()?,
        &folders::os_config_dir()?,
    ))
}

/// A folder as the file names it.
pub(crate) fn folder_key(folder: &Path) -> String {
    let full = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let text = full.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/").unwrap_or(&text).to_owned()
}

fn same_key(a: &str, b: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

impl Config {
    pub(crate) fn model(&self, name: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.name == name)
    }

    pub(crate) fn converter(&self, name: &str) -> Option<&Converter> {
        self.converters
            .iter()
            .find(|converter| converter.name == name)
    }

    pub(crate) fn folder(&self, folder: &Path) -> Option<&Folder> {
        let key = folder_key(folder);
        self.folders
            .iter()
            .find(|entry| same_key(&entry.folder, &key))
    }

    fn validate(&self) -> Result<()> {
        for model in &self.models {
            models::validate_name(&model.name)?;
            models::validate_endpoint(&model.endpoint)
                .with_context(|| format!("model {}", model.name))?;
            validate_model_id(&model.model_id)?;
            ensure!(
                !model.modelpnt_key
                    || (model.private && model.key_env.is_none() && model.env_file.is_none()),
                "modelpnt_key requires a private profile without key_env or env_file"
            );
            if let Some(var) = &model.key_env {
                validate_key_env(var)?;
            }
            ensure!(
                model.env_file.is_none() || model.key_env.is_some(),
                "model {}: env_file needs key_env",
                model.name
            );
        }
        for converter in &self.converters {
            ensure!(
                models::CONVERTERS.contains(&converter.name.as_str()),
                "converter must be one of: {}",
                models::CONVERTERS.join(", ")
            );
        }
        for (index, model) in self.models.iter().enumerate() {
            ensure!(
                !self.models[..index]
                    .iter()
                    .any(|other| other.name == model.name),
                "model {} appears twice",
                model.name
            );
        }
        Ok(())
    }

    /// The names of what `self` trusts that `before` did not, each to be
    /// typed by the person before it is saved.
    fn new_trust(&self, before: &Config) -> Vec<(String, String)> {
        let mut grants = Vec::new();
        for model in self.models.iter().filter(|model| model.private) {
            let earlier = before.model(&model.name);
            let same_target = earlier.is_some_and(|earlier| {
                earlier.private
                    && earlier.modelpnt_key == model.modelpnt_key
                    && (
                        &earlier.endpoint,
                        &earlier.model_id,
                        &earlier.key_env,
                        &earlier.env_file,
                    ) == (
                        &model.endpoint,
                        &model.model_id,
                        &model.key_env,
                        &model.env_file,
                    )
            });
            if !same_target {
                grants.push((
                    model.name.clone(),
                    format!(
                        "Allow model profile {} at {} to read private documents{}?",
                        model.name,
                        model.endpoint,
                        if model.modelpnt_key {
                            " with Modelpnt’s endpoint credential"
                        } else {
                            ""
                        }
                    ),
                ));
            }
        }
        for converter in &self.converters {
            if before.converter(&converter.name).map(|c| &c.path) != Some(&converter.path) {
                grants.push((
                    converter.name.clone(),
                    format!(
                        "Use {} as {}? It will read documents, including private ones.",
                        converter.path, converter.name
                    ),
                ));
            }
        }
        for folder in &self.folders {
            let earlier = before
                .folders
                .iter()
                .find(|entry| same_key(&entry.folder, &folder.folder));
            let added: Vec<&String> = folder
                .allow
                .iter()
                .filter(|power| earlier.is_none_or(|earlier| !earlier.allow.contains(power)))
                .collect();
            let lifted: Vec<&String> = earlier
                .map(|earlier| {
                    earlier
                        .deny
                        .iter()
                        .filter(|power| !folder.deny.contains(power))
                        .collect()
                })
                .unwrap_or_default();
            let raised = earlier.is_some_and(|earlier| {
                earlier
                    .budget_tokens
                    .is_some_and(|before| folder.budget_tokens.is_none_or(|after| after > before))
            });
            if !lifted.is_empty() || raised {
                let name = folder
                    .folder
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(&folder.folder)
                    .to_owned();
                let mut what = Vec::new();
                if !lifted.is_empty() {
                    what.push(format!(
                        "turn {} back on",
                        lifted
                            .iter()
                            .map(|power| power.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if raised {
                    what.push("raise or remove its token budget".to_owned());
                }
                grants.push((
                    name,
                    format!("Let agents {} on {}?", what.join(" and "), folder.folder),
                ));
            }
            if !added.is_empty() {
                let name = folder
                    .folder
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(&folder.folder)
                    .to_owned();
                grants.push((
                    name,
                    format!(
                        "Let agents granted {} at launch use them on {}?",
                        added
                            .iter()
                            .map(|power| format!("--allow-{power}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                        folder.folder
                    ),
                ));
            }
        }
        grants
    }
}

fn validate_model_id(model_id: &str) -> Result<()> {
    ensure!(
        (1..=200).contains(&model_id.len()) && model_id.bytes().all(|byte| byte.is_ascii_graphic()),
        "model ID must be 1 to 200 visible ASCII characters"
    );
    Ok(())
}

/// Refuse a value that looks like a credential: config holds where a key is
/// read from, never the key, and a pasted key would be stored in plain text.
fn refuse_secret(flag: &str, value: &str) -> Result<()> {
    // Variable names are words; a long run mixing cases and digits is a key.
    let key_shaped = value.len() >= 24
        && value.bytes().any(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte.is_ascii_lowercase())
        && value.bytes().any(|byte| byte.is_ascii_uppercase());
    ensure!(
        !crate::content::contains_secret(value) && !(flag == "--key-env" && key_shaped),
        "{flag} looks like a credential, which config never stores; give the name of the environment variable that holds the key with --key-env"
    );
    Ok(())
}

fn validate_key_env(var: &str) -> Result<()> {
    ensure!(
        (1..=64).contains(&var.len())
            && var
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        "API key variable names use letters, digits, and underscores"
    );
    Ok(())
}

fn yes_no(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

pub(crate) fn parse(text: &str) -> Result<Config> {
    enum Section {
        None,
        Model(usize),
        Converter(usize),
        Folder(usize),
    }
    let mut config = Config::default();
    let mut section = Section::None;
    let mut models_seen: Vec<(usize, bool, bool)> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let number = number + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            let (kind, name) = header.trim().split_once(' ').with_context(|| {
                format!("line {number}: expected [model NAME], [converter NAME] or [folder PATH]")
            })?;
            let name = name.trim().to_owned();
            section = match kind {
                "model" => {
                    config.models.push(Model {
                        name,
                        endpoint: String::new(),
                        model_id: String::new(),
                        modelpnt_key: false,
                        key_env: None,
                        env_file: None,
                        private: false,
                    });
                    models_seen.push((number, false, false));
                    Section::Model(config.models.len() - 1)
                }
                "converter" => {
                    config.converters.push(Converter {
                        name,
                        path: String::new(),
                    });
                    Section::Converter(config.converters.len() - 1)
                }
                "folder" => {
                    config.folders.push(Folder {
                        folder: name,
                        allow: Vec::new(),
                        deny: Vec::new(),
                        budget_tokens: None,
                    });
                    Section::Folder(config.folders.len() - 1)
                }
                other => bail!(
                    "line {number}: [{other} ...] is not a section; use model, converter or folder"
                ),
            };
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .with_context(|| format!("line {number}: expected `name = value`"))?;
        let (key, value) = (key.trim(), value.trim());
        match &section {
            Section::None => bail!("line {number}: `{key}` comes before any section"),
            Section::Model(index) => {
                let model = &mut config.models[*index];
                match key {
                    "endpoint" => {
                        model.endpoint = value.to_owned();
                        models_seen[*index].1 = true;
                    }
                    "model" => {
                        model.model_id = value.to_owned();
                        models_seen[*index].2 = true;
                    }
                    "modelpnt_key" => {
                        model.modelpnt_key = yes_no(value).context("modelpnt_key is yes or no")?
                    }
                    "key_env" => model.key_env = Some(value.to_owned()).filter(|v| !v.is_empty()),
                    "env_file" => model.env_file = Some(value.to_owned()).filter(|v| !v.is_empty()),
                    "private" => {
                        model.private = yes_no(value)
                            .with_context(|| format!("line {number}: private is yes or no"))?
                    }
                    other => bail!(
                        "line {number}: `{other}` is not a model setting; use endpoint, model, key_env, modelpnt_key, env_file or private"
                    ),
                }
            }
            Section::Converter(index) => match key {
                "path" => config.converters[*index].path = value.to_owned(),
                other => bail!("line {number}: `{other}` is not a converter setting; use path"),
            },
            Section::Folder(index) => match key {
                "allow" => {
                    for power in value.split([' ', ',']).filter(|power| !power.is_empty()) {
                        ensure!(
                            POWERS.contains(&power),
                            "line {number}: `{power}` is not a power; use {}",
                            POWERS.join(", ")
                        );
                        let allow = &mut config.folders[*index].allow;
                        if !allow.iter().any(|existing| existing == power) {
                            allow.push(power.to_owned());
                        }
                    }
                }
                "deny" => {
                    for power in value.split([' ', ',']).filter(|power| !power.is_empty()) {
                        let power = deny_name(power).with_context(|| {
                            format!(
                                "line {number}: `{power}` is not a power that is on by default; use {}",
                                DEFAULT_ON.join(", ")
                            )
                        })?;
                        let deny = &mut config.folders[*index].deny;
                        if !deny.iter().any(|existing| existing == power) {
                            deny.push(power.to_owned());
                        }
                    }
                }
                "budget_tokens" => {
                    let budget: u64 = value.parse().with_context(|| {
                        format!("line {number}: budget_tokens must be a whole number")
                    })?;
                    crate::limits::check("budget_tokens", budget, 1, crate::limits::BUDGET_TOKENS)?;
                    config.folders[*index].budget_tokens = Some(budget);
                }
                other => bail!(
                    "line {number}: `{other}` is not a folder setting; use allow, deny or budget_tokens"
                ),
            },
        }
    }
    for ((line, endpoint, model), entry) in models_seen.iter().zip(&config.models) {
        ensure!(
            *endpoint && *model,
            "line {line}: model {} needs endpoint and model",
            entry.name
        );
    }
    config.validate()?;
    Ok(config)
}

pub(crate) fn render(config: &Config) -> String {
    let mut text = String::from(
        "# filepnt's per-user configuration. Change it with `filepnt config set`,\n\
         # `filepnt config remove` or `filepnt config edit`.\n",
    );
    for model in &config.models {
        text.push_str(&format!(
            "\n[model {}]\nendpoint = {}\nmodel = {}\n",
            model.name, model.endpoint, model.model_id
        ));
        if let Some(var) = &model.key_env {
            text.push_str(&format!("key_env = {var}\n"));
        }
        if model.modelpnt_key {
            text.push_str("modelpnt_key = yes\n");
        }
        if let Some(file) = &model.env_file {
            text.push_str(&format!("env_file = {file}\n"));
        }
        text.push_str(&format!(
            "private = {}\n",
            if model.private { "yes" } else { "no" }
        ));
    }
    for converter in &config.converters {
        text.push_str(&format!(
            "\n[converter {}]\npath = {}\n",
            converter.name, converter.path
        ));
    }
    for folder in &config.folders {
        text.push_str(&format!(
            "\n[folder {}]\nallow = {}\n",
            folder.folder,
            folder.allow.join(" ")
        ));
        if !folder.deny.is_empty() {
            text.push_str(&format!("deny = {}\n", folder.deny.join(" ")));
        }
        if let Some(budget) = folder.budget_tokens {
            text.push_str(&format!("budget_tokens = {budget}\n"));
        }
    }
    text
}

/// The configuration in use, after bringing in a registry left by an
/// earlier version.
pub(crate) fn load() -> Result<Config> {
    let path = path()?;
    let mut config = match fs::read_to_string(&path) {
        Ok(text) => parse(&text).with_context(|| format!("in {}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    if migrate(&mut config)? {
        save(&config)?;
    }
    Ok(config)
}

/// Bring in profiles and converters from the SQLite registry of earlier
/// versions, then rename it. A profile stays private only when both the old
/// registry and this file are in the operating system's own folders.
fn migrate(config: &mut Config) -> Result<bool> {
    let data = folders::data_dir()?;
    let legacy = data.join(LEGACY_REGISTRY);
    if !legacy.is_file() {
        return Ok(false);
    }
    // Serving MCP, nothing of the person's is migrated: the person runs the
    // CLI once, which moves the old registry into config.ini (MCP-002).
    if folders::is_read_only() {
        bail!(
            "an earlier filepnt's model registry has not been moved into config.ini yet; run `filepnt config list` first"
        );
    }
    let keep_private = folders::same_folder(&data, &folders::os_data_dir()?) && trusted()?;
    let db = rusqlite::Connection::open_with_flags(
        &legacy,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let has = |table: &str| -> Result<bool> {
        Ok(db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |row| row.get::<_, i64>(0),
        )? > 0)
    };
    if has("model_profiles")? {
        let mut statement = db.prepare(
            "SELECT name, endpoint, model_id, api_key_env, env_file, private FROM model_profiles",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(Model {
                name: row.get(0)?,
                endpoint: row.get(1)?,
                model_id: row.get(2)?,
                modelpnt_key: false,
                key_env: row.get(3)?,
                env_file: row.get(4)?,
                private: row.get::<_, bool>(5)? && keep_private,
            })
        })?;
        for model in rows {
            let model = model?;
            if config.model(&model.name).is_none() {
                config.models.push(model);
            }
        }
    }
    if has("converters")? {
        let mut statement = db.prepare("SELECT name, path FROM converters")?;
        let rows = statement.query_map([], |row| {
            Ok(Converter {
                name: row.get(0)?,
                path: row.get(1)?,
            })
        })?;
        for converter in rows {
            let converter = converter?;
            if keep_private && config.converter(&converter.name).is_none() {
                config.converters.push(converter);
            }
        }
    }
    // Close the database before renaming it, which Windows requires.
    drop(db);
    config.validate()?;
    fs::rename(&legacy, data.join(format!("{LEGACY_REGISTRY}.migrated")))
        .context("rename the old model registry after moving it to config.ini")?;
    Ok(true)
}

/// Write the file whole, replacing it only once the new text is on disk.
pub(crate) fn save(config: &Config) -> Result<()> {
    config.validate()?;
    let path = path()?;
    let temporary = path.with_extension(format!("ini.{}.tmp", std::process::id()));
    fs::write(&temporary, render(config))
        .with_context(|| format!("write {}", temporary.display()))?;
    fs::rename(&temporary, &path).with_context(|| format!("replace {}", path.display()))
}

/// Ask for every grant in `after` that `before` lacks, then save.
fn save_confirmed(before: &Config, after: &Config) -> Result<()> {
    for (name, action) in after.new_trust(before) {
        policy::confirm(&action, &name)?;
    }
    save(after)
}

/// The person's entry for `root` in the per-user configuration, or None
/// when it has none there (A19). Read only from the file in the folder the
/// operating system reports, whatever FILEPNT_HOME says (convention 8.9).
pub(crate) fn allowance(root: &Path) -> Result<Option<Folder>> {
    let file = folders::os_config_dir()
        .context("cannot ask the operating system for the per-user config folder, so no allowance is honoured")?
        .join(FILE);
    let config = match fs::read_to_string(&file) {
        Ok(text) => parse(&text).with_context(|| format!("in {}", file.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(error) => return Err(error).with_context(|| format!("read {}", file.display())),
    };
    Ok(config.folder(root).cloned())
}

/// Problems with the configuration; names profiles and counts, never keys.
pub(crate) fn findings(only: Option<&str>) -> Result<Vec<Value>> {
    let config = load()?;
    let trusted = trusted()?;
    let mut findings = Vec::new();
    let wanted = |name: &str| only.is_none_or(|only| only == name);
    for model in config.models.iter().filter(|model| wanted(&model.name)) {
        let name = &model.name;
        if model.private && !trusted {
            findings.push(json!({"check":"models","message":format!(
                "private profile {name} is ignored: the configuration is not in the operating system's per-user config folder")}));
        }
        if let Some(file) = &model.env_file
            && !Path::new(file).is_file()
        {
            findings.push(json!({"check":"models","message":format!(
                "profile {name} reads its key from an env file that no longer exists; run filepnt config set {name} --env-file PATH")}));
        }
        if let (Some(var), None) = (&model.key_env, &model.env_file)
            && std::env::var_os(var).is_none()
        {
            findings.push(json!({"check":"models","message":format!(
                "profile {name} reads its key from {var}, which is not set here")}));
        }
    }
    for converter in config
        .converters
        .iter()
        .filter(|converter| wanted(&converter.name))
    {
        if !Path::new(&converter.path).is_file() {
            findings.push(json!({"check":"converters","message":format!(
                "registered {} executable no longer exists; run filepnt config set {} --path PATH",
                converter.name, converter.name)}));
        }
    }
    for folder in config
        .folders
        .iter()
        .filter(|folder| wanted(&folder.folder))
    {
        if !Path::new(&folder.folder).is_dir() {
            findings.push(json!({"check":"folders","message":format!(
                "{} no longer exists; run filepnt config remove {} to drop its allowance",
                folder.folder, folder.folder)}));
        } else if !trusted {
            findings.push(json!({"check":"folders","message":format!(
                "the allowance for {} is ignored: the configuration is not in the operating system's per-user config folder",
                folder.folder)}));
        }
    }
    Ok(findings)
}

fn model_json(model: &Model) -> Value {
    json!({"name":model.name,"endpoint":model.endpoint,"model_id":model.model_id,
        "key_env":model.key_env,"modelpnt_key":model.modelpnt_key.then_some(true),"env_file":model.env_file,"private":model.private})
}

fn folder_json(folder: &Folder) -> Value {
    json!({"folder":folder.folder,"allow":folder.allow,"deny":folder.deny,
        "budget_tokens":folder.budget_tokens})
}

pub(crate) fn list() -> Result<Value> {
    let config = load()?;
    Ok(json!({
        "models": config.models.iter().map(model_json).collect::<Vec<_>>(),
        "converters": config.converters.iter()
            .map(|c| json!({"name":c.name,"path":c.path})).collect::<Vec<_>>(),
        "folders": config.folders.iter().map(folder_json).collect::<Vec<_>>(),
        "trusted_registry": trusted()?,
    }))
}

pub(crate) fn show_path() -> Result<Value> {
    Ok(json!({
        "config_file": path()?,
        "data_folder": folders::data_dir()?,
        "trusted": trusted()?,
    }))
}

pub(crate) fn show(name: &str) -> Result<Value> {
    let config = load()?;
    if let Some(model) = config.model(name) {
        return Ok(json!({"model": model_json(model)}));
    }
    if let Some(converter) = config.converter(name) {
        return Ok(json!({"converter": {"name":converter.name,"path":converter.path}}));
    }
    if let Some(folder) = config.folder(Path::new(name)) {
        return Ok(json!({"folder": folder_json(folder)}));
    }
    bail!(
        "{name} is not a model, converter or folder in the configuration; see filepnt config list"
    )
}

/// Fields `config set` may change on a model profile; `None` keeps a value.
#[derive(Default)]
pub(crate) struct ModelSettings<'a> {
    pub endpoint: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub key_env: Option<&'a str>,
    pub modelpnt_key: bool,
    pub env_file: Option<&'a Path>,
    pub private: Option<bool>,
}

impl ModelSettings<'_> {
    fn is_empty(&self) -> bool {
        self.endpoint.is_none()
            && self.model_id.is_none()
            && !self.modelpnt_key
            && self.key_env.is_none()
            && self.env_file.is_none()
            && self.private.is_none()
    }
}

fn ask(question: &str) -> Result<String> {
    eprint!("{question}: ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}

fn interactive() -> bool {
    policy::typing_terminal()
}

/// Create profile `name` or merge the given fields into it.
pub(crate) fn set_model(name: &str, settings: ModelSettings) -> Result<Value> {
    models::validate_name(name)?;
    let before = load()?;
    let existing = before.model(name).cloned();
    let (asked_endpoint, asked_model, asked_key);
    let settings = if settings.is_empty() && existing.is_none() && interactive() {
        asked_endpoint = ask("Endpoint (http://127.0.0.1:PORT/v1)")?;
        asked_model = ask("Model ID")?;
        asked_key = ask("Variable holding the API key (empty for none)")?;
        ModelSettings {
            endpoint: Some(&asked_endpoint),
            model_id: Some(&asked_model),
            key_env: Some(&asked_key)
                .filter(|key| !key.is_empty())
                .map(String::as_str),
            ..ModelSettings::default()
        }
    } else {
        settings
    };
    let new = || format!("model {name} is new: pass --endpoint and --model");
    let endpoint = match (settings.endpoint, &existing) {
        (Some(endpoint), _) => {
            refuse_secret("--endpoint", endpoint)?;
            models::validate_endpoint(endpoint)?
        }
        (None, Some(existing)) => existing.endpoint.clone(),
        (None, None) => bail!(new()),
    };
    let model_id = match (settings.model_id, &existing) {
        (Some(model_id), _) => {
            refuse_secret("--model", model_id)?;
            validate_model_id(model_id)?;
            model_id.to_owned()
        }
        (None, Some(existing)) => existing.model_id.clone(),
        (None, None) => bail!(new()),
    };
    let key_env = match settings.key_env {
        Some(var) => {
            refuse_secret("--key-env", var)?;
            validate_key_env(var)?;
            Some(var.to_owned())
        }
        None => existing
            .as_ref()
            .and_then(|existing| existing.key_env.clone()),
    };
    let env_file = match settings.env_file {
        Some(path) => {
            policy::check_config_path(path)?;
            Some(path.canonicalize()?.to_string_lossy().into_owned())
        }
        None => existing
            .as_ref()
            .and_then(|existing| existing.env_file.clone()),
    };
    ensure!(
        env_file.is_none() || key_env.is_some(),
        "--env-file requires --key-env"
    );
    let private = settings
        .private
        .unwrap_or_else(|| existing.as_ref().is_some_and(|existing| existing.private));
    let modelpnt_key = settings.modelpnt_key
        || (private
            && settings.key_env.is_none()
            && settings.env_file.is_none()
            && existing.as_ref().is_some_and(|m| m.modelpnt_key));
    let model = Model {
        modelpnt_key,
        name: name.to_owned(),
        endpoint,
        model_id,
        key_env: if modelpnt_key { None } else { key_env },
        env_file: if modelpnt_key { None } else { env_file },
        private,
    };
    let mut after = before.clone();
    match after.models.iter_mut().find(|entry| entry.name == name) {
        Some(entry) => *entry = model.clone(),
        None => after.models.push(model.clone()),
    }
    save_confirmed(&before, &after)?;
    let mut result = model_json(&model);
    result["status"] = json!(if existing.is_some() {
        "updated"
    } else {
        "created"
    });
    Ok(result)
}

/// Register the pdftotext or tesseract executable.
pub(crate) fn set_converter(name: &str, path: &Path) -> Result<Value> {
    ensure!(
        models::CONVERTERS.contains(&name),
        "converter must be one of: {}",
        models::CONVERTERS.join(", ")
    );
    ensure!(
        path.is_absolute() && path.is_file(),
        "converter path must be an absolute path to an executable file"
    );
    policy::check_config_path(path)?;
    let path = path.canonicalize()?.to_string_lossy().into_owned();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned();
    let before = load()?;
    let mut after = before.clone();
    match after.converters.iter_mut().find(|entry| entry.name == name) {
        Some(entry) => entry.path = path.clone(),
        None => after.converters.push(Converter {
            name: name.to_owned(),
            path: path.clone(),
        }),
    }
    save_confirmed(&before, &after)?;
    Ok(json!({"name":name,"path":path}))
}

/// What the person sets for `folder` at a terminal: the powers agents may
/// use there when granted them at launch (`allow`), the default-on powers
/// turned off there (`deny`), and the token ceiling of one agent's model run
/// (`budget`, a number or `none`). What is not given stays as it was.
pub(crate) fn set_folder(
    folder: &Path,
    allow: Option<&[String]>,
    deny: Option<&[String]>,
    budget: Option<&str>,
) -> Result<Value> {
    ensure!(folder.is_dir(), "{} is not a folder", folder.display());
    let words = |list: &[String]| -> Vec<String> {
        list.iter()
            .flat_map(|power| power.split([',', ' ']))
            .map(|power| power.trim().to_owned())
            .filter(|power| !power.is_empty() && power != "none")
            .collect()
    };
    let allow = match allow {
        Some(list) => {
            let mut powers: Vec<String> = Vec::new();
            for power in words(list) {
                let power = power.trim_start_matches("--allow-");
                ensure!(
                    POWERS.contains(&power),
                    "`{power}` is not a power; use {}, or none",
                    POWERS.join(", ")
                );
                if !powers.iter().any(|existing| existing == power) {
                    powers.push(power.to_owned());
                }
            }
            Some(powers)
        }
        None => None,
    };
    let deny = match deny {
        Some(list) => {
            let mut powers: Vec<String> = Vec::new();
            for power in words(list) {
                let power = deny_name(&power).with_context(|| {
                    format!(
                        "`{power}` is not a power that is on by default; use {}, or none",
                        DEFAULT_ON.join(", ")
                    )
                })?;
                if !powers.iter().any(|existing| existing == power) {
                    powers.push(power.to_owned());
                }
            }
            Some(powers)
        }
        None => None,
    };
    let budget = match budget.map(str::trim) {
        None => None,
        Some("none") => Some(None),
        Some(text) => {
            let budget: u64 = text
                .parse()
                .context("--budget-tokens takes a whole number of tokens, or none")?;
            crate::limits::check("budget_tokens", budget, 1, crate::limits::BUDGET_TOKENS)?;
            Some(Some(budget))
        }
    };
    let key = folder_key(folder);
    let before = load()?;
    let mut after = before.clone();
    let mut entry = before.folder(folder).cloned().unwrap_or_else(|| Folder {
        folder: key.clone(),
        allow: Vec::new(),
        deny: Vec::new(),
        budget_tokens: None,
    });
    if let Some(allow) = allow {
        entry.allow = allow;
    }
    if let Some(deny) = deny {
        entry.deny = deny;
    }
    if let Some(budget) = budget {
        entry.budget_tokens = budget;
    }
    after
        .folders
        .retain(|existing| !same_key(&existing.folder, &key));
    // An entry with nothing set is still the person's: it lets a call name
    // this folder from another session (A19). `config remove` drops it.
    after.folders.push(entry.clone());
    save_confirmed(&before, &after)?;
    Ok(json!({"folder":key,"allow":entry.allow,"deny":entry.deny,
        "budget_tokens":entry.budget_tokens}))
}

pub(crate) fn remove(name: &str, yes: bool) -> Result<Value> {
    let before = load()?;
    let mut after = before.clone();
    let (kind, label) = if before.model(name).is_some() {
        after.models.retain(|model| model.name != name);
        ("model", name.to_owned())
    } else if before.converter(name).is_some() {
        after.converters.retain(|converter| converter.name != name);
        ("converter", name.to_owned())
    } else if let Some(folder) = before.folder(Path::new(name)).cloned() {
        after.folders.retain(|entry| entry.folder != folder.folder);
        ("folder", folder.folder)
    } else {
        bail!(
            "{name} is not a model, converter or folder in the configuration; see filepnt config list"
        )
    };
    if !yes {
        ensure!(
            interactive(),
            "removing {kind} {label} needs --yes when not run in a terminal"
        );
        let answer = ask(&format!("Remove {kind} {label}? [y/N]"))?;
        ensure!(matches!(answer.as_str(), "y" | "Y" | "yes"), "not removed");
    }
    save(&after)?;
    Ok(json!({kind: label, "status":"removed"}))
}

/// Edit the file in `$VISUAL` or `$EDITOR` on a private copy (convention 4):
/// validated before saving, refused if the file changed meanwhile, and every
/// new grant typed as by `config set`.
pub(crate) fn edit() -> Result<Value> {
    ensure!(
        interactive(),
        "config edit needs an interactive terminal; run it yourself"
    );
    let before = load()?;
    let path = path()?;
    let original = fs::read_to_string(&path).unwrap_or_else(|_| render(&before));
    let copy = folders::config_dir()?.join(format!("config.ini.{}.edit", std::process::id()));
    fs::write(&copy, &original)?;
    let editor = std::env::var_os("VISUAL")
        .or_else(|| std::env::var_os("EDITOR"))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".into()
            } else {
                "vi".into()
            }
        });
    let outcome = (|| -> Result<Value> {
        let status = std::process::Command::new(&editor)
            .arg(&copy)
            .status()
            .with_context(|| format!("start the editor {}", editor.to_string_lossy()))?;
        ensure!(
            status.success(),
            "the editor exited with {status}; nothing saved"
        );
        let edited = fs::read_to_string(&copy)?;
        if edited == original {
            return Ok(json!({"status":"unchanged"}));
        }
        let after = parse(&edited).context("nothing saved")?;
        let current = fs::read_to_string(&path).unwrap_or_else(|_| render(&before));
        ensure!(
            current == original,
            "{} changed while you were editing; nothing saved, run config edit again",
            path.display()
        );
        save_confirmed(&before, &after)?;
        Ok(json!({"status":"saved","config_file":path}))
    })();
    let _ = fs::remove_file(&copy);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants(after: &Config, before: &Config) -> Vec<String> {
        after
            .new_trust(before)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn new_trust_names_a_converter_registration_and_a_retarget() {
        let none = Config::default();
        let converter = parse("[converter pdftotext]\npath = C:/tools/pdftotext.exe\n").unwrap();
        assert_eq!(grants(&converter, &none), ["pdftotext"]);
        let (_, question) = converter.new_trust(&none).remove(0);
        assert!(question.contains("C:/tools/pdftotext.exe"), "{question}");
        assert!(grants(&converter, &converter).is_empty());
        let mut moved = converter.clone();
        moved.converters[0].path = "C:/elsewhere/pdftotext.exe".into();
        assert_eq!(grants(&moved, &converter), ["pdftotext"]);

        let private = parse(
            "[model local]\nendpoint = http://127.0.0.1:8000/v1\nmodel = m\nkey_env = KEY\nprivate = yes\n",
        )
        .unwrap();
        assert!(grants(&private, &private).is_empty());
        let retargets: [fn(&mut Model); 4] = [
            |model| model.endpoint = "http://127.0.0.1:8001/v1".into(),
            |model| model.model_id = "other".into(),
            |model| model.key_env = Some("OTHER_KEY".into()),
            |model| model.env_file = Some("C:/keys/model.env".into()),
        ];
        for retarget in retargets {
            let mut after = private.clone();
            retarget(&mut after.models[0]);
            assert_eq!(grants(&after, &private), ["local"], "{:?}", after.models[0]);
        }
    }

    #[test]
    fn config_round_trips_and_names_new_trust() {
        let text = "[model local]\nendpoint = http://127.0.0.1:8000/v1\nmodel = m\nkey_env = KEY\nprivate = no\n\n[folder C:/x/docs]\nallow = content annotate\n";
        let config = parse(text).unwrap();
        assert_eq!(parse(&render(&config)).unwrap(), config);
        let mut wider = config.clone();
        wider.models[0].private = true;
        wider.folders[0].allow.push("apply".into());
        let grants: Vec<String> = wider
            .new_trust(&config)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(grants, ["local", "docs"]);
        assert!(
            config.new_trust(&wider).is_empty(),
            "narrowing needs no confirmation"
        );
        assert!(parse("[model x]\nendpoint = http://127.0.0.1:8000/v1\n").is_err());
        assert!(parse("[folder C:/x]\nallow = everything\n").is_err());
        assert!(parse("[model x]\nendpoint = http://example.com:8000/v1\nmodel = m\n").is_err());
    }
}
