use clap::{Subcommand, ValueEnum};
use orbit_core::{Engine, HistoryQuery, Result};
use serde_json::Value;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Order {
    Asc,
    Desc,
}

#[derive(Subcommand)]
pub enum Action {
    /// List job summaries.
    List(Box<Filters>),
    /// Inspect a job and page through its immutable events.
    Inspect {
        id: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t=50, value_parser=clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Search individual transfer items.
    Search(Box<Filters>),
}

#[derive(clap::Args)]
pub struct Filters {
    /// UTC creation date, YYYY-MM-DD.
    #[arg(long,conflicts_with_all=["from","until"])]
    date: Option<String>,
    /// Match either endpoint.
    #[arg(long)]
    share: Option<String>,
    /// First UTC creation date or inclusive Unix second.
    #[arg(long)]
    from: Option<String>,
    /// Last UTC creation date or exclusive Unix second.
    #[arg(long)]
    until: Option<String>,
    #[arg(long)]
    device: Option<String>,
    #[arg(long)]
    source_share: Option<String>,
    #[arg(long)]
    destination_share: Option<String>,
    #[arg(long)]
    volume: Option<String>,
    /// Exact source or destination basename.
    #[arg(long)]
    filename: Option<String>,
    #[arg(long)]
    extension: Option<String>,
    #[arg(long)]
    min_size: Option<u64>,
    #[arg(long)]
    max_size: Option<u64>,
    #[arg(long)]
    job: Option<String>,
    #[arg(long, value_enum)]
    direction: Option<Direction>,
    /// Current or recorded outcome, such as failed or completed.
    #[arg(long)]
    status: Option<String>,
    /// BLAKE3-256 publication digest, 64 hex digits.
    #[arg(long)]
    digest: Option<String>,
    #[arg(long, default_value_t = 0)]
    offset: u64,
    #[arg(long, default_value_t=50, value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    #[arg(long, value_enum, default_value = "desc")]
    order: Order,
}
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Direction {
    Local,
    Download,
    Upload,
    Direct,
}
impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Download => "download",
            Self::Upload => "upload",
            Self::Direct => "direct",
        }
    }
}

pub fn run(engine: &Engine, action: Action, json: bool) -> Result<()> {
    let jobs = matches!(&action, Action::List(_));
    let value = match action {
        Action::Inspect { id, offset, limit } => engine.history_inspect(&id, offset, limit)?,
        Action::List(filters) | Action::Search(filters) => {
            let Filters {
                date,
                share,
                from,
                until,
                device,
                source_share,
                destination_share,
                volume,
                filename,
                extension,
                min_size,
                max_size,
                job,
                direction,
                status,
                digest,
                offset,
                limit,
                order,
            } = *filters;
            if date.as_deref().is_some_and(|v| !v.contains('-')) {
                return Err(orbit_core::Error::InvalidId);
            }
            let query = HistoryQuery {
                share,
                from: date
                    .as_deref()
                    .or(from.as_deref())
                    .map(|v| parse_time(v, false))
                    .transpose()?,
                until: date
                    .as_deref()
                    .or(until.as_deref())
                    .map(|v| parse_time(v, true))
                    .transpose()?,
                device,
                source_share,
                destination_share,
                volume,
                filename,
                extension,
                min_size,
                max_size,
                job,
                direction: direction.map(Direction::as_str).map(str::to_owned),
                status,
                digest,
                descending: matches!(order, Order::Desc),
                limit,
                offset,
            };
            if jobs {
                engine.history_list(&query)?
            } else {
                engine.history(&query)?
            }
        }
    };
    emit(&value, json)
}

fn parse_time(value: &str, end_of_day: bool) -> Result<i64> {
    if !value.starts_with('-')
        && let Ok(v) = value.parse::<i64>()
    {
        return Ok(v);
    }
    let date = value.strip_suffix('Z').unwrap_or(value);
    if date.len() != 10
        || !date.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return Err(orbit_core::Error::InvalidId);
    }
    let mut parts = date.split('-');
    let y = parts
        .next()
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or(orbit_core::Error::Limit)?;
    let m = parts
        .next()
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or(orbit_core::Error::Limit)?;
    let d = parts
        .next()
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or(orbit_core::Error::Limit)?;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=9999).contains(&y)
        || parts.next().is_some()
        || !(1..=12).contains(&m)
        || !(1..=last).contains(&d)
    {
        return Err(orbit_core::Error::Limit);
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let ts = days * 86400;
    Ok(ts + if end_of_day { 86_400 } else { 0 })
}

fn emit(value: &Value, json: bool) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string(value).map_err(|_| orbit_core::Error::Unavailable)?
        );
        return Ok(());
    }
    if let Some(jobs) = value.get("jobs").and_then(Value::as_array) {
        if jobs.is_empty() {
            println!("No history")
        } else {
            for row in jobs {
                println!(
                    "{}  {}  {}  {} items  created {}",
                    text(row, "job_id"),
                    text(row, "direction"),
                    text(row, "state"),
                    text(row, "items"),
                    text(row, "created_utc")
                );
            }
        }
    } else if let Some(job) = value.get("job") {
        println!(
            "{}  {}  {} items",
            text(job, "job_id"),
            text(job, "state"),
            text(job, "items")
        );
        println!(
            "{} → {}  {} bytes  {} read  {} written",
            text(job, "src"),
            text(job, "dst"),
            text(job, "bytes"),
            text(job, "read_bytes"),
            text(job, "written")
        );
        for e in value
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            println!(
                "#{} {} {} {}  {}  {}",
                text(e, "sequence"),
                text(e, "kind"),
                text(e, "outcome"),
                text(e, "at_utc"),
                text(e, "item_id"),
                text(e, "reason")
            );
        }
    } else {
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            println!("No matching items")
        } else {
            for row in items {
                println!(
                    "{}  {}  {} → {}  {} bytes  {}  {}",
                    text(&row, "job_id"),
                    text(&row, "item_id"),
                    text(&row, "src"),
                    text(&row, "dst"),
                    text(&row, "bytes"),
                    text(&row, "state"),
                    text(&row, "digest")
                );
            }
        }
    }
    if let Some(n) = value["next_offset"].as_u64() {
        println!("More results with --offset {n}");
    }
    Ok(())
}
fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .filter(|x| !x.is_null())
        .map(|x| {
            x.as_str()
                .map(|s| s.escape_debug().to_string())
                .unwrap_or_else(|| x.to_string())
        })
        .unwrap_or_else(|| "—".into())
}
