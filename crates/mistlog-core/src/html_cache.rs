use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cache::CacheKey;
use crate::error::{MistLogError, Result};

const HTML_CACHE_SCHEMA_VERSION: u32 = 1;
const HTML_DIR_NAME: &str = "html";
const HTML_SCRIPTS_DIR_NAME: &str = "html_scripts";
const HTML_INDEX_FILE_NAME: &str = "html_index.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HtmlCacheEntry {
    key: CacheKey,
    size_bytes: u64,
    access_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HtmlCacheIndex {
    schema_version: u32,
    #[serde(default)]
    next_seq: u64,
    #[serde(default)]
    entries: HashMap<CacheKey, HtmlCacheEntry>,
}

impl Default for HtmlCacheIndex {
    fn default() -> Self {
        Self {
            schema_version: HTML_CACHE_SCHEMA_VERSION,
            next_seq: 1,
            entries: HashMap::new(),
        }
    }
}

/// LRU disk cache for generated Elite Insights offline HTML reports.
///
/// Shared external JS/CSS assets live in `html_scripts/` and are never evicted by LRU cleanup.
pub struct HtmlCache {
    html_dir: PathBuf,
    scripts_dir: PathBuf,
    index_path: PathBuf,
    max_bytes: u64,
    index: HtmlCacheIndex,
}

impl HtmlCache {
    /// Opens or initializes an HTML cache rooted at `cache_root` with an LRU size cap of
    /// `max_mb` megabytes.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if creating cache directories or reading an existing
    /// `html_index.json` fails (other than `NotFound`), or [`MistLogError::Json`] if resetting
    /// the index fails.
    pub fn open(cache_root: &Path, max_mb: u64) -> Result<Self> {
        let html_dir = cache_root.join(HTML_DIR_NAME);
        let scripts_dir = cache_root.join(HTML_SCRIPTS_DIR_NAME);
        let index_path = cache_root.join(HTML_INDEX_FILE_NAME);

        fs::create_dir_all(&html_dir).map_err(|err| MistLogError::io_path(&html_dir, err))?;
        fs::create_dir_all(&scripts_dir).map_err(|err| MistLogError::io_path(&scripts_dir, err))?;

        let mut cache = Self {
            html_dir,
            scripts_dir,
            index_path,
            max_bytes: max_mb.saturating_mul(1024 * 1024),
            index: HtmlCacheIndex::default(),
        };

        match fs::read_to_string(&cache.index_path) {
            Ok(content) => match serde_json::from_str::<HtmlCacheIndex>(&content) {
                Ok(parsed) if parsed.schema_version == HTML_CACHE_SCHEMA_VERSION => {
                    cache.index = parsed;
                }
                Ok(stale) => {
                    tracing::info!(
                        found = stale.schema_version,
                        expected = HTML_CACHE_SCHEMA_VERSION,
                        "HTML cache schema version changed, resetting cache"
                    );
                    cache.clear()?;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "HTML cache index corrupted, resetting cache");
                    cache.clear()?;
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(MistLogError::io_path(&cache.index_path, err)),
        }

        Ok(cache)
    }

    pub fn html_dir(&self) -> &Path {
        &self.html_dir
    }

    /// Returns the shared directory for `HtmlExternalScriptsPath`.
    /// Never evicted by LRU cleanup or [`Self::clear`].
    pub fn scripts_dir(&self) -> &Path {
        &self.scripts_dir
    }

    pub fn len(&self) -> usize {
        self.index.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.entries.is_empty()
    }

    pub fn total_bytes(&self) -> u64 {
        self.index.entries.values().map(|e| e.size_bytes).sum()
    }

    /// Returns the path to a cached HTML report for `key`, bumping its LRU sequence number.
    /// Prunes the index entry if the underlying `.html` file was deleted externally.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] or [`MistLogError::Json`] if persisting `html_index.json`
    /// fails.
    pub fn get(&mut self, key: &CacheKey) -> Result<Option<PathBuf>> {
        if !self.index.entries.contains_key(key) {
            return Ok(None);
        }

        let path = self.entry_path(key);
        if !path.is_file() {
            self.index.entries.remove(key);
            self.save_index()?;
            return Ok(None);
        }

        let seq = self.next_access_seq();
        if let Some(entry) = self.index.entries.get_mut(key) {
            entry.access_seq = seq;
        }
        self.save_index()?;
        Ok(Some(path))
    }

    /// Moves a generated HTML file into the cache under `key`, enforces the LRU byte cap
    /// (never evicting `key` itself and never touching `html_scripts/`), and returns the cached
    /// path.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if moving/copying or reading the file fails, or
    /// [`MistLogError::Json`] if persisting `html_index.json` fails.
    pub fn put_file(&mut self, key: &CacheKey, generated_html: &Path) -> Result<PathBuf> {
        let dest = self.entry_path(key);
        move_file(generated_html, &dest)?;

        let size_bytes = fs::metadata(&dest)
            .map_err(|err| MistLogError::io_path(&dest, err))?
            .len();

        let seq = self.next_access_seq();
        self.index.entries.insert(
            key.clone(),
            HtmlCacheEntry {
                key: key.clone(),
                size_bytes,
                access_seq: seq,
            },
        );

        self.evict_over_cap(key)?;
        self.save_index()?;
        Ok(dest)
    }

    /// Removes a single cached HTML entry and deletes its `.html` file if present.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if deleting the file fails with an error other than
    /// `NotFound`, or [`MistLogError::IoPath`] / [`MistLogError::Json`] if persisting
    /// `html_index.json` fails.
    pub fn remove(&mut self, key: &CacheKey) -> Result<bool> {
        if self.index.entries.remove(key).is_none() {
            return Ok(false);
        }

        let path = self.entry_path(key);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(MistLogError::io_path(&path, err)),
        }

        self.save_index()?;
        Ok(true)
    }

