//! The `User-Agent` sent with requests and reported to scripts.

use std::process::Command;
use std::sync::OnceLock;

/// Operating system and machine, such as `Linux x86_64` or `MidnightBSD amd64`.
pub fn platform() -> &'static str {
    static PLATFORM: OnceLock<String> = OnceLock::new();
    PLATFORM.get_or_init(|| {
        // `uname` rather than the build target, which may not tell
        // MidnightBSD apart from FreeBSD.
        Command::new("uname")
            .arg("-sm")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|name| clean(&name))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("{} {}", std::env::consts::OS, std::env::consts::ARCH))
    })
}

/// Keep only characters that are safe inside a header comment.
fn clean(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
        .collect()
}

/// `Mozilla/5.0 (X11; <platform>) Donnatella/<major>.<minor>`
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 (X11; {}) Donnatella/{}.{}",
        platform(),
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_browser_compatibility_and_system() {
        let agent = user_agent();
        assert!(agent.starts_with("Mozilla/5.0 (X11; "), "{agent}");
        assert!(agent.ends_with(") Donnatella/0.1"), "{agent}");
        assert!(agent.contains(platform()) && !platform().is_empty());
    }

    #[test]
    fn platform_text_cannot_break_the_header() {
        assert_eq!(clean("Linux x86_64\n"), "Linux x86_64");
        assert_eq!(clean("a);\r\nX: b"), "aX b");
    }
}
