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
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{:02x}", byte)).collect()
}

pub type GrantedPermission = HashMap<String, Vec<PermissionType>>;

#[derive(Default, Debug)]
pub struct PermissionCache {
    path: PathBuf,
    granted: GrantedPermission,
}

impl PermissionCache {
    /// Adds the permissions to the plugin's cached grant, and returns whether that changed the cache.
    pub fn cache(&mut self, plugin_name: String, permissions: Vec<PermissionType>) -> bool {
        let mut added = !self.granted.contains_key(&plugin_name);
        let cached = self.granted.entry(plugin_name).or_default();
        for permission in permissions {
            if !cached.contains(&permission) {
                cached.push(permission);
                added = true;
            }
        }
        added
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
    pub fn record_fingerprint(&self, plugin_name: &str, fingerprint: &str) -> std::io::Result<()> {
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

    /// Replaces the file in one step, so a plugin loading meanwhile never reads it half written.
    pub fn write_to_file(&self) -> std::io::Result<()> {
        let file_name = self
            .path
            .file_name()
            .ok_or_else(|| std::io::Error::other("the permission cache path has no file name"))?
            .to_string_lossy();
        let temporary =
            self.path
                .with_file_name(format!(".{}.{}.tmp", file_name, std::process::id()));
        let replace = || {
            {
                let mut f = File::create(&temporary)?;
                write!(f, "{}", PermissionCache::to_string(&self.granted))?;
                f.sync_all()?;
            }
            fs::rename(&temporary, &self.path)
        };
        replace().inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_at(path: &std::path::Path) -> PermissionCache {
        PermissionCache::from_path_or_default(Some(path.to_path_buf()))
    }

    #[test]
    fn caching_adds_to_the_plugins_grant_and_reports_whether_it_grew() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = cache_at(&dir.path().join("permissions.kdl"));
        let plugin = || "plugin".to_owned();
        assert!(cache.cache(plugin(), vec![PermissionType::ReadApplicationState]));
        assert!(cache.cache(
            plugin(),
            vec![PermissionType::RunCommands, PermissionType::RunCommands]
        ));
        assert!(!cache.cache(
            plugin(),
            vec![
                PermissionType::RunCommands,
                PermissionType::ReadApplicationState
            ]
        ));
        assert!(!cache.cache(plugin(), vec![PermissionType::ReadApplicationState]));
        assert_eq!(
            cache.get_permissions(plugin()),
            Some(&vec![
                PermissionType::ReadApplicationState,
                PermissionType::RunCommands
            ])
        );

        assert!(cache.cache(
            "other plugin".to_owned(),
            vec![PermissionType::WriteToStdin]
        ));
        assert!(!cache.check_permissions(
            "other plugin".to_owned(),
            &vec![PermissionType::RunCommands]
        ));
        assert_eq!(cache.get_permissions(plugin()).map(Vec::len), Some(2));

        assert!(cache.cache("empty plugin".to_owned(), vec![]));
        assert!(!cache.cache("empty plugin".to_owned(), vec![]));
        assert!(cache.check_permissions("empty plugin".to_owned(), &vec![]));
    }

    #[test]
    fn writing_the_cache_replaces_the_file_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.kdl");
        fs::write(&path, "stale").unwrap();
        let mut cache = cache_at(&path);
        cache.cache("plugin".to_owned(), vec![PermissionType::RunCommands]);
        cache.write_to_file().unwrap();

        let read_back = cache_at(&path);
        assert!(
            read_back.check_permissions("plugin".to_owned(), &vec![PermissionType::RunCommands])
        );
        let files: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(
            files.len(),
            1,
            "only the cache itself is left in the folder"
        );
    }

    #[test]
    fn a_reader_never_sees_the_cache_empty_while_it_is_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.kdl");
        let mut cache = cache_at(&path);
        cache.cache("plugin".to_owned(), vec![PermissionType::RunCommands]);
        cache.write_to_file().unwrap();

        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let writer_start = start.clone();
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            let cache = cache_at(&writer_path);
            writer_start.wait();
            for _ in 0..500 {
                cache.write_to_file().unwrap();
            }
        });
        start.wait();
        loop {
            assert!(
                cache_at(&path)
                    .check_permissions("plugin".to_owned(), &vec![PermissionType::RunCommands]),
                "a read during a rewrite lost the cached grant"
            );
            if writer.is_finished() {
                break;
            }
        }
        writer.join().unwrap();
    }

    #[test]
    fn a_failed_write_keeps_the_old_cache_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.kdl");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "").unwrap();
        let mut cache = cache_at(&path);
        cache.cache("plugin".to_owned(), vec![PermissionType::RunCommands]);

        assert!(cache.write_to_file().is_err());
        let files: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(files.len(), 1, "the temporary file was removed");
        assert!(path.join("keep").exists());
    }
    #[test]
    fn cached_fingerprint_is_not_replaced_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.kdl");
        let cache = PermissionCache::from_path_or_default(Some(path.clone()));
        let first = plugin_content_fingerprint(b"first");
        let second = plugin_content_fingerprint(b"second");
        cache
            .record_fingerprint("file:plugin.wasm", &first)
            .unwrap();
        assert!(!cache
            .cached_content_changed("file:plugin.wasm", &first)
            .unwrap());
        assert!(cache
            .cached_content_changed("file:plugin.wasm", &second)
            .unwrap());
        let reloaded = PermissionCache::from_path_or_default(Some(path));
        assert!(reloaded
            .cached_content_changed("file:plugin.wasm", &second)
            .unwrap());
        reloaded
            .record_fingerprint("file:plugin.wasm", &second)
            .unwrap();
        assert!(!reloaded
            .cached_content_changed("file:plugin.wasm", &second)
            .unwrap());
    }

    #[test]
    fn legacy_cache_uses_first_observed_content_per_location() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PermissionCache::from_path_or_default(Some(dir.path().join("permissions.kdl")));
        let first = plugin_content_fingerprint(b"first");
        let second = plugin_content_fingerprint(b"second");
        assert!(!cache.cached_content_changed("file:a.wasm", &first).unwrap());
        assert!(cache
            .cached_content_changed("file:a.wasm", &second)
            .unwrap());
        assert!(!cache
            .cached_content_changed("file:b.wasm", &second)
            .unwrap());
    }
}
