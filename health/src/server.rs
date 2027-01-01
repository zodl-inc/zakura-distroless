//! The HTTP server.

use std::{convert::Infallible, future::Future, sync::Arc, time::Duration};

use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    net::TcpListener,
    sync::{Mutex, Semaphore},
    time::{sleep, timeout, Instant},
};

use crate::{
    checks::{self, Outcome},
    config::Config,
};

/// Connections served at a time. More of them wait in the listen queue.
const MAX_CONNECTIONS: usize = 32;
/// Longest life of a connection. It covers the slowest check.
const MAX_CONNECTION_AGE: Duration = Duration::from_secs(60);
/// How long an outcome is reused, so that many requests can't become many RPC calls.
const REUSE: Duration = Duration::from_secs(1);

/// The last outcome of one check. The lock is held while the check runs, so there is one at a time.
#[derive(Default)]
struct Last(Mutex<Option<(Instant, Outcome)>>);

impl Last {
    async fn get(&self, name: &str, check: impl Future<Output = Outcome>) -> Outcome {
        let mut last = self.0.lock().await;
        if let Some((at, outcome)) = &*last {
            if at.elapsed() < REUSE {
                return outcome.clone();
            }
        }
        let outcome = check.await;
        // Only changes are logged.
        if last.as_ref().map(|(_, old)| old.is_ok()) != Some(outcome.is_ok()) {
            let (Ok(reason) | Err(reason)) = &outcome;
            println!("/{name} {}: {reason}", status(&outcome).as_u16());
        }
        *last = Some((Instant::now(), outcome.clone()));
        outcome
    }
}

struct State {
    config: Config,
    live: Last,
    ready: Last,
}

pub async fn run(listener: TcpListener, config: Config) {
    let state = Arc::new(State {
        config,
        live: Last::default(),
        ready: Last::default(),
    });
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let permit = permits.clone().acquire_owned().await;
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(err) => {
                eprintln!("accept: {err}");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .keep_alive(false)
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |request| handle(request, state.clone())),
                );
            // Clients that hang up or send garbage are not worth a log line.
            let _ = timeout(MAX_CONNECTION_AGE, connection).await;
        });
    }
}

async fn handle(
    request: Request<Incoming>,
    state: Arc<State>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if request.method() != Method::GET {
        return Ok(reply(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"));
    }
    let path = request.uri().path().to_owned();
    if path != "/live" && path != "/ready" {
        return Ok(reply(StatusCode::NOT_FOUND, "not found"));
    }
    // In its own task: a client that hangs up must not cancel the RPC call half way.
    let check = tokio::spawn(async move {
        let State {
            config,
            live,
            ready,
        } = &*state;
        if path == "/live" {
            live.get("live", checks::live(config)).await
        } else {
            ready.get("ready", checks::ready(config)).await
        }
    });
    let outcome = check
        .await
        .unwrap_or_else(|err| Err(format!("check failed: {err}")));
    let (Ok(reason) | Err(reason)) = &outcome;
    Ok(reply(status(&outcome), reason))
}

fn status(outcome: &Outcome) -> StatusCode {
    match outcome {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn reply(status: StatusCode, text: &str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(format!("{text}\n"))));
    *response.status_mut() = status;
    response
}

#[cfg(test)]
mod tests;
