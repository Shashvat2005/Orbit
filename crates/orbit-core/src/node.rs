//! Foreground opt-in listener. One worker per connection and one in-flight request per worker.
use crate::{
    Engine, Error, Result,
    identity::fingerprint,
    transport::{self, Incoming, Outgoing},
    wire::{self, Request},
};
use rusqlite::OptionalExtension;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

const CONNECTIONS: usize = 8;
const REQUESTS: u32 = 256;
const LIFETIME: Duration = Duration::from_secs(120);

#[derive(Serialize)]
pub struct NodeStatus {
    pub running: bool,
    pub address: Option<String>,
}

struct Workers(Vec<(TcpStream, thread::JoinHandle<()>)>);
impl Workers {
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].1.is_finished() {
                let (_, job) = self.0.swap_remove(i);
                let _ = job.join();
            } else {
                i += 1
            }
        }
    }
}
impl Drop for Workers {
    fn drop(&mut self) {
        for (socket, _) in &self.0 {
            let _ = socket.shutdown(Shutdown::Both);
        }
        for (_, job) in self.0.drain(..) {
            let _ = job.join();
        }
    }
}

impl Engine {
    pub fn node_status(&self) -> Result<NodeStatus> {
        let mut address: Option<String> = self
            .conn
            .query_row("SELECT address FROM listener WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if address.is_some() && self.exclusive().is_ok() {
            address = None;
        }
        Ok(NodeStatus {
            running: address.is_some(),
            address,
        })
    }

    pub fn stop_node(&self) -> Result<()> {
        if !self.node_status()?.running {
            return Err(Error::Unavailable);
        }
        self.conn
            .execute("UPDATE listener SET stop=1 WHERE singleton=1", [])?;
        Ok(())
    }

