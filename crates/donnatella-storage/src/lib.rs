//! # donnatella-storage (phase 7)
//!
//! Persistent web storage for the donnatella engine, in one sqlite3
//! database (default `~/.local/share/donnatella/donnatella.sqlite`):
//!
//! - **cookies** — RFC 6265-style jar: `Set-Cookie` parsing (Domain, Path,
//!   Expires/Max-Age, Secure, HttpOnly, SameSite), domain/path/secure
//!   matching, expiry, `Cookie:` request headers, and `document.cookie`.
//! - **localStorage** — per-origin key/value, persisted in sqlite.
//! - **bookmarks** — saved pages and their folders in the same browser profile.
//! - **settings** — the user's browser preferences, by key.
//! - **sessionStorage** — per-origin key/value, in-memory only (per spec it
//!   dies with the browsing session; here: with the process).
//!
//! The crate is self-contained (it parses URLs itself) so `donnatella-net`
//! can depend on it without a dependency cycle.
//!
//! ```
//! let store = donnatella_storage::Store::in_memory().unwrap();
//! store.store_set_cookie("https://example.com/", "SID=abc; Path=/; HttpOnly");
//! store.store_set_cookie("https://example.com/", "pref=dark; Path=/");
//! let hdr = store.cookie_header("https://example.com/x").unwrap();
//! assert!(hdr.contains("SID=abc") && hdr.contains("pref=dark"));
//! store.local_set("https://example.com", "theme", "dark");
//! assert_eq!(store.local_get("https://example.com", "theme"), Some("dark".to_string()));
//! ```

pub mod dirs;

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock, RwLockReadGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

// ---------------------------------------------------------------- URL bits

/// Minimal URL split: (scheme, host, port, path). Enough for cookie/storage
/// origin logic; full parsing lives in `donnatella-net`.
fn split_url(url: &str) -> Option<(String, String, u16, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
            (h.to_ascii_lowercase(), p.parse::<u16>().unwrap_or(default_port(&scheme)))
        }
        _ => (authority.to_ascii_lowercase(), default_port(&scheme)),
    };
    let host = host.strip_prefix("www.").map(|_| host.clone()).unwrap_or(host);
    Some((scheme, host, port, path))
}

/// Registrable host for a schemeful site. Callers with a parsed URL can
/// retain its exact origin separately. IP addresses have no registrable part.
pub fn registrable_site_host(host: &str) -> Option<&str> {
    if host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    psl::domain_str(host)
}

/// Compare the schemeful sites used as cookie boundaries.
pub fn same_cookie_site(first: &str, second: &str) -> bool {
    let first = split_url(first);
    let second = split_url(second);
    first.zip(second).is_some_and(|((scheme, host, _, _), (other_scheme, other_host, _, _))| {
        scheme == other_scheme
            && (host == other_host || registrable_site_host(&host).zip(registrable_site_host(&other_host))
                .is_some_and(|(domain, other_domain)| domain == other_domain))
    })
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" {
        443
    } else {
        80
    }
}

/// Web storage origin: `scheme://host` with `:port` only when non-default.
pub fn origin_of(url: &str) -> String {
    match split_url(url) {
        Some((scheme, host, port, _)) => {
            if port == default_port(&scheme) {
                format!("{}://{}", scheme, host)
            } else {
                format!("{}://{}:{}", scheme, host, port)
            }
        }
        None => "null".to_string(),
    }
}

// ---------------------------------------------------------------- cookies

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
}

impl SameSite {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "strict" => Self::Strict,
            "none" => Self::None,
            _ => Self::Lax,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::Lax => "Lax",
            Self::None => "None",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieContext {
    SameSite,
    CrossSiteSafeNavigation,
    CrossSiteUnsafeNavigation,
    CrossSiteResource,
}

#[derive(Clone, Debug, PartialEq)]
struct Cookie {
    name: String,
    value: String,
    /// cookie domain (lower-case, no leading dot)
    domain: String,
    path: String,
    /// unix seconds; None = session cookie
    expires: Option<i64>,
    host_only: bool,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    created: i64,
}

/// A cookie record for the devtools storage viewer.
#[derive(Debug, Clone)]
pub struct CookieInfo {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// unix seconds; `None` = session cookie
    pub expires: Option<i64>,
    pub host_only: bool,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
}

/// Parse a `Set-Cookie` header value (also usable for `document.cookie=`).
fn parse_set_cookie(header: &str) -> Option<Cookie> {
    // A line break here would add headers to later requests.
    if header.trim().chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    let mut parts = header.split(';');
    let first = parts.next()?.trim();
    let (name, value) = first.split_once('=')?;
    let name = name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let value = value.trim().trim_matches('"').to_string();
    let mut c = Cookie {
        name,
        value,
        domain: String::new(),
        path: String::new(),
        expires: None,
        host_only: true,
        secure: false,
        http_only: false,
        same_site: SameSite::Lax,
        created: now_secs(),
    };
    for attr in parts {
        let attr = attr.trim();
        let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
        match k.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                let d = v.trim().trim_start_matches('.').to_ascii_lowercase();
                if !d.is_empty() {
                    c.domain = d;
                    c.host_only = false;
                }
            }
            "path" => {
                let p = v.trim();
                if p.starts_with('/') {
                    c.path = p.to_string();
                }
            }
            "expires" => c.expires = parse_http_date(v.trim()),
            "max-age" => {
                if let Ok(secs) = v.trim().parse::<i64>() {
                    c.expires = Some(if secs <= 0 { 0 } else { now_secs().saturating_add(secs) });
                }
            }
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            "samesite" => c.same_site = SameSite::parse(v),
            _ => {}
        }
    }
    Some(c)
}

/// Default cookie path for a request path (RFC 6265 §5.1.4).
fn default_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_string();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => request_path[..i].to_string(),
    }
}

/// Whether `domain` is a suffix that unrelated sites register names under,
/// such as `com`, `co.uk` or `github.io`. No cookie may span one.
fn is_public_suffix(domain: &str) -> bool {
    psl::suffix_str(domain) == Some(domain)
}

fn domain_match(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    // host must not be an IP for suffix matching
    if host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    host.ends_with(&format!(".{}", domain))
}

