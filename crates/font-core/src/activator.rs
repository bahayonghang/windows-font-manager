//! Activation boundary between the domain service and OS-specific font plumbing.
//!
//! Concrete Win32 activation (`AddFontResourceW`, HKCU `Fonts`, `WM_FONTCHANGE`)
//! lives exclusively in `crates/win-fonts` (`ADR-0003` / `ADR-0005`).

use std::collections::HashSet;
use std::sync::Mutex;

use thiserror::Error;

use crate::model::FaceId;
use crate::paths::normalize_path_key;

/// Whether an activation survives restarts or is reverted on app exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationMode {
    /// Persistent activation across reboots (`Activate`).
    Persistent,
    /// Temporary activation reverted on exit (`Session activation`).
    Session,
}

#[derive(Debug, Error)]
pub enum ActivatorError {
    #[error("system fonts are read-only and cannot be activated or deactivated")]
    SystemFontProtected,
    #[error("font activation failed: {0}")]
    Failed(String),
}

/// Platform-agnostic font activation seam implemented by `win-fonts` and fakes.
pub trait FontActivator: Send + Sync {
    fn activate(&self, face: &FaceId, mode: ActivationMode) -> Result<(), ActivatorError>;
    fn deactivate(&self, face: &FaceId) -> Result<(), ActivatorError>;
    /// Returns normalized path keys for currently active non-system font files.
    fn active_face_keys(&self) -> Result<HashSet<String>, ActivatorError>;
}

/// Pure in-memory activator for isolated tests and dry runs without touching Win32.
#[derive(Debug, Default)]
pub struct InMemoryFontActivator {
    active: Mutex<HashSet<String>>,
}

impl InMemoryFontActivator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_active_paths(paths: impl IntoIterator<Item = String>) -> Self {
        Self {
            active: Mutex::new(paths.into_iter().collect()),
        }
    }
}

impl FontActivator for InMemoryFontActivator {
    fn activate(&self, face: &FaceId, _mode: ActivationMode) -> Result<(), ActivatorError> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        guard.insert(normalize_path_key(&face.path));
        Ok(())
    }

    fn deactivate(&self, face: &FaceId) -> Result<(), ActivatorError> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        guard.remove(&normalize_path_key(&face.path));
        Ok(())
    }

    fn active_face_keys(&self) -> Result<HashSet<String>, ActivatorError> {
        let guard = self
            .active
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        Ok(guard.clone())
    }
}
