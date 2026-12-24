//! `@font-face` webfont support: download each `src` URL into a per-user
//! cache and register the file with fontconfig as an *application font*
//! (`FcConfigAppFontAddFile`), so any pango fontmap created afterwards can
//! match the family by name.
//!
//! Call [`install_webfonts`] **before** creating a [`crate::PangoMetrics`]:
//! metrics and painting both use a fresh fontmap so the new fonts are
//! visible even though GTK already created the default fontmap earlier.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// URLs already registered this process (fontconfig rejects duplicates).
static INSTALLED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Raw fontconfig FFI. `FcConfigAppFontAddFile` adds a font file to the
/// current config as an application font; pango/fontconfig pick it up on
/// the next match query.
#[allow(unsafe_code)]
mod fc {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    use std::path::Path;

    #[repr(C)]
    pub struct FcConfig {
        _private: [u8; 0],
    }

    #[link(name = "fontconfig")]
    extern "C" {
        fn FcConfigGetCurrent() -> *mut FcConfig;
        fn FcConfigAppFontAddFile(config: *mut FcConfig, file: *const c_char) -> c_int;
    }

    pub fn add_app_font(path: &Path) -> bool {
        let Ok(c) = CString::new(path.to_string_lossy().as_bytes()) else {
            return false;
        };
        unsafe { FcConfigAppFontAddFile(FcConfigGetCurrent(), c.as_ptr()) == 1 }
    }
}

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("donnatella").join("fonts")
}

fn ext_for(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let lower = path.to_ascii_lowercase();
    for (ext, marker) in [
        ("ttf", ".ttf"),
        ("otf", ".otf"),
        ("ttc", ".ttc"),
        ("woff", ".woff"),
        ("woff2", ".woff2"),
    ] {
        if lower.ends_with(marker) {
            return ext;
        }
    }
    "bin"
}

/// Pick the `src` we are most likely to render: prefer ttf/otf/ttc/woff
/// over woff2 (needs a brotli-enabled freetype).
fn pick_src(srcs: &[String]) -> Option<String> {
    let score = |u: &str| -> u8 {
        let l = u.to_ascii_lowercase();
        if l.contains(".woff2") {
            4
        } else if l.contains(".woff") {
            3
        } else if l.contains(".ttc") {
            2
        } else if l.contains(".otf") {
            1
        } else if l.contains(".ttf") {
            0
        } else {
            5
        }
    };
    srcs.iter().min_by_key(|u| score(u)).cloned()
}

/// Download and register every `@font-face` in `css`. `base_url` resolves
/// relative `src` URLs; `loader` fetches absolute URLs. Returns how many
/// font files were newly registered with fontconfig.
pub fn install_webfonts(
    css: &str,
    base_url: Option<&str>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> usize {
    let faces = donnatella_css::collect_font_faces(css);
    let mut installed = 0;
    let mut guard = INSTALLED.lock().unwrap();
    let seen = guard.get_or_insert_with(HashSet::new);
    for face in &faces {
        if face.family.is_empty() {
            continue;
        }
        let Some(src) = pick_src(&face.srcs) else { continue };
        let abs = match base_url {
            Some(b) => donnatella_net::Url::parse(b)
                .and_then(|u| u.join(&src))
                .map(|u| u.to_string())
                .unwrap_or_else(|_| src.clone()),
            None => src.clone(),
        };
        if !seen.insert(abs.clone()) {
            continue;
        }
        let dir = cache_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        abs.hash(&mut h);
        let path = dir.join(format!("{:016x}.{}", h.finish(), ext_for(&abs)));
        if !path.exists() {
            let Some(bytes) = loader(&abs) else { continue };
            if bytes.len() < 64 {
                continue;
            }
            if std::fs::write(&path, &bytes).is_err() {
                continue;
            }
        }
        if fc::add_app_font(&path) {
            installed += 1;
            eprintln!("[donnatella] webfont: {} ({}) <- {}", face.family, ext_for(&abs), abs);
        } else {
            eprintln!("[donnatella] webfont rejected by fontconfig: {} <- {}", face.family, abs);
        }
    }
    installed
}
