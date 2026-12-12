use std::path::Path;

/// Whether the server can start its daemonized process in this directory.
///
/// The server adopts the working directory of the client that spawned it. When the client runs
/// in a directory the current user is not allowed to enter (for example another user's home),
/// daemonizing there fails with `EACCES` and the server exits with a panic.
#[cfg(unix)]
pub fn is_usable_working_directory(path: &Path) -> bool {
    // Entering a directory (`chdir`) needs the search (execute) permission on it, which is
    // exactly what `access(X_OK)` checks, and it leaves the working directory of this process
    // alone. Opening the directory instead would test the read permission: the two are
    // independent, so `File::open` classifies a search-only directory as unusable and a
    // read-only one as usable.
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
        },
        _ => false,
    }
}

#[cfg(not(unix))]
pub fn is_usable_working_directory(path: &Path) -> bool {
    path.is_dir()
}

#[cfg(all(test, unix))]
mod tests {
    use super::is_usable_working_directory;
    use nix::unistd::{geteuid, Uid};
    use std::os::unix::fs::PermissionsExt;

    fn is_root() -> bool {
        geteuid() == Uid::from_raw(0)
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zellij-working-directory-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Set the mode of `dir` and check `expected`, restoring permissions first
    /// so that a failing assertion cannot leave an unremovable directory behind.
    fn assert_usable_with_mode(dir: &std::path::Path, mode: u32, expected: bool) {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let usable = is_usable_working_directory(dir);
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(usable, expected, "mode {:#o}", mode);
    }

    #[test]
    fn a_directory_the_user_owns_is_usable() {
        let dir = temp_dir("owned");
        assert!(is_usable_working_directory(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_directory_without_search_permission_is_not_usable() {
        if is_root() {
            // Root ignores directory permissions, so the case cannot be built here.
            return;
        }
        let dir = temp_dir("no-search");
        assert_usable_with_mode(&dir, 0o000, false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_directory_with_only_search_permission_is_usable() {
        if is_root() {
            return;
        }
        // `chdir` into a search-only directory succeeds even though it cannot be opened.
        let dir = temp_dir("search-only");
        assert_usable_with_mode(&dir, 0o100, true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_directory_with_only_read_permission_is_not_usable() {
        if is_root() {
            return;
        }
        // A read-only directory can be opened, but `chdir` into it fails with `EACCES`.
        let dir = temp_dir("read-only");
        assert_usable_with_mode(&dir, 0o400, false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_regular_file_and_a_missing_path_are_not_usable() {
        let dir = temp_dir("file");
        let file = dir.join("file");
        std::fs::write(&file, b"contents").unwrap();
        assert!(!is_usable_working_directory(&file));
        assert!(!is_usable_working_directory(&dir.join("missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
