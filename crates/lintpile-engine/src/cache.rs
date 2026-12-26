use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{Diagnostic, FileMetadata, Linter, LintpileConfig, WorkspaceFileSummary};
use serde::{Deserialize, Serialize};
use tracing::debug;

fn executable_digest(path: &Path) -> io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(hasher.finalize())
}

fn running_executable() -> io::Result<blake3::Hash> {
    // Follow the running image, not a newer installation at its former path.
    #[cfg(target_os = "linux")]
    let path = Path::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let path = &env::current_exe()?;
    executable_digest(path)
}

/// Without an executable identity, callers must bypass both cache reads and writes.
pub fn analysis_key(config: &LintpileConfig, linters: &[Box<dyn Linter>]) -> Option<String> {
    // A process may run multiple checks. Never re-read a replacement between them.
    static IMAGE: OnceLock<io::Result<blake3::Hash>> = OnceLock::new();
    key_for_image(config, linters, IMAGE.get_or_init(running_executable))
}

fn key_for_image(
    config: &LintpileConfig,
    linters: &[Box<dyn Linter>],
    image: &io::Result<blake3::Hash>,
) -> Option<String> {
    let digest = image.as_ref().ok()?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(config.cache_fingerprint().as_bytes());
    for linter in linters {
        for input in [linter.name(), linter.cache_key()] {
            hasher.update(blake3::hash(input.as_bytes()).as_bytes());
        }
    }
    hasher.update(digest.as_bytes());
    Some(hasher.finalize().to_hex().to_string())
}

pub(super) struct AnalysisCache {
    pub loaded: DiskCache,
    pub next: Mutex<DiskCache>,
}

impl AnalysisCache {
    pub fn open(path: &Utf8Path, key: String, scoped: bool) -> Self {
        let loaded = DiskCache::load(path, &key);
        // Scoped checks must retain entries for files not in the selection.
        let next = if scoped {
            loaded.clone()
        } else {
            DiskCache::empty(key)
        };
        Self {
            loaded,
            next: Mutex::new(next),
        }
    }
}

const CACHE_SCHEMA_VERSION: u32 = 2;

/// Preserve the original text classification without decoding cache hits again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextState {
    Available,
    OverLimit,
    Binary,
    InvalidUtf8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedFileEntry {
    pub content_hash: String,
    pub text_state: TextState,
    pub size: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub suppressed_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskCache {
    pub version: u32,
    pub tool_version: String,
    pub config_hash: String,
    pub entries: BTreeMap<String, CachedFileEntry>,
}

impl DiskCache {
    pub fn empty(config_hash: String) -> Self {
        Self {
            version: CACHE_SCHEMA_VERSION,
            tool_version: env!("CARGO_PKG_VERSION").to_string(),
            config_hash,
            entries: BTreeMap::new(),
        }
    }

    pub fn cache_file_path(root: &Utf8Path, custom_dir: Option<&Utf8Path>) -> Utf8PathBuf {
        let base_dir = custom_dir.map_or_else(default_cache_dir, |dir| root.join(dir));
        let root_hash = blake3::hash(root.as_str().replace('\\', "/").as_bytes()).to_hex();
        base_dir.join(format!("lintpile-cache-{}.json", &root_hash[..16]))
    }

    pub fn load(path: &Utf8Path, expected_config_hash: &str) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::empty(expected_config_hash.to_string());
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(cache)
                if cache.version == CACHE_SCHEMA_VERSION
                    && cache.tool_version == env!("CARGO_PKG_VERSION")
                    && cache.config_hash == expected_config_hash =>
            {
                debug!(path = %path, entries = cache.entries.len(), "loaded incremental disk cache");
                cache
            }
            _ => Self::empty(expected_config_hash.to_string()),
        }
    }

    pub fn save(&self, path: &Utf8Path) {
        if let Some(parent) = path.parent() {
            if !parent.as_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        if let Ok(json) = serde_json::to_string(self) {
            let _ = fs::write(path, json);
        }
    }

    /// Computes a fast `blake3` key incorporating file bytes plus metadata fields that affect rules.
    pub fn file_fingerprint(bytes: &[u8], meta: &FileMetadata) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(bytes);
        hasher.update(&meta.size.to_le_bytes());
        hasher.update(&[u8::from(meta.is_symlink), u8::from(meta.is_executable)]);
        if let Some(target) = &meta.symlink_target {
            hasher.update(target.as_str().as_bytes());
        }
        hasher.finalize().to_hex()[..16].to_string()
    }

    pub fn get(&self, rel_path: &Utf8Path, content_hash: &str) -> Option<&CachedFileEntry> {
        let key = rel_path.as_str().replace('\\', "/");
        self.entries
            .get(&key)
            .filter(|entry| entry.content_hash == content_hash)
    }

    pub fn insert(
        &mut self,
        rel_path: &Utf8Path,
        content_hash: String,
        summary: &WorkspaceFileSummary,
        text_state: TextState,
        diagnostics: Vec<Diagnostic>,
        suppressed_count: usize,
    ) {
        let key = rel_path.as_str().replace('\\', "/");
        self.entries.insert(
            key,
            CachedFileEntry {
                content_hash,
                text_state,
                size: summary.size,
                diagnostics,
                suppressed_count,
            },
        );
    }
}

fn default_cache_dir() -> Utf8PathBuf {
    let base = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    Utf8PathBuf::from(base).join(".lintpile-cache")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_identity_tracks_bytes_even_when_metadata_matches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tool");
        let config = LintpileConfig::default();
        let key = || key_for_image(&config, &[], &executable_digest(&path));
        assert_eq!(key(), None);
        let mut bytes = vec![0; 128 * 1024];
        fs::write(&path, &bytes).unwrap();
        let stamp = path.metadata().unwrap().modified().unwrap();
        let first = key().unwrap();
        assert_eq!(Some(&first), key().as_ref());

        *bytes.last_mut().unwrap() = 1;
        fs::write(&path, &bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(stamp, path.metadata().unwrap().modified().unwrap());
        assert_ne!(first, key().unwrap());
    }
}
