//! HTTP health endpoints for a zakura node, for Kubernetes `httpGet` probes.
//!
//! It runs next to `zakurad` and asks its JSON-RPC server:
//!
//! - `GET /live`: 200 if `getblockcount` answers with a number.
//! - `GET /ready`: 200 if the node is at most `--max-lag` blocks behind its own headers and, with
//!   `--peers`, behind the best of its siblings. Siblings that don't answer are ignored, so the best
//!   node is always ready.
//!
//! Anything else is 503, with the reason in the body.

mod checks;
mod config;
mod server;

use std::process::ExitCode;

use tokio::{
    net::TcpListener,
    signal::unix::{signal, SignalKind},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let config = match config::Config::parse(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}\n{}", config::USAGE);
            return ExitCode::from(2);
        }
    };
    let (listener, mut terminate) = match (
        TcpListener::bind(config.listen).await,
        signal(SignalKind::terminate()),
    ) {
        (Ok(listener), Ok(terminate)) => (listener, terminate),
        (Err(err), _) => {
            eprintln!("cannot listen on {}: {err}", config.listen);
            return ExitCode::FAILURE;
        }
        (_, Err(err)) => {
            eprintln!("cannot handle SIGTERM: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("listening on {}, node {}", config.listen, config.rpc);

    // As PID 1 the process has no default SIGTERM action.
    tokio::select! {
        () = server::run(listener, config) => {}
        _ = terminate.recv() => println!("stopping"),
    }
    ExitCode::SUCCESS
}
