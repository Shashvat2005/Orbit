use super::{output, safe, success};
use clap::Subcommand;
use orbit_core::{Access, Card, Engine, Error, Result, ShareId};
use std::{
    io::{self, Read, Write},
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Subcommand)]
pub enum Commands {
    /// Start, inspect or stop this profile's foreground server.
    Node {
        #[command(subcommand)]
        action: Node,
    },
    /// Exchange public invitation cards, then approve full fingerprints.
    Pair {
        #[command(subcommand)]
        action: Pair,
    },
    /// Manage persistent peer trust independently from share access.
    Peers {
        #[command(subcommand)]
        action: Peers,
    },
    /// Connect to a trusted fingerprint at an explicit socket address.
    Remote {
        peer: String,
        address: SocketAddr,
        #[arg(long)]
        lan: bool,
        #[command(subcommand)]
        action: Operation,
    },
}

#[derive(Subcommand)]
pub enum Node {
    /// Send mDNS queries on the selected local private IPv4 interface.
    Discover {
        #[arg(long)]
        interface: std::net::Ipv4Addr,
        #[arg(long, default_value_t = 3)]
        seconds: u8,
    },
    /// Run until Ctrl-C or node stop. Private IPv4 requires --lan and an explicit --bind.
    Start {
        #[arg(long, default_value = "127.0.0.1:0")]
        bind: SocketAddr,
        #[arg(long)]
        lan: bool,
        /// Explicitly advertise a random service name over mDNS.
        #[arg(long, requires = "lan")]
        advertise: bool,
        /// Concurrent transfer workers, 1 to 4.
        #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u8).range(1..=4))]
        jobs: u8,
    },
    Status,
    Stop,
}

