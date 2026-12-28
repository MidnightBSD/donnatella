//! Per-user directories, following the XDG Base Directory Specification.
//!
//! - cookies, bookmarks and localStorage: `$XDG_DATA_HOME/donnatella`,
//!   by default `~/.local/share/donnatella`
//! - webfonts and the HTTP cache: `$XDG_CACHE_HOME/donnatella`, by default
//!   `~/.cache/donnatella`. Everything there may be deleted at any time.
//!
//! There are no configuration files yet; they belong in `$XDG_CONFIG_HOME`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

const APP: &str = "donnatella";

/// Where data that must survive goes. `None` without a home directory.
pub fn data_dir() -> Option<PathBuf> {
    app_dir(std::env::var_os("XDG_DATA_HOME"), std::env::home_dir(), ".local/share")
}

/// Where data that can be fetched again goes. `None` without a home directory.
pub fn cache_dir() -> Option<PathBuf> {
    app_dir(std::env::var_os("XDG_CACHE_HOME"), std::env::home_dir(), ".cache")
}

/// The specification says an empty variable counts as unset and a relative
/// path is invalid and must be ignored.
fn app_dir(variable: Option<OsString>, home: Option<PathBuf>, default: &str) -> Option<PathBuf> {
    variable.map(PathBuf::from).filter(|path| path.is_absolute())
        .or_else(|| home.filter(|home| home.is_absolute()).map(|home| home.join(default)))
        .map(|base| base.join(APP))
}

/// Create `dir` and its missing parents, private to the user as the
/// specification asks. Existing directories keep their permissions.
pub fn create(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_variables_replace_the_default() {
        let dir = |variable: Option<&str>| app_dir(variable.map(Into::into), Some("/home/u".into()), ".cache");
        assert_eq!(dir(Some("/var/c")), Some("/var/c/donnatella".into()));
        for ignored in [None, Some(""), Some("relative/dir")] {
            assert_eq!(dir(ignored), Some("/home/u/.cache/donnatella".into()));
        }
        assert_eq!(app_dir(None, None, ".cache"), None);
    }

    #[cfg(unix)]
    #[test]
    fn created_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("donnatella-dirs-{}", std::process::id()));
        create(&base.join("a/b")).unwrap();
        for dir in [base.clone(), base.join("a"), base.join("a/b")] {
            assert_eq!(std::fs::metadata(dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
