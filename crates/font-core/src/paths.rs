//! Data root resolution and directory bootstrap (`ADR-0007`).
//!
//! Precedence order:
//! 1. Non-empty `WFM_DATA_DIR` environment variable.
//! 2. `<exe_dir>/portable.flag` -> `<exe_dir>/data`.
//! 3. `%LOCALAPPDATA%\WindowsFontManager` (or platform user-data fallback).

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::db::{DbError, StateDb};
use crate::model::Config;

pub const ENV_DATA_DIR: &str = "WFM_DATA_DIR";
pub const PORTABLE_FLAG_NAME: &str = "portable.flag";
pub const APP_DATA_DIR_NAME: &str = "WindowsFontManager";

#[derive(Debug, Error)]
pub enum PathError {
    #[error("unable to determine a default data directory from environment")]
    NoDefaultDataDir,
    #[error("failed to create or access data directory {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config file {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("database initialization failed: {0}")]
    Db(#[from] DbError),
}

/// Resolved root directory for persistent state, `config.json`, default `Library/`,
/// `Trash/`, and `backups/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRoot {
    root: PathBuf,
    portable: bool,
}

impl DataRoot {
    pub fn new(root: PathBuf, portable: bool) -> Self {
        Self { root, portable }
    }

    /// Resolve using live process environment variables and optional executable directory.
    pub fn resolve(exe_dir: Option<&Path>) -> Result<Self, PathError> {
        let env_override = std::env::var_os(ENV_DATA_DIR);
        let local_app_data = default_local_app_data();
        Self::resolve_from(env_override.as_deref(), exe_dir, local_app_data.as_deref())
    }

    /// Pure resolution helper for deterministic testing without mutating process env vars.
    pub fn resolve_from(
        env_override: Option<&OsStr>,
        exe_dir: Option<&Path>,
        local_app_data: Option<&Path>,
    ) -> Result<Self, PathError> {
        if let Some(raw) = env_override {
            let trimmed = raw.to_string_lossy();
            let trimmed = trimmed.trim();
            if !trimmed.is_empty() {
                return Ok(Self {
                    root: PathBuf::from(trimmed),
                    portable: true,
                });
            }
        }

        if let Some(dir) = exe_dir
            && dir.join(PORTABLE_FLAG_NAME).exists()
        {
            return Ok(Self {
                root: dir.join("data"),
                portable: true,
            });
        }

        let base = local_app_data.ok_or(PathError::NoDefaultDataDir)?;
        Ok(Self {
            root: base.join(APP_DATA_DIR_NAME),
            portable: false,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_portable(&self) -> bool {
        self.portable
    }

    pub fn library_dir(&self) -> PathBuf {
        self.root.join("Library")
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.root.join("Trash")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("state.db")
    }

    pub fn api_json_path(&self) -> PathBuf {
        self.root.join("api.json")
    }

    /// Create directories, initialize `config.json` if missing, and bootstrap `state.db` in WAL mode.
    pub fn ensure_initialized(&self) -> Result<Config, PathError> {
        for dir in [
            self.root.clone(),
            self.library_dir(),
            self.trash_dir(),
            self.backups_dir(),
        ] {
            fs::create_dir_all(&dir).map_err(|source| PathError::Io { path: dir, source })?;
        }

        let config_path = self.config_path();
        let config = if config_path.exists() {
            self.load_config()?
        } else {
            let cfg = Config::default_for_library_dir(self.library_dir());
            self.save_config(&cfg)?;
            cfg
        };

        // Ensure state.db exists and is configured in WAL mode with schema v1.
        let _db = StateDb::open(&self.db_path())?;
        Ok(config)
    }

    pub fn load_config(&self) -> Result<Config, PathError> {
        let path = self.config_path();
        let raw = fs::read_to_string(&path).map_err(|source| PathError::Io {
            path: path.clone(),
            source,
        })?;
        serde_json::from_str(&raw).map_err(|source| PathError::ConfigParse { path, source })
    }

    pub fn save_config(&self, config: &Config) -> Result<(), PathError> {
        let path = self.config_path();
        let tmp_path = self.root.join("config.json.tmp");
        let serialized =
            serde_json::to_string_pretty(config).map_err(|source| PathError::ConfigParse {
                path: path.clone(),
                source,
            })?;
        fs::write(&tmp_path, serialized).map_err(|source| PathError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        fs::rename(&tmp_path, &path).map_err(|source| PathError::Io { path, source })?;
        Ok(())
    }
}

fn default_local_app_data() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && !home.is_empty()
    {
        return Some(PathBuf::from(home).join(".local").join("share"));
    }
    None
}

/// Lexically resolve `.` and `..` components without hitting the filesystem,
/// preserving drive/UNC prefixes and root directories on Windows.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut stack: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => stack.push(comp),
            Component::CurDir => {}
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                Some(Component::Prefix(_)) | Some(Component::RootDir) => {
                    // Cannot traverse above root directory.
                }
                _ => stack.push(comp),
            },
            Component::Normal(_) => stack.push(comp),
        }
    }
    let mut out = PathBuf::new();
    for comp in stack {
        out.push(comp.as_os_str());
    }
    out
}

/// Normalize a font file path into a stable cache/database key.
///
/// Strips Windows verbatim prefixes (`\\?\`), collapses `.`/`..` segments,
/// normalizes path separators to `/`, and lowercases on Windows so path lookups
/// are case-insensitive.
pub fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let cleaned = lexical_normalize(Path::new(stripped));
    let forward = cleaned.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        forward.to_ascii_lowercase()
    } else {
        forward
    }
}

#[cfg(test)]
mod path_key_tests {
    use std::path::Path;

    use super::normalize_path_key;

    #[test]
    fn normalize_path_key_collapses_dot_and_parent_segments() {
        let traversed = Path::new(r"C:\Windows\System32\..\Fonts\.\arial.ttf");
        let canonical = Path::new(r"C:\Windows\Fonts\arial.ttf");
        assert_eq!(normalize_path_key(traversed), normalize_path_key(canonical));
    }
}
