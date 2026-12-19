//! Explicit experimental public-client settings. No DNS lookup, direct fallback,
//! connector credential or automatic Tor startup. Both P2P services are required.
use super::{Service, Ticket, transport::Endpoint, wire};
use serde::Deserialize;
use std::{
    io,
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    pub block_peer: String,
    pub transaction_peer: String,
    pub socks5: SocketAddr,
    pub max_difficulty: u8,
    pub max_attempts: u64,
    pub timeout_seconds: u64,
}
impl ClientConfig {
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > 4096 {
            return Err(io::Error::other("AP1 config size"));
        }
        let c: Self = toml::from_str(text).map_err(io::Error::other)?;
        c.validate()?;
        Ok(c)
    }
    fn validate(&self) -> io::Result<()> {
        if !self.socks5.ip().is_loopback()
            || self.socks5.port() == 0
            || self.max_difficulty > 24
            || self.max_attempts == 0
            || self.max_attempts > (1 << 26)
            || !(1..=30).contains(&self.timeout_seconds)
        {
            return Err(io::Error::other("AP1 client budget or local SOCKS address"));
        }
        for (peer, port) in [(&self.block_peer, 29444), (&self.transaction_peer, 29445)] {
            if !matches!(Endpoint::parse(peer, port)?, Endpoint::Onion { .. }) {
                return Err(io::Error::other(
                    "AP1 client configuration requires onion peers",
                ));
            }
        }
        Ok(())
    }
    pub fn connect(
        &self,
        service: Service,
        resume: Option<Ticket>,
    ) -> io::Result<(TcpStream, Ticket)> {
        self.validate()?;
        let (peer, port) = match service {
            Service::Blocks => (&self.block_peer, 29444),
            Service::Transactions => (&self.transaction_peer, 29445),
        };
        let end = Instant::now() + Duration::from_secs(self.timeout_seconds);
        let mut stream = Endpoint::parse(peer, port)?.connect(Some(self.socks5), end)?;
        let ticket = wire::client(
            &mut stream,
            service,
            resume,
            self.max_difficulty,
            self.max_attempts,
            end,
        )?;
        Ok((stream, ticket))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion";
    #[test]
    fn phase3_client_config_rejects_fallback_secrets_unbounded_work_and_remote_socks() {
        let text = format!(
            "block_peer = '{HOST}:29444'\ntransaction_peer = '{HOST}:29445'\nsocks5 = '127.0.0.1:9050'\nmax_difficulty = 8\nmax_attempts = 100000\ntimeout_seconds = 30\n"
        );
        assert!(ClientConfig::parse(&text).is_ok());
        for bad in [
            text.replace("127.0.0.1:9050", "192.0.2.1:9050"),
            text.replace(":29445", ":0"),
            text.replace("100000", "0"),
            text.replace("= 30", "= 31"),
            format!("{text}connector_secret = 'forbidden'\n"),
            text.replace(&format!("{HOST}:29444"), "127.0.0.1:29444"),
        ] {
            assert!(ClientConfig::parse(&bad).is_err());
        }
    }
}
pub mod local;