#[derive(Subcommand)]
pub enum Pair {
    /// Output a public card, valid for at most 300 seconds.
    Invite {
        #[arg(long, default_value_t = 180)]
        seconds: u16,
    },
    /// Read an invitation card on stdin and issue a public reply. No trust yet.
    Accept,
    /// Compare the other device's fingerprint independently first. Inviter reads reply on stdin.
    Approve {
        id: String,
        fingerprint: String,
        #[arg(long)]
        connect: Option<SocketAddr>,
        #[arg(long)]
        lan: bool,
    },
    Pending,
    #[command(alias = "reject")]
    Cancel {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum Peers {
    List,
    Inspect { peer: String },
    Rename { peer: String, label: String },
    Revoke { peer: String },
    Remove { peer: String },
}

#[derive(Subcommand)]
pub enum Operation {
    /// Control a transfer owned by this destination host.
    Transfers {
        #[command(subcommand)]
        action: crate::transfers::Action,
    },
    Shares,
    /// One directory page, up to 128 entries.
    Browse {
        share: ShareId,
        #[arg(default_value = "")]
        path: String,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    Stat {
        share: ShareId,
        path: String,
    },
    /// Stream up to 64 MiB into an explicitly writable local sandbox.
    Download {
        share: ShareId,
        path: String,
        local_share: ShareId,
        destination: std::path::PathBuf,
    },
    /// With --watch press Return to repeat on the same session.
    Ping {
        #[arg(long)]
        watch: bool,
    },
}

#[derive(Subcommand)]
pub enum GrantCommand {
    /// Grant read access. --write also authorizes transfer jobs on a writable root.
    Grant {
        share: ShareId,
        peer: String,
        #[arg(long)]
        write: bool,
    },
    Ungrant {
        share: ShareId,
        peer: String,
    },
    Permissions {
        share: ShareId,
    },
}

fn read_card() -> Result<Card> {
    let mut bytes = Vec::new();
    io::stdin().take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(Error::Limit);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Invitation)
}

pub fn permissions(engine: &Engine, action: GrantCommand, json: bool) -> Result<()> {
    match action {
        GrantCommand::Grant { share, peer, write } => {
            engine.grant_peer(
                share,
                &peer,
                if write {
                    Access::ReadWrite
                } else {
                    Access::ReadOnly
                },
            )?;
            success(json, "Peer grant saved")
        }
        GrantCommand::Ungrant { share, peer } => {
            engine.ungrant_peer(share, &peer)?;
            success(json, "Peer grant withdrawn")
        }
        GrantCommand::Permissions { share } => {
            let list = engine.permissions(share)?;
            output(&list, json, || {
                list.iter()
                    .map(|p| format!("{}  {:?}", p.fingerprint, p.access))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
    }
}

pub fn run(engine: &Engine, commands: Commands, json: bool) -> Result<()> {
    match commands {
        Commands::Node { action } => match action {
            Node::Discover { interface, seconds } => {
                let addresses = orbit_core::discovery::discover(interface, seconds)?;
                output(&addresses, json, || {
                    if addresses.is_empty() {
                        "No candidates".into()
                    } else {
                        addresses
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                })
            }
            Node::Start {
                bind,
                lan,
                advertise,
                jobs,
            } => {
                if advertise && !matches!(bind,SocketAddr::V4(a) if a.ip().is_private()) {
                    return Err(Error::Denied);
                }
                let mut advertisement = None;
                let stop = Arc::new(AtomicBool::new(false));
                let handler = stop.clone();
                ctrlc::set_handler(move || handler.store(true, Ordering::Relaxed))
                    .map_err(|_| Error::Unavailable)?;
                engine.serve_with_limit(
                    bind,
                    lan,jobs,
                    |addr| {
                        if advertise {
                            advertisement=orbit_core::discovery::Advertisement::start(addr).ok();
                            if advertisement.is_none() && !json {eprintln!("Discovery unavailable. Use the listening address directly.")}
                        }
                        output(
                            &serde_json::json!({"running":true,"address":addr,"advertising":advertisement.is_some()}),
                            json,
                            || format!("Listening on {addr}"),
                        )?;
                        io::stdout().flush()?;
                        Ok(())
                    },
                    || stop.load(Ordering::Relaxed),
                )
            }
            Node::Status => {
                let status = engine.node_status()?;
                output(&status, json, || {
                    status
                        .address
                        .as_ref()
                        .map(|a| format!("Listening on {a}"))
                        .unwrap_or_else(|| "Stopped".to_owned())
                })
            }
            Node::Stop => {
                engine.stop_node()?;
                success(json, "Shutdown requested")
            }
        },
        Commands::Pair { action } => match action {
            Pair::Invite { seconds } => output(&engine.invite(seconds)?, true, String::new),
            Pair::Accept => output(&engine.accept(read_card()?)?, true, String::new),
            Pair::Approve {
                id,
                fingerprint,
                connect,
                lan,
            } => {
                let id = id.parse().map_err(|_| Error::InvalidId)?;
                if let Some(addr) = connect {
                    engine.finish_pairing(id, &fingerprint, addr, lan)?;
                    success(json, "Paired with no share grants")
                } else {
                    engine.approve_response(id, &fingerprint, read_card()?)?;
                    success(json, "Approved locally, awaiting peer confirmation")
                }
            }
            Pair::Pending => {
                let list = engine.pending()?;
                output(&list, json, || {
                    list.iter()
                        .map(|p| {
                            format!(
                                "{}  {}  expires {}  {}",
                                p.id,
                                p.role,
                                p.expires,
                                p.fingerprint.as_deref().unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            }
            Pair::Cancel { id } => {
                engine.cancel(id.parse().map_err(|_| Error::InvalidId)?)?;
                success(json, "Pairing cancelled")
            }
        },
        Commands::Peers { action } => {
            let describe = |p: &orbit_core::Peer| {
                format!("{}  {}  {}", p.fingerprint, safe(&p.label), p.state)
            };
            match action {
                Peers::List => {
                    let list = engine.peers()?;
                    output(&list, json, || {
                        if list.is_empty() {
                            "No peers".to_owned()
                        } else {
                            list.iter().map(describe).collect::<Vec<_>>().join("\n")
                        }
                    })
                }
                Peers::Inspect { peer } => {
                    let found = engine
                        .peers()?
                        .into_iter()
                        .find(|p| p.fingerprint == peer)
                        .ok_or(Error::Missing)?;
                    output(&found, json, || describe(&found))
                }
                Peers::Rename { peer, label } => {
                    engine.rename_peer(&peer, &label)?;
                    success(json, "Peer label updated")
                }
                Peers::Revoke { peer } => {
                    engine.revoke_peer(&peer, false)?;
                    success(json, "Peer revoked and grants withdrawn")
                }
                Peers::Remove { peer } => {
                    engine.revoke_peer(&peer, true)?;
                    success(json, "Peer removed and grants withdrawn")
                }
            }
        }
        Commands::Remote {
            peer,
            address,
            lan,
            action,
        } => {
            if let Operation::Transfers { action } = action {
                return crate::transfers::run(action, json, |cmd| {
                    engine.remote(&peer, address, lan)?.transfer(cmd)
                });
            }
            let mut remote = engine.remote(&peer, address, lan)?;
            match action {
                Operation::Transfers { .. } => return Err(Error::Protocol),
                Operation::Shares => {
                    let shares = remote.shares()?;
                    let rows = shares.as_array().ok_or(Error::Protocol)?;
                    output(&shares, json, || {
                        if rows.is_empty() {
                            "No authorized shares".into()
                        } else {
                            rows.iter()
                                .map(|s| format!("{}  {}", field(s, "id"), field(s, "access")))
                                .collect::<Vec<_>>()
                                .join("\n")
                        }
                    })?;
                }
                Operation::Browse {
                    share,
                    path,
                    offset,
                    limit,
                } => {
                    let page = remote.browse(share, path, offset, limit)?;
                    let rows = page["entries"].as_array().ok_or(Error::Protocol)?;
                    output(&page, json, || {
                        let mut lines = rows
                            .iter()
                            .map(|e| {
                                format!("{}  {}", field(e, "name"), field(&e["metadata"], "kind"))
                            })
                            .collect::<Vec<_>>();
                        if let Some(next) = page["next_offset"].as_u64() {
                            lines.push(format!("Next offset {next}"))
                        }
                        if lines.is_empty() {
                            "No entries".into()
                        } else {
                            lines.join("\n")
                        }
                    })?;
                }
                Operation::Stat { share, path } => {
                    let info = remote.stat(share, path)?;
                    output(&info, json, || {
                        format!(
                            "{}  {} bytes  modified {}",
                            field(&info, "kind"),
                            info["bytes"],
                            info["modified_unix_seconds"]
                        )
                    })?;
                }
                Operation::Download {
                    share,
                    path,
                    local_share,
                    destination,
                } => {
                    let flag = Arc::new(AtomicBool::new(false));
                    let signal = flag.clone();
                    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
                        .map_err(|_| Error::Unavailable)?;
                    let receipt =
                        remote.download(share, path, local_share, &destination, || {
                            flag.load(Ordering::Relaxed)
                        })?;
                    output(&receipt, json, || {
                        format!(
                            "Verified {} bytes  BLAKE3 {}",
                            receipt.bytes, receipt.blake3
                        )
                    })?;
                }
                Operation::Ping { watch } => loop {
                    output(&remote.ping()?, json, || "Connected".to_owned())?;
                    io::stdout().flush()?;
                    if !watch || io::stdin().read(&mut [0])? == 0 {
                        break;
                    }
                },
            }
            // The response is final even if the peer disconnects during shutdown.
            let _ = remote.close();
            Ok(())
        }
    }
}

fn field(value: &serde_json::Value, key: &str) -> String {
    safe(value[key].as_str().unwrap_or("unavailable"))
}