    /// Deletes all cached `.html` files while preserving the shared `html_scripts/` directory.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if removing or recreating `html_dir` fails, or
    /// [`MistLogError::Json`] if persisting `html_index.json` fails.
    pub fn clear(&mut self) -> Result<()> {
        if self.html_dir.exists() {
            fs::remove_dir_all(&self.html_dir)
                .map_err(|err| MistLogError::io_path(&self.html_dir, err))?;
        }
        fs::create_dir_all(&self.html_dir)
            .map_err(|err| MistLogError::io_path(&self.html_dir, err))?;
        self.index = HtmlCacheIndex::default();
        self.save_index()
    }

    fn entry_path(&self, key: &CacheKey) -> PathBuf {
        self.html_dir.join(format!("{key}.html"))
    }

    fn next_access_seq(&mut self) -> u64 {
        let seq = self.index.next_seq;
        self.index.next_seq = self.index.next_seq.saturating_add(1);
        seq
    }

    fn evict_over_cap(&mut self, keep_key: &CacheKey) -> Result<()> {
        while self.total_bytes() > self.max_bytes {
            let victim = self
                .index
                .entries
                .values()
                .filter(|entry| &entry.key != keep_key)
                .min_by(|a, b| {
                    a.access_seq
                        .cmp(&b.access_seq)
                        .then_with(|| a.key.as_str().cmp(b.key.as_str()))
                })
                .map(|entry| entry.key.clone());

            let Some(victim_key) = victim else {
                break;
            };

            self.index.entries.remove(&victim_key);
            let path = self.entry_path(&victim_key);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(MistLogError::io_path(&path, err)),
            }
        }
        Ok(())
    }

    fn save_index(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(&self.index)?;
        let tmp_name = self.index_path.file_name().map_or_else(
            || "html_index.json".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let tmp_path = self.index_path.with_file_name(format!("{tmp_name}.tmp"));
        fs::write(&tmp_path, json).map_err(|err| MistLogError::io_path(&tmp_path, err))?;
        if let Err(err) = replace_file(&tmp_path, &self.index_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(MistLogError::io_path(&self.index_path, err));
        }
        Ok(())
    }
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Ok(());
    }

    if replace_file(from, to).is_err() {
        fs::copy(from, to).map_err(|err| MistLogError::io_path(to, err))?;
        let _ = fs::remove_file(from);
    }
    Ok(())
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_err) if cfg!(windows) && to.exists() => {
            fs::remove_file(to)?;
            fs::rename(from, to)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn get_put_lru_eviction_preserves_scripts_dir_and_newest_entry() {
        let dir = tempdir().unwrap();
        let mut cache = HtmlCache::open(dir.path(), 1).unwrap();
        cache.max_bytes = 250;

        let shared_js = cache.scripts_dir().join("ei.js");
        fs::write(&shared_js, b"shared-script").unwrap();

        let k1 = CacheKey::from_parts("a", 1, 1);
        let k2 = CacheKey::from_parts("b", 1, 2);
        let k3 = CacheKey::from_parts("c", 1, 3);

        let src1 = dir.path().join("src1.html");
        let src2 = dir.path().join("src2.html");
        let src3 = dir.path().join("src3.html");
        fs::write(&src1, vec![b'1'; 100]).unwrap();
        fs::write(&src2, vec![b'2'; 100]).unwrap();
        fs::write(&src3, vec![b'3'; 100]).unwrap();

        let p1 = cache.put_file(&k1, &src1).unwrap();
        assert!(p1.is_file());
        assert!(!src1.exists());

        cache.put_file(&k2, &src2).unwrap();
        // Refresh k1 so k2 becomes LRU
        assert!(cache.get(&k1).unwrap().is_some());

        cache.put_file(&k3, &src3).unwrap();
        assert!(cache.get(&k1).unwrap().is_some());
        assert!(cache.get(&k2).unwrap().is_none());
        assert!(cache.get(&k3).unwrap().is_some());
        assert!(
            shared_js.is_file(),
            "shared html_scripts must survive eviction"
        );
    }

    #[test]
    fn prunes_externally_deleted_file_and_clear_keeps_scripts() {
        let dir = tempdir().unwrap();
        let mut cache = HtmlCache::open(dir.path(), 10).unwrap();
        let shared_css = cache.scripts_dir().join("ei.css");
        fs::write(&shared_css, b"body{}").unwrap();

        let k1 = CacheKey::from_parts("gone", 1, 1);
        let src1 = dir.path().join("gone.html");
        fs::write(&src1, b"<html></html>").unwrap();
        let cached1 = cache.put_file(&k1, &src1).unwrap();
        fs::remove_file(&cached1).unwrap();

        assert!(cache.get(&k1).unwrap().is_none());
        assert!(cache.is_empty());

        let k2 = CacheKey::from_parts("keep", 2, 2);
        let src2 = dir.path().join("keep.html");
        fs::write(&src2, b"<html>2</html>").unwrap();
        cache.put_file(&k2, &src2).unwrap();
        cache.clear().unwrap();
        assert!(cache.is_empty());
        assert!(shared_css.is_file(), "html_scripts must survive clear()");
    }
}
