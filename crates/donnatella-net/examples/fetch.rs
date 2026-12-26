//! fetch URL [outfile] — fetch with the shared cookie-jar client and print/save the body.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = args[0].clone();
    let store = donnatella_storage::Store::open(&donnatella_storage::Store::default_path())
        .map(std::sync::Arc::new)
        .unwrap_or_else(|_| std::sync::Arc::new(donnatella_storage::Store::in_memory().unwrap()));
    let client = donnatella_net::Client { cookies: Some(store), ..Default::default() };
    match donnatella_net::fetch_with(&client, &url) {
        Ok(r) => {
            eprintln!("status={} ctype={} bytes={}", r.status, r.header("content-type").unwrap_or("?"), r.body.len());
            if let Some(out) = args.get(1) {
                std::fs::write(out, &r.body).unwrap();
            } else {
                print!("{}", String::from_utf8_lossy(&r.body));
            }
        }
        Err(e) => { eprintln!("fetch error: {}", e); std::process::exit(1); }
    }
}
