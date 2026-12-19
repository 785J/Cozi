//! Project `.env` and environment-variable secret loader (no system credential store).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cozi_core::{EngineError, Result};
use directories::ProjectDirs;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Tmdb,
    TmdbBackup,
    Trakt,
    Mdblist,
    Tvdb,
    Fanart,
    Omdb,
    AniListClientId,
    ProxyPassword,
}

impl SecretKind {
    pub fn env_var(self) -> &'static str {
        match self {
            Self::Tmdb => "TMDB_API_KEY",
            Self::TmdbBackup => "TMDB_API_KEY_BACKUP",
            Self::Trakt => "TRAKT_CLIENT_ID",
            Self::Mdblist => "MDBLIST_API_KEY",
            Self::Tvdb => "TVDB_API_KEY",
            Self::Fanart => "FANART_API_KEY",
            Self::Omdb => "OMDB_API_KEY",
            Self::AniListClientId => "ANILIST_CLIENT_ID",
            Self::ProxyPassword => "COZI_PROXY_PASSWORD",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "tmdb" => Some(Self::Tmdb),
            "tmdb_backup" => Some(Self::TmdbBackup),
            "trakt" => Some(Self::Trakt),
            "mdblist" => Some(Self::Mdblist),
            "tvdb" | "thetvdb" => Some(Self::Tvdb),
            "fanart" | "fanart.tv" => Some(Self::Fanart),
            "omdb" => Some(Self::Omdb),
            "anilist" | "anilist_client_id" => Some(Self::AniListClientId),
            _ => None,
        }
    }
}

fn find_existing_dotenv_from(start: &Path) -> Option<PathBuf> {
    let mut dir = start.to_path_buf();
    loop {
        let candidate = dir.join(".env");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn dedicated_secrets_path() -> Result<PathBuf> {
    let proj = ProjectDirs::from("app", "Cozi", "Cozi")
        .ok_or_else(|| EngineError::Config("unable to determine OS config directory".into()))?;
    Ok(proj.config_dir().join("secrets.env"))
}

fn resolve_write_path_from(start: &Path) -> Result<PathBuf> {
    if let Some(existing) = find_existing_dotenv_from(start) {
        return Ok(existing);
    }
    dedicated_secrets_path()
}

fn parse_dotenv(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(contents) = std::fs::read_to_string(path) else {
        return map;
    };
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            if !val.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

pub fn get_secret(kind: SecretKind) -> Option<String> {
    let var = kind.env_var();
    if let Ok(val) = std::env::var(var) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    let _guard = ENV_LOCK.lock().ok()?;
    if let Ok(cwd) = std::env::current_dir()
        && let Some(dotenv) = find_existing_dotenv_from(&cwd)
        && let Some(val) = parse_dotenv(&dotenv).remove(var)
    {
        return Some(val);
    }
    let dedicated = dedicated_secrets_path().ok()?;
    parse_dotenv(&dedicated).remove(var)
}

pub fn set_secret(kind: SecretKind, secret: &str) -> Result<()> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return Err(EngineError::Config(format!(
            "{} cannot be empty",
            kind.env_var()
        )));
    }

    let _guard = ENV_LOCK
        .lock()
        .map_err(|_| EngineError::Config("env lock poisoned".into()))?;
    let cwd = std::env::current_dir()
        .map_err(|e| EngineError::Config(format!("read current dir: {e}")))?;
    let path = resolve_write_path_from(&cwd)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| EngineError::Config(format!("create config dir: {e}")))?;
    }
    let var = kind.env_var();

    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;

    for line in existing.lines() {
        if let Some((k, _)) = line.trim().split_once('=')
            && k.trim() == var
        {
            lines.push(format!("{var}={trimmed}"));
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
    }

    if !replaced {
        lines.push(format!("{var}={trimmed}"));
    }

    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }

    std::fs::write(&path, out)
        .map_err(|e| EngineError::Config(format!("failed to write {}: {e}", path.display())))
}

pub fn get_tmdb_api_key() -> Option<String> {
    get_secret(SecretKind::Tmdb)
}

pub fn set_tmdb_api_key(secret: &str) -> Result<()> {
    set_secret(SecretKind::Tmdb, secret)
}

pub fn set_secret_from_env_name(env_name: &str, secret: &str) -> Result<()> {
    let kind = [
        SecretKind::Tmdb,
        SecretKind::TmdbBackup,
        SecretKind::Trakt,
        SecretKind::Mdblist,
        SecretKind::Tvdb,
        SecretKind::Fanart,
        SecretKind::Omdb,
        SecretKind::AniListClientId,
    ]
    .into_iter()
    .find(|kind| kind.env_var() == env_name)
    .ok_or_else(|| EngineError::Config(format!("unsupported credential name: {env_name}")))?;
    set_secret(kind, secret)
}

pub fn configured_secret_env_names() -> Vec<String> {
    [
        SecretKind::Tmdb,
        SecretKind::TmdbBackup,
        SecretKind::Trakt,
        SecretKind::Mdblist,
        SecretKind::Tvdb,
        SecretKind::Fanart,
        SecretKind::Omdb,
        SecretKind::AniListClientId,
    ]
    .into_iter()
    .filter_map(|kind| get_secret(kind).map(|_| kind.env_var().to_string()))
    .collect()
}

pub fn get_proxy_password() -> Option<String> {
    get_secret(SecretKind::ProxyPassword)
}

pub fn set_proxy_password(password: &str) -> Result<()> {
    set_secret(SecretKind::ProxyPassword, password)
}

pub fn configured_provider_names() -> Vec<String> {
    [
        ("tmdb", SecretKind::Tmdb),
        ("trakt", SecretKind::Trakt),
        ("mdblist", SecretKind::Mdblist),
        ("tvdb", SecretKind::Tvdb),
        ("fanart", SecretKind::Fanart),
        ("omdb", SecretKind::Omdb),
        ("anilist", SecretKind::AniListClientId),
    ]
    .into_iter()
    .filter_map(|(name, kind)| get_secret(kind).map(|_| name.to_string()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_path_never_creates_dotenv_in_arbitrary_cwd() {
        let tmp = std::env::temp_dir().join(format!("cozi_sec_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let resolved = resolve_write_path_from(&tmp).unwrap();
        assert_ne!(resolved, tmp.join(".env"));
        assert!(resolved.ends_with("secrets.env"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