fn path_match(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if request_path.starts_with(cookie_path) {
        if cookie_path.ends_with('/') {
            return true;
        }
        let rest = &request_path[cookie_path.len()..];
        return rest.starts_with('/');
    }
    false
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parse the three HTTP date formats (IMF-fixdate, RFC 850, asctime).
pub fn parse_http_date(s: &str) -> Option<i64> {
    let toks: Vec<&str> = s
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == ':'))
        .filter(|t| !t.is_empty())
        .collect();
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut day = 0i64;
    let mut month = 0u32;
    let mut year = 0i64;
    let mut secs = 0i64;
    for t in &toks {
        let l = t.to_ascii_lowercase();
        if let Some(m) = months.iter().position(|m| l.starts_with(m)) {
            month = m as u32 + 1;
            continue;
        }
        if let Some((h, rest)) = t.split_once(':') {
            let hh: i64 = h.parse().ok()?;
            let (mm, ss): (i64, i64) = match rest.split_once(':') {
                Some((m, s2)) => (m.parse().ok()?, s2.parse().unwrap_or(0)),
                None => (rest.parse().ok()?, 0),
            };
            secs = hh * 3600 + mm * 60 + ss;
            continue;
        }
        if let Ok(n) = t.parse::<i64>() {
            if n >= 1000 {
                year = n;
            } else if day == 0 && n >= 1 && n <= 31 {
                day = n;
            } else if year == 0 && n < 100 {
                // two-digit year (RFC 850)
                year = if n >= 70 { 1900 + n } else { 2000 + n };
            }
        }
    }
    if day == 0 || month == 0 || year == 0 {
        return None;
    }
    Some(days_from_civil(year, month, day as u32) * 86400 + secs)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

// ---------------------------------------------------------------- store

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS hsts (
      host TEXT PRIMARY KEY, expires INTEGER NOT NULL, subdomains INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS cookies (
      name TEXT NOT NULL, value TEXT NOT NULL,
      domain TEXT NOT NULL, path TEXT NOT NULL,
      expires INTEGER, host_only INTEGER NOT NULL,
      secure INTEGER NOT NULL, http_only INTEGER NOT NULL,
      created INTEGER NOT NULL, same_site TEXT NOT NULL DEFAULT 'Lax',
      PRIMARY KEY (name, domain, path)
    );
    CREATE TABLE IF NOT EXISTS local_storage (
      origin TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
      PRIMARY KEY (origin, key)
    );
    CREATE TABLE IF NOT EXISTS bookmarks (
      url TEXT PRIMARY KEY NOT NULL,
      title TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS bookmark_folders (
      id INTEGER PRIMARY KEY,
      name TEXT NOT NULL,
      parent INTEGER
    );
    CREATE TABLE IF NOT EXISTS settings (
      key TEXT PRIMARY KEY NOT NULL,
      value TEXT NOT NULL
    );";

const BOOKMARK_COLUMNS: &str = "SELECT url, title,
    (SELECT id FROM bookmark_folders WHERE id = bookmarks.folder) FROM bookmarks";

fn bookmark_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bookmark> {
    Ok(Bookmark {
        url: row.get(0)?,
        title: row.get(1)?,
        folder: row.get(2)?,
    })
}

/// A saved page in the browser profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// The folder it is filed in; `None` at the top level.
    pub folder: Option<i64>,
}

/// A folder of bookmarks in the browser profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkFolder {
    pub id: i64,
    pub name: String,
    /// The folder it is in; `None` at the top level.
    pub parent: Option<i64>,
}

/// Keep both the in-process and the cross-process read locks until dispatch.
#[derive(Debug)]
pub struct HttpDispatch<'a> {
    _local: RwLockReadGuard<'a, ()>,
    _profile: Option<File>,
}

/// One SQLite database holding cookies, localStorage, bookmarks and settings.
/// SessionStorage stays in memory.
#[derive(Debug)]
pub struct Store {
    conn: Mutex<Connection>,
    hsts_dispatch: RwLock<()>,
    hsts_lock: Option<PathBuf>,
    session: Mutex<HashMap<(String, String), String>>,
}

