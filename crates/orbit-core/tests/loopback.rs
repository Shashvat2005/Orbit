//! Opt-in feasibility probe only. No persistent keys, remote paths, or production listener.
#![cfg(unix)]
use orbit_core::{Access, Engine};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::WebPkiClientVerifier,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    sync::Arc,
    time::Duration,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_FRAME: usize = 4096;

struct Peer {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl Peer {
    fn ephemeral() -> Result<Self> {
        let keys = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
        Ok(Self {
            cert: keys.cert.der().clone(),
            key: PrivatePkcs8KeyDer::from(keys.signing_key.serialize_der()).into(),
        })
    }
    fn roots(&self) -> Result<RootCertStore> {
        let mut roots = RootCertStore::empty();
        roots.add(self.cert.clone())?;
        Ok(roots)
    }
}

fn send(mut stream: impl Write, message: Value) -> Result<()> {
    let body = serde_json::to_vec(&message)?;
    if body.len() > MAX_FRAME {
        return Err("oversized message".into());
    }
    stream.write_all(&(body.len() as u16).to_be_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    Ok(())
}

fn receive(mut stream: impl Read) -> Result<Value> {
    let mut length = [0; 2];
    stream.read_exact(&mut length)?;
    let n = u16::from_be_bytes(length) as usize;
    if n > MAX_FRAME {
        return Err("oversized message".into());
    }
    let mut body = vec![0; n];
    stream.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn probe(paired: bool) -> Result<()> {
    let server = Peer::ephemeral()?;
    let trusted = Peer::ephemeral()?;
    let crypto = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(trusted.roots()?), crypto.clone())
            .build()?;
    let client = if paired { trusted } else { Peer::ephemeral()? };
    let client_config = ClientConfig::builder_with_provider(crypto.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(server.roots()?)
        .with_client_auth_cert(vec![client.cert], client.key)?;
    let server_config = ServerConfig::builder_with_provider(crypto.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![server.cert], server.key)?;
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let mut host = Engine::open(a.path())?;
    let consumer = Engine::open(b.path())?;
    let volume = host.register("test", true)?;
    let share = host.grant(volume.id, Access::ReadOnly)?;
    let host_id = host.device_id()?;
    let consumer_id = consumer.device_id()?;
    assert_ne!(host_id, consumer_id);
    assert!(consumer.volumes()?.is_empty());

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let timeout = Duration::from_secs(4);
    let outgoing = TcpStream::connect_timeout(&listener.local_addr()?, timeout)?;
    let (incoming, address) = listener.accept()?;
    drop(listener);
    assert!(address.ip().is_loopback());
    for socket in [&incoming, &outgoing] {
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
    }
    let provider = std::thread::spawn(move || -> Result<bool> {
        let mut tls = StreamOwned::new(ServerConnection::new(Arc::new(server_config))?, incoming);
        if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
            if e.kind() == std::io::ErrorKind::InvalidData && !paired {
                return Ok(false);
            }
            return Err(e.into());
        }
        // The harness binds the sole trusted client to a single server-selected read grant.
        // No path, share ID, query size or executable operation comes from the wire.
        let request = receive(&mut tls)?;
        if request != json!({"device":consumer_id,"capability":"browse","ping":"hello"}) {
            return Err("unexpected request".into());
        }
        let page = host.browse(share.id, Path::new(""), 0, 8)?;
        let names: Vec<_> = page.entries.into_iter().map(|e| e.name).collect();
        send(
            &mut tls,
            json!({"device":host_id,"capability":"read_only","pong":"hello","names":names}),
        )?;
        Ok(true)
    });
    let mut tls = StreamOwned::new(
        ClientConnection::new(Arc::new(client_config), "localhost".try_into()?)?,
        outgoing,
    );
    let result = send(
        &mut tls,
        json!({"device":consumer_id,"capability":"browse","ping":"hello"}),
    )
    .and_then(|()| receive(&mut tls));
    drop(tls);
    let authorized = provider.join().map_err(|_| "provider failed")??;
    assert_eq!(authorized, paired);
    if paired {
        assert_eq!(
            result?,
            json!({"device":host_id,"capability":"read_only","pong":"hello","names":["hello.txt"]})
        );
    } else {
        assert!(result.is_err());
    }
    Ok(())
}

#[test]
#[ignore = "explicit loopback bind"]
fn paired_client_can_list_one_generated_root() -> Result<()> {
    probe(true)
}

#[test]
#[ignore = "explicit loopback bind"]
fn unknown_client_fails_mutual_tls() -> Result<()> {
    probe(false)
}

#[test]
fn oversized_frames_are_rejected_before_reading_the_body() {
    let header = u16::MAX.to_be_bytes();
    assert_eq!(
        receive(header.as_slice())
            .expect_err("size check")
            .to_string(),
        "oversized message"
    );
}
