fn main() {
    let url = std::env::args().nth(1).unwrap_or_else(|| "https://example.com/".into());
    match donnatella_net::fetch(&url) {
        Ok(r) => {
            println!("OK {} {} version={} bytes={}", r.status, r.final_url, r.version, r.body.len());
            println!("{}", String::from_utf8_lossy(&r.body).chars().take(200).collect::<String>());
        }
        Err(e) => println!("ERR {}", e),
    }
}
