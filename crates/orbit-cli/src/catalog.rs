use crate::history::Order;
use clap::{Args, Subcommand};
use orbit_core::{CatalogPage, ContentLookup, Engine, Error, Result, ShareId, VerifySelection};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Args)]
pub struct Page {
    /// Restrict results to this currently granted destination share.
    #[arg(long)]
    share: Option<ShareId>,
    #[arg(long, default_value_t = 0)]
    offset: u64,
    #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    #[arg(long, value_enum, default_value = "desc")]
    order: Order,
}
impl Page {
    fn query(self, live: bool) -> CatalogPage {
        CatalogPage {
            share: self.share,
            offset: self.offset,
            limit: self.limit,
            descending: matches!(self.order, Order::Desc),
            live,
        }
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Aggregate authorized latest observations without opening files.
    Stats {
        #[arg(long)]
        share: Option<ShareId>,
    },
    /// Recheck published files. Ctrl-C cancels the current page of checks.
    #[command(group=clap::ArgGroup::new("selection").required(true).args(["locations","share","digest"]))]
    Verify {
        #[arg(value_name = "LOCATION")]
        locations: Vec<String>,
        #[arg(long)]
        share: Option<ShareId>,
        #[arg(long)]
        digest: Option<String>,
    },
    /// Show the latest publication at one location. --live checks metadata only.
    Inspect {
        id: String,
        #[arg(long)]
        share: Option<ShareId>,
        #[arg(long)]
        live: bool,
    },
    /// Find last observed locations by BLAKE3 digest. --live checks metadata only.
    Locate {
        digest: String,
        #[command(flatten)]
        page: Page,
        #[arg(long)]
        live: bool,
    },
    /// Show successful publications including superseded ones.
    #[command(group=clap::ArgGroup::new("input").required(true).args(["digest","item","file"]))]
    Lookup {
        #[arg(long)]
        digest: Option<String>,
        #[arg(long)]
        item: Option<String>,
        #[arg(long,num_args=2,value_names=["SHARE","RELATIVE_PATH"])]
        file: Vec<String>,
        #[command(flatten)]
        page: Page,
        #[arg(long)]
        live: bool,
    },
    /// Estimate logical duplication. Use locate for individual locations.
    Duplicates {
        #[arg(long, default_value_t = 0)]
        min_size: u64,
        #[command(flatten)]
        page: Page,
    },
}
fn cancellation() -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stop);
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
        .map_err(|_| Error::Unavailable)?;
    Ok(stop)
}

pub fn run(e: &Engine, action: Action, json: bool) -> Result<()> {
    let result = match action {
        Action::Stats { share } => e.catalog_stats(share)?,
        Action::Verify {
            locations,
            share,
            digest,
        } => {
            let selection = match (share, digest) {
                (Some(s), _) => VerifySelection::Share(s),
                (_, Some(d)) => VerifySelection::Content(d),
                _ => VerifySelection::Locations(locations),
            };
            let mut last = None;
            e.verify_catalog(selection, cancellation()?.as_ref(), |event| {
                if last.is_none_or(|t: std::time::Instant| t.elapsed().as_millis() >= 250) {
                    eprintln!("{event}");
                    last = Some(std::time::Instant::now());
                }
            })?
        }

        Action::Inspect { id, share, live } => e.catalog_inspect(
            &id,
            CatalogPage {
                share,
                live,
                ..Default::default()
            },
        )?,
        Action::Locate { digest, page, live } => e.catalog_locate(&digest, page.query(live))?,
        Action::Duplicates { min_size, page } => {
            e.catalog_duplicates(min_size, page.query(false))?
        }
        Action::Lookup {
            digest,
            item,
            file,
            page,
            live,
        } => {
            let input = match (digest, item, file.as_slice()) {
                (Some(d), _, _) => ContentLookup::Digest(d),
                (_, Some(id), _) => ContentLookup::Item(id),
                (_, _, [id, path]) => ContentLookup::File(id.parse()?, path.into()),
                _ => return Err(Error::InvalidPath),
            };
            e.catalog_lookup(input, page.query(live), cancellation()?.as_ref())?
        }
    };
    if json {
        println!("{result}");
    } else {
        render(&result, 0);
    }
    Ok(())
}

// Keep untrusted filenames escaped, including terminal control characters.
fn render(value: &Value, depth: usize) {
    match value {
        Value::Object(fields) => {
            for (key, v) in fields {
                if v.is_null() {
                    continue;
                }
                let label = key.replace('_', " ");
                print!("{:depth$}{label}  ", "");
                if v.is_array() || v.is_object() {
                    println!();
                    render(v, depth + 2)
                } else if let Some(s) = v.as_str() {
                    println!("{}", s.escape_debug())
                } else {
                    println!("{v}")
                }
            }
        }
        Value::Array(rows) => {
            if rows.is_empty() {
                println!("  No matches")
            }
            for row in rows {
                render(row, depth);
                println!()
            }
        }
        _ => println!("{value}"),
    }
}