impl Store {
    /// Open (creating if needed) the database at `path`.
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        if let Some(parent) = path.parent() {
            let _ = dirs::create(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        // Use the resolved SQLite filename so aliases to the same profile
        // coordinate on one file, separate from SQLite's own byte-range locks.
        let mut lock = path.canonicalize().map_err(|_| rusqlite::Error::InvalidPath(path.to_owned()))?.into_os_string();
        lock.push(".hsts-lock");
        Self::initialize(conn, Some(lock.into()))
    }

    /// In-memory database (tests).
    pub fn in_memory() -> rusqlite::Result<Store> {
        Self::initialize(Connection::open_in_memory()?, None)
    }

    fn initialize(conn: Connection, hsts_lock: Option<PathBuf>) -> rusqlite::Result<Self> {
        conn.execute_batch(SCHEMA)?;
        // Expired rows are ignored on lookup. Cleanup may wait for another
        // open when the profile has an active writer.
        if let Err(error) = conn.execute("DELETE FROM hsts WHERE expires<=?1", [now_secs()]) {
            if !matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)) {
                return Err(error);
            }
        }
        if !conn.prepare("SELECT 1 FROM pragma_table_info('cookies') WHERE name = 'same_site'")?.exists([])? {
            conn.execute_batch("ALTER TABLE cookies ADD COLUMN same_site TEXT NOT NULL DEFAULT 'Lax';")?;
        }
        // Profiles written before folders existed lack the column.
        let has_folder = conn
            .prepare("SELECT 1 FROM pragma_table_info('bookmarks') WHERE name = 'folder'")?
            .exists([])?;
        if !has_folder {
            conn.execute_batch("ALTER TABLE bookmarks ADD COLUMN folder INTEGER;")?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            hsts_dispatch: RwLock::new(()),
            hsts_lock,
            session: Mutex::new(HashMap::new()),
        })
    }

    /// Default on-disk location: `$XDG_DATA_HOME/donnatella/donnatella.sqlite`
    /// or `~/.local/share/donnatella/donnatella.sqlite`. `None` for a user
    /// without a home directory: a shared one is no place for cookies.
    pub fn default_path() -> Option<PathBuf> {
        Some(dirs::data_dir()?.join("donnatella.sqlite"))
    }

    /// Open the store at its default location, or one that is forgotten at
    /// exit if that is impossible.
    pub fn open_default() -> Store {
        let opened = Self::default_path().ok_or_else(|| "no home directory".to_string())
            .and_then(|path| Self::open(&path).map_err(|e| e.to_string()));
        opened.unwrap_or_else(|e| {
            eprintln!("[donnatella] storage open failed ({}), using in-memory", e);
            Self::in_memory().expect("in-memory store")
        })
    }

    /// Save a page, or change the title and folder of one already saved.
    /// `folder` is `None` for the top level; so is a folder that no longer
    /// exists.
    pub fn save_bookmark(&self, url: &str, title: &str, folder: Option<i64>) -> rusqlite::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO bookmarks (url, title, folder)
             VALUES (?1, ?2, (SELECT id FROM bookmark_folders WHERE id = ?3))
             ON CONFLICT(url) DO UPDATE SET title = excluded.title, folder = excluded.folder",
            rusqlite::params![url, title, folder],
        )?;
        Ok(())
    }

    /// The bookmark for an exact URL.
    pub fn bookmark(&self, url: &str) -> rusqlite::Result<Option<Bookmark>> {
        let conn = self.conn.lock().unwrap();
        let mut statement = conn.prepare(&format!("{BOOKMARK_COLUMNS} WHERE url = ?1"))?;
        let mut rows = statement.query_map([url], bookmark_row)?;
        rows.next().transpose()
    }

    /// List saved pages in every folder, alphabetically by display title.
    pub fn bookmarks(&self) -> rusqlite::Result<Vec<Bookmark>> {
        let conn = self.conn.lock().unwrap();
        let mut statement = conn.prepare(&format!(
            "{BOOKMARK_COLUMNS} ORDER BY COALESCE(NULLIF(title, ''), url) COLLATE NOCASE, url"
        ))?;
        let rows = statement.query_map([], bookmark_row)?;
        rows.collect()
    }

    /// Remove an exact URL, returning whether it was present.
    pub fn remove_bookmark(&self, url: &str) -> rusqlite::Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "DELETE FROM bookmarks WHERE url = ?1",
            [url],
        )?;
        Ok(changed != 0)
    }

    /// List every bookmark folder alphabetically.
    pub fn bookmark_folders(&self) -> rusqlite::Result<Vec<BookmarkFolder>> {
        let conn = self.conn.lock().unwrap();
        let mut statement = conn.prepare(
            "SELECT f.id, f.name, (SELECT id FROM bookmark_folders WHERE id = f.parent)
             FROM bookmark_folders f ORDER BY f.name COLLATE NOCASE, f.id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(BookmarkFolder {
                id: row.get(0)?,
                name: row.get(1)?,
                parent: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    /// Create a folder inside `parent` (`None` for the top level) and return
    /// its id. A folder of that name already there is returned instead.
    pub fn add_bookmark_folder(&self, name: &str, parent: Option<i64>) -> rusqlite::Result<i64> {
        let conn = self.conn.lock().unwrap();
        let parent: Option<i64> = conn.query_row(
            "SELECT (SELECT id FROM bookmark_folders WHERE id = ?1)",
            [parent],
            |row| row.get(0),
        )?;
        let existing = conn.query_row(
            "SELECT id FROM bookmark_folders WHERE name = ?1 AND parent IS ?2",
            rusqlite::params![name, parent],
            |row| row.get(0),
        );
        match existing {
            Ok(id) => Ok(id),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                conn.execute(
                    "INSERT INTO bookmark_folders (name, parent) VALUES (?1, ?2)",
                    rusqlite::params![name, parent],
                )?;
                Ok(conn.last_insert_rowid())
            }
            Err(error) => Err(error),
        }
    }

    /// Rename a folder, returning whether it exists.
    pub fn rename_bookmark_folder(&self, id: i64, name: &str) -> rusqlite::Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE bookmark_folders SET name = ?2 WHERE id = ?1",
            rusqlite::params![id, name],
        )?;
        Ok(changed != 0)
    }

    /// Remove a folder, returning whether it was present. Its bookmarks and
    /// folders move to the folder it was in.
    pub fn remove_bookmark_folder(&self, id: i64) -> rusqlite::Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let transaction = conn.transaction()?;
        transaction.execute(
            "UPDATE bookmarks SET folder = (SELECT parent FROM bookmark_folders WHERE id = ?1)
             WHERE folder = ?1",
            [id],
        )?;
        transaction.execute(
            "UPDATE bookmark_folders SET parent = (SELECT parent FROM bookmark_folders WHERE id = ?1)
             WHERE parent = ?1",
            [id],
        )?;
        let changed = transaction.execute("DELETE FROM bookmark_folders WHERE id = ?1", [id])?;
        transaction.commit()?;
        Ok(changed != 0)
    }

    // ---- settings --------------------------------------------------------

    /// A browser preference, if the user has chosen one.
    pub fn setting(&self, key: &str) -> rusqlite::Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut statement = conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = statement.query_map([key], |row| row.get(0))?;
        rows.next().transpose()
    }

    /// Record a browser preference.
    pub fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Forget a browser preference, so that its default applies again.
    pub fn remove_setting(&self, key: &str) -> rusqlite::Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    // ---- transport security ----------------------------------------------

    // A fresh descriptor for every guard keeps concurrent readers independent.
    // Closing it releases the advisory lock, including on process exit.
    fn profile_lock(&self, exclusive: bool) -> std::io::Result<Option<File>> {
        let Some(path) = &self.hsts_lock else { return Ok(None) };
        let file = OpenOptions::new().read(true).write(true).create(true)
            .truncate(false).mode(0o600).open(path)?;
        if exclusive {
            file.lock()?;
        } else {
            file.lock_shared()?;
        }
        Ok(Some(file))
    }

    /// Record a verified HTTPS host policy. Never accept a policy for an
    /// IP address or allow one site to cover a shared public suffix.
    pub fn set_hsts(&self, host: &str, seconds: i64, subdomains: bool) -> std::io::Result<()> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok()
            || (is_public_suffix(&host) && psl::suffix(host.as_bytes()).is_some_and(|s| s.is_known()))
        {
            return Ok(());
        }
        let _update = self.hsts_dispatch.write().unwrap();
        let _profile = self.profile_lock(true)?;
        let db = self.conn.lock().unwrap();
        if seconds <= 0 {
            db.execute("DELETE FROM hsts WHERE host=?1", [&host]).map_err(std::io::Error::other)?;
        } else {
            db.execute("INSERT OR REPLACE INTO hsts VALUES (?1, ?2, ?3)",
                rusqlite::params![host, now_secs().saturating_add(seconds), subdomains]).map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    /// Serialize the final plaintext dispatch decision with HSTS updates.
    /// Drop the guard as soon as the request is committed to the transport.
    pub fn http_dispatch(&self, host: &str) -> std::io::Result<Option<HttpDispatch<'_>>> {
        let guard = HttpDispatch {
            _local: self.hsts_dispatch.read().unwrap(),
            _profile: self.profile_lock(false)?,
        };
        Ok((!self.requires_https(host).map_err(std::io::Error::other)?).then_some(guard))
    }

    pub fn requires_https(&self, host: &str) -> rusqlite::Result<bool> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let db = self.conn.lock().unwrap();
        let mut query = db.prepare_cached(
            "SELECT 1 FROM hsts WHERE host=?1 AND expires>?2 AND (subdomains OR host=?3)"
        )?;
        let mut candidate = host.as_str();
        let now = now_secs();
        loop {
            if query.exists(rusqlite::params![candidate, now, &host])? {
                return Ok(true);
            }
            let Some((_, parent)) = candidate.split_once('.') else { return Ok(false) };
            candidate = parent;
        }
    }

    // ---- cookies ---------------------------------------------------------

    /// Store a `Set-Cookie` header received from `url`.
    pub fn store_set_cookie(&self, url: &str, header: &str) {
        self.store_response_cookie(url, header, CookieContext::SameSite);
    }

    pub fn store_response_cookie(&self, url: &str, header: &str, context: CookieContext) {
        self.write_cookie(url, header, false, context == CookieContext::CrossSiteResource);
    }

    fn write_cookie(&self, url: &str, header: &str, from_script: bool, cross_site: bool) {
        let Some((scheme, host, _, path)) = split_url(url) else { return };
        let Some(mut c) = parse_set_cookie(header) else { return };
        if (from_script && c.http_only)
            || (c.secure && scheme != "https")
            || (c.same_site == SameSite::None && !c.secure)
            || (cross_site && c.same_site != SameSite::None)
        {
            return;
        }
        if c.domain.is_empty() {
            c.domain = host.clone();
            c.host_only = true;
        } else if !domain_match(&host, &c.domain) {
            return; // server tried to set a cookie for another domain
        } else if is_public_suffix(&c.domain) {
            // the suffix's own host keeps the cookie to itself
            if host != c.domain {
                return;
            }
            c.host_only = true;
        }
        if c.path.is_empty() {
            c.path = default_path(&path);
        }
        // One statement, so no HttpOnly cookie can arrive between the check
        // and a script's write, even from another process.
        let _ = self.conn.lock().unwrap().execute(
            "INSERT INTO cookies
             (name, value, domain, path, expires, host_only, secure, http_only, created, same_site)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?11)
             ON CONFLICT (name, domain, path) DO UPDATE SET
               value = ?2, expires = ?5, host_only = ?6, secure = ?7,
               http_only = ?8, created = ?9, same_site = ?11
             WHERE NOT ?10 OR cookies.http_only = 0 OR cookies.expires <= ?9",
            rusqlite::params![
                c.name, c.value, c.domain, c.path, c.expires,
                c.host_only as i64, c.secure as i64, c.http_only as i64, c.created,
                from_script, c.same_site.as_str(),
            ],
        );
    }

    fn load_cookies(&self, url: &str) -> Vec<Cookie> {
        let Some((scheme, host, _, path)) = split_url(url) else { return Vec::new() };
        let now = now_secs();
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT name, value, domain, path, expires, host_only, secure, http_only, created, same_site
             FROM cookies",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<Cookie> = stmt
            .query_map([], |r| {
                Ok(Cookie {
                    name: r.get(0)?,
                    value: r.get(1)?,
                    domain: r.get(2)?,
                    path: r.get(3)?,
                    expires: r.get(4)?,
                    host_only: r.get::<_, i64>(5)? != 0,
                    secure: r.get::<_, i64>(6)? != 0,
                    http_only: r.get::<_, i64>(7)? != 0,
                    created: r.get(8)?,
                    same_site: SameSite::parse(&r.get::<_, String>(9)?),
                })
            })
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|r| r.ok())
            .collect();
        drop(stmt);
        let mut expired: Vec<(String, String, String)> = Vec::new();
        let mut out = Vec::new();
        for c in rows {
            if let Some(e) = c.expires {
                if e <= now {
                    expired.push((c.name, c.domain, c.path));
                    continue;
                }
            }
            // cookies stored before the suffix check must not apply either
            let domain_ok = if c.host_only {
                host == c.domain
            } else {
                domain_match(&host, &c.domain) && !is_public_suffix(&c.domain)
            };
            if domain_ok && path_match(&path, &c.path) && (!c.secure || scheme == "https") {
                out.push(c);
            }
        }
        drop(conn);
        if !expired.is_empty() {
            let conn = self.conn.lock().unwrap();
            for (n, d, p) in expired {
                let _ = conn.execute(
                    "DELETE FROM cookies WHERE name=?1 AND domain=?2 AND path=?3",
                    rusqlite::params![n, d, p],
                );
            }
        }
        // longest path first, then oldest first (RFC 6265 §5.4)
        out.sort_by(|a, b| {
            b.path.len().cmp(&a.path.len()).then(a.created.cmp(&b.created))
        });
        out
    }

    /// `Cookie:` header value for a request to `url`, if any cookies apply.
    pub fn cookie_header(&self, url: &str) -> Option<String> {
        self.request_cookie_header(url, CookieContext::SameSite)
    }

    pub fn request_cookie_header(&self, url: &str, context: CookieContext) -> Option<String> {
        let mut cookies = self.load_cookies(url);
        cookies.retain(|c| match c.same_site {
            SameSite::Strict => context == CookieContext::SameSite,
            SameSite::Lax => matches!(context, CookieContext::SameSite | CookieContext::CrossSiteSafeNavigation),
            SameSite::None => c.secure,
        });
        if cookies.is_empty() {
            return None;
        }
        Some(
            cookies
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// `document.cookie` getter: non-HttpOnly cookies for `url`.
    pub fn document_cookie_get(&self, url: &str) -> String {
        self.load_cookies(url)
            .into_iter()
            .filter(|c| !c.http_only)
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// `document.cookie = ...` setter. Scripts may not create an HttpOnly
    /// cookie, nor replace or delete one the server set.
    pub fn document_cookie_set(&self, url: &str, value: &str) {
        self.write_cookie(url, value, true, false);
    }

    fn into_info(c: Cookie) -> CookieInfo {
        CookieInfo {
            name: c.name,
            value: c.value,
            domain: c.domain,
            path: c.path,
            expires: c.expires,
            host_only: c.host_only,
            secure: c.secure,
            http_only: c.http_only,
            same_site: c.same_site,
        }
    }

    /// All cookies that apply to the host of `url` (including HttpOnly and
    /// ones whose path doesn't match), for the devtools storage viewer.
    pub fn cookies_for_url(&self, url: &str) -> Vec<CookieInfo> {
        let Some((_, host, _, _)) = split_url(url) else {
            return Vec::new();
        };
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT name, value, domain, path, expires, host_only, secure, http_only, created, same_site
             FROM cookies ORDER BY domain, path, name",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<Cookie> = stmt
            .query_map([], |r| {
                Ok(Cookie {
                    name: r.get(0)?,
                    value: r.get(1)?,
                    domain: r.get(2)?,
                    path: r.get(3)?,
                    expires: r.get(4)?,
                    host_only: r.get(5)?,
                    secure: r.get(6)?,
                    http_only: r.get(7)?,
                    created: r.get(8)?,
                    same_site: SameSite::parse(&r.get::<_, String>(9)?),
                })
            })
            .ok()
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();
        rows.into_iter()
            .filter(|c| domain_match(&host, &c.domain))
            .map(Self::into_info)
            .collect()
    }

    /// Delete all cookies applying to the host of `url` (devtools "clear").
    pub fn cookies_clear_for_url(&self, url: &str) {
        let Some((_, host, _, _)) = split_url(url) else { return };
        let conn = self.conn.lock().unwrap();
        let domains: Vec<String> = {
            let mut stmt = match conn.prepare("SELECT DISTINCT domain FROM cookies") {
                Ok(s) => s,
                Err(_) => return,
            };
            stmt.query_map([], |r| r.get(0))
                .ok()
                .map(|it| it.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        };
        for d in domains {
            if domain_match(&host, &d) {
                let _ = conn.execute(
                    "DELETE FROM cookies WHERE domain=?1",
                    rusqlite::params![d],
                );
            }
        }
    }

    /// Delete a single cookie by name for the host of `url`.
    pub fn cookie_delete(&self, url: &str, name: &str) {
        let Some((_, host, _, _)) = split_url(url) else { return };
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "DELETE FROM cookies WHERE name=?1 AND (domain=?2 OR domain=?3)",
            rusqlite::params![name, host, format!(".{}", host)],
        );
    }

    // ---- localStorage (persistent) ----------------------------------------

    pub fn local_get(&self, origin: &str, key: &str) -> Option<String> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT value FROM local_storage WHERE origin=?1 AND key=?2",
                rusqlite::params![origin, key],
                |r| r.get(0),
            )
            .ok()
    }

    pub fn local_set(&self, origin: &str, key: &str, value: &str) {
        let _ = self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO local_storage (origin, key, value) VALUES (?1, ?2, ?3)",
            rusqlite::params![origin, key, value],
        );
    }

    pub fn local_remove(&self, origin: &str, key: &str) {
        let _ = self.conn.lock().unwrap().execute(
            "DELETE FROM local_storage WHERE origin=?1 AND key=?2",
            rusqlite::params![origin, key],
        );
    }

    pub fn local_clear(&self, origin: &str) {
        let _ = self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM local_storage WHERE origin=?1", rusqlite::params![origin]);
    }

    pub fn local_len(&self, origin: &str) -> usize {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM local_storage WHERE origin=?1",
                rusqlite::params![origin],
                |r| r.get::<_, i64>(0),
            )
            .ok()
            .unwrap_or(0) as usize
    }

    /// Index-th key for `origin` (sorted).
    pub fn local_key(&self, origin: &str, index: usize) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT key FROM local_storage WHERE origin=?1 ORDER BY key")
            .ok()?;
        let keys: Vec<String> = stmt
            .query_map(rusqlite::params![origin], |r| r.get(0))
            .ok()?
            .filter_map(|r| r.ok())
            .collect();
        keys.into_iter().nth(index)
    }

    // ---- sessionStorage (in-memory) ---------------------------------------

    pub fn session_get(&self, origin: &str, key: &str) -> Option<String> {
        self.session.lock().unwrap().get(&(origin.to_string(), key.to_string())).cloned()
    }

    pub fn session_set(&self, origin: &str, key: &str, value: &str) {
        self.session
            .lock()
            .unwrap()
            .insert((origin.to_string(), key.to_string()), value.to_string());
    }

    pub fn session_remove(&self, origin: &str, key: &str) {
        self.session.lock().unwrap().remove(&(origin.to_string(), key.to_string()));
    }

    pub fn session_clear(&self, origin: &str) {
        self.session.lock().unwrap().retain(|(o, _), _| o != origin);
    }

    pub fn session_len(&self, origin: &str) -> usize {
        self.session
            .lock()
            .unwrap()
            .keys()
            .filter(|(o, _)| o == origin)
            .count()
    }

    pub fn session_key(&self, origin: &str, index: usize) -> Option<String> {
        let mut keys: Vec<String> = self
            .session
            .lock()
            .unwrap()
            .keys()
            .filter(|(o, _)| o == origin)
            .map(|(_, k)| k.clone())
            .collect();
        keys.sort();
        keys.into_iter().nth(index)
    }

    // ---- devtools listing ---------------------------------------------------

    /// All localStorage items for `origin` as sorted (key, value) pairs.
    pub fn local_items(&self, origin: &str) -> Vec<(String, String)> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT key, value FROM local_storage WHERE origin=?1 ORDER BY key",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(rusqlite::params![origin], |r| Ok((r.get(0)?, r.get(1)?)))
            .ok()
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// All sessionStorage items for `origin` as sorted (key, value) pairs.
    pub fn session_items(&self, origin: &str) -> Vec<(String, String)> {
        let mut items: Vec<(String, String)> = self
            .session
            .lock()
            .unwrap()
            .iter()
            .filter(|((o, _), _)| o == origin)
            .map(|((_, k), v)| (k.clone(), v.clone()))
            .collect();
        items.sort();
        items
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_basic_roundtrip() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "SID=abc; Path=/; HttpOnly");
        s.store_set_cookie("https://example.com/", "pref=dark; Path=/");
        // HttpOnly still sent over the wire, just not via document.cookie
        let hdr = s.cookie_header("https://example.com/x").unwrap();
        let mut parts: Vec<&str> = hdr.split("; ").collect();
        parts.sort_unstable();
        assert_eq!(parts, vec!["SID=abc", "pref=dark"]);
        assert_eq!(s.document_cookie_get("https://example.com/"), "pref=dark");
        // other host: nothing
        assert_eq!(s.cookie_header("https://other.com/"), None);
    }

    #[test]
    fn cookie_domain_and_subdomain() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "a=1; Domain=example.com; Path=/");
        assert_eq!(s.cookie_header("https://example.com/"), Some("a=1".to_string()));
        assert_eq!(s.cookie_header("https://sub.example.com/"), Some("a=1".to_string()));
        assert_eq!(s.cookie_header("https://notexample.com/"), None);
        // cannot set a cookie for an unrelated domain
        s.store_set_cookie("https://evil.com/", "b=2; Domain=example.com; Path=/");
        assert_eq!(s.cookie_header("https://example.com/"), Some("a=1".to_string()));
    }

    #[test]
    fn cookie_path_matching() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/app/page", "p=1; Path=/app");
        assert_eq!(s.cookie_header("https://example.com/app/other"), Some("p=1".to_string()));
        assert_eq!(s.cookie_header("https://example.com/other"), None);
        // default path of /app/page is /app
        s.store_set_cookie("https://example.com/app/page", "d=2");
        assert_eq!(s.cookie_header("https://example.com/app/x"), Some("p=1; d=2".to_string()));
    }

    #[test]
    fn cookie_secure_and_expiry() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "sec=1; Secure; Path=/");
        assert_eq!(s.cookie_header("http://example.com/"), None);
        assert_eq!(s.cookie_header("https://example.com/"), Some("sec=1".to_string()));
        // max-age=0 deletes immediately
        s.store_set_cookie("https://example.com/", "sec=1; Path=/; Max-Age=1");
        assert!(s.cookie_header("https://example.com/").is_some());
        s.store_set_cookie("https://example.com/", "sec=; Path=/; Max-Age=0");
        assert_eq!(s.cookie_header("https://example.com/"), None);
    }

    #[test]
    fn cookie_expires_date_parsing() {
        assert_eq!(parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1445412480));
        assert_eq!(parse_http_date("Wednesday, 21-Oct-15 07:28:00 GMT"), Some(1445412480));
        assert_eq!(parse_http_date("Wed Oct 21 07:28:00 2015"), Some(1445412480));
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "old=1; Path=/; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(s.cookie_header("https://example.com/"), None, "expired cookie must not be sent");
        s.store_set_cookie("https://example.com/", "fut=1; Path=/; Expires=Wed, 21 Oct 2099 07:28:00 GMT");
        assert_eq!(s.cookie_header("https://example.com/"), Some("fut=1".to_string()));
    }

    #[test]
    fn hsts_profiles_expiry_and_host_boundaries() {
        let dir = std::env::temp_dir().join(format!("donnatella-hsts-{}", std::process::id()));
        let path = dir.join("profile.sqlite");
        {
            let s = Store::open(&path).unwrap();
            s.set_hsts("Example.org.", 60, false).unwrap();
            assert!(s.requires_https("example.org").unwrap());
            assert!(!s.requires_https("a.example.org").unwrap());
            s.set_hsts("example.org", 60, true).unwrap();
            for host in ["127.0.0.1", "[::1]", "com", "co.uk", "github.io"] {
                s.set_hsts(host, 60, true).unwrap();
                assert!(!s.requires_https(host).unwrap(), "{host}");
            }
        }
        {
            let s = Store::open(&path).unwrap();
            assert!(s.requires_https("a.b.example.org").unwrap());
            assert!(!Store::in_memory().unwrap().requires_https("example.org").unwrap());
            s.set_hsts("a.example.org", 0, false).unwrap();
            assert!(s.requires_https("a.example.org").unwrap());
            s.conn.lock().unwrap().execute("UPDATE hsts SET expires=0", []).unwrap();
            assert!(!s.requires_https("example.org").unwrap());
        }
        {
            let s = Store::open(&path).unwrap();
            assert!(!s.conn.lock().unwrap().prepare("SELECT 1 FROM hsts").unwrap().exists([]).unwrap());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hsts_dispatch_coordinates_profile_handles_and_processes() {
        const CHILD: &str = "DONNATELLA_TEST_HSTS_PROFILE";
        if let Some(path) = std::env::var_os(CHILD) {
            let other = Store::open(Path::new(&path)).unwrap();
            let file = OpenOptions::new().write(true).open(other.hsts_lock.unwrap()).unwrap();
            assert!(matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
            return;
        }
        let dir = std::env::temp_dir().join(format!("donna-hsts-process-{}", std::process::id()));
        let path = dir.join("profile.sqlite");
        let s = Store::open(&path).unwrap();
        let other = Store::open(&path).unwrap();
        let first = s.http_dispatch("example.org").unwrap().unwrap();
        let second = other.http_dispatch("example.org").unwrap().unwrap();
        drop(first);
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::hsts_dispatch_coordinates_profile_handles_and_processes"])
            .env(CHILD, &path).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
        drop(second);
        s.set_hsts("example.org", 60, true).unwrap();
        assert!(other.http_dispatch("a.example.org").unwrap().is_none());
        drop((s, other));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hsts_cleanup_contention_keeps_the_profile_available() {
        let dir = std::env::temp_dir().join(format!("donna-hsts-busy-{}", std::process::id()));
        let path = dir.join("profile.sqlite");
        let s = Store::open(&path).unwrap();
        s.set_setting("test", "saved").unwrap();
        s.conn.lock().unwrap().execute_batch("BEGIN IMMEDIATE").unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        let other = Store::initialize(conn, s.hsts_lock.clone()).unwrap();
        assert_eq!(other.setting("test").unwrap().as_deref(), Some("saved"));
        s.conn.lock().unwrap().execute_batch("ROLLBACK").unwrap();
        other.set_setting("test", "updated").unwrap();
        assert_eq!(s.setting("test").unwrap().as_deref(), Some("updated"));
        drop((s, other));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hsts_dispatch_excludes_updates_and_surfaces_database_failures() {
        let s = Store::in_memory().unwrap();
        let permit = s.http_dispatch("a.example.org").unwrap().unwrap();
        assert!(s.hsts_dispatch.try_write().is_err());
        drop(permit);
        s.set_hsts("example.org", 60, true).unwrap();
        assert!(s.http_dispatch("a.example.org").unwrap().is_none());
        s.conn.lock().unwrap().execute_batch("DROP TABLE hsts").unwrap();
        assert!(s.set_hsts("example.org", 60, true).is_err());
        assert!(s.requires_https("example.org").is_err());
        assert!(s.http_dispatch("example.org").is_err());
    }

    #[test]
    fn local_storage_persists() {
        let dir = std::env::temp_dir().join(format!("donnatella-test-{}", std::process::id()));
        let path = dir.join("test.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let s = Store::open(&path).unwrap();
            s.local_set("https://example.com", "theme", "dark");
            s.local_set("https://example.com", "n", "42");
            s.local_set("https://other.com", "x", "y");
            assert_eq!(s.local_len("https://example.com"), 2);
            assert_eq!(s.local_key("https://example.com", 0), Some("n".to_string()));
        }
        {
            let s = Store::open(&path).unwrap();
            assert_eq!(s.local_get("https://example.com", "theme"), Some("dark".to_string()));
            assert_eq!(s.local_get("https://other.com", "x"), Some("y".to_string()));
            s.local_remove("https://example.com", "theme");
            assert_eq!(s.local_get("https://example.com", "theme"), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bookmarks_migrate_and_persist_without_duplicate_urls() {
        let path = std::env::temp_dir().join(format!(
            "donnatella-bookmarks-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        ));
        {
            let previous = Connection::open(&path).unwrap();
            previous.execute_batch(
                "CREATE TABLE local_storage (
                   origin TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
                   PRIMARY KEY (origin, key)
                 );
                 INSERT INTO local_storage VALUES ('https://example.test', 'theme', 'dark');"
            ).unwrap();
        }
        {
            let store = Store::open(&path).unwrap();
            store.save_bookmark("https://example.test/a", "Old title", None).unwrap();
            store.save_bookmark("https://example.test/b", "Second", None).unwrap();
            store.save_bookmark("https://example.test/a", "First", None).unwrap();
        }
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.local_get("https://example.test", "theme").as_deref(), Some("dark"));
            let saved = store.bookmarks().unwrap();
            assert_eq!(saved.len(), 2);
            assert_eq!((saved[0].url.as_str(), saved[0].title.as_str()), ("https://example.test/a", "First"));
            assert!(store.remove_bookmark("https://example.test/a").unwrap());
            assert!(!store.remove_bookmark("https://example.test/a").unwrap());
        }
        assert_eq!(Store::open(&path).unwrap().bookmarks().unwrap()[0].url, "https://example.test/b");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn settings_are_kept_until_removed() {
        let store = Store::in_memory().unwrap();
        assert_eq!(store.setting("home_page").unwrap(), None);
        store.set_setting("home_page", "https://example.test/").unwrap();
        store.set_setting("home_page", "https://example.test/start").unwrap();
        assert_eq!(store.setting("home_page").unwrap().as_deref(), Some("https://example.test/start"));
        store.remove_setting("home_page").unwrap();
        assert_eq!(store.setting("home_page").unwrap(), None);
    }

    #[test]
    fn bookmarks_gain_folders_in_an_older_profile() {
        let path = std::env::temp_dir().join(format!(
            "donnatella-bookmark-folders-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        ));
        {
            let previous = Connection::open(&path).unwrap();
            previous.execute_batch(
                "CREATE TABLE bookmarks (url TEXT PRIMARY KEY NOT NULL, title TEXT NOT NULL);
                 INSERT INTO bookmarks VALUES ('https://example.test/old', 'Old');"
            ).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let old = store.bookmark("https://example.test/old").unwrap().unwrap();
        assert_eq!((old.title.as_str(), old.folder), ("Old", None));
        let work = store.add_bookmark_folder("Work", None).unwrap();
        store.save_bookmark("https://example.test/old", "Renamed", Some(work)).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let old = store.bookmark("https://example.test/old").unwrap().unwrap();
        assert_eq!((old.title.as_str(), old.folder), ("Renamed", Some(work)));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bookmark_folders_nest_and_keep_their_contents_when_removed() {
        let store = Store::in_memory().unwrap();
        assert_eq!(store.bookmark("https://example.test/").unwrap(), None);
        let work = store.add_bookmark_folder("Work", None).unwrap();
        let rust = store.add_bookmark_folder("Rust", Some(work)).unwrap();
        assert_eq!(store.add_bookmark_folder("Rust", Some(work)).unwrap(), rust);
        assert_ne!(store.add_bookmark_folder("Rust", None).unwrap(), rust);
        store.save_bookmark("https://example.test/a", "A", Some(work)).unwrap();
        store.save_bookmark("https://example.test/b", "B", Some(rust)).unwrap();
        // a folder that does not exist files the page at the top level
        store.save_bookmark("https://example.test/c", "C", Some(9999)).unwrap();
        assert_eq!(store.bookmark("https://example.test/c").unwrap().unwrap().folder, None);
        // saving again moves the page and keeps one entry
        store.save_bookmark("https://example.test/a", "A2", Some(rust)).unwrap();
        let a = store.bookmark("https://example.test/a").unwrap().unwrap();
        assert_eq!((a.title.as_str(), a.folder), ("A2", Some(rust)));
        assert_eq!(store.bookmarks().unwrap().len(), 3);

        assert!(store.rename_bookmark_folder(rust, "Crates").unwrap());
        assert!(!store.rename_bookmark_folder(9999, "Nothing").unwrap());
        let folders = store.bookmark_folders().unwrap();
        let renamed = folders.iter().find(|folder| folder.id == rust).unwrap();
        assert_eq!((renamed.name.as_str(), renamed.parent), ("Crates", Some(work)));

        assert!(store.remove_bookmark_folder(work).unwrap());
        assert!(!store.remove_bookmark_folder(work).unwrap());
        let folders = store.bookmark_folders().unwrap();
        assert_eq!(folders.iter().find(|folder| folder.id == rust).unwrap().parent, None);
        assert_eq!(store.bookmark("https://example.test/a").unwrap().unwrap().folder, Some(rust));
        assert!(store.remove_bookmark_folder(rust).unwrap());
        assert_eq!(store.bookmark("https://example.test/b").unwrap().unwrap().folder, None);
        assert_eq!(store.bookmarks().unwrap().len(), 3);
    }

    #[test]
    fn session_storage_in_memory() {
        let s = Store::in_memory().unwrap();
        s.session_set("https://example.com", "k", "v");
        assert_eq!(s.session_get("https://example.com", "k"), Some("v".to_string()));
        assert_eq!(s.session_len("https://example.com"), 1);
        assert_eq!(s.session_key("https://example.com", 0), Some("k".to_string()));
        s.session_clear("https://example.com");
        assert_eq!(s.session_get("https://example.com", "k"), None);
    }

    #[test]
    fn origins() {
        assert_eq!(origin_of("https://example.com/x"), "https://example.com");
        assert_eq!(origin_of("http://example.com:8080/x"), "http://example.com:8080");
        assert_eq!(origin_of("file:///x"), "null");
    }
}

#[cfg(test)]
mod devtools_tests {
    use super::*;

    #[test]
    fn cookies_for_url_lists_all_matching_with_flags() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "SID=abc; Path=/; HttpOnly");
        s.store_set_cookie("https://example.com/", "pref=dark; Path=/; Secure");
        s.store_set_cookie("https://other.org/", "x=1; Path=/");
        let all = s.cookies_for_url("https://example.com/page");
        assert_eq!(all.len(), 2);
        let sid = all.iter().find(|c| c.name == "SID").unwrap();
        assert_eq!(sid.value, "abc");
        assert!(sid.http_only);
        assert!(!sid.secure);
        let pref = all.iter().find(|c| c.name == "pref").unwrap();
        assert!(pref.secure);
        assert_eq!(pref.domain, "example.com");
        // other host's cookies are not listed
        assert!(s.cookies_for_url("https://other.org/").iter().any(|c| c.name == "x"));
        assert_eq!(s.cookies_for_url("https://unrelated.net/").len(), 0);
    }

    #[test]
    fn cookie_delete_and_clear_for_url() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://example.com/", "a=1; Path=/");
        s.store_set_cookie("https://example.com/", "b=2; Path=/");
        s.cookie_delete("https://example.com/", "a");
        assert_eq!(s.cookie_header("https://example.com/"), Some("b=2".to_string()));
        s.cookies_clear_for_url("https://example.com/");
        assert_eq!(s.cookie_header("https://example.com/"), None);
        assert_eq!(s.cookies_for_url("https://example.com/").len(), 0);
    }

    #[test]
    fn local_and_session_items_sorted() {
        let s = Store::in_memory().unwrap();
        s.local_set("https://example.com", "b", "2");
        s.local_set("https://example.com", "a", "1");
        s.local_set("https://other.org", "z", "9");
        s.session_set("https://example.com", "s2", "y");
        s.session_set("https://example.com", "s1", "x");
        assert_eq!(
            s.local_items("https://example.com"),
            vec![("a".to_string(), "1".to_string()), ("b".to_string(), "2".to_string())]
        );
        assert_eq!(
            s.session_items("https://example.com"),
            vec![("s1".to_string(), "x".to_string()), ("s2".to_string(), "y".to_string())]
        );
        assert_eq!(s.local_items("https://other.org"), vec![("z".to_string(), "9".to_string())]);
    }

    #[test]
    fn scripts_cannot_touch_http_only_cookies() {
        let s = Store::in_memory().unwrap();
        let url = "https://example.com/";
        s.store_set_cookie(url, "SID=abc; Path=/; HttpOnly");
        for attempt in [
            "SID=forged; Path=/",
            "SID=forged; Path=/; Domain=example.com",
            "SID=; Path=/; Max-Age=0",
            "other=1; Path=/; HttpOnly",
        ] {
            s.document_cookie_set(url, attempt);
            assert_eq!(s.cookie_header(url).as_deref(), Some("SID=abc"), "{attempt}");
        }
        s.document_cookie_set(url, "theme=dark; Path=/");
        assert_eq!(s.document_cookie_get(url), "theme=dark");
    }

    #[test]
    fn cookies_cannot_span_a_public_suffix() {
        let s = Store::in_memory().unwrap();
        // the last two are the punycode form of 公司.cn and of .рф
        for (host, suffix) in [
            ("shop.example.com", "com"),
            ("shop.example.co.uk", "co.uk"),
            ("alice.github.io", "github.io"),
            ("shop.internal", "internal"),
            ("shop.xn--55qx5d.cn", "xn--55qx5d.cn"),
            ("shop.xn--p1ai", "xn--p1ai"),
        ] {
            let url = format!("https://{host}/");
            s.store_set_cookie(&url, &format!("a=1; Domain={suffix}"));
            s.document_cookie_set(&url, &format!("b=1; Domain=.{suffix}"));
            assert_eq!(s.cookie_header(&url), None, "{suffix}");
        }
        s.store_set_cookie("https://www.example.co.uk/", "c=1; Domain=example.co.uk");
        assert_eq!(s.cookie_header("https://example.co.uk/").as_deref(), Some("c=1"));
    }

    #[test]
    fn a_public_suffix_host_keeps_its_cookie_to_itself() {
        let s = Store::in_memory().unwrap();
        s.store_set_cookie("https://github.io/", "a=1; Domain=github.io");
        assert_eq!(s.cookie_header("https://github.io/").as_deref(), Some("a=1"));
        assert_eq!(s.cookie_header("https://alice.github.io/"), None);
    }

    #[test]
    fn cookies_with_control_characters_are_refused() {
        let s = Store::in_memory().unwrap();
        let url = "https://example.com/";
        for bad in ["a=b\r\nX-Injected: 1", "a\nb=c", "a=b; Path=/\r\nX: 1", "a=b\0c"] {
            s.document_cookie_set(url, bad);
            s.store_set_cookie(url, bad);
            assert_eq!(s.cookie_header(url), None, "{bad:?}");
        }
    }
}

#[cfg(test)]
mod same_site_tests {
    use super::*;
    use CookieContext::*;

    #[test]
    fn response_and_script_cookies_obey_same_site() {
        let store = Store::in_memory().unwrap();
        let url = "https://shop.example.org/";
        store.store_set_cookie(url, "a=1; SAMEsite=StrICT");
        store.document_cookie_set(url, "b=2; SameSite=Lax");
        store.store_set_cookie(url, "c=3; SameSite=bad");
        store.store_set_cookie(url, "d=4; SameSite=None; Secure");
        store.document_cookie_set(url, "e=5; SameSite=None");
        store.store_set_cookie("http://shop.example.org/", "f=6; SameSite=None; Secure");
        store.store_response_cookie(url, "a=deleted; Max-Age=0", CrossSiteResource);
        store.store_response_cookie(url, "g=7; SameSite=None; Secure", CrossSiteResource);
        let sent = |context| {
            let header = store.request_cookie_header(url, context).unwrap();
            let mut pairs: Vec<_> = header.split("; ").collect();
            pairs.sort_unstable();
            pairs.join("; ")
        };
        assert_eq!(sent(CookieContext::SameSite), "a=1; b=2; c=3; d=4; g=7");
        assert_eq!(sent(CrossSiteSafeNavigation), "b=2; c=3; d=4; g=7");
        assert_eq!(sent(CrossSiteUnsafeNavigation), "d=4; g=7");
        assert_eq!(sent(CrossSiteResource), "d=4; g=7");
    }

    #[test]
    fn existing_cookies_migrate_to_lax_and_updates_persist() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE cookies(name TEXT, value TEXT, domain TEXT, path TEXT,
            expires INTEGER, host_only INTEGER, secure INTEGER, http_only INTEGER,
            created INTEGER, PRIMARY KEY (name,domain,path));
            INSERT INTO cookies VALUES ('id','old','example.org','/',NULL,1,0,0,1);").unwrap();
        let store = Store::initialize(conn, None).unwrap();
        let url = "https://example.org/";
        assert_eq!(store.request_cookie_header(url, CrossSiteSafeNavigation).as_deref(), Some("id=old"));
        assert_eq!(store.request_cookie_header(url, CrossSiteResource), None);
        store.store_set_cookie(url, "id=new; SameSite=Strict");
        let reopened = Store::initialize(store.conn.into_inner().unwrap(), None).unwrap();
        assert_eq!(reopened.request_cookie_header(url, CrossSiteSafeNavigation), None);
        assert_eq!(reopened.cookie_header(url).as_deref(), Some("id=new"));
    }
}
