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

static SESSION_CACHE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Set before starting any page workers in a private browser process.
pub fn set_session_cache(path: PathBuf) {
    SESSION_CACHE.set(path).expect("font cache already configured");
}

fn cache_dir() -> PathBuf {
    if let Some(path) = SESSION_CACHE.get() {
        return path.clone();
    }
    donnatella_storage::dirs::cache_dir()
        .unwrap_or_else(|| std::env::temp_dir().join(format!("donnatella-{}", std::process::id())))
        .join("fonts")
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

/// True if `bytes` carry a recognized font signature (sfnt / WOFF / WOFF2).
/// CDN error pages (404 HTML, Akamai "Access Denied") must never be written
/// into the cache and handed to fontconfig as if they were fonts.
fn looks_like_font(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    matches!(
        &bytes[..4],
        b"\x00\x01\x00\x00" | b"true" | b"ttcf" | b"OTTO" | b"wOFF" | b"wOF2"
    )
}

fn absolute_url(src: &str, base_url: Option<&str>) -> String {
    match base_url {
        Some(b) => donnatella_net::Url::parse(b)
            .and_then(|u| u.join(src))
            .map(|u| u.to_string())
            .unwrap_or_else(|_| src.to_owned()),
        None => src.to_owned(),
    }
}

/// Decoded font cache entry for an absolute `src` URL.
fn cache_path(url: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    // The cache always stores the decoded sfnt whatever the source
    // format; the `.font` name also invalidates caches written by
    // versions that stored raw woff/woff2 bytes.
    cache_dir().join(format!("{:016x}.font", h.finish()))
}

/// Web fonts always use anonymous CORS, even without a crossorigin attribute.
pub fn fetch_font(client: &donnatella_net::Client, base: &str, url: &str) -> Option<Vec<u8>> {
    use donnatella_net::{Url, CorsMode};
    let target = Url::parse(url).ok()?;
    let page = Url::parse(base).ok();
    let response = match target.scheme() {
        "http" | "https" => donnatella_net::fetch_cors_with(
            client, &target, page.as_ref(), CorsMode::Anonymous, client.policy.csp().sandboxed_origin(),
        ),
        "data" => donnatella_net::fetch_with(client, url),
        "file" if page.as_ref().is_some_and(|p| p.scheme() == "file") => donnatella_net::fetch_with(client, url),
        _ => return None,
    }.ok()?;
    (200..300).contains(&response.status).then_some(response.body)
}

// A decoded font can bypass the network cache. Keep entries fetched
// without downgrade checks out of the secure cache, including legacy entries.
fn font_key(base: Option<&str>, url: &str) -> Option<String> {
    let base = base.unwrap_or_default();
    let policy = donnatella_net::ResourcePolicy::default().for_document(base);
    if let Ok(target) = donnatella_net::Url::parse(url) {
        policy.check(&target).ok()?;
    }
    let origin = donnatella_net::Url::parse(base).ok()
        .map(|p| format!("{}://{}", p.scheme(), p.authority())).unwrap_or_default();
    Some(format!("cors-v1:{origin:?}:{url}"))
}

/// URLs that [`install_webfonts`] would have to download, so that a front
/// end can load them in parallel first.
pub fn missing_webfont_urls(css: &str, base_url: Option<&str>) -> Vec<String> {
    let guard = INSTALLED.lock().unwrap();
    donnatella_css::collect_font_faces(css).iter()
        .filter(|face| !face.family.is_empty())
        .filter_map(|face| pick_src(&face.srcs))
        .map(|src| absolute_url(&src, base_url))
        .filter(|url| font_key(base_url, url).is_some_and(|key| {
            !guard.as_ref().is_some_and(|seen| seen.contains(&key)) && !cache_path(&key).exists()
        }))
        .collect()
}

/// Download and register every `@font-face` in `css`. `base_url` resolves
/// relative `src` URLs; `loader` fetches absolute URLs. Returns how many
/// font files were newly registered with fontconfig.
pub fn install_webfonts(
    css: &str,
    base_url: Option<&str>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> usize {
    install_webfonts_with_policy(css, base_url, &Default::default(), loader)
}

pub fn install_webfonts_with_policy(
    css: &str,
    base_url: Option<&str>,
    policy: &donnatella_dom::Policy,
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
        let abs = absolute_url(&src, base_url);
        // Enforce before consulting the decoded cache as well as on the wire.
        if !policy.allows("font-src", &abs) { continue; }
        let Some(mut key) = font_key(base_url, &abs) else { continue };
        if policy.sandboxed_origin() { key.insert_str(0, "opaque:"); }
        if !seen.insert(key.clone()) {
            continue;
        }
        let dir = cache_dir();
        if donnatella_storage::dirs::create(&dir).is_err() {
            continue;
        }
        let path = cache_path(&key);
        if path.exists() {
            // drop corrupt or error-page files cached by earlier runs
            let valid = std::fs::read(&path).map(|b| looks_like_font(&b)).unwrap_or(false);
            if !valid {
                let _ = std::fs::remove_file(&path);
            }
        }
        if !path.exists() {
            let Some(bytes) = loader(&abs) else { continue };
            if bytes.len() < 64 || !looks_like_font(&bytes) {
                eprintln!("[donnatella] webfont skipped (not a font file): {} <- {}", face.family, abs);
                continue;
            }
            // Decode woff/woff2 to sfnt: fontconfig only applies app fonts
            // in sfnt form on the target systems. When no woff2 decoder is
            // available the raw bytes are kept (some freetype builds read
            // them directly).
            let Some(bytes) = crate::fontdecode::decode_to_sfnt(&bytes) else {
                eprintln!("[donnatella] webfont skipped (decode failed): {} <- {}", face.family, abs);
                continue;
            };
            if std::fs::write(&path, &bytes).is_err() {
                continue;
            }
        }
        if fc::add_app_font(&path) {
            installed += 1;
            eprintln!("[donnatella] webfont: {} <- {}", face.family, abs);
        } else {
            eprintln!("[donnatella] webfont rejected by fontconfig: {} <- {}", face.family, abs);
        }
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::looks_like_font;

    #[test]
    fn secure_font_cache_excludes_http_and_unchecked_redirects() {
        let secure = Some("https://example.org/");
        let insecure = Some("http://example.org/");
        let font = "https://cdn.example.org/a.ttf";
        assert!(super::font_key(secure, "http://cdn.example.org/a.ttf").is_none());
        assert_ne!(super::font_key(secure, font), super::font_key(insecure, font));
        assert_ne!(super::font_key(secure, font), super::font_key(Some("https://other.example/"), font));
    }

    #[test]
    fn font_signatures() {
        assert!(looks_like_font(b"\x00\x01\x00\x00rest-of-ttf"));
        assert!(looks_like_font(b"OTTO...."));
        assert!(looks_like_font(b"ttcf...."));
        assert!(looks_like_font(b"wOFF...."));
        assert!(looks_like_font(b"wOF2...."));
        assert!(!looks_like_font(b"<!DOCTYPE html><html>"));
        assert!(!looks_like_font(b""));
        assert!(!looks_like_font(b"\x00\x01"));
    }
}
