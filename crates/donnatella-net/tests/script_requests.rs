//! Requests made by page scripts, against servers on two local origins.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use donnatella_net::{request_for_script, Client, Credentials, FetchResponse, PageRequest, Url};

type Log = Arc<Mutex<Vec<String>>>;

/// Answer every request with `answer(head)`, one request per connection.
/// Returns the origin and the request heads seen (with the body appended).
fn serve(answer: impl Fn(&str) -> String + Send + 'static) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while reader.read_line(&mut head).is_ok_and(|read| read > 0) && !head.ends_with("\r\n\r\n") {}
            if head.is_empty() { continue; }
            let length = head.lines()
                .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(str::to_owned))
                .map_or(0, |value| value.trim().parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request = head + &String::from_utf8(body).unwrap();
            let answer = answer(&request);
            seen.lock().unwrap().push(request);
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (origin, log)
}

fn reply(status: &str, headers: &str) -> String {
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 2\r\nConnection: close\r\n\r\nhi")
}

fn client() -> Client {
    Client { timeout: Some(Duration::from_secs(5)), ..Default::default() }
}

struct Ask<'a> {
    page: &'a str,
    url: &'a str,
    method: &'a str,
    headers: &'a [(&'a str, &'a str)],
    credentials: Credentials,
}

fn ask(ask: Ask<'_>) -> Option<FetchResponse> {
    ask_with(&client(), ask)
}

fn ask_with(client: &Client, ask: Ask<'_>) -> Option<FetchResponse> {
    let headers: Vec<_> = ask.headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    request_for_script(client, &PageRequest {
        method: ask.method,
        url: &Url::parse(ask.url).unwrap(),
        headers: &headers,
        body: if ask.method == "GET" { b"" } else { b"{}" },
        page: &Url::parse(ask.page).unwrap(),
        opaque_origin: false,
        credentials: ask.credentials,
        same_origin_only: false,
    }).ok()
}

fn get<'a>(page: &'a str, url: &'a str) -> Ask<'a> {
    Ask { page, url, method: "GET", headers: &[], credentials: Credentials::SameOrigin }
}

fn post<'a>(page: &'a str, url: &'a str) -> Ask<'a> {
    Ask { method: "POST", headers: &[("Content-Type", "application/json"), ("X-App", "1")], ..get(page, url) }
}

fn heads(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

const PAGE: &str = "http://page.test/index.html";

#[test]
fn a_response_is_readable_only_with_permission() {
    let (origin, log) = serve(|request| {
        let path = request.split(' ').nth(1).unwrap().to_owned();
        reply("200 OK", match path.as_str() {
            "/any" => "Access-Control-Allow-Origin: *\r\nX-Secret: 1\r\nX-Open: 2\r\nAccess-Control-Expose-Headers: x-open\r\n",
            "/named" => "Access-Control-Allow-Origin: http://page.test\r\nAccess-Control-Allow-Credentials: true\r\n",
            "/other" => "Access-Control-Allow-Origin: http://elsewhere.test\r\n",
            "/twice" => "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Origin: *\r\n",
            _ => "",
        })
    });
    let at = |path: &str| format!("{origin}{path}");
    let open = ask(get(PAGE, &at("/any"))).unwrap();
    assert_eq!((open.status, open.body.as_slice()), (200, b"hi".as_slice()));
    assert_eq!((open.header("x-secret"), open.header("x-open")), (None, Some("2")));
    assert!(heads(&log)[0].contains("Origin: http://page.test\r\n"));
    for path in ["/none", "/other", "/twice"] {
        assert!(ask(get(PAGE, &at(path))).is_none(), "{path}");
    }
    // `*` does not cover requests with credentials
    for (path, allowed) in [("/any", false), ("/named", true)] {
        let url = at(path);
        let request = Ask { credentials: Credentials::Include, ..get(PAGE, &url) };
        assert_eq!(ask(request).is_some(), allowed, "{path}");
    }
}

#[test]
fn a_page_reads_its_own_origin_without_asking() {
    let (origin, log) = serve(|_| reply("200 OK", "X-Own: 1\r\n"));
    let response = ask(post(&format!("{origin}/page"), &format!("{origin}/api"))).unwrap();
    assert_eq!(response.header("x-own"), Some("1"));
    let seen = heads(&log);
    assert_eq!(seen.len(), 1);
    assert!(seen[0].starts_with("POST /api ") && seen[0].contains(&format!("Origin: {origin}\r\n")) && seen[0].ends_with("{}"));
}

#[test]
fn unusual_requests_are_announced_first() {
    let (origin, log) = serve(|request| {
        let granted = "Access-Control-Allow-Origin: http://page.test\r\n";
        let path = request.split(' ').nth(1).unwrap();
        if !request.starts_with("OPTIONS") {
            return reply("200 OK", granted);
        }
        match path {
            "/yes" => reply("200 OK", &format!("{granted}Access-Control-Allow-Headers: Content-Type, x-app\r\nAccess-Control-Allow-Methods: PUT\r\n")),
            "/header" => reply("200 OK", &format!("{granted}Access-Control-Allow-Headers: content-type\r\n")),
            "/status" => reply("403 Forbidden", &format!("{granted}Access-Control-Allow-Headers: content-type, x-app\r\n")),
            "/moved" => reply("302 Found", &format!("{granted}Location: /yes\r\n")),
            _ => reply("200 OK", "Access-Control-Allow-Headers: content-type, x-app\r\n"),
        }
    });
    let at = |path: &str| format!("{origin}{path}");
    assert!(ask(post(PAGE, &at("/yes"))).is_some());
    let seen = heads(&log);
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("Access-Control-Request-Method: POST\r\n"));
    assert!(seen[0].contains("Access-Control-Request-Headers: content-type,x-app\r\n"));
    assert!(ask(Ask { method: "PUT", ..post(PAGE, &at("/yes")) }).is_some());
    assert!(ask(Ask { method: "DELETE", ..post(PAGE, &at("/yes")) }).is_none());
    heads(&log);
    for path in ["/header", "/status", "/moved", "/origin"] {
        assert!(ask(post(PAGE, &at(path))).is_none(), "{path}");
    }
    // the request itself was never sent
    assert!(heads(&log).iter().all(|request| request.starts_with("OPTIONS")));
    let url = at("/header");
    let form = Ask { headers: &[("Content-Type", "text/plain")], ..post(PAGE, &url) };
    assert!(ask(form).is_some());
    assert_eq!(heads(&log).len(), 1);
}

