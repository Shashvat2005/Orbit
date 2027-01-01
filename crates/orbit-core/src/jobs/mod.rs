//! The destination owns acceptance, durable progress and exclusive publication.
use crate::{Engine, Error, Result, ShareId, db, fs, transport};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{net::SocketAddr, path::Path};
use uuid::Uuid;

const CHECKPOINT_KIB: std::ops::RangeInclusive<u32> = 256..=65536;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    Fail,
    Skip,
    KeepBoth,
    Ask,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferSpec {
    pub id: String,
    pub source: Option<String>,
    pub from_share: ShareId,
    pub from: String,
    pub to_share: ShareId,
    pub to: String,
    pub policy: Conflict,
    pub rate: u64,
    /// Target durable interval in KiB. Independent of transport framing.
    pub checkpoint: u32,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransferCommand {
    Submit {
        spec: TransferSpec,
    },
    List {
        offset: u32,
        history: bool,
    },
    Inspect {
        id: String,
    },
    Events {
        id: String,
        offset: u32,
    },
    Items {
        id: String,
        offset: u32,
    },
    Control {
        id: String,
        action: String,
        request_id: String,
        policy: Option<Conflict>,
    },
    Route {
        peer: String,
        address: SocketAddr,
        lan: bool,
    },
    Traffic,
}

fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::Protocol)
}
fn uuid(input: &str) -> Result<String> {
    if input.is_empty() {
        return Ok(Uuid::new_v4().to_string());
    }
    let id = Uuid::parse_str(input).map_err(|_| Error::InvalidId)?;
    Ok(id.to_string())
}
type Caller<'a> = Option<(&'a str, &'a str)>;
fn principal(caller: Caller<'_>) -> (&str, &str) {
    caller.unwrap_or(("", ""))
}

struct Job {
    spec: TransferSpec,
    owner: String,
    actor: String,
    epoch: String,
    authority: String,
    state: String,
    policy: Conflict,
}
impl Job {
    fn caller(&self) -> Caller<'_> {
        (!self.actor.is_empty()).then_some((&self.actor, &self.epoch))
    }
}

impl Engine {
    pub fn transfer(&self, command: TransferCommand) -> Result<Value> {
        self.transfer_as(None, command)
    }

    fn pairing(&self, fp: &str) -> Result<String> {
        self.conn
            .query_row(
                "SELECT pairing FROM peers WHERE fingerprint=? AND revoked=0",
                [fp],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Denied)
    }

    fn grant_stamp(&self, fp: &str, epoch: &str, share: ShareId, write: bool) -> Result<String> {
        let _scope = profile::span("grant");
        self.conn
            .query_row(
                "SELECT revision FROM grants JOIN peers USING(fingerprint)
        WHERE share=? AND fingerprint=? AND pairing=? AND revoked=0 AND (writable OR NOT ?)",
                params![share.to_string(), fp, epoch, write],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Denied)
    }

    fn authority(&self, spec: &TransferSpec, caller: Caller<'_>) -> Result<String> {
        db::authorize(&self.conn, spec.to_share, true)?;
        let mut stamps = Vec::new();
        if let Some((fp, epoch)) = caller {
            stamps.push(self.grant_stamp(fp, epoch, spec.to_share, true)?);
            if spec.source.is_none() {
                stamps.push(self.grant_stamp(fp, epoch, spec.from_share, false)?);
            }
        }
        if let Some(peer) = &spec.source {
            stamps.push(self.pairing(peer)?);
        } else {
            db::authorize(&self.conn, spec.from_share, false)?;
        }
        encode(&stamps)
    }

