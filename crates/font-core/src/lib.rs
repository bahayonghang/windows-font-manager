//! Font library domain model.
//!
//! Owns the vocabulary in `GLOSSARY.md`: a [`Face`] is one font inside a font
//! file, a **Family** groups faces by family name, and every face comes from a
//! [`Source`]. Scanning, parsing, persistence and grouping land here; this crate
//! stays free of UI and Win32 so it can be tested on its own.

use std::path::PathBuf;

/// Where a face was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// `%SystemRoot%\Fonts`: owned by Windows, never deactivated by us.
    System,
    /// `%LOCALAPPDATA%\Microsoft\Windows\Fonts`: per-user installed fonts.
    User,
    /// A **Library** folder managed by this app.
    Library,
}

impl Source {
    /// Whether the app may activate or deactivate faces from this source.
    pub fn is_toggleable(self) -> bool {
        !matches!(self, Source::System)
    }
}

/// Stable identity of a face: the font file plus the face index inside it
/// (non-zero only for TrueType/OpenType collections).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FaceId {
    pub path: PathBuf,
    pub index: u32,
}

/// One font face inside a font file.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub id: FaceId,
    pub family: String,
    pub style: String,
    pub source: Source,
    pub active: bool,
}

#[cfg(test)]
mod tests {
    use super::Source;

    #[test]
    fn system_faces_are_not_toggleable() {
        assert!(!Source::System.is_toggleable());
        assert!(Source::User.is_toggleable());
        assert!(Source::Library.is_toggleable());
    }
}
