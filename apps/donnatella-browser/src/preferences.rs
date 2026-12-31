//! The user's preferences: home page and the URL bar's search engine.
//! Kept in the profile's SQLite store, read each time they are needed.

use gtk4::prelude::*;

/// The built-in home page.
pub(crate) const DEFAULT_HOME: &str = "about:home";

const HOME_PAGE: &str = "home_page";
const SEARCH_ENGINE: &str = "search_engine";

pub(crate) struct SearchEngine {
    /// What the profile stores.
    id: &'static str,
    name: &'static str,
    /// The results address, ending where the encoded words go.
    results: &'static str,
}

/// The first is the default. The names say where a regional one is used.
const SEARCH_ENGINES: &[SearchEngine] = &[
    SearchEngine { id: "duckduckgo", name: "DuckDuckGo", results: "https://duckduckgo.com/?q=" },
    SearchEngine { id: "google", name: "Google", results: "https://www.google.com/search?q=" },
    SearchEngine { id: "bing", name: "Bing", results: "https://www.bing.com/search?q=" },
    SearchEngine { id: "yahoo", name: "Yahoo", results: "https://search.yahoo.com/search?p=" },
    SearchEngine { id: "yandex", name: "Yandex", results: "https://yandex.com/search/?text=" },
    SearchEngine { id: "brave", name: "Brave Search", results: "https://search.brave.com/search?q=" },
    SearchEngine { id: "startpage", name: "Startpage", results: "https://www.startpage.com/sp/search?query=" },
    SearchEngine { id: "ecosia", name: "Ecosia", results: "https://www.ecosia.org/search?q=" },
    SearchEngine { id: "mojeek", name: "Mojeek", results: "https://www.mojeek.com/search?q=" },
    SearchEngine { id: "qwant", name: "Qwant (France)", results: "https://www.qwant.com/?q=" },
    SearchEngine { id: "baidu", name: "Baidu (China)", results: "https://www.baidu.com/s?wd=" },
    SearchEngine { id: "naver", name: "Naver (Korea)", results: "https://search.naver.com/search.naver?query=" },
    SearchEngine { id: "yahoo-japan", name: "Yahoo! Japan", results: "https://search.yahoo.co.jp/search?p=" },
    SearchEngine { id: "seznam", name: "Seznam (Czechia)", results: "https://search.seznam.cz/?q=" },
];

fn setting(key: &str) -> Option<String> {
    crate::store().setting(key).ok().flatten()
}

/// The page a new tab and the home button open.
pub(crate) fn home_url() -> String {
    setting(HOME_PAGE)
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_HOME.to_owned())
}

fn engine_by_id(id: Option<&str>) -> &'static SearchEngine {
    SEARCH_ENGINES
        .iter()
        .find(|engine| Some(engine.id) == id)
        .unwrap_or(&SEARCH_ENGINES[0])
}

fn search_engine() -> &'static SearchEngine {
    engine_by_id(setting(SEARCH_ENGINE).as_deref())
}

