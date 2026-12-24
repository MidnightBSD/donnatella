fn main() {
    let url = std::env::args().nth(1).unwrap();
    match donnatella_net::fetch(&url) {
        Ok(r) => { std::fs::write("/tmp/page.html", &r.body).unwrap(); println!("saved {} bytes, status {}, version {}", r.body.len(), r.status, r.version); }
        Err(e) => println!("ERR {}", e),
    }
}
