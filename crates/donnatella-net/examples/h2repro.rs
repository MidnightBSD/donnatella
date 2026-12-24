use std::net::TcpListener;
use std::thread;
use std::time::Duration;
use donnatella_net::sync_io::BlockingIo;

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (sock, _) = listener.accept().unwrap();
            eprintln!("server accepted");
            let mut conn = h2::server::handshake(BlockingIo::new(sock)).await.unwrap();
            eprintln!("server handshake done");
            while let Some(request) = conn.accept().await {
                let (_req, mut respond) = request.unwrap();
                eprintln!("server got request");
                let response = http::Response::builder().status(200).body(()).unwrap();
                let mut send = respond.send_response(response, false).unwrap();
                send.send_data(bytes::Bytes::from_static(b"hi"), true).unwrap();
            }
        });
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        // mimic client.rs connect_tcp exactly
        let sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        sock.set_write_timeout(Some(Duration::from_secs(30))).unwrap();
        sock.set_nodelay(true).ok();
        eprintln!("client connected");
        let (mut send_req, conn) = h2::client::handshake(BlockingIo::new(sock)).await.unwrap();
        eprintln!("client handshake done");
        let req = http::Request::builder().method("GET").uri("http://x/").body(()).unwrap();
        let work = async {
            let (resp, _s) = send_req.send_request(req, true).unwrap();
            let resp = resp.await.unwrap();
            eprintln!("client status {}", resp.status());
        };
        let drive = async { let _ = conn.await; };
        futures::future::join(work, drive).await;
    });
    eprintln!("done");
}