    pub fn serve(
        &self,
        addr: SocketAddr,
        lan: bool,
        ready: impl FnOnce(SocketAddr) -> Result<()>,
        stop: impl Fn() -> bool,
    ) -> Result<()> {
        self.serve_with_limit(addr, lan, 1, ready, stop)
    }
    pub fn serve_with_limit(
        &self,
        addr: SocketAddr,
        lan: bool,
        jobs: u8,
        ready: impl FnOnce(SocketAddr) -> Result<()>,
        stop: impl Fn() -> bool,
    ) -> Result<()> {
        transport::address(addr, lan)?;
        let _lease = self.exclusive()?;

        let key = self.signing_key()?;
        // Server profiles have concurrent readers and a long-lived writer.
        // Preserve FULL synchronous commits, including for WAL checkpoints.
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Unavailable);
        }
        let listener = TcpListener::bind(addr).map_err(|_| Error::Network)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO listener VALUES(1,?,0)",
            [bound.to_string()],
        )?;
        let outcome = (|| {
            let _pool = self.job_pool(jobs)?;
            ready(bound)?;
            let mut workers = Workers(Vec::new());
            let mut next = Instant::now();
            while !stop() {
                if Instant::now() >= next {
                    if self
                        .conn
                        .query_row("SELECT stop FROM listener", [], |r| r.get::<_, bool>(0))?
                    {
                        break;
                    }
                    next = Instant::now() + Duration::from_millis(100);
                }
                workers.reap();
                match listener.accept() {
                    Ok((tcp, peer)) => {
                        if workers.0.len() >= CONNECTIONS || transport::address(peer, lan).is_err()
                        {
                            continue;
                        }
                        tcp.set_nonblocking(false)?;
                        let guard = tcp.try_clone()?;
                        // Temporary catalog contention must not end unrelated sessions.
                        let Ok(worker) = self.worker() else { continue };
                        let key = key.clone();
                        let job = thread::Builder::new().name("orbit-session".into()).spawn(
                            move || {
                                // Fail closed on a malformed request. No wire data or keys in diagnostics.
                                if let Ok((mut stream, leaf)) = worker.accept_tls(tcp, key) {
                                    let _ = worker.handle(&mut stream, &leaf);
                                    stream.conn.send_close_notify();
                                    let _ = stream.flush();
                                }
                            },
                        )?;
                        workers.0.push((guard, job));
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return Err(Error::Network),
                }
            }
            Ok(())
        })();
        self.conn.execute("DELETE FROM listener", [])?;
        outcome
    }

    fn handle(&self, stream: &mut Incoming, leaf: &[u8]) -> Result<()> {
        let _stats = crate::jobs::profile::Report::new(self.test_store);
        let start = Instant::now();
        let fp = fingerprint(leaf);
        let epoch = match wire::request(&mut *stream, 1)? {
            Request::Finish { id } => {
                let result = self
                    .complete(id, leaf, true)
                    .map(|()| json!({"paired":true}));
                return wire::reply(stream, 1, result);
            }
            Request::Hello {
                pairing,
                versions,
                capabilities,
            } if versions.contains(&1) && capabilities.iter().any(|s| s == "ping") => pairing,
            _ => return wire::reply(stream, 1, Err(Error::Protocol)),
        };
        if !self.is_trusted(&fp, &epoch)? {
            return wire::reply(stream, 1, Err(Error::Denied));
        }
        wire::reply(
            &mut *stream,
            1,
            Ok(
                json!({"version":1,"capabilities":["ping","shares","browse","stat","download","transfers","small_files"]}),
            ),
        )?;
        for seq in 2..=REQUESTS {
            stream.sock.renew();
            let req = wire::request(&mut *stream, seq)?;
            let parsed = Instant::now();
            if start.elapsed() > LIFETIME || !self.is_trusted(&fp, &epoch)? {
                return wire::reply(stream, seq, Err(Error::Denied));
            }
            match req {
                Request::Close => return wire::reply(stream, seq, Ok(Value::Null)),
                Request::Ping => {
                    let result = json!({"ok":true});
                    let ready = Instant::now();
                    wire::reply(&mut *stream, seq, Ok(result))?;
                    if self.test_store && std::env::var_os("ORBIT_LATENCY_TRACE").is_some() {
                        let sent = Instant::now();
                        eprintln!(
                            "ORBIT_PING process_us={} write_us={}",
                            (ready - parsed).as_micros(),
                            (sent - ready).as_micros()
                        );
                    }
                }
                Request::Transfer { command } => wire::reply(
                    &mut *stream,
                    seq,
                    self.transfer_as(Some((&fp, &epoch)), command),
                )?,
                Request::SmallFiles { request } => {
                    self.serve_small(stream, seq, (&fp, &epoch), request)?
                }
                Request::Source { query } => {
                    self.serve_source(stream, seq, (&fp, &epoch), query)?
                }
                Request::Download { share, path } => {
                    self.send_file(stream, seq, &fp, &epoch, share, &path)?
                }
                op => wire::reply(&mut *stream, seq, self.remote_query(&fp, &epoch, op))?,
            }
        }
        Ok(())
    }

    pub fn remote<'a>(&'a self, fp: &str, addr: SocketAddr, lan: bool) -> Result<Remote<'a>> {
        let (cert, epoch): (Vec<u8>, String) = self
            .conn
            .query_row(
                "SELECT cert,pairing FROM peers WHERE fingerprint=? AND revoked=0",
                [fp],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::Denied)?;
        if fingerprint(&cert) != fp {
            return Err(Error::Denied);
        }
        let mut tls = self.connect_tls(addr, lan, &cert)?;
        let hello = wire::call(
            &mut tls,
            1,
            Request::Hello {
                pairing: epoch.clone(),
                versions: vec![1],
                capabilities: vec!["ping".into(), "read".into()],
            },
        )?;
        if hello["version"] != 1
            || !hello["capabilities"]
                .as_array()
                .is_some_and(|v| v.iter().any(|c| c == "ping"))
        {
            return Err(Error::Protocol);
        }
        let small_files = hello["capabilities"]
            .as_array()
            .is_some_and(|v| v.iter().any(|c| c == "small_files"));
        Ok(Remote {
            small_files,
            engine: self,
            tls,
            fp: fp.to_owned(),
            epoch,
            seq: 1,
        })
    }
}

pub struct Remote<'a> {
    pub(crate) engine: &'a Engine,
    pub(crate) tls: Outgoing,
    pub(crate) fp: String,
    pub(crate) epoch: String,
    pub(crate) seq: u32,
    pub(crate) small_files: bool,
}

impl Remote<'_> {
    pub(crate) fn call(&mut self, op: Request) -> Result<Value> {
        if !self.engine.is_trusted(&self.fp, &self.epoch)? {
            return Err(Error::Denied);
        }
        if self.seq >= REQUESTS {
            return Err(Error::Limit);
        }
        self.seq += 1;
        self.tls.sock.renew();
        wire::call(&mut self.tls, self.seq, op)
    }
    pub fn ping(&mut self) -> Result<Value> {
        self.call(Request::Ping)
    }
    pub fn close(mut self) -> Result<()> {
        self.call(Request::Close)?;
        self.tls.conn.send_close_notify();
        let _ = self.tls.flush();
        Ok(())
    }
}
