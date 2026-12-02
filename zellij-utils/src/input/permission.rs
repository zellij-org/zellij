use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write,
    path::PathBuf,
};

use crate::{consts::ZELLIJ_PLUGIN_PERMISSIONS_CACHE, data::PermissionType};
use sha2::{Digest, Sha256};

/// Fingerprint the bytes passed to the Wasm engine, not a subsequent read of the file.
pub fn plugin_content_fingerprint(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub type GrantedPermission = HashMap<String, Vec<PermissionType>>;

#[derive(Default, Debug)]
pub struct PermissionCache {
    path: PathBuf,
    granted: GrantedPermission,
}

impl PermissionCache {
    pub fn cache(&mut self, plugin_name: String, permissions: Vec<PermissionType>) {
        self.granted.insert(plugin_name, permissions);
    }

    pub fn get_permissions(&self, plugin_name: String) -> Option<&Vec<PermissionType>> {
        self.granted.get(&plugin_name)
    }

    pub fn check_permissions(
        &self,
        plugin_name: String,
        permissions_to_check: &Vec<PermissionType>,
    ) -> bool {
        if let Some(target) = self.granted.get(&plugin_name) {
            let mut all_granted = true;
            for permission in permissions_to_check {
                if !target.contains(permission) {
                    all_granted = false;
                }
            }
            return all_granted;
        }

        false
    }

    pub fn from_path_or_default(cache_path: Option<PathBuf>) -> Self {
        let cache_path = cache_path.unwrap_or(ZELLIJ_PLUGIN_PERMISSIONS_CACHE.to_path_buf());

        let granted = match fs::read_to_string(cache_path.clone()) {
            Ok(raw_string) => PermissionCache::from_string(raw_string).unwrap_or_default(),
            Err(e) => {
                log::error!("Failed to read permission cache file: {}", e);
                GrantedPermission::default()
            },
        };

        PermissionCache {
            path: cache_path,
            granted,
        }
    }

    fn fingerprint_path(&self, plugin_name: &str) -> PathBuf {
        self.path
            .with_extension("fingerprints")
            .join(plugin_content_fingerprint(plugin_name.as_bytes()))
    }

    /// Remember the content associated with an explicit permission grant.
    /// Fingerprints are advisory and kept separate from permissions.kdl.
    pub fn record_fingerprint(
        &self,
        plugin_name: &str,
        fingerprint: &str,
    ) -> std::io::Result<()> {
        let path = self.fingerprint_path(plugin_name);
        let parent = path.parent().expect("fingerprint directory");
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(fingerprint.as_bytes())?;
        file.persist(&path).map_err(|err| err.error)?;
        Ok(())
    }

    /// Compare against the saved fingerprint without replacing it on a cache hit.
    /// Older caches have no fingerprint; use their first observed content as
    /// the baseline, without claiming it is the originally approved content.
    pub fn cached_content_changed(
        &self,
        plugin_name: &str,
        fingerprint: &str,
    ) -> std::io::Result<bool> {
        let path = self.fingerprint_path(plugin_name);
        match fs::read_to_string(&path) {
            Ok(previous) => return Ok(previous != fingerprint),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {},
            Err(err) => return Err(err),
        }
        let parent = path.parent().expect("fingerprint directory");
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(fingerprint.as_bytes())?;
        match file.persist_noclobber(&path) {
            Ok(_) => Ok(false),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                Ok(fs::read_to_string(&path)? != fingerprint)
            },
            Err(err) => Err(err.error),
        }
    }

    pub fn write_to_file(&self) -> std::io::Result<()> {
        let mut f = File::create(&self.path)?;
        write!(f, "{}", PermissionCache::to_string(&self.granted))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_fingerprint_is_not_replaced_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.kdl");
        let cache = PermissionCache::from_path_or_default(Some(path.clone()));
        let first = plugin_content_fingerprint(b"first");
        let second = plugin_content_fingerprint(b"second");
        cache.record_fingerprint("file:plugin.wasm", &first).unwrap();
        assert!(!cache.cached_content_changed("file:plugin.wasm", &first).unwrap());
        assert!(cache.cached_content_changed("file:plugin.wasm", &second).unwrap());
        let reloaded = PermissionCache::from_path_or_default(Some(path));
        assert!(reloaded.cached_content_changed("file:plugin.wasm", &second).unwrap());
        reloaded.record_fingerprint("file:plugin.wasm", &second).unwrap();
        assert!(!reloaded.cached_content_changed("file:plugin.wasm", &second).unwrap());
    }

    #[test]
    fn legacy_cache_uses_first_observed_content_per_location() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PermissionCache::from_path_or_default(Some(dir.path().join("permissions.kdl")));
        let first = plugin_content_fingerprint(b"first");
        let second = plugin_content_fingerprint(b"second");
        assert!(!cache.cached_content_changed("file:a.wasm", &first).unwrap());
        assert!(cache.cached_content_changed("file:a.wasm", &second).unwrap());
        assert!(!cache.cached_content_changed("file:b.wasm", &second).unwrap());
    }
}
