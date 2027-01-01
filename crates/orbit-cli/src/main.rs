mod catalog;
mod control;
mod history;
mod transfers;
use clap::{Parser, Subcommand};
use orbit_core::{
    Access, Engine, Error, ShareId, SharedRoot, VolumeAttachment, VolumeId,
    mounts::{Mount, MountProvider, SystemMounts},
};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    str::FromStr,
};

#[derive(Parser)]
#[command(name = "orbit", version, about = "Manage local Orbit storage shares")]
struct Cli {
    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Use an isolated named profile instead of the original local catalog.
    #[arg(long, global = true)]
    profile: Option<String>,
    /// Disposable file credentials only in named profiles under a temporary HOME.
    #[arg(long, global = true)]
    test_store: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect known destination content in currently granted shares.
    Catalog {
        #[command(subcommand)]
        action: catalog::Action,
    },
    /// Search this profile's destination-owned copy history.
    History {
        #[command(subcommand)]
        action: history::Action,
    },
    /// Manage persistent job records at the destination.
    Transfers {
        #[command(subcommand)]
        action: transfers::Action,
    },
    #[command(flatten)]
    Control(control::Commands),
    /// Check the local catalog, device and sandbox state.
    Doctor,
    /// Show the local device identity.
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// List macOS mounts or inspect a registered sandbox volume.
    Volumes {
        #[command(subcommand)]
        command: VolumesCommand,
    },
    /// Register or forget a named sandbox, without changing physical drives.
    Sandbox {
        #[command(subcommand)]
        command: SandboxCommand,
    },
    /// Grant, list or revoke local access to sandbox files.
    Shares {
        #[command(subcommand)]
        command: SharesCommand,
    },
    /// List one directory page, up to 512 entries.
    Browse {
        share_id: String,
        /// Relative path inside the share. Omit to list the root.
        path: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Read metadata without following symbolic links.
    Stat { share_id: String, path: PathBuf },
    /// Copy one sandbox file, verify its bytes and publish without overwriting.
    Copy {
        source_share: String,
        source: PathBuf,
        destination_share: String,
        destination: PathBuf,
    },
    /// Summarize local registrations and shares.
    Status,
}

#[derive(Subcommand)]
enum DeviceCommand {
    Info,
    /// Create an identity. Explicit --keychain or global --test-store required.
    Init {
        #[arg(long)]
        keychain: bool,
    },
    /// Replace this identity and clear all peer trust and grants.
    Reset {
        #[arg(long)]
        keychain: bool,
        #[arg(long, required = true)]
        confirm: bool,
    },
    Rename {
        label: String,
    },
}

#[derive(Subcommand)]
enum VolumesCommand {
    List,
    Inspect { volume_id: String },
}

#[derive(Subcommand)]
enum SandboxCommand {
    Register {
        slot: String,
        /// Seed a new volume with a generated hello.txt.
        #[arg(long)]
        sample: bool,
    },
    Unregister {
        volume_id: String,
    },
}

#[derive(Subcommand)]
enum SharesCommand {
    #[command(flatten)]
    Permissions(control::GrantCommand),
    Add {
        volume_id: String,
        #[arg(long, help = "Grant read-write access (default is read-only)")]
        write: bool,
    },
    List,
    Revoke {
        share_id: String,
    },
}

#[derive(Serialize)]
struct VolumesOutput {
    mounts: Vec<Mount>,
    registered: Vec<VolumeAttachment>,
}

#[derive(Serialize)]
struct CheckOutput {
    ok: bool,
    device_id: orbit_core::DeviceId,
    schema_version: i64,
}

#[derive(Serialize)]
struct StatusOutput {
    device_id: orbit_core::DeviceId,
    schema_version: i64,
    volumes: usize,
    shares: usize,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error)
            if error.use_stderr()
                && std::env::args_os()
                    .take_while(|a| a != "--")
                    .any(|a| a == "--json") =>
        {
            eprintln!(
                "{}",
                serde_json::json!({"error":{"code":"usage","message":"invalid arguments, see orbit --help"}})
            );
            return ExitCode::from(2);
        }
        Err(error) => error.exit(),
    };
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report_error(&error, json);
            ExitCode::from(error_exit_code(&error))
        }
    }
}

