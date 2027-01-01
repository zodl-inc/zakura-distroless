//! The two checks, as questions to the JSON-RPC servers of the node and its siblings.

use std::{collections::BTreeSet, net::SocketAddr, time::Duration};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, client::conn::http1, header, Request};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::{
    net::{lookup_host, TcpStream},
    task::JoinSet,
    time::timeout,
};

use crate::config::Config;

/// Largest response read. `getblockchaininfo` is a few KiB.
const MAX_BODY: usize = 1 << 20;

/// The outcome of a check, with a reason for people.
pub type Outcome = Result<String, String>;

pub async fn live(config: &Config) -> Outcome {
    let height = block_count(config.rpc, config.live_timeout).await?;
    Ok(format!("live: block {height}"))
}

pub async fn ready(config: &Config) -> Outcome {
    let info = call(config.rpc, "getblockchaininfo", config.ready_timeout).await?;
    let (Some(blocks), Some(headers)) = (info["blocks"].as_u64(), info["headers"].as_u64()) else {
        return Err("getblockchaininfo: blocks or headers missing".into());
    };
    if headers.saturating_sub(blocks) > config.max_lag {
        return Err(format!("syncing: blocks {blocks}, headers {headers}"));
    }
    let Some(name) = &config.peers else {
        return Ok(format!("ready: blocks {blocks}, headers {headers}"));
    };
    match best_peer(name, config.peer_port, config.peer_timeout).await {
        Some(best) if best.saturating_sub(blocks) > config.max_lag => {
            Err(format!("behind siblings: {blocks} vs {best}"))
        }
        Some(best) => Ok(format!(
            "ready: blocks {blocks}, headers {headers}, best sibling {best}"
        )),
        None => Ok(format!(
            "ready: blocks {blocks}, headers {headers}, no sibling answered"
        )),
    }
}

/// Asks every IPv4 address of `name` for its height, in parallel, and returns the best answer.
async fn best_peer(name: &str, port: u16, limit: Duration) -> Option<u64> {
    let peers: BTreeSet<SocketAddr> = timeout(limit, lookup_host((name, port)))
        .await
        .ok()?
        .ok()?
        .filter(SocketAddr::is_ipv4)
        .collect();
    let mut calls: JoinSet<_> = peers
        .into_iter()
        .map(|peer| block_count(peer, limit))
        .collect();
    let mut best = None;
    while let Some(answer) = calls.join_next().await {
        best = best.max(answer.ok().and_then(Result::ok));
    }
    best
}

async fn block_count(node: SocketAddr, limit: Duration) -> Result<u64, String> {
    call(node, "getblockcount", limit)
        .await?
        .as_u64()
        .ok_or_else(|| "getblockcount: the result is not a number".into())
}

/// Sends one JSON-RPC request without parameters and returns its result.
async fn call(node: SocketAddr, method: &str, limit: Duration) -> Result<Value, String> {
    match timeout(limit, exchange(node, method)).await {
        Ok(Ok(response)) => match (response.get("error"), response.get("result")) {
            (Some(error), _) if !error.is_null() => Err(format!("{method}: error {error}")),
            (_, Some(result)) if !result.is_null() => Ok(result.clone()),
            _ => Err(format!("{method}: no result")),
        },
        Ok(Err(err)) => Err(format!("{method}: {err}")),
        Err(_) => Err(format!("{method}: no answer in {} s", limit.as_secs())),
    }
}

async fn exchange(
    node: SocketAddr,
    method: &str,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let body = json!({"jsonrpc": "1.0", "id": "health", "method": method, "params": []});
    let request = Request::post("/")
        .header(header::HOST, node.to_string())
        .header(header::CONTENT_TYPE, "text/plain")
        .header(header::CONNECTION, "close")
        .body(Full::new(Bytes::from(body.to_string())))?;

    let stream = TcpStream::connect(node).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    let response = async {
        let response = sender.send_request(request).await?;
        let status = response.status();
        let body = Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await?
            .to_bytes();
        serde_json::from_slice(&body)
            .map_err(|_| format!("HTTP {status}, not a JSON-RPC response").into())
    };
    // The connection is driven here, not in its own task, so that a timeout also closes it.
    tokio::pin!(response);
    tokio::select! {
        response = &mut response => response,
        result = connection => {
            result?;
            response.await
        }
    }
}
