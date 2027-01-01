//! Opt-in, disposable-profile diagnostics. One thread executes a job or serves a
//! session. Subtract nested intervals on that thread, never add peer wall times.
use serde_json::json;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Counters {
    spans: BTreeMap<&'static str, (u64, Duration)>,
    accounted: Duration,
}
thread_local! {
    static ACTIVE:RefCell<Option<Counters>>=const{RefCell::new(None)};
}

pub(crate) struct Report {
    start: Option<Instant>,
    pub(crate) job: Option<String>,
}
impl Report {
    pub(crate) fn new(test_store: bool) -> Self {
        let start =
            (test_store && std::env::var_os("ORBIT_PROFILE_TIMINGS").is_some()).then(|| {
                ACTIVE.with(|cell| cell.replace(Some(Counters::default())));
                Instant::now()
            });
        Self { start, job: None }
    }
}
impl Drop for Report {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            let elapsed = start.elapsed();
            if let Some(stats) = ACTIVE.with(RefCell::take) {
                if stats.spans.is_empty() {
                    return;
                }
                let spans = stats
                    .spans
                    .into_iter()
                    .map(|(k, (calls, d))| (k, json!({"calls":calls,"us":d.as_micros()})))
                    .collect::<BTreeMap<_, _>>();
                let report = json!({"job":self.job,"elapsed_us":elapsed.as_micros(),"spans":spans});
                let prefix = if self.job.is_some() {
                    "ORBIT_PROFILE"
                } else {
                    "ORBIT_PROVIDER"
                };
                eprintln!("{prefix} {report}");
            }
        }
    }
}

pub(crate) struct Span(&'static str, Option<(Instant, Duration)>);
#[inline]
pub(crate) fn span(name: &'static str) -> Span {
    Span(
        name,
        ACTIVE.with(|cell| {
            cell.borrow()
                .as_ref()
                .map(|s| (Instant::now(), s.accounted))
        }),
    )
}
impl Drop for Span {
    fn drop(&mut self) {
        if let Some((start, prior)) = self.1 {
            let elapsed = start.elapsed();
            ACTIVE.with(|cell| {
                if let Some(s) = cell.borrow_mut().as_mut() {
                    let own = elapsed.saturating_sub(s.accounted - prior);
                    let (count, duration) = s.spans.entry(self.0).or_default();
                    *count += 1;
                    *duration += own;
                    s.accounted += own;
                }
            })
        }
    }
}

#[inline]
pub(crate) fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    let _scope = span(name);
    f()
}

/// Count operations performed on scoped helper threads. Their wall time is
/// charged only once, to the coordinating thread's enclosing span.
pub(super) fn count(name: &'static str, n: usize) {
    ACTIVE.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.spans.entry(name).or_default().0 += n as u64;
        }
    });
}