fn run(cli: Cli) -> Result<(), Error> {
    let json = cli.json;
    let home = std::env::home_dir().ok_or(Error::Unavailable)?;
    let mut engine = Engine::open_profile(&home, cli.profile.as_deref(), cli.test_store)?;
    if !json && let Some(profile) = &cli.profile {
        eprintln!("Profile {profile}");
    }
    let device_id = engine.device_id()?;
    match cli.command {
        Command::Catalog { action } => catalog::run(&engine, action, json),
        Command::History { action } => history::run(&engine, action, json),
        Command::Transfers { action } => transfers::run(action, json, |cmd| engine.transfer(cmd)),
        Command::Control(commands) => control::run(&engine, commands, json),
        Command::Shares {
            command: SharesCommand::Permissions(action),
        } => control::permissions(&engine, action, json),
        Command::Doctor => {
            engine.check_catalog()?;
            engine.device_info()?;
            let volumes = engine.volumes()?;
            let issues = volumes
                .iter()
                .filter(|v| v.state != orbit_core::AttachmentState::Mounted)
                .count();
            if issues != 0 {
                return Err(Error::Unavailable);
            }
            output(
                &CheckOutput {
                    ok: true,
                    device_id,
                    schema_version: engine.schema_version(),
                },
                json,
                || format!("Catalog and {} sandbox volumes checked", volumes.len()),
            )
        }
        Command::Device { command } => {
            let reset = matches!(command, DeviceCommand::Reset { .. });
            let info = match command {
                DeviceCommand::Info => engine.device_info()?,
                DeviceCommand::Rename { label } => engine.rename_device(&label)?,
                DeviceCommand::Init { keychain } | DeviceCommand::Reset { keychain, .. } => {
                    if keychain == cli.test_store {
                        return Err(Error::Credential);
                    }
                    engine.initialize_identity(reset)?
                }
            };
            output(&info, json, || {
                format!(
                    "{}  {}  (schema {})\nFingerprint {}",
                    safe(&info.label),
                    info.device_id,
                    info.schema_version,
                    info.fingerprint.as_deref().unwrap_or("uninitialized")
                )
            })
        }
        Command::Volumes {
            command: VolumesCommand::List,
        } => {
            let result = VolumesOutput {
                mounts: SystemMounts.mounts()?,
                registered: engine.volumes()?,
            };
            output(&result, json, || {
                let mut lines = vec![format!("Native mounts: {}", result.mounts.len())];
                for mount in &result.mounts {
                    lines.push(format!(
                        "  {}  {}  {} of {} bytes available{}",
                        safe(&mount.mount_path.to_string_lossy()),
                        safe(&mount.filesystem),
                        mount.available_bytes,
                        mount.total_bytes,
                        if mount.read_only { "  read-only" } else { "" }
                    ));
                }
                lines.push(format!("Registered volumes: {}", result.registered.len()));
                for volume in &result.registered {
                    lines.push(format_volume(volume));
                }
                lines.join("\n")
            })
        }
        Command::Volumes {
            command: VolumesCommand::Inspect { volume_id },
        } => {
            let id = parse_id::<VolumeId>(&volume_id)?;
            let volume = engine
                .volumes()?
                .into_iter()
                .find(|volume| volume.id == id)
                .ok_or(Error::Missing)?;
            output(&volume, json, || format_volume(&volume))
        }
        Command::Sandbox {
            command: SandboxCommand::Register { slot, sample },
        } => {
            let volume = engine.register(&slot, sample)?;
            output(&volume, json, || {
                format!("Registered {}", format_volume(&volume))
            })
        }
        Command::Sandbox {
            command: SandboxCommand::Unregister { volume_id },
        } => {
            engine.unregister(parse_id::<VolumeId>(&volume_id)?)?;
            success(json, "Sandbox volume unregistered")
        }
        Command::Shares {
            command: SharesCommand::Add { volume_id, write },
        } => {
            let access = if write {
                Access::ReadWrite
            } else {
                Access::ReadOnly
            };
            let share = engine.grant(parse_id::<VolumeId>(&volume_id)?, access)?;
            output(&share, json, || format_share(&share))
        }
        Command::Shares {
            command: SharesCommand::List,
        } => {
            let shares = engine.shares()?;
            output(&shares, json, || {
                if shares.is_empty() {
                    "No shares".into()
                } else {
                    shares
                        .iter()
                        .map(format_share)
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            })
        }
        Command::Shares {
            command: SharesCommand::Revoke { share_id },
        } => {
            engine.revoke(parse_id::<ShareId>(&share_id)?)?;
            success(json, "Share revoked")
        }
        Command::Browse {
            share_id,
            path,
            offset,
            limit,
        } => {
            let page = engine.browse(
                parse_id::<ShareId>(&share_id)?,
                path.as_deref().unwrap_or_else(|| Path::new("")),
                offset,
                limit,
            )?;
            output(&page, json, || {
                if page.entries.is_empty() {
                    "No entries".into()
                } else {
                    let mut rows = page
                        .entries
                        .iter()
                        .map(|entry| {
                            format!("{}\t{}", safe(&entry.name), entry_summary(&entry.details))
                        })
                        .collect::<Vec<_>>();
                    if let Some(next) = page.next_offset {
                        rows.push(format!("Next offset: {next}"));
                    }
                    rows.join("\n")
                }
            })
        }
        Command::Stat { share_id, path } => {
            let metadata = engine.metadata(parse_id::<ShareId>(&share_id)?, &path)?;
            output(&metadata, json, || {
                format!(
                    "{}  {} bytes  modified {}  {}",
                    safe(&path.to_string_lossy()),
                    metadata.bytes,
                    metadata.modified_unix_seconds,
                    if metadata.read_only {
                        "read-only"
                    } else {
                        "write bits set"
                    }
                )
            })
        }
        Command::Copy {
            source_share,
            source,
            destination_share,
            destination,
        } => {
            use std::{
                ops::ControlFlow,
                sync::{
                    Arc,
                    atomic::{AtomicBool, Ordering},
                },
                time::{Duration, Instant},
            };
            let cancelled = Arc::new(AtomicBool::new(false));
            let signal = cancelled.clone();
            ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
                .map_err(|_| Error::Unavailable)?;
            let mut last = Instant::now();
            let receipt = engine.copy(
                parse_id(&source_share)?,
                &source,
                parse_id(&destination_share)?,
                &destination,
                |p| {
                    if cancelled.load(Ordering::Relaxed) {
                        return ControlFlow::Break(());
                    }
                    if !json && (p.bytes == p.total || last.elapsed() >= Duration::from_millis(250))
                    {
                        eprintln!("{:?} {}/{} bytes", p.phase, p.bytes, p.total);
                        last = Instant::now();
                    }
                    ControlFlow::Continue(())
                },
            )?;
            output(&receipt, json, || {
                format!(
                    "Verified {} bytes  BLAKE3 {}",
                    receipt.bytes, receipt.blake3
                )
            })
        }
        Command::Status => {
            let result = StatusOutput {
                device_id,
                schema_version: engine.schema_version(),
                volumes: engine.volumes()?.len(),
                shares: engine.shares()?.len(),
            };
            output(&result, json, || {
                format!(
                    "Device {}: {} volumes, {} shares (schema {})",
                    result.device_id, result.volumes, result.shares, result.schema_version
                )
            })
        }
    }
}

fn parse_id<T: FromStr<Err = Error>>(text: &str) -> Result<T, Error> {
    T::from_str(text).map_err(|_| Error::InvalidId)
}

fn output<T: Serialize>(
    value: &T,
    json: bool,
    human: impl FnOnce() -> String,
) -> Result<(), Error> {
    if json {
        println!(
            "{}",
            serde_json::to_string(value).map_err(|_| Error::Unavailable)?
        );
    } else {
        println!("{}", human());
    }
    Ok(())
}

fn success(json: bool, message: &str) -> Result<(), Error> {
    if json {
        println!("{{\"ok\":true}}");
    } else {
        println!("{}", message);
    }
    Ok(())
}

fn format_volume(volume: &VolumeAttachment) -> String {
    format!(
        "{}  {}  {:?}{}",
        volume.id,
        safe(&volume.name),
        volume.state,
        volume
            .slot
            .as_deref()
            .map(|slot| format!("  slot {}", safe(slot)))
            .unwrap_or_default()
    )
}

fn format_share(share: &SharedRoot) -> String {
    format!("{}  volume {}  {:?}", share.id, share.volume, share.access)
}

fn entry_summary(details: &orbit_core::EntryDetails) -> String {
    match details {
        orbit_core::EntryDetails::Available { metadata } => {
            format!("{:?}, {} bytes", metadata.kind, metadata.bytes)
        }
        orbit_core::EntryDetails::Inaccessible { .. } => "inaccessible".into(),
    }
}

/// Escape terminal control characters so names cannot inject ANSI sequences or lines.
fn safe(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                character.escape_default().to_string()
            } else {
                character.to_string()
            }
        })
        .collect()
}