    fn revalidate(&self, job: &Job) -> Result<()> {
        let _scope = profile::span("authorization");
        if self.device_id()?.to_string() != job.owner
            || self.authority(&job.spec, job.caller())? != job.authority
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn job(&self, id: &str, caller: Caller<'_>) -> Result<Job> {
        let (actor, epoch) = principal(caller);
        let (spec,owner,a,e,authority,state,policy)=self.conn.query_row(
            "SELECT spec,owner,actor,epoch,authority,state,policy FROM jobs WHERE id=? AND (?='' OR (actor=? AND epoch=?))",
            params![id,actor,actor,epoch],|r|Ok((r.get::<_,String>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get::<_,String>(6)?))
        ).optional()?.ok_or(Error::Denied)?;
        let job = Job {
            spec: serde_json::from_str(&spec).map_err(|_| Error::Schema)?,
            owner,
            actor: a,
            epoch: e,
            authority,
            state,
            policy: serde_json::from_str(&policy).map_err(|_| Error::Schema)?,
        };
        if caller.is_some() {
            self.revalidate(&job)?
        }
        Ok(job)
    }

    // Called under the same writer lock as acceptance or reactivation.
    fn check_capacity(&self, actor: &str, insert: bool) -> Result<()> {
        let (active,peer,total):(i64,i64,i64)=self.conn.query_row(
            "SELECT count(*) FILTER(WHERE state NOT IN ('completed','cancelled','failed','partial')),
             count(*) FILTER(WHERE actor=? AND state NOT IN ('completed','cancelled','failed','partial')),count(*) FROM jobs",
            [actor], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if active >= 64 || (!actor.is_empty() && peer >= 8) || (insert && total >= 50000) {
            return Err(Error::Limit);
        }
        Ok(())
    }

    fn accept_job(&self, mut spec: TransferSpec, caller: Caller<'_>) -> Result<String> {
        spec.id = uuid(&spec.id)?;
        let id = &spec.id;
        let (actor, epoch) = principal(caller);
        if fs::components(Path::new(&spec.to))?.is_empty() {
            return Err(Error::InvalidPath);
        }
        fs::components(Path::new(&spec.from))?;
        if !CHECKPOINT_KIB.contains(&spec.checkpoint) || spec.rate > 1 << 40 {
            return Err(Error::Limit);
        }
        let authority = self.authority(&spec, caller)?;
        if self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE id=?)", [id], |r| {
                r.get::<_, bool>(0)
            })?
        {
            let old = self.job(id, caller)?;
            if old.actor != actor || encode(&old.spec)? != encode(&spec)? {
                return Err(Error::Conflict);
            }
            return Ok(spec.id);
        }
        self.check_capacity(actor, true)?;
        self.conn.execute("INSERT INTO jobs(id,spec,owner,actor,epoch,authority,source,destination,policy) VALUES(?,?,?,?,?,?,?,?,?)",
            params![id,encode(&spec)?,self.device_id()?.to_string(),actor,epoch,authority,spec.source.as_deref().unwrap_or(""),spec.to_share.to_string(),encode(&spec.policy)?])?;
        self.conn.execute(
            "INSERT INTO transfer_items(id,job,src,dst) VALUES(?,?,?,?)",
            params![Uuid::new_v4().to_string(), id, spec.from, spec.to],
        )?;
        Ok(spec.id)
    }

    fn status(&self, id: &str, caller: Caller<'_>) -> Result<Value> {
        let job = self.job(id, caller)?;
        let local = job.owner.as_str();
        let actor = if job.actor.is_empty() {
            local
        } else {
            &job.actor
        };
        Ok(self.conn.query_row("SELECT reason,created,updated,attempts,retries,read_bytes,network_received,written,
        checkpointed,verified,total,speed,items,completed,failed,skipped,current_item,intent,due,
        EXISTS(SELECT 1 FROM transfer_items WHERE job=jobs.id AND src=? AND directory=1)
        FROM jobs WHERE id=?",params![job.spec.from,id],|r|{
            let n=|i:usize|r.get::<_,i64>(i);
            let s=|i:usize|r.get::<_,Option<String>>(i);
            let left=n(10)?-n(8)?;
            let speed=n(11)?;
            let tree=r.get::<_,bool>(19)?;
            let estimate=(!tree && speed>0 && left>0).then(||(left+speed-1)/speed);
            Ok(json!({"id":id,"state":job.state,"reason":s(0)?,"created":n(1)?,"updated":n(2)?,"attempts":n(3)?,
            "retries":n(4)?,"read_bytes":n(5)?,"network_received":n(6)?,"written":n(7)?,
            "checkpointed":n(8)?,"verified":n(9)?,"total_bytes":n(10)?,"remaining_bytes":left,
            "speed_bps":speed,"eta_seconds":estimate,"directory":tree,
            "items":n(12)?,"completed_items":n(13)?,"failed_items":n(14)?,"skipped_items":n(15)?,
            "current_item":s(16)?,"intent":s(17)?,"due":n(18)?,"policy":job.policy,
            "operation":"copy","owner":local,"initiator":actor,
            "source_host":job.spec.source.as_deref().unwrap_or(local),"destination_host":local,"copy":job.spec}))
        })?)
    }

    fn control(
        &self,
        caller: Caller<'_>,
        id: &str,
        action: &str,
        request: &str,
        policy: Option<Conflict>,
    ) -> Result<()> {
        let job = self.job(id, caller)?;
        let request = uuid(request)?;
        let actor = principal(caller).0;
        let command = encode(&(action, policy))?;
        if let Some(old) = self
            .conn
            .query_row(
                "SELECT command FROM controls WHERE job=? AND actor=? AND request=?",
                params![id, actor, request],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return if old == command {
                Ok(())
            } else {
                Err(Error::Conflict)
            };
        }
        if self
            .conn
            .query_row("SELECT count(*) FROM controls WHERE job=?", [id], |r| {
                r.get::<_, i64>(0)
            })?
            >= 4096
        {
            return Err(Error::Limit);
        }
        let state = job.state.as_str();
        let next = match action {
            "pause" if !matches!(state, "completed" | "cancelled" | "partial" | "failed") => {
                "paused"
            }
            "cancel" if state != "completed" => "cancelled",
            "resume"
                if matches!(
                    state,
                    "paused" | "conflict" | "waiting_network" | "waiting_storage"
                ) =>
            {
                "queued"
            }
            "retry"
                if matches!(
                    state,
                    "failed"
                        | "partial"
                        | "waiting_network"
                        | "waiting_storage"
                        | "waiting_authorization"
                        | "conflict"
                ) =>
            {
                if matches!(state, "failed" | "partial") {
                    self.check_capacity(&job.actor, false)?;
                }
                self.conn.execute("UPDATE transfer_items SET state='queued',reason=NULL WHERE job=? AND state='failed'",[id])?;
                "queued"
            }
            _ => return Err(Error::Conflict),
        };
        if next == "queued" {
            self.revalidate(&job)?
        } else if policy.is_some() {
            return Err(Error::Conflict);
        }
        if state == "running" {
            self.conn.execute("UPDATE jobs SET intent=?,updated=unixepoch() WHERE id=? AND intent IS NOT 'cancelled'",params![next,id])?;
        } else {
            self.conn.execute("UPDATE jobs SET state=?,reason=NULL,retries=0,due=0,policy=?,updated=unixepoch() WHERE id=?",
            params![next,encode(&policy.unwrap_or(job.policy))?,id])?;
        }
        self.conn.execute(
            "INSERT INTO controls(job,actor,request,command) VALUES(?,?,?,?)",
            params![id, actor, request, command],
        )?;
        Ok(())
    }

    pub(crate) fn transfer_as(
        &self,
        caller: Caller<'_>,
        command: TransferCommand,
    ) -> Result<Value> {
        use TransferCommand::*;
        let tx = match command {
            Submit { .. } | Control { .. } | Route { .. } => self.writer()?,
            _ => self.conn.unchecked_transaction()?,
        };
        let value = match command {
            Submit { spec } => self.status(&self.accept_job(spec, caller)?, caller)?,
            Inspect { id } => self.status(&id, caller)?,
            Control {
                id,
                action,
                request_id,
                policy,
            } => {
                self.control(caller, &id, &action, &request_id, policy)?;
                self.status(&id, caller)?
            }
            List { offset, history } => {
                let (actor, epoch) = principal(caller);
                let mut stmt=tx.prepare("SELECT id FROM jobs WHERE (?='' OR (actor=? AND epoch=?))
                    AND (state IN ('completed','cancelled','partial','failed'))=? ORDER BY rowid DESC LIMIT 8 OFFSET ?")?;
                let ids = stmt.query_map(params![actor, actor, epoch, history, offset], |r| {
                    r.get::<_, String>(0)
                })?;
                let mut rows = Vec::new();
                for id in ids {
                    match self.status(&id?, caller) {
                        Ok(v) => rows.push(v),
                        Err(Error::Denied) => (),
                        Err(e) => return Err(e),
                    }
                }
                Value::Array(rows)
            }
            Events { id, offset } => {
                // Use the same snapshot and live caller/epoch/authority check
                // as inspection. No catalog IDs, paths or digests on the wire.
                self.job(&id, caller)?;
                let mut stmt = tx.prepare(
                    "SELECT attempt,kind,outcome,at,reason,read_bytes,written,network_received
                     FROM history_events WHERE job_id=? AND item_id IS NULL
                     ORDER BY sequence LIMIT 17 OFFSET ?",
                )?;
                let mut events = stmt.query_map(params![id,offset], |r| Ok(json!({
                    "attempt":r.get::<_,i64>(0)?, "kind":r.get::<_,String>(1)?,
                    "outcome":r.get::<_,String>(2)?, "at":r.get::<_,i64>(3)?,
                    "reason":r.get::<_,Option<String>>(4)?, "read_bytes":r.get::<_,Option<i64>>(5)?,
                    "written":r.get::<_,Option<i64>>(6)?, "network_received":r.get::<_,Option<i64>>(7)?
                })))?.collect::<rusqlite::Result<Vec<_>>>()?;
                let next = (events.len() > 16).then(|| u64::from(offset) + 16);
                events.truncate(16);
                json!({"job_id":id,"scope":"job","events":events,"next_offset":next})
            }
            Items { id, offset } => {
                self.job(&id, caller)?;
                let mut stmt = tx.prepare(
                    "SELECT id,src,dst,state,reason,size,offset,directory,updated,
                    CASE WHEN state='completed' THEN size ELSE 0 END FROM transfer_items
                WHERE job=? ORDER BY rowid LIMIT 8 OFFSET ?",
                )?;
                let rows=stmt.query_map(params![id,offset],|r|Ok(json!({"id":r.get::<_,String>(0)?,"from":r.get::<_,String>(1)?,
                    "to":r.get::<_,String>(2)?,"state":r.get::<_,String>(3)?,"reason":r.get::<_,Option<String>>(4)?,
                    "total_bytes":r.get::<_,i64>(5)?,"checkpointed":r.get::<_,i64>(6)?,"directory":r.get::<_,bool>(7)?,"updated":r.get::<_,i64>(8)?,
                    "verified":r.get::<_,i64>(9)?})))?;
                Value::Array(rows.collect::<rusqlite::Result<_>>()?)
            }
            Route { peer, address, lan } if caller.is_none() => {
                transport::address(address, lan)?;
                tx.execute(
                    "INSERT OR REPLACE INTO routes VALUES(?,?,?,?)",
                    params![peer, self.pairing(&peer)?, address.to_string(), lan],
                )?;
                json!({"ok":true})
            }
            Traffic if caller.is_none() => tx.query_row(
                "SELECT sent, (SELECT coalesce(sum(network_received),0) FROM jobs) FROM traffic",
                [],
                |r| Ok(json!({"sent":r.get::<_,i64>(0)?,"received":r.get::<_,i64>(1)?})),
            )?,
            _ => return Err(Error::Denied),
        };
        tx.commit()?;
        Ok(value)
    }

    // Called only after obtaining the exclusive node lease. An interrupted
    // publisher keeps its item intent for filesystem reconciliation.
    pub(crate) fn recover_jobs(&self) -> Result<()> {
        self.conn.execute("UPDATE jobs SET state=coalesce(intent,'queued'),intent=NULL,
            reason='executor interrupted',speed=0,reserved=0,updated=unixepoch() WHERE state='running'",[])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Access;

    fn spec(engine: &mut Engine) -> Result<TransferSpec> {
        let volume = engine.register("alpha", false)?.id;
        let share = engine.grant(volume, Access::ReadWrite)?.id;
        Ok(TransferSpec {
            id: uuid("")?,
            from_share: share,
            to_share: share,
            from: "in".into(),
            to: "out".into(),
            source: None,
            rate: 0,
            checkpoint: 256,
            policy: Conflict::Fail,
        })
    }

    #[test]
    fn checkpoint_limits_and_queue_replay_do_not_create_extra_work() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open(home.path())?;
        let mut s = spec(&mut e)?;
        let submit = |spec| e.transfer(TransferCommand::Submit { spec });
        for invalid in [0, 255, 65537, u32::MAX] {
            s.checkpoint = invalid;
            assert!(matches!(submit(s.clone()), Err(Error::Limit)));
        }
        s.checkpoint = 65536;
        for _ in 0..64 {
            s.id = uuid("")?;
            submit(s.clone())?;
        }
        // A duplicate is still idempotent when the queue is saturated.
        assert_eq!(submit(s.clone())?["id"], s.id);
        let old = s.id.clone();
        s.id = uuid("")?;
        assert!(matches!(submit(s.clone()), Err(Error::Limit)));
        e.conn
            .execute("UPDATE jobs SET state='failed' WHERE id=?", [&old])?;
        submit(s)?;
        assert!(matches!(
            e.transfer(TransferCommand::Control {
                id: old,
                action: "retry".into(),
                request_id: uuid("")?,
                policy: None
            }),
            Err(Error::Limit)
        ));
        let active: i64 =
            e.conn
                .query_row("SELECT COUNT(*) FROM jobs WHERE state='queued'", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(active, 64);
        Ok(())
    }

    #[test]
    fn durable_request_replay_and_interrupted_intents() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open(home.path())?;
        let mut s = spec(&mut e)?;
        let id = s.id.clone();
        let submit = |spec| e.transfer(TransferCommand::Submit { spec });
        assert_eq!(submit(s.clone())?["id"], id);
        assert_eq!(submit(s.clone())?["state"], "queued");
        s.to = "other".into();
        assert!(matches!(submit(s), Err(Error::Conflict)));
        let req = uuid("")?;
        let control = |action: &str, request: &str| {
            e.transfer(TransferCommand::Control {
                id: id.clone(),
                action: action.into(),
                request_id: request.into(),
                policy: None,
            })
        };
        control("pause", &req)?;
        control("resume", "")?;
        assert_eq!(control("pause", &req)?["state"], "queued");
        assert!(matches!(control("cancel", &req), Err(Error::Conflict)));
        e.conn
            .execute("UPDATE jobs SET state='running',reserved=20", [])?;
        control("pause", "")?;
        drop(e);
        let e = Engine::open(home.path())?;
        let _lease = e.exclusive()?;
        assert!(e.exclusive().is_err());
        e.recover_jobs()?;
        e.recover_jobs()?;
        assert_eq!(e.status(&id, None)?["state"], "paused");
        assert_eq!(
            e.conn
                .query_row("SELECT reserved FROM jobs", [], |r| r.get::<_, i64>(0))?,
            0
        );
        e.check_catalog()
    }

    #[test]
    fn populated_v2_identity_grant_and_pairing_survive_upgrade() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut e = Engine::open_profile(home.path(), Some("lab"), true)?;
        let info = e.initialize_identity(false)?;
        let s = spec(&mut e)?;
        let cert: Vec<u8> = e
            .conn
            .query_row("SELECT cert FROM identity", [], |r| r.get(0))?;
        e.conn.execute(
            "INSERT INTO peers VALUES('peer','fixture',?,'epoch',0)",
            [cert],
        )?;
        e.conn.execute(
            "INSERT INTO grants VALUES(?,'peer',1,'revision')",
            [s.to_share.to_string()],
        )?;
        // Reconstruct the pre-migration catalog in the disposable profile.
        e.conn.execute_batch(
            "DROP VIEW catalog_checked; DROP TABLE location_checks;
             DROP VIEW catalog_state; DROP VIEW catalog_authorized; DROP VIEW catalog_heads; DROP VIEW catalog_observations;
             DROP TRIGGER history_item;
             DROP TRIGGER history_accept;
             DROP TRIGGER history_state;
             DROP TRIGGER history_control;
             DROP VIEW job_inputs;
             DROP TABLE history_events;
             DROP TABLE job_snapshots;
             DROP TABLE catalog_publications;
             DROP TABLE catalog_locations;
             DROP TABLE content_objects;
             DROP TABLE controls;
             DROP TABLE transfer_items;
             DROP TABLE jobs;
             DROP TABLE routes;
             DROP TABLE traffic;
             PRAGMA user_version=2;",
        )?;
        drop(e);
        let e = Engine::open_profile(home.path(), Some("lab"), true)?;
        assert_eq!(e.device_info()?.fingerprint, info.fingerprint);
        assert_eq!(
            e.grant_stamp("peer", "epoch", s.to_share, true)?,
            "revision"
        );
        assert_eq!(e.schema_version(), 8);
        e.check_catalog()
    }
}

mod catalog;
#[cfg(test)]
mod catalog_tests;
mod group;
mod history;
pub use history::HistoryQuery;
pub(crate) mod origin;
pub(crate) mod profile;
#[cfg(test)]
mod recovery;
mod scheduler;
mod stream;

mod hash_file;
mod locations;
pub use locations::{CatalogPage, ContentLookup};

mod integrity;
mod statistics;
pub use integrity::VerifySelection;
