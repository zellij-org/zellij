//! POSIX shared memory objects, as exposed through a filesystem (`/dev/shm` on Linux).
//!
//! Zellij exchanges images with applications and with the terminal it runs in through such
//! objects. Everything that touches them lives here, so that the rules stay the same wherever
//! they are used:
//!
//! - they exist only where the folder does (not on Windows, nor on macOS, which has no folder
//!   for them)
//! - names are plain file names inside that folder
//! - objects handed to us by someone else are opened once, without following links or blocking,
//!   and have to be regular files of the user we run as
//! - objects we create are private to us

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const DIR: &str = "/dev/shm";

/// The folder shared memory objects live in, if this system has one.
pub fn dir() -> Option<&'static Path> {
    static DIR_IF_PRESENT: OnceLock<Option<&'static Path>> = OnceLock::new();
    *DIR_IF_PRESENT.get_or_init(|| {
        let dir = Path::new(DIR);
        // on Windows "/dev/shm" would name a folder on the current drive
        (cfg!(unix) && dir.is_dir()).then_some(dir)
    })
}

/// (device, inode) of the shared memory folder. Two processes see the same objects when this is
/// equal, which is not the case across containers or machines.
pub fn dir_identity() -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(dir()?).ok()?;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Whether the shared memory folder identified by `identity` (see [`dir_identity`], `None` when
/// unknown) is the one this process sees.
pub fn shares_dir(identity: Option<(u64, u64)>) -> bool {
    identity.is_some() && identity == dir_identity()
}

/// Resolves the name of an object (with or without a leading slash) to its path. `None` when the
/// name is not a plain file name, or there is no shared memory folder.
pub fn path_for(name: &str) -> Option<PathBuf> {
    let name = name.strip_prefix('/').unwrap_or(name);
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return None;
    }
    Some(dir()?.join(name))
}

/// A name for a new object that nobody can guess, starting with `prefix`.
pub fn random_name(prefix: &str) -> String {
    format!(
        "{}-{}-{}",
        prefix,
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Creates the file `path` (not following or replacing anything that is there already) readable
/// and writable by us only, and fills it with `bytes`. Nothing is left behind on failure.
pub fn create_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

/// Opens an object created by someone else. It is opened once, without following symlinks and
/// without blocking (so that swapping it for a FIFO cannot hang us), and everything is decided
/// from that handle: it has to be a regular file owned by the user we run as, which is what an
/// object created by an application of ours looks like. Anything else is refused.
pub fn open_for_read(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.uid() != nix::unistd::geteuid().as_raw() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Opens the object (see [`open_for_read`]), hands it and its length to `read`, then unlinks it:
/// whoever is handed an object is responsible for removing it. An object that is refused is left
/// alone, so that this cannot be turned into deleting files of other users.
pub fn read_and_unlink<T>(path: &Path, read: impl FnOnce(File, u64) -> T) -> io::Result<T> {
    let file = open_for_read(path)?;
    let len = file.metadata()?.len();
    let result = read(file, len);
    let _ = std::fs::remove_file(path);
    Ok(result)
}

/// Reads up to `len` bytes of `file` from the offset `start`.
pub fn read_range(file: &mut File, start: u64, len: u64) -> io::Result<Vec<u8>> {
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve_to_plain_file_names_only() {
        let Some(dir) = dir() else {
            assert_eq!(path_for("/object"), None);
            return;
        };
        assert_eq!(path_for("/object"), Some(dir.join("object")));
        assert_eq!(path_for("object"), Some(dir.join("object")));
        for name in ["", "/", ".", "/..", "a/b", "/../etc/passwd", "a\0b"] {
            assert_eq!(path_for(name), None, "{:?}", name);
        }
    }

    #[test]
    fn only_a_known_identical_folder_is_shared() {
        assert!(!shares_dir(None));
        assert!(!shares_dir(Some((0, 0))));
        assert_eq!(shares_dir(dir_identity()), dir_identity().is_some());
    }

    #[test]
    fn random_names_differ() {
        assert_ne!(random_name("zellij"), random_name("zellij"));
        assert!(random_name("zellij").starts_with("zellij-"));
    }

    #[test]
    fn private_objects_are_created_once_and_for_us_only() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("object");
        create_private(&path, b"abc").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        assert!(create_private(&path, b"def").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_object_is_unlinked_and_a_refused_one_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let object = folder.path().join("object");
        std::fs::write(&object, b"0123456789").unwrap();

        let link = folder.path().join("link");
        std::os::unix::fs::symlink(&object, &link).unwrap();
        assert!(read_and_unlink(&link, |_, _| ()).is_err());
        assert!(link.symlink_metadata().is_ok(), "a refused link stays");
        assert!(object.exists());

        let fifo = folder.path().join("fifo");
        let c_path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: c_path is a valid NUL terminated path
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert!(read_and_unlink(&fifo, |_, _| ()).is_err());
        assert!(fifo.exists(), "a refused FIFO stays");

        let read = read_and_unlink(&object, |mut file, len| {
            (len, read_range(&mut file, 2, 3).unwrap())
        })
        .unwrap();
        assert_eq!(read, (10, b"234".to_vec()));
        assert!(!object.exists());
    }
}
