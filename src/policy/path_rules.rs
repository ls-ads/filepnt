//! Name-based sensitivity rules shared by native inventory and browser preview.
use std::path::Path;

fn matches_suffix(path: &Path, parts: &[&str]) -> bool {
    path.components()
        .rev()
        .zip(parts.iter().rev())
        .all(|(component, part)| component.as_os_str().eq_ignore_ascii_case(part))
        && path.components().count() >= parts.len()
}

pub(super) fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub(super) fn dotenv(path: &Path) -> bool {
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
