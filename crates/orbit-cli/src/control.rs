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
    /// Run until Ctrl-C or node stop. Private IPv4 requires --lan and an explicit --bind.
    Start {
        #[arg(long, default_value = "127.0.0.1:0")]
        bind: SocketAddr,
        #[arg(long)]
        lan: bool,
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
    /// With --watch press Return to repeat on the same session.
    Ping {
        #[arg(long)]
        watch: bool,
    },
}

#[derive(Subcommand)]
pub enum GrantCommand {
    /// Grant read access. --write records future write eligibility on a writable root.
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
            Node::Start { bind, lan } => {
                let stop = Arc::new(AtomicBool::new(false));
                let handler = stop.clone();
                ctrlc::set_handler(move || handler.store(true, Ordering::Relaxed))
                    .map_err(|_| Error::Unavailable)?;
                engine.serve(
                    bind,
                    lan,
                    |addr| {
                        output(
                            &serde_json::json!({"running":true,"address":addr}),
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
            let mut remote = engine.remote(&peer, address, lan)?;
            match action {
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