/// The address to load for what was typed in the URL bar: the address
/// itself, or the chosen search engine's results for the words.
pub(crate) fn address_for_input(text: &str) -> String {
    match classify(text) {
        Input::Address(url) => url,
        Input::Search(words) => search_url(search_engine(), &words),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Input {
    Address(String),
    Search(String),
}

/// Decide whether the URL bar holds an address or words to search for.
/// A leading `?` always searches.
fn classify(text: &str) -> Input {
    let text = text.trim();
    if let Some(words) = text.strip_prefix('?') {
        return Input::Search(words.trim().to_owned());
    }
    if text.is_empty()
        || text.contains("://")
        || ["about:", "file:", "data:"].iter().any(|scheme| text.starts_with(scheme))
    {
        return Input::Address(text.to_owned());
    }
    if text.contains(char::is_whitespace) {
        return Input::Search(text.to_owned());
    }
    let authority = text.split(['/', '?', '#']).next().unwrap_or("");
    let has_path = authority.len() < text.len() && text[authority.len()..].starts_with('/');
    let (host, has_port) = match authority.rsplit_once(':') {
        _ if authority.starts_with('[') => (authority, false),
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => (host, true),
        Some(_) => return Input::Search(text.to_owned()),
        None => (authority, false),
    };
    let named = host.starts_with('[')
        || host.eq_ignore_ascii_case("localhost")
        || is_ipv4(host)
        || is_domain(host)
        // one label is a machine on the local network when a port or a
        // path follows it
        || ((has_port || has_path) && is_label(host));
    if named {
        Input::Address(format!("https://{text}"))
    } else {
        Input::Search(text.to_owned())
    }
}

fn is_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4 && parts.iter().all(|part| part.parse::<u8>().is_ok())
}

/// Dotted labels ending in something that can be a top-level domain:
/// `3.14` and `e.g.` are words.
fn is_domain(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    let Some(last) = labels.last() else {
        return false;
    };
    labels.len() >= 2
        && labels.iter().all(|label| is_label(label))
        && last.chars().count() >= 2
        && (last.chars().all(char::is_alphabetic) || last.to_ascii_lowercase().starts_with("xn--"))
}

fn search_url(engine: &SearchEngine, words: &str) -> String {
    let mut url = engine.results.to_owned();
    for byte in words.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'*' => url.push(byte as char),
            b' ' => url.push('+'),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// Check a home page the user typed and give it a scheme.
fn home_address(text: &str) -> Result<String, &'static str> {
    if text.trim().is_empty() {
        return Err("Enter the address of your home page.");
    }
    match classify(text) {
        Input::Address(url) => Ok(url),
        Input::Search(_) => Err("That is not a web address."),
    }
}

fn heading(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder().label(text).xalign(0.0).build();
    label.add_css_class("heading");
    label
}

/// Open the preferences window. `current_url` is the page in the selected
/// tab, for "Use current page".
pub(crate) fn show(window: &gtk4::ApplicationWindow, current_url: impl Fn() -> Option<String> + 'static) {
    let dialog = gtk4::Window::builder()
        .title("Preferences")
        .transient_for(window)
        .modal(true)
        .default_width(460)
        .resizable(false)
        .build();
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(12);
    body.set_margin_end(12);

    let saved_home = setting(HOME_PAGE).filter(|url| !url.trim().is_empty());
    let default_home = gtk4::CheckButton::with_label("Donnatella's home page");
    let custom_home = gtk4::CheckButton::with_label("This address:");
    custom_home.set_group(Some(&default_home));
    let address = gtk4::Entry::builder()
        .placeholder_text("https://example.com/")
        .hexpand(true)
        .text(saved_home.as_deref().unwrap_or(""))
        .build();
    address.update_property(&[gtk4::accessible::Property::Label("Home page address")]);
    let use_current = gtk4::Button::with_label("Use current page");
    let address_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    address_row.set_margin_start(24);
    address_row.append(&address);
    address_row.append(&use_current);
    if saved_home.is_some() {
        custom_home.set_active(true);
    } else {
        default_home.set_active(true);
    }
    address_row.set_sensitive(saved_home.is_some());
    custom_home.connect_toggled({
        let address_row = address_row.clone();
        let address = address.clone();
        move |custom| {
            address_row.set_sensitive(custom.is_active());
            if custom.is_active() {
                address.grab_focus();
            }
        }
    });
    use_current.connect_clicked({
        let address = address.clone();
        move |_| {
            if let Some(url) = current_url() {
                address.set_text(&url);
            }
        }
    });

    let names: Vec<&str> = SEARCH_ENGINES.iter().map(|engine| engine.name).collect();
    let engines = gtk4::DropDown::from_strings(&names);
    engines.update_property(&[gtk4::accessible::Property::Label("Search engine")]);
    let chosen = search_engine();
    engines.set_selected(SEARCH_ENGINES.iter().position(|engine| engine.id == chosen.id).unwrap_or(0) as u32);
    let search_hint = gtk4::Label::builder()
        .label("Words typed in the URL bar are searched for here. Start with ? to search for something that looks like an address.")
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(52)
        .build();
    search_hint.add_css_class("dim-label");

    let status = gtk4::Label::builder().xalign(0.0).wrap(true).visible(false).build();
    let cancel = gtk4::Button::with_label("Cancel");
    let save = gtk4::Button::with_label("Save");
    save.add_css_class("suggested-action");
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    actions.set_halign(gtk4::Align::End);
    actions.append(&cancel);
    actions.append(&save);

    body.append(&heading("Home page"));
    body.append(&default_home);
    body.append(&custom_home);
    body.append(&address_row);
    body.append(&heading("Search"));
    body.append(&engines);
    body.append(&search_hint);
    body.append(&status);
    body.append(&actions);
    dialog.set_child(Some(&body));
    dialog.set_default_widget(Some(&save));
    address.set_activates_default(true);

    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    save.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            let store = crate::store();
            let home = if custom_home.is_active() {
                match home_address(&address.text()) {
                    Ok(url) => Some(url),
                    Err(message) => {
                        status.set_text(message);
                        status.set_visible(true);
                        address.grab_focus();
                        return;
                    }
                }
            } else {
                None
            };
            let engine = SEARCH_ENGINES.get(engines.selected() as usize).unwrap_or(&SEARCH_ENGINES[0]);
            let saved = match &home {
                Some(url) => store.set_setting(HOME_PAGE, url),
                None => store.remove_setting(HOME_PAGE),
            }
            .and_then(|()| store.set_setting(SEARCH_ENGINE, engine.id));
            match saved {
                Ok(()) => {
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                }
                Err(error) => {
                    status.set_text(&format!("Could not save preferences: {error}"));
                    status.set_visible(true);
                }
            }
        }
    });
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(url: &str) -> Input {
        Input::Address(url.to_owned())
    }

    fn search(words: &str) -> Input {
        Input::Search(words.to_owned())
    }

    #[test]
    fn addresses_are_loaded_as_typed() {
        assert_eq!(classify("https://example.com/a b"), address("https://example.com/a b"));
        assert_eq!(classify("  about:home "), address("about:home"));
        assert_eq!(classify("file:///tmp/demo.html"), address("file:///tmp/demo.html"));
        assert_eq!(classify("data:text/html,<p>hi there"), address("data:text/html,<p>hi there"));
        assert_eq!(classify(""), address(""));
    }

    #[test]
    fn host_names_gain_a_scheme() {
        assert_eq!(classify("example.com"), address("https://example.com"));
        assert_eq!(classify("www.midnightbsd.org/about/?x=1#top"), address("https://www.midnightbsd.org/about/?x=1#top"));
        assert_eq!(classify("localhost"), address("https://localhost"));
        assert_eq!(classify("LocalHost:8080/x"), address("https://LocalHost:8080/x"));
        assert_eq!(classify("192.168.1.1"), address("https://192.168.1.1"));
        assert_eq!(classify("[::1]:8080/"), address("https://[::1]:8080/"));
        assert_eq!(classify("buildbox:3000"), address("https://buildbox:3000"));
        assert_eq!(classify("intranet/wiki"), address("https://intranet/wiki"));
        assert_eq!(classify("bücher.example"), address("https://bücher.example"));
        assert_eq!(classify("example.xn--p1ai"), address("https://example.xn--p1ai"));
        assert_eq!(classify("example.com."), address("https://example.com."));
    }

    #[test]
    fn words_are_searched_for() {
        assert_eq!(classify("rust borrow checker"), search("rust borrow checker"));
        assert_eq!(classify("midnightbsd"), search("midnightbsd"));
        assert_eq!(classify("3.14"), search("3.14"));
        assert_eq!(classify("e.g."), search("e.g."));
        assert_eq!(classify("what is example.com"), search("what is example.com"));
        assert_eq!(classify("define:serendipity"), search("define:serendipity"));
        assert_eq!(classify("c++"), search("c++"));
        assert_eq!(classify("? example.com "), search("example.com"));
        assert_eq!(classify("256.1.1.1"), search("256.1.1.1"));
    }

    #[test]
    fn search_addresses_encode_the_words() {
        let engine = engine_by_id(Some("duckduckgo"));
        assert_eq!(search_url(engine, "rust borrow checker"), "https://duckduckgo.com/?q=rust+borrow+checker");
        assert_eq!(search_url(engine, "c++ & \"q\"=1"), "https://duckduckgo.com/?q=c%2B%2B+%26+%22q%22%3D1");
        assert_eq!(search_url(engine, "bücher"), "https://duckduckgo.com/?q=b%C3%BCcher");
        assert_eq!(search_url(engine_by_id(Some("yahoo")), "a"), "https://search.yahoo.com/search?p=a");
    }

    #[test]
    fn the_default_engine_is_duckduckgo() {
        assert_eq!(engine_by_id(None).id, "duckduckgo");
        assert_eq!(engine_by_id(Some("no such engine")).id, "duckduckgo");
        assert_eq!(engine_by_id(Some("yandex")).name, "Yandex");
        for required in ["bing", "yahoo", "google", "duckduckgo", "yandex"] {
            assert_eq!(engine_by_id(Some(required)).id, required);
        }
    }

    #[test]
    fn search_engines_are_distinct_secure_addresses() {
        for (index, engine) in SEARCH_ENGINES.iter().enumerate() {
            assert!(engine.results.starts_with("https://"), "{}", engine.id);
            assert!(engine.results.ends_with('='), "{}", engine.id);
            assert!(SEARCH_ENGINES[..index].iter().all(|other| other.id != engine.id && other.name != engine.name));
        }
    }

    #[test]
    fn a_home_page_must_be_an_address() {
        assert_eq!(home_address("midnightbsd.org").as_deref(), Ok("https://midnightbsd.org"));
        assert_eq!(home_address("about:blank").as_deref(), Ok("about:blank"));
        assert!(home_address("  ").is_err());
        assert!(home_address("my favourite page").is_err());
    }
}
