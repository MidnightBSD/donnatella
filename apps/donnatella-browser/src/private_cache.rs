//! Only touch session directories we created under our private cache root.
//! Holding the root lock across creation closes the gap before the lease is taken.
use std::{
    fs::{self, File},
    io,
    path::Path,
};
use tempfile::TempDir;

pub struct Session {
    dir: TempDir,
    _lease: File,
}

impl Session {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

pub fn startup(private: bool) -> io::Result<Option<Session>> {
    let Some(base) = donnatella_storage::dirs::cache_dir() else {
        if !private {
            return Ok(None);
        }
        let dir = tempfile::tempdir()?;
        return Ok(Some(Session {
            _lease: File::open(dir.path())?,
            dir,
        }));
    };
    let root = base.join("private-sessions");
    if !private && !root.exists() {
        return Ok(None);
    }
    donnatella_storage::dirs::create(&root)?;
    sessions(&root, private)
}

fn sessions(root: &Path, private: bool) -> io::Result<Option<Session>> {
    if !root.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid private session directory"));
    }
    let guard = File::open(root)?;
    guard.lock()?;
    for entry in fs::read_dir(root)?.flatten() {
        if !entry.file_name().as_encoded_bytes().starts_with(b"fonts-")
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let Ok(lease) = File::open(entry.path()) else {
            continue;
        };
        if lease.try_lock().is_ok() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    if !private {
        return Ok(None);
    }
    let dir = tempfile::Builder::new().prefix("fonts-").tempdir_in(root)?;
    let lease = File::open(dir.path())?;
    lease.try_lock()?;
    Ok(Some(Session { dir, _lease: lease }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_reaps_only_abandoned_session_directories() {
        let root = tempfile::tempdir().unwrap();
        let live = sessions(root.path(), true).unwrap().unwrap();
        let stale = sessions(root.path(), true).unwrap().unwrap();
        let abandoned = stale.dir.keep();
        drop(stale._lease);
        fs::write(abandoned.join("font"), b"abandoned").unwrap();
        let unrelated = root.path().join("other");
        fs::create_dir(&unrelated).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&unrelated, root.path().join("fonts-link")).unwrap();
        sessions(root.path(), false).unwrap();
        assert!(live.path().exists());
        assert!(!abandoned.exists());
        assert!(unrelated.exists());
        #[cfg(unix)]
        assert!(root.path().join("fonts-link").is_symlink());
        let path = live.path().to_owned();
        drop(live);
        assert!(!path.exists());
    }
}