fn error_exit_code(error: &Error) -> u8 {
    match error {
        Error::InvalidId | Error::InvalidPath | Error::InvalidSlot | Error::Limit => 2,
        Error::Missing => 3,
        Error::Denied => 4,
        Error::Conflict | Error::Duplicate => 5,
        Error::Unavailable | Error::Corrupt | Error::Schema | Error::Database(_) | Error::Io(_) => {
            6
        }
        Error::Unsupported => 7,
        Error::Network | Error::Protocol => 10,
        Error::Credential | Error::Invitation => 11,
        Error::Cancelled => 130,
        Error::Verification | Error::Changed => 8,
        Error::Published | Error::PublicationPending => 9,
    }
}

fn report_error(error: &Error, json: bool) {
    let code = match error {
        Error::Unsupported => "unsupported",
        Error::Network => "network",
        Error::Credential => "credential",
        Error::Invitation => "invitation",
        Error::Protocol => "protocol",
        Error::InvalidId => "invalid_id",
        Error::InvalidPath => "invalid_path",
        Error::InvalidSlot => "invalid_slot",
        Error::Limit => "limit",
        Error::Denied => "denied",
        Error::Missing => "missing",
        Error::Conflict => "conflict",
        Error::Duplicate => "duplicate",
        Error::Unavailable => "unavailable",
        Error::Corrupt => "corrupt",
        Error::Schema => "schema",
        Error::Database(_) => "database",
        Error::Io(_) => "io",
        Error::Changed => "changed",
        Error::Verification => "verification",
        Error::Cancelled => "cancelled",
        Error::Published => "published_sync_failed",
        Error::PublicationPending => "publication_pending",
    };
    let message = error.to_string();
    if json {
        eprintln!(
            "{}",
            serde_json::json!({"error":{"code":code, "message":message}})
        );
    } else {
        eprintln!("orbit: {message} ({code})");
    }
}
