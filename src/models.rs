//! Model profiles and converters, read from the per-user configuration
//! (`config.rs`). Profiles live outside any repository, so endpoint, model
//! and key-source details stay on the machine that uses them.

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::config;

pub(crate) const CALLER: &str = "caller";
pub(crate) const CONVERTERS: &[&str] = &["pdftotext", "tesseract", "ffprobe", "ffmpeg", "exiftool"];

/// A registered OpenAI-compatible chat completions endpoint on loopback.
pub(crate) struct Profile {
    pub name: String,
    pub endpoint: String,
    pub model_id: String,
    pub api_key_env: Option<String>,
    pub modelpnt_key: bool,
    pub env_file: Option<PathBuf>,
}

fn require_trusted() -> Result<()> {
    ensure!(
        config::trusted()?,
        "private documents use only the configuration in the operating system's per-user config folder; unset FILEPNT_HOME, APPDATA or XDG_CONFIG_HOME overrides"
    );
    Ok(())
}

/// The registered converter for `name`. For private documents only the
/// trusted configuration is consulted.
pub(crate) fn converter(name: &str, private: bool) -> Result<Option<PathBuf>> {
    if private {
        require_trusted()?;
    }
    Ok(config::load()?
        .converter(name)
        .map(|converter| PathBuf::from(&converter.path))
        .filter(|path| path.is_file()))
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        name != CALLER,
        "caller is reserved for preparing predefined tasks for the calling harness"
    );
    ensure!(
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "model names must be 1 to 64 letters, digits, hyphens, or underscores"
    );
    Ok(())
}

/// Accept only plain HTTP on a literal loopback address, so a profile cannot
/// send documents off the machine or through a hosts-file or DNS override.
pub(crate) fn validate_endpoint(endpoint: &str) -> Result<String> {
    let endpoint = endpoint.trim_end_matches('/');
    let uri: ureq::http::Uri = endpoint.parse().context("endpoint must be a URL")?;
    ensure!(
        uri.scheme_str() == Some("http")
            && matches!(uri.host(), Some("127.0.0.1" | "[::1]"))
            && uri.port_u16().is_some_and(|port| port >= 1024)
            && uri.query().is_none(),
        "endpoint must look like http://127.0.0.1:PORT/v1 (loopback, port 1024 or above)"
    );
    Ok(endpoint.to_owned())
}

/// Profiles and converters, as `filepnt model list` and MCP `list_models` show them.
pub(crate) fn list() -> Result<Value> {
    let mut listed = config::list()?;
    // Profiles are the rows, under `items` (A2); the whole list is one page.
    if let Some(object) = listed.as_object_mut() {
        object.remove("folders");
        if let Some(models) = object.remove("models") {
            object.insert("items".into(), models);
        }
    }
    Ok(listed)
}

pub(crate) fn select(name: &str, protected: bool) -> Result<Profile> {
    validate_name(name)?;
    let config = config::load()?;
    let model = config
        .model(name)
        .with_context(|| format!("model {name} is not registered; use filepnt config set {name} --endpoint URL --model ID"))?;
    ensure!(
        !protected || model.private,
        "model {name} is not registered as private"
    );
    if protected || model.modelpnt_key {
        require_trusted()?;
    }
    Ok(Profile {
        name: name.to_owned(),
        endpoint: validate_endpoint(&model.endpoint)?,
        model_id: model.model_id.clone(),
        api_key_env: model.key_env.clone(),
        modelpnt_key: model.modelpnt_key,
        env_file: model.env_file.as_ref().map(PathBuf::from),
    })
}
