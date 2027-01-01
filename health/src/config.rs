//! Command line.

use std::{net::SocketAddr, time::Duration};

pub const USAGE: &str = "\
usage: zakura-health [--listen 0.0.0.0:8081] [--rpc 127.0.0.1:8232]
                     [--live-timeout 10] [--ready-timeout 5] [--max-lag 5]
                     [--peers <dns name>] [--peer-port <rpc port>] [--peer-timeout 3]
Timeouts are in seconds.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub listen: SocketAddr,
    pub rpc: SocketAddr,
    pub live_timeout: Duration,
    pub ready_timeout: Duration,
    pub max_lag: u64,
    pub peers: Option<String>,
    pub peer_port: u16,
    pub peer_timeout: Duration,
}

impl Config {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut config = Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 8081)),
            rpc: SocketAddr::from(([127, 0, 0, 1], 8232)),
            live_timeout: Duration::from_secs(10),
            ready_timeout: Duration::from_secs(5),
            max_lag: 5,
            peers: None,
            peer_port: 0,
            peer_timeout: Duration::from_secs(3),
        };
        let mut peer_port = None;
        while let Some(flag) = args.next() {
            let value = args
                .next()
                .ok_or_else(|| format!("{flag}: missing value"))?;
            match flag.as_str() {
                "--listen" => config.listen = parse(&flag, &value)?,
                "--rpc" => config.rpc = parse(&flag, &value)?,
                "--live-timeout" => config.live_timeout = seconds(&flag, &value)?,
                "--ready-timeout" => config.ready_timeout = seconds(&flag, &value)?,
                "--max-lag" => config.max_lag = parse(&flag, &value)?,
                "--peers" if !value.is_empty() => config.peers = Some(value),
                "--peer-port" => peer_port = Some(parse(&flag, &value)?),
                "--peer-timeout" => config.peer_timeout = seconds(&flag, &value)?,
                _ => return Err(format!("{flag}: unknown flag or empty value")),
            }
        }
        // Siblings normally listen on the same port as this node.
        config.peer_port = peer_port.unwrap_or(config.rpc.port());
        Ok(config)
    }
}

fn parse<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{flag}: invalid value {value:?}"))
}

fn seconds(flag: &str, value: &str) -> Result<Duration, String> {
    match parse(flag, value)? {
        0 => Err(format!("{flag}: must be at least 1")),
        secs => Ok(Duration::from_secs(secs)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(args: &[&str]) -> Result<Config, String> {
        Config::parse(args.iter().map(ToString::to_string))
    }

    #[test]
    fn peer_port_defaults_to_the_rpc_port() {
        let c = config(&["--rpc", "127.0.0.1:18232", "--peers", "nodes"]).unwrap();
        assert_eq!((c.peer_port, c.peers.as_deref()), (18232, Some("nodes")));
        let c = config(&["--peer-port", "99", "--rpc", "127.0.0.1:18232"]).unwrap();
        assert_eq!(c.peer_port, 99);
    }

    #[test]
    fn rejects_bad_arguments() {
        for args in [
            &["--nope", "1"][..],
            &["--max-lag"],
            &["--max-lag", "-1"],
            &["--live-timeout", "0"],
            &["--rpc", "localhost"],
            &["--peers", ""],
        ] {
            assert!(config(args).is_err(), "{args:?}");
        }
    }
}
