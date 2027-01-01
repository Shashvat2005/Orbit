use clap::{Subcommand, ValueEnum};
use orbit_core::{Conflict, Result, ShareId, TransferCommand, TransferSpec};
use serde_json::Value;
use std::{net::SocketAddr, thread, time::Duration};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Policy {
    Fail,
    Skip,
    KeepBoth,
    Ask,
}

impl From<Policy> for Conflict {
    fn from(value: Policy) -> Self {
        match value {
            Policy::Fail => Self::Fail,
            Policy::Skip => Self::Skip,
            Policy::KeepBoth => Self::KeepBoth,
            Policy::Ask => Self::Ask,
        }
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Show local payload counters.
    Traffic,
    /// Submit a file or folder transfer from a share-relative path.
    Submit {
        from_share: ShareId,
        from: String,
        to_share: ShareId,
        to: String,
        /// Paired source fingerprint. Omit for a source on the destination host.
        #[arg(long)]
        source: Option<String>,
        /// Job UUID. Supply one before sending to enable replay after a lost reply.
        #[arg(long, default_value = "")]
        id: String,
        #[arg(long, value_enum, default_value = "fail")]
        policy: Policy,
        /// Payload bytes per second. Zero disables pacing.
        #[arg(long, default_value_t = 0)]
        rate: u64,
        /// Durable interval in KiB, from 256 to 65536. Larger values increase crash replay.
        #[arg(long, default_value_t = 4096)]
        checkpoint_kib: u32,
    },
    /// List active transfers.
    List {
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// List transfer history.
    History {
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Show progress, execution state and any recovery reason.
    Inspect { id: String },
    /// Read a page of the job's durable attempt and control events.
    Events {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Show up to eight entries and their individual outcomes.
    Items {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Poll a transfer until it reaches a terminal or waiting state.
    Watch {
        id: String,
        #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(250..))]
        interval_ms: u64,
    },
    /// Request a safe stop and preserve the durable prefix.
    Pause {
        id: String,
        /// Control UUID. Reuse only when replaying this request.
        #[arg(long, default_value = "")]
        request_id: String,
    },
    /// Continue a paused job or resolve a naming conflict.
    Resume {
        id: String,
        #[arg(long, value_enum)]
        policy: Option<Policy>,
        /// Control UUID. Reuse only when replaying this request.
        #[arg(long, default_value = "")]
        request_id: String,
    },
    /// Retry failed work while preserving completed entries.
    Retry {
        id: String,
        #[arg(long, value_enum)]
        policy: Option<Policy>,
        /// Control UUID. Reuse only when replaying this request.
        #[arg(long, default_value = "")]
        request_id: String,
    },
    /// Permanently stop the job and retain its private stages.
    Cancel {
        id: String,
        /// Control UUID. Reuse only when replaying this request.
        #[arg(long, default_value = "")]
        request_id: String,
    },
    /// Configure a trusted peer's transfer route.
    Route {
        peer: String,
        address: SocketAddr,
        #[arg(long)]
        lan: bool,
    },
}

pub fn run(
    action: Action,
    json: bool,
    mut call: impl FnMut(TransferCommand) -> Result<Value>,
) -> Result<()> {
    match action {
        Action::Traffic => emit(call(TransferCommand::Traffic)?, json, ""),
        Action::Submit {
            from_share,
            from,
            to_share,
            to,
            source,
            id,
            policy,
            rate,
            checkpoint_kib,
        } => emit(
            call(TransferCommand::Submit {
                spec: TransferSpec {
                    id,
                    source,
                    from_share,
                    from,
                    to_share,
                    to,
                    policy: policy.into(),
                    rate,
                    checkpoint: checkpoint_kib,
                },
            })?,
            json,
            "Transfer submitted",
        ),
        Action::List { offset } => emit(
            call(TransferCommand::List {
                offset,
                history: false,
            })?,
            json,
            "",
        ),
        Action::History { offset } => emit(
            call(TransferCommand::List {
                offset,
                history: true,
            })?,
            json,
            "",
        ),
        Action::Inspect { id } => emit(call(TransferCommand::Inspect { id })?, json, ""),
        Action::Events { id, offset } => {
            let page = call(TransferCommand::Events { id, offset })?;
            if json {
                println!("{page}");
            } else if let Some(rows) = page["events"].as_array() {
                println!(
                    "Job {id_label} · UTC Unix seconds",
                    id_label = page["job_id"]
                );
                for row in rows {
                    println!(
                        "{}  attempt {}  {}  {}",
                        row["at"],
                        row["attempt"],
                        row["kind"].as_str().unwrap_or(""),
                        row["outcome"].as_str().unwrap_or("")
                    );
                }
                if let Some(next) = page["next_offset"].as_u64() {
                    println!("Continue with --offset {next}");
                }
            }
            Ok(())
        }
        Action::Items { id, offset } => {
            emit(call(TransferCommand::Items { id, offset })?, json, "")
        }
        Action::Watch { id, interval_ms } => {
            let mut previous: Option<Value> = None;
            loop {
                let status = call(TransferCommand::Inspect { id: id.clone() })?;
                if previous.as_ref() != Some(&status) {
                    emit(status.clone(), json, "")?;
                    previous = Some(status.clone());
                }
                if is_watch_done(&status) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(interval_ms));
            }
        }
        Action::Pause { id, request_id } => control(call, id, "pause", request_id, None, json),
        Action::Resume {
            id,
            policy,
            request_id,
        } => control(call, id, "resume", request_id, policy, json),
        Action::Retry {
            id,
            policy,
            request_id,
        } => control(call, id, "retry", request_id, policy, json),
        Action::Cancel { id, request_id } => control(call, id, "cancel", request_id, None, json),
        Action::Route { peer, address, lan } => emit(
            call(TransferCommand::Route { peer, address, lan })?,
            json,
            "Transfer route saved",
        ),
    }
}

fn control(
    mut call: impl FnMut(TransferCommand) -> Result<Value>,
    id: String,
    action: &str,
    request_id: String,
    policy: Option<Policy>,
    json: bool,
) -> Result<()> {
    emit(
        call(TransferCommand::Control {
            id,
            action: action.to_owned(),
            request_id,
            policy: policy.map(Into::into),
        })?,
        json,
        "Transfer updated",
    )
}

fn emit(value: Value, json: bool, message: &str) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string(&value).map_err(|_| orbit_core::Error::Unavailable)?
        );
    } else if !message.is_empty() && value.get("ok").and_then(Value::as_bool) == Some(true) {
        println!("{message}");
    } else if let Some(rows) = value.as_array() {
        if rows.is_empty() {
            println!("No transfers");
        } else {
            for row in rows {
                println!("{}", human_status(row));
            }
        }
    } else {
        println!("{}", human_status(&value));
    }
    Ok(())
}

fn human_status(value: &Value) -> String {
    let fields = [
        "id",
        "state",
        "reason",
        "from",
        "to",
        "remaining_bytes",
        "intent",
        "checkpointed",
        "verified",
        "total_bytes",
        "speed_bps",
        "eta_seconds",
        "completed_items",
        "failed_items",
        "skipped_items",
        "read_bytes",
        "written",
        "current_item",
        "network_received",
    ];
    let rendered = fields
        .iter()
        .filter_map(|key| value.get(*key).map(|v| format!("{key}={}", display(v))))
        .collect::<Vec<_>>()
        .join("  ");
    if rendered.is_empty() {
        display(value)
    } else {
        rendered
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text
            .chars()
            .map(|c| {
                if c.is_control() {
                    c.escape_default().to_string()
                } else {
                    c.to_string()
                }
            })
            .collect(),
        _ => value.to_string(),
    }
}

fn is_watch_done(status: &Value) -> bool {
    status
        .get("state")
        .and_then(Value::as_str)
        .is_some_and(|state| {
            matches!(
                state.to_ascii_lowercase().as_str(),
                "completed"
                    | "partial"
                    | "paused"
                    | "failed"
                    | "conflict"
                    | "cancelled"
                    | "waiting_authorization"
            )
        })
}
