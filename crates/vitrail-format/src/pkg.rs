use std::collections::HashMap;
use std::path::{Component, Path};
use thiserror::Error;

pub const MAX_PKG_MAGIC_LEN: usize = 32;
pub const MAX_PKG_ENTRIES: usize = 65_536;
pub const MAX_PKG_PATH_LEN: usize = 4096;

#[derive(Debug, Error)]
pub enum PkgError {
    #[error("unexpected EOF while reading PKGV archive")]
    UnexpectedEof,
    #[error("invalid PKGV magic header: {0}")]
    InvalidMagic(String),
    #[error("PKGV entry count {0} exceeds safety limit {MAX_PKG_ENTRIES}")]
    TooManyEntries(usize),
    #[error("PKGV entry path length {0} exceeds limit {MAX_PKG_PATH_LEN}")]
    PathTooLong(usize),
    #[error("PKGV entry path is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    #[error("PKGV entry '{0}' violates path confinement")]
    UnsafePath(String),
    #[error("PKGV entry '{path}' payload range ({offset}..+{length}) exceeds archive size {total}")]
    OutOfBounds {
        path: String,
        offset: usize,
        length: usize,
        total: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgEntry {
    pub path: String,
    pub offset: usize,
    pub length: usize,
}

#[derive(Debug, Clone)]
pub struct PkgArchive {
    pub version: String,
    data: Vec<u8>,
    payload_base: usize,
    entries: Vec<PkgEntry>,
    index_lower: HashMap<String, usize>,
}

pub fn normalize_virtual_path(raw: &str) -> Result<String, PkgError> {
    let replaced = raw.trim().replace('\\', "/");
    let stripped = replaced.trim_start_matches('/').trim_start_matches("./");
    if stripped.is_empty() {
        return Err(PkgError::UnsafePath(raw.to_string()));
    }
    let mut parts = Vec::new();
    for comp in Path::new(stripped).components() {
        match comp {
            Component::Normal(p) => {
                let s = p
                    .to_str()
                    .ok_or_else(|| PkgError::UnsafePath(raw.to_string()))?;
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::UnsafePath(raw.to_string()));
            }
        }
    }
    if parts.is_empty() {
        return Err(PkgError::UnsafePath(raw.to_string()));
    }
    Ok(parts.join("/"))
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_u32(&mut self) -> Result<u32, PkgError> {
        let end = self.pos.checked_add(4).ok_or(PkgError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PkgError::UnexpectedEof)?;
        self.pos = end;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], PkgError> {
        let end = self.pos.checked_add(len).ok_or(PkgError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PkgError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }
}

impl PkgArchive {
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, PkgError> {
        let mut cursor = Cursor::new(&data);

        let magic_len = cursor.read_u32()? as usize;
        if !(4..=MAX_PKG_MAGIC_LEN).contains(&magic_len) {
            return Err(PkgError::InvalidMagic(format!("len={magic_len}")));
        }
        let magic_bytes = cursor.read_bytes(magic_len)?;
        let version = std::str::from_utf8(magic_bytes)?.to_string();
        if !version.starts_with("PKGV") {
            return Err(PkgError::InvalidMagic(version));
        }

        let entry_count = cursor.read_u32()? as usize;
        if entry_count > MAX_PKG_ENTRIES {
            return Err(PkgError::TooManyEntries(entry_count));
        }
        // Each PKGV entry occupies at least 13 bytes (4B path_len + 1B path + 4B offset + 4B length).
        let remaining = data.len().saturating_sub(cursor.pos);
        if entry_count > remaining / 13 {
            return Err(PkgError::UnexpectedEof);
        }

        let mut entries = Vec::with_capacity(entry_count);
        let mut index_lower = HashMap::with_capacity(entry_count);

        for i in 0..entry_count {
            let path_len = cursor.read_u32()? as usize;
            if path_len == 0 || path_len > MAX_PKG_PATH_LEN {
                return Err(PkgError::PathTooLong(path_len));
            }
            let raw_path = std::str::from_utf8(cursor.read_bytes(path_len)?)?;
            let path = normalize_virtual_path(raw_path)?;
            let offset = cursor.read_u32()? as usize;
            let length = cursor.read_u32()? as usize;
            index_lower.insert(path.to_ascii_lowercase(), i);
            entries.push(PkgEntry {
                path,
                offset,
                length,
            });
        }

        let payload_base = cursor.pos;
        for entry in &entries {
            let end = payload_base
                .checked_add(entry.offset)
                .and_then(|s| s.checked_add(entry.length))
                .ok_or_else(|| PkgError::OutOfBounds {
                    path: entry.path.clone(),
                    offset: entry.offset,
                    length: entry.length,
                    total: data.len(),
                })?;
            if end > data.len() {
                return Err(PkgError::OutOfBounds {
                    path: entry.path.clone(),
                    offset: entry.offset,
                    length: entry.length,
                    total: data.len(),
                });
            }
        }

        Ok(Self {
            version,
            data,
            payload_base,
            entries,
            index_lower,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, anyhow::Error> {
        let data = std::fs::read(path)?;
        Ok(Self::from_bytes(data)?)
    }

    pub fn entries(&self) -> &[PkgEntry] {
        &self.entries
    }

    pub fn get(&self, virtual_path: &str) -> Option<&[u8]> {
        let norm = normalize_virtual_path(virtual_path).ok()?;
        let idx = *self.index_lower.get(&norm.to_ascii_lowercase())?;
        let entry = &self.entries[idx];
        let start = self.payload_base + entry.offset;
        Some(&self.data[start..start + entry.length])
    }

    pub fn get_str(&self, virtual_path: &str) -> Option<&str> {
        let bytes = self.get(virtual_path)?;
        std::str::from_utf8(bytes)
            .ok()
            .map(|s| s.trim_start_matches('\u{feff}'))
    }
}

/// Clean-room synthetic PKGV builder for AGPL-3.0 unit tests and fixtures.
pub fn build_synthetic_pkg(version: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(version.len() as u32).to_le_bytes());
    out.extend_from_slice(version.as_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());

    let mut offset = 0u32;
    for (path, payload) in files {
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        offset += payload.len() as u32;
    }

    for (_, payload) in files {
        out.extend_from_slice(payload);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_pkgv0001_and_pkgv0024_case_insensitively() {
        for ver in ["PKGV0001", "PKGV0024"] {
            let bytes = build_synthetic_pkg(
                ver,
                &[
                    ("scene.json", br#"{"general":{}}"#),
                    ("models/Без имени-1.json", br#"{"material":"a"}"#),
                ],
            );
            let pkg = PkgArchive::from_bytes(bytes).expect("valid pkg");
            assert_eq!(pkg.version, ver);
            assert_eq!(pkg.entries().len(), 2);
            assert_eq!(pkg.get_str("SCENE.JSON"), Some(r#"{"general":{}}"#));
            assert!(pkg.get("models/Без имени-1.json").is_some());
        }
    }

    #[test]
    fn rejects_truncated_and_traversal_archives() {
        assert!(matches!(
            PkgArchive::from_bytes(b"\x08\x00\x00\x00PKGV".to_vec()),
            Err(PkgError::UnexpectedEof)
        ));

        let evil = build_synthetic_pkg("PKGV0001", &[("../escape.txt", b"nope")]);
        assert!(matches!(
            PkgArchive::from_bytes(evil),
            Err(PkgError::UnsafePath(_))
        ));
    }

    #[test]
    fn rejects_inflated_entry_count_without_large_allocation() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&8u32.to_le_bytes());
        buf.extend_from_slice(b"PKGV0001");
        buf.extend_from_slice(&(MAX_PKG_ENTRIES as u32).to_le_bytes());
        assert!(matches!(
            PkgArchive::from_bytes(buf),
            Err(PkgError::UnexpectedEof)
        ));
    }
}
