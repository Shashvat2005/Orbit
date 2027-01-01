use super::{origin::Origin, *};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub(crate) struct Pool {
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}
impl Drop for Pool {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for w in self.workers.drain(..) {
            w.thread().unpark();
            let _ = w.join();
        }
    }
}

#[derive(Default)]
pub(super) struct Item {
    pub id: String,
    pub src: String,
    pub dst: String,
    pub parent: Option<String>,
    pub binding: Option<String>,
    pub state: String,
    pub version: Option<String>,
    pub size: u64,
    pub offset: u64,
    pub digest: Option<String>,
    pub directory: bool,
    pub cursor: u32,
}

pub(super) struct Run<'a> {
    pub e: &'a Engine,
    pub job: &'a Job,
    pub stop: &'a AtomicBool,
    pub sync_width: usize,
}
impl Run<'_> {
    pub fn check(&self) -> Result<()> {
        let _scope = profile::span("control_poll");
        if self.stop.load(Ordering::Acquire)
            || self.e.conn.query_row(
                "SELECT intent IS NOT NULL FROM jobs WHERE id=?",
                [&self.job.spec.id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::Cancelled);
        }
        self.e.revalidate(self.job)
    }

    pub(super) fn next(&self) -> Result<Option<Item>> {
        self.next_in(&["publishing", "queued", "listing"])
    }
    pub(super) fn next_in(&self, states: &[&str]) -> Result<Option<Item>> {
        let _scope = profile::span("queue_lookup");
        for state in states {
            let item = self
                .e
                .conn
                .query_row(
                    "SELECT id,src,dst,parent,binding,state,version,size,offset,digest,directory,cursor
                FROM transfer_items WHERE job=? AND state=? ORDER BY rowid LIMIT 1",
                    params![self.job.spec.id, state],
                    |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            src: r.get(1)?,
                            dst: r.get(2)?,
                            parent: r.get(3)?,
                            binding: r.get(4)?,
                            state: r.get(5)?,
                            version: r.get(6)?,
                            size: r.get::<_, i64>(7)? as u64,
                            offset: r.get::<_, i64>(8)? as u64,
                            digest: r.get(9)?,
                            directory:r.get(10)?,
                            cursor:r.get(11)?,
                        })
                    },
                )
                .optional()?;
            if item.is_some() {
                return Ok(item);
            }
        }
        Ok(None)
    }

    fn execute(&self) -> Result<()> {
        let mut origin = Origin::new(self.e, self.job)?;
        let mut single = false;
        while let Some(mut item) = self.next()? {
            self.check()?;
            if !single && self.can_group(&item) {
                match self.try_group(&item, &mut origin) {
                    Ok(true) => continue,
                    Ok(false) => (),
                    // Reload durable state after a partial group. The normal
                    // path owns individual conflicts, recovery and failures.
                    Err(
                        Error::Changed
                        | Error::Missing
                        | Error::Conflict
                        | Error::Unsupported
                        | Error::Verification
                        | Error::InvalidPath,
                    ) => {
                        single = true;
                        origin = Origin::new(self.e, self.job)?;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            single = false;
            if let Err(err) = self.copy_item(&mut item, &mut origin) {
                if matches!(err, Error::Conflict) && self.job.policy == Conflict::Skip {
                    self.e.conn.execute("UPDATE transfer_items SET state='skipped',reason='destination exists',updated=unixepoch() WHERE id=?",[item.id])?;
                } else if matches!(
                    err,
                    Error::Changed
                        | Error::Missing
                        | Error::Unsupported
                        | Error::InvalidPath
                        | Error::Verification
                ) || (matches!(err, Error::Conflict) && self.job.policy == Conflict::Fail)
                {
                    let reason = match err {
                        Error::Unsupported => {
                            "unsupported name, permissions or entry type".to_owned()
                        }
                        Error::Changed => {
                            "source version or destination binding changed".to_owned()
                        }
                        _ => err.to_string(),
                    };
                    self.e.conn.execute("UPDATE transfer_items SET state='failed',reason=?,updated=unixepoch() WHERE id=?",
                        params![reason,item.id])?;
                } else {
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn settle(&self, result: &Result<()>) -> Result<()> {
        let _scope = profile::span("settle");
        let id = &self.job.spec.id;
        let tx = self.e.writer()?;
        let (intent, retries, failed, done): (Option<String>, i64, i64, i64) = tx.query_row(
            "SELECT intent,retries,failed,completed FROM jobs WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let mut reason = result.as_ref().err().map(ToString::to_string);
        let mut delay = 0;
        let mut state = match result {
            Ok(()) if failed == 0 => "completed",
            Ok(()) => {
                reason = tx.query_row(
                    "SELECT reason FROM transfer_items WHERE job=? AND state='failed' LIMIT 1",
                    [id],
                    |r| r.get(0),
                )?;
                if done > 0 { "partial" } else { "failed" }
            }
            Err(Error::Cancelled) => "queued",
            Err(Error::Denied | Error::Credential) => "waiting_authorization",
            Err(Error::Conflict) => "conflict",
            Err(Error::Network) => "waiting_network",
            Err(
                Error::Unavailable
                | Error::Duplicate
                | Error::Corrupt
                | Error::Published
                | Error::PublicationPending
                | Error::Io(_),
            ) => "waiting_storage",
            Err(_) => "failed",
        };
        if let Some(ref requested) = intent
            && result.is_err()
        {
            state = requested;
            reason = None;
        } else if matches!(state, "waiting_network" | "waiting_storage") {
            if retries >= 8 {
                state = "failed"
            } else {
                delay = 1_i64 << retries.min(5)
            }
        }
        tx.execute("UPDATE jobs SET state=?,reason=?,intent=NULL,speed=0,reserved=0,retries=retries+(?>0),
            due=CASE WHEN ?>0 THEN unixepoch()+? ELSE 0 END, updated=unixepoch(),current_item=NULL WHERE id=?",
            params![state,reason,delay,delay,delay,id])?;
        profile::time("job_commit", || tx.commit())?;
        Ok(())
    }
}

impl Engine {
    fn claim(&self) -> Result<Option<Job>> {
        // Avoid acquiring the SQLite writer lock on each idle tick.
        let query="SELECT j.id FROM jobs j WHERE j.state IN ('queued','waiting_network','waiting_storage')
          AND j.due<=unixepoch() AND NOT EXISTS(SELECT 1 FROM jobs a WHERE a.state='running' AND
          (a.destination=j.destination OR (j.actor<>'' AND a.actor=j.actor) OR (j.source<>'' AND a.source=j.source)))
          ORDER BY j.attempts,j.rowid LIMIT 1";
        let Some(id) = self
            .conn
            .query_row(query, [], |r| r.get::<_, String>(0))
            .optional()?
        else {
            return Ok(None);
        };
        let tx = self.writer()?;
        if self
            .conn
            .query_row(query, [], |r| r.get::<_, String>(0))
            .optional()?
            .as_ref()
            != Some(&id)
        {
            return Ok(None);
        }
        let job = self.job(&id, None)?;
        tx.execute("UPDATE jobs SET state='running',attempts=attempts+1,updated=unixepoch(),due=0,reason=NULL WHERE id=?",[id])?;
        profile::time("job_commit", || tx.commit())?;
        Ok(Some(job))
    }

    pub(super) fn execute_next(&self, stop: &AtomicBool, sync_width: usize) -> Result<bool> {
        let mut report = profile::Report::new(self.test_store);
        let Some(job) = self.claim()? else {
            return Ok(false);
        };
        report.job = Some(job.spec.id.clone());
        let run = Run {
            e: self,
            job: &job,
            stop,
            sync_width,
        };
        let result = run.execute();
        // A transient catalog lock must not strand an active claim.
        loop {
            match run.settle(&result) {
                Err(Error::Database(_)) if !stop.load(Ordering::Acquire) => {
                    thread::sleep(Duration::from_millis(250))
                }
                outcome => {
                    outcome?;
                    break;
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn job_pool(&self, count: u8) -> Result<Pool> {
        if !(1..=4).contains(&count) {
            return Err(Error::Limit);
        }
        self.recover_jobs()?;
        let mut pool = Pool {
            stop: Arc::new(AtomicBool::new(false)),
            workers: Vec::new(),
        };
        // Divide a fixed verification budget between executor lanes. Only
        // the disposable lab can request the larger comparison width.
        let budget = if self.test_store {
            std::env::var("ORBIT_BENCH_SYNC_WORKERS")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| matches!(n, 1 | 2 | 4 | 8 | 16))
                .unwrap_or(8)
        } else {
            8
        };
        let width = (budget / usize::from(count)).max(1);
        for _ in 0..count {
            let stop = pool.stop.clone();
            let worker = self.worker()?;
            pool.workers
                .push(
                    thread::Builder::new()
                        .name("orbit-copy".into())
                        .spawn(move || {
                            while !stop.load(Ordering::Acquire) {
                                if !matches!(worker.execute_next(&stop, width), Ok(true)) {
                                    thread::park_timeout(Duration::from_millis(100))
                                }
                            }
                        })?,
                );
        }
        Ok(pool)
    }
}