#[test]
fn redirects_across_origins_lose_the_origin_and_authorization() {
    let (last, last_log) = serve(|_| reply("200 OK", "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: authorization\r\n"));
    let target = last.clone();
    let (first, _) = serve(move |request| {
        let allow = "Access-Control-Allow-Origin: http://page.test\r\nAccess-Control-Allow-Headers: authorization\r\n";
        if request.starts_with("OPTIONS") { reply("200 OK", allow) }
        else { reply("302 Found", &format!("{allow}Location: {target}/end\r\n")) }
    });
    let start = format!("{first}/start");
    let request = Ask { headers: &[("Authorization", "token")], ..get(PAGE, &start) };
    let response = ask(request).unwrap();
    assert_eq!(response.final_url.to_string(), format!("{last}/end"));
    let seen = heads(&last_log);
    assert_eq!(seen.len(), 1);
    assert!(seen[0].contains("Origin: null\r\n") && !seen[0].contains("Authorization"));

    // the page's own origin sends it elsewhere, which has to agree
    let (closed, closed_log) = serve(|_| reply("200 OK", ""));
    let (own, _) = serve(move |_| reply("302 Found", &format!("Location: {closed}/\r\n")));
    assert!(ask(get(&format!("{own}/page"), &format!("{own}/go"))).is_none());
    assert!(heads(&closed_log)[0].contains(&format!("Origin: {own}\r\n")));
}

#[test]
fn cookies_follow_the_credentials_mode() {
    let allow = |page: &str| format!("Set-Cookie: seen=1\r\nAccess-Control-Allow-Origin: {page}\r\nAccess-Control-Allow-Credentials: true\r\n");
    let (origin, log) = serve(move |request| {
        let page = request.lines().find_map(|line| line.strip_prefix("Origin: ")).unwrap_or("*").to_owned();
        reply("200 OK", &allow(&page))
    });
    let directory = std::env::temp_dir().join(format!("donnatella-script-requests-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let store = Arc::new(donnatella_storage::Store::open(&directory.join("cookies.sqlite")).unwrap());
    let client = Client { cookies: Some(store.clone()), ..client() };
    let url = format!("{origin}/");
    store.store_set_cookie(&url, "id=7");
    // same site (the port does not matter to cookies), another origin
    let sibling = "http://127.0.0.1:1/";
    let sent = |page: &str, credentials| {
        assert!(ask_with(&client, Ask { credentials, ..get(page, &url) }).is_some());
        heads(&log)[0].contains("id=7")
    };
    assert!(!sent(sibling, Credentials::Omit));
    assert!(!sent(sibling, Credentials::SameOrigin));
    assert!(!store.cookie_header(&url).unwrap().contains("seen"));
    assert!(!sent(PAGE, Credentials::Include), "another site gets no cookies");
    assert!(!store.cookie_header(&url).unwrap().contains("seen"));
    assert!(!sent(&url, Credentials::Omit));
    assert!(sent(&url, Credentials::SameOrigin));
    assert!(store.cookie_header(&url).unwrap().contains("seen"));
    assert!(sent(sibling, Credentials::Include));
    std::fs::remove_dir_all(&directory).unwrap();
}
