use std::{
    net::SocketAddr,
    sync::atomic::{AtomicUsize, Ordering},
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::*;

/// A node that answers every request with `answer(method)`, after `delay`. Counts its requests.
async fn node(
    delay: Duration,
    answer: impl Fn(&str) -> String + Send + Sync + 'static,
) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let (answer, counter) = (Arc::new(answer), count.clone());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (answer, counter) = (answer.clone(), counter.clone());
            tokio::spawn(async move {
                let mut request = String::new();
                let mut buf = [0; 1024];
                while !request.contains("\"params\"") || !request.ends_with('}') {
                    let n = stream.read(&mut buf).await.unwrap();
                    request.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                }
                counter.fetch_add(1, Ordering::SeqCst);
                sleep(delay).await;
                let method = ["getblockcount", "getblockchaininfo"]
                    .into_iter()
                    .find(|m| request.contains(&format!("\"{m}\"")))
                    .unwrap();
                let body = answer(method);
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    (addr, count)
}

/// A node at `blocks`, with `headers`.
async fn node_at(blocks: u64, headers: u64) -> SocketAddr {
    node(Duration::ZERO, move |method| match method {
        "getblockcount" => format!(r#"{{"result":{blocks},"error":null}}"#),
        _ => format!(r#"{{"result":{{"blocks":{blocks},"headers":{headers}}},"error":null}}"#),
    })
    .await
    .0
}

/// Starts the server for the node at `rpc`, with extra arguments.
async fn serve(rpc: SocketAddr, args: &[&str]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rpc = rpc.to_string();
    let args = ["--rpc", &rpc].into_iter().chain(args.iter().copied());
    let config = Config::parse(args.map(str::to_owned)).unwrap();
    tokio::spawn(run(listener, config));
    addr
}

async fn send(addr: SocketAddr, method: &str, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("{method} {path} HTTP/1.1\r\nhost: test\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.trim_end().to_owned())
}

async fn get(addr: SocketAddr, path: &str) -> (u16, String) {
    send(addr, "GET", path).await
}

fn closed() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 1))
}

#[tokio::test]
async fn live_needs_a_numeric_answer() {
    let health = serve(node_at(100, 200).await, &[]).await;
    assert_eq!(get(health, "/live").await, (200, "live: block 100".into()));

    for answer in [
        r#"{"result":null,"error":{"code":-28,"message":"warming up"}}"#,
        r#"{"result":"100","error":null}"#,
        r#"{"result":null,"error":null}"#,
        "5",
        "Too many connections",
    ] {
        let (rpc, _) = node(Duration::ZERO, move |_| answer.into()).await;
        assert_eq!(get(serve(rpc, &[]).await, "/live").await.0, 503, "{answer}");
    }
    assert_eq!(get(serve(closed(), &[]).await, "/live").await.0, 503);
}

#[tokio::test]
async fn a_hung_node_is_not_live() {
    let (rpc, _) = node(Duration::from_secs(30), |_| String::new()).await;
    let health = serve(rpc, &["--live-timeout", "1"]).await;
    let start = Instant::now();
    let (status, body) = get(health, "/live").await;
    assert_eq!(
        (status, body.as_str()),
        (503, "getblockcount: no answer in 1 s")
    );
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn ready_follows_the_headers() {
    for (blocks, headers, status) in [
        (100, 100, 200),
        (100, 105, 200),
        (100, 106, 503),
        (101, 100, 200),
    ] {
        let health = serve(node_at(blocks, headers).await, &[]).await;
        assert_eq!(get(health, "/ready").await.0, status, "{blocks}/{headers}");
    }
    let (rpc, _) = node(Duration::ZERO, |_| r#"{"result":{"blocks":5}}"#.into()).await;
    assert_eq!(get(serve(rpc, &[]).await, "/ready").await.0, 503);
}

#[tokio::test]
async fn ready_follows_the_best_sibling() {
    let port = node_at(200, 200).await.port().to_string();
    for (blocks, status) in [(194, 503), (195, 200), (300, 200)] {
        let rpc = node_at(blocks, blocks).await;
        let health = serve(rpc, &["--peers", "localhost", "--peer-port", &port]).await;
        assert_eq!(get(health, "/ready").await.0, status, "{blocks}");
    }
}

#[tokio::test]
async fn silent_siblings_are_ignored() {
    let (hung, _) = node(Duration::from_secs(30), |_| String::new()).await;
    for (name, port) in [
        ("localhost", hung.port()),
        ("localhost", closed().port()),
        ("no-such-host.invalid", 1),
    ] {
        let port = port.to_string();
        let args = ["--peers", name, "--peer-port", &port, "--peer-timeout", "1"];
        let (status, body) = get(serve(node_at(100, 100).await, &args).await, "/ready").await;
        assert_eq!(status, 200, "{name}:{port}");
        assert!(body.ends_with("no sibling answered"), "{body}");
    }
}

#[tokio::test]
async fn concurrent_requests_share_one_rpc_call() {
    let (rpc, count) = node(Duration::from_millis(200), |_| r#"{"result":1}"#.into()).await;
    let health = serve(rpc, &[]).await;
    let requests: Vec<_> = (0..20)
        .map(|_| tokio::spawn(async move { get(health, "/live").await.0 }))
        .collect();
    for request in requests {
        assert_eq!(request.await.unwrap(), 200);
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);

    sleep(REUSE).await;
    get(health, "/live").await;
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_client_that_hangs_up_does_not_cancel_the_check() {
    let (rpc, count) = node(Duration::from_millis(300), |_| r#"{"result":1}"#.into()).await;
    let health = serve(rpc, &[]).await;
    let mut stream = TcpStream::connect(health).await.unwrap();
    stream
        .write_all(b"GET /live HTTP/1.1\r\nhost: test\r\n\r\n")
        .await
        .unwrap();
    sleep(Duration::from_millis(100)).await;
    drop(stream);
    // Within the reuse time, this gets the outcome of the first check.
    sleep(Duration::from_millis(300)).await;
    assert_eq!(get(health, "/live").await.0, 200);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn other_requests_are_refused() {
    let health = serve(closed(), &[]).await;
    assert_eq!(get(health, "/").await.0, 404);
    assert_eq!(send(health, "POST", "/live").await.0, 405);
}
