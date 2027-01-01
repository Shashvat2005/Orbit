//! Direct TCP transport. Use standard WebPKI validation AND match the exact authorized leaf.
use crate::{Engine, Error, Result, trust, wire};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::CertificateDer,
    server::WebPkiClientVerifier,
    sign::{CertifiedKey, SingleCertAndKey},
};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) type Outgoing = StreamOwned<ClientConnection, Socket>;
pub(crate) type Incoming = StreamOwned<ServerConnection, Socket>;

pub(crate) fn address(addr: SocketAddr, lan: bool) -> Result<()> {
    if addr.ip().is_loopback() || (lan && matches!(addr,SocketAddr::V4(a) if a.ip().is_private())) {
        Ok(())
    } else {
        Err(Error::Denied)
    }
}

// Per-operation wall clock deadlines also bound a trickling sender.
pub(crate) struct Socket {
    tcp: TcpStream,
    until: Instant,
}
impl Socket {
    fn new(tcp: TcpStream) -> Result<Self> {
        tcp.set_nodelay(true)?;
        Ok(Self {
            tcp,
            until: Instant::now() + TIMEOUT,
        })
    }
    fn left(&self) -> io::Result<Duration> {
        let d = self.until.saturating_duration_since(Instant::now());
        if d.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(d)
        }
    }
    pub(crate) fn renew(&mut self) {
        self.until = Instant::now() + TIMEOUT;
    }
}
impl Read for Socket {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(self.left()?))?;
        self.tcp.read(b)
    }
}
impl Write for Socket {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(Some(self.left()?))?;
        self.tcp.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

fn config_error<T>(_: T) -> Error {
    Error::Network
}
const ALPN: &[u8] = b"orbit/1";
fn resolver(key: Arc<CertifiedKey>) -> Arc<SingleCertAndKey> {
    Arc::new(key.into())
}

impl Engine {
    pub(crate) fn connect_tls(&self, addr: SocketAddr, lan: bool, cert: &[u8]) -> Result<Outgoing> {
        address(addr, lan)?;
        let setup = Instant::now();
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(cert.to_vec()))
            .map_err(config_error)?;
        let load = Instant::now();
        let key = self.signing_key()?;
        let key_ms = load.elapsed().as_secs_f64() * 1000.0;
        let mut config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(config_error)?
        .with_root_certificates(roots)
        .with_client_cert_resolver(resolver(key));
        config.alpn_protocols = vec![ALPN.to_vec()];
        let conn = ClientConnection::new(
            Arc::new(config),
            "orbit.invalid".try_into().map_err(config_error)?,
        )
        .map_err(config_error)?;
        let trace = self.test_store && std::env::var_os("ORBIT_LATENCY_TRACE").is_some();
        let setup_ms = setup.elapsed().as_secs_f64() * 1000.0;
        let tcp_start = Instant::now();
        let tcp =
            TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(config_error)?;
        let tcp_ms = tcp_start.elapsed().as_secs_f64() * 1000.0;
        let mut tls = StreamOwned::new(conn, Socket::new(tcp)?);
        let tls_start = Instant::now();
        tls.conn.complete_io(&mut tls.sock).map_err(config_error)?;
        let tls_ms = tls_start.elapsed().as_secs_f64() * 1000.0;
        if tls.conn.alpn_protocol() != Some(ALPN)
            || tls
                .conn
                .peer_certificates()
                .and_then(|c| c.first())
                .map(AsRef::as_ref)
                != Some(cert)
        {
            return Err(Error::Denied);
        }
        if trace {
            eprintln!("ORBIT_SETUP total_ms={setup_ms:.3} signing_key_ms={key_ms:.3}");
            eprintln!("ORBIT_LATENCY tcp_connect_ms={tcp_ms:.3} tls_handshake_ms={tls_ms:.3}");
        }
        Ok(tls)
    }

    pub(crate) fn accept_tls(
        &self,
        tcp: TcpStream,
        key: Arc<CertifiedKey>,
    ) -> Result<(Incoming, Vec<u8>)> {
        // Never cache a root store across handshakes. Trust can be changed by a separate process.
        let mut stmt=self.conn.prepare("SELECT cert FROM peers WHERE revoked=0 UNION SELECT cert FROM invitations WHERE role='approved' AND expires>? LIMIT 192")?;
        let allowed: Vec<Vec<u8>> = stmt
            .query_map([trust::now()?], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        if allowed.is_empty() {
            return Err(Error::Denied);
        }
        let mut roots = RootCertStore::empty();
        for cert in &allowed {
            roots.add(cert.clone().into()).map_err(config_error)?;
        }
        let crypto = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = WebPkiClientVerifier::builder_with_provider(roots.into(), crypto.clone())
            .build()
            .map_err(config_error)?;
        let mut config = ServerConfig::builder_with_provider(crypto)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(config_error)?
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(resolver(key));
        config.send_tls13_tickets = 0;
        config.alpn_protocols = vec![ALPN.to_vec()];
        let mut tls = StreamOwned::new(
            ServerConnection::new(Arc::new(config)).map_err(config_error)?,
            Socket::new(tcp)?,
        );
        tls.conn.complete_io(&mut tls.sock).map_err(config_error)?;
        let leaf = tls
            .conn
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or(Error::Denied)?
            .to_vec();
        if tls.conn.alpn_protocol() != Some(ALPN) || !allowed.contains(&leaf) {
            return Err(Error::Denied);
        }
        Ok((tls, leaf))
    }

    pub fn finish_pairing(
        &self,
        id: Uuid,
        expected: &str,
        addr: SocketAddr,
        lan: bool,
    ) -> Result<()> {
        let cert = self.joining(id, expected)?;
        let mut tls = self.connect_tls(addr, lan, &cert)?;
        let ack = wire::call(&mut tls, 1, wire::Request::Finish { id })?;
        if ack["paired"] != true {
            return Err(Error::Protocol);
        }
        self.complete(id, &cert, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_endpoints_require_opt_in_and_public_binds_are_always_denied() {
        let private = SocketAddr::from(([192, 168, 1, 12], 4200));
        assert!(address(private, false).is_err());
        assert!(address(private, true).is_ok());
        for ip in [[0, 0, 0, 0], [8, 8, 8, 8], [224, 0, 0, 251]] {
            assert!(address(SocketAddr::from((ip, 1)), true).is_err());
        }
        assert!(address(SocketAddr::from(([127, 0, 0, 1], 0)), false).is_ok());
    }
}
