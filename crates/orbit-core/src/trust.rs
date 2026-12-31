//! Bilateral, out-of-band certificate exchange. No invitation is a bearer credential.
use crate::{
    Access, Engine, Error, Result, ShareId,
    identity::{check_label, fingerprint},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(crate) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_secs() as i64)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    version: u8,
    pub id: Uuid,
    pub expires: i64,
    pub label: String,
    pub fingerprint: String,
    cert: String,
    // A response is explicitly addressed to the inviter's certificate.
    reply_to: Option<String>,
}

impl Card {
    fn validate(&self, expected: Option<&str>) -> Result<Vec<u8>> {
        if self.version != 1
            || self.id.get_version_num() != 4
            || self.reply_to.as_deref() != expected
            || self.expires <= now()?
            || self.expires > now()? + 300
            || self.cert.len() > 2800
        {
            return Err(Error::Invitation);
        }
        check_label(&self.label)?;
        let cert = B64.decode(&self.cert).map_err(|_| Error::Invitation)?;
        if cert.len() > 2048 || fingerprint(&cert) != self.fingerprint {
            return Err(Error::Invitation);
        }
        rustls::RootCertStore::empty()
            .add(cert.clone().into())
            .map_err(|_| Error::Invitation)?;
        Ok(cert)
    }
}

#[derive(Serialize)]
pub struct Pending {
    pub id: String,
    pub role: String,
    pub expires: i64,
    pub fingerprint: Option<String>,
}

#[derive(Serialize)]
pub struct Peer {
    pub fingerprint: String,
    pub label: String,
    pub state: &'static str,
}

#[derive(Serialize)]
pub struct Permission {
    pub fingerprint: String,
    pub access: Access,
}

impl Engine {
    fn card(&self, id: Uuid, expires: i64, reply_to: Option<String>) -> Result<Card> {
        let key = self.signing_key()?;
        let label = self
            .conn
            .query_row("SELECT label FROM device", [], |r| r.get(0))?;
        let cert = &key.cert[0];
        Ok(Card {
            version: 1,
            id,
            expires,
            label,
            fingerprint: fingerprint(cert),
            cert: B64.encode(cert),
            reply_to,
        })
    }

    fn check_room(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM invitations WHERE expires<=?", [now()?])?;
        let count: i64 = self
            .conn
            .query_row("SELECT count(*) FROM invitations", [], |r| r.get(0))?;
        if count >= 64 {
            return Err(Error::Limit);
        }
        Ok(())
    }

    pub fn invite(&self, seconds: u16) -> Result<Card> {
        if !(1..=300).contains(&seconds) {
            return Err(Error::Limit);
        }
        let tx = self.writer()?;
        self.check_room()?;
        let card = self.card(Uuid::new_v4(), now()? + i64::from(seconds), None)?;
        tx.execute(
            "INSERT INTO invitations(id,role,expires) VALUES(?,'offer',?)",
            params![card.id.to_string(), card.expires],
        )?;
        tx.commit()?;
        Ok(card)
    }

    pub fn accept(&self, offer: Card) -> Result<Card> {
        let cert = offer.validate(None)?;
        let tx = self.writer()?;
        self.check_room()?;
        let reply = self.card(offer.id, offer.expires, Some(offer.fingerprint.clone()))?;
        if offer.fingerprint == reply.fingerprint {
            return Err(Error::Invitation);
        }
        let added=tx.execute("INSERT INTO invitations(id,role,expires,cert,label) VALUES(?,'join',?,?,?) ON CONFLICT DO NOTHING",
            params![offer.id.to_string(),offer.expires,cert,offer.label])?;
        if added == 0 {
            return Err(Error::Invitation);
        }
        tx.commit()?;
        Ok(reply)
    }

    pub fn pending(&self) -> Result<Vec<Pending>> {
        let mut stmt=self.conn.prepare("SELECT id,role,expires,cert FROM invitations WHERE expires>? AND role!='closed' AND attempts<5 ORDER BY expires LIMIT 64")?;
        let rows = stmt.query_map([now()?], |r| {
            Ok(Pending {
                id: r.get(0)?,
                role: r.get(1)?,
                expires: r.get(2)?,
                fingerprint: r.get::<_, Option<Vec<u8>>>(3)?.map(|c| fingerprint(&c)),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn cancel(&self, id: Uuid) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE invitations SET role='closed',cert=NULL WHERE id=? AND role!='closed'",
            [id.to_string()],
        )?;
        if n == 0 {
            return Err(Error::Invitation);
        }
        Ok(())
    }

    fn attempt(&self, id: Uuid, role: &str) -> Result<()> {
        let n=self.conn.execute("UPDATE invitations SET attempts=attempts+1 WHERE id=? AND role=? AND attempts<5 AND expires>?",params![id.to_string(),role,now()?])?;
        if n == 0 {
            return Err(Error::Invitation);
        }
        Ok(())
    }

    pub fn approve_response(&self, id: Uuid, expected: &str, reply: Card) -> Result<()> {
        self.attempt(id, "offer")?;
        let tx = self.writer()?;
        let me = fingerprint(&self.signing_key()?.cert[0]);
        let cert = reply.validate(Some(&me))?;
        if reply.id != id || reply.fingerprint != expected || expected == me {
            return Err(Error::Invitation);
        }
        let n=tx.execute("UPDATE invitations SET role='approved',cert=?,label=?,attempts=0 WHERE id=? AND role='offer' AND expires=? AND expires>?",
            params![cert,reply.label,id.to_string(),reply.expires,now()?])?;
        if n == 0 {
            return Err(Error::Invitation);
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn joining(&self, id: Uuid, expected: &str) -> Result<Vec<u8>> {
        self.attempt(id, "join")?;
        let cert: Vec<u8> = self
            .conn
            .query_row(
                "SELECT cert FROM invitations WHERE id=? AND role='join' AND expires>?",
                params![id.to_string(), now()?],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Invitation)?;
        if fingerprint(&cert) != expected {
            return Err(Error::Invitation);
        }
        Ok(cert)
    }

    // Called only with the actual mutually authenticated leaf certificate.
    pub(crate) fn complete(&self, id: Uuid, leaf: &[u8], inviter: bool) -> Result<()> {
        let tx = self.writer()?;
        let fp = fingerprint(leaf);
        let epoch = id.to_string();
        // A lost acknowledgement can be retried by the same key. Never reinstate a revoked grant.
        if inviter && self.is_trusted(&fp, &epoch)? {
            return Ok(());
        }
        let role = if inviter { "approved" } else { "join" };
        let label: String = tx
            .query_row(
                "SELECT label FROM invitations WHERE id=? AND role=? AND cert=? AND expires>?",
                params![epoch, role, leaf, now()?],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Invitation)?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM peers WHERE fingerprint<>?",
            [&fp],
            |r| r.get(0),
        )?;
        if count >= 128 {
            return Err(Error::Limit);
        }
        tx.execute("DELETE FROM peers WHERE fingerprint=?", [&fp])?;
        tx.execute(
            "INSERT INTO peers(fingerprint,label,cert,pairing) VALUES(?,?,?,?)",
            params![fp, label, leaf, epoch],
        )?;
        tx.execute(
            "UPDATE invitations SET role='closed',cert=NULL WHERE cert=?",
            [leaf],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn peers(&self) -> Result<Vec<Peer>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint,label,revoked FROM peers ORDER BY label,fingerprint LIMIT 128",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Peer {
                fingerprint: r.get(0)?,
                label: r.get(1)?,
                state: if r.get(2)? { "revoked" } else { "trusted" },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn rename_peer(&self, fp: &str, label: &str) -> Result<()> {
        check_label(label)?;
        if self.conn.execute(
            "UPDATE peers SET label=? WHERE fingerprint=?",
            params![label, fp],
        )? == 0
        {
            return Err(Error::Missing);
        }
        Ok(())
    }

    pub fn revoke_peer(&self, fp: &str, remove: bool) -> Result<()> {
        let tx = self.writer()?;
        tx.execute("UPDATE invitations SET role='closed',cert=NULL WHERE cert IN (SELECT cert FROM peers WHERE fingerprint=?)",[fp])?;
        tx.execute("DELETE FROM grants WHERE fingerprint=?", [fp])?;
        let sql = if remove {
            "DELETE FROM peers WHERE fingerprint=?"
        } else {
            "UPDATE peers SET revoked=1 WHERE fingerprint=?"
        };
        if tx.execute(sql, [fp])? == 0 {
            return Err(Error::Missing);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn grant_peer(&self, share: ShareId, fp: &str, access: Access) -> Result<()> {
        let tx = self.writer()?;
        let write = access == Access::ReadWrite;
        self.root(share, write)?;
        let n=tx.execute("INSERT INTO grants(share,fingerprint,writable,revision)
            SELECT ?,fingerprint,?,? FROM peers WHERE fingerprint=? AND revoked=0
            ON CONFLICT(share,fingerprint) DO UPDATE SET writable=excluded.writable,revision=excluded.revision",
            params![share.to_string(),write,Uuid::new_v4().to_string(),fp])?;
        if n == 0 {
            return Err(Error::Denied);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn ungrant_peer(&self, share: ShareId, fp: &str) -> Result<()> {
        if self.conn.execute(
            "DELETE FROM grants WHERE share=? AND fingerprint=?",
            params![share.to_string(), fp],
        )? == 0
        {
            return Err(Error::Missing);
        }
        Ok(())
    }

    pub fn permissions(&self, share: ShareId) -> Result<Vec<Permission>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint,writable FROM grants WHERE share=? ORDER BY fingerprint LIMIT 128",
        )?;
        let rows = stmt.query_map([share.to_string()], |r| {
            Ok(Permission {
                fingerprint: r.get(0)?,
                access: if r.get(1)? {
                    Access::ReadWrite
                } else {
                    Access::ReadOnly
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn is_trusted(&self, fp: &str, epoch: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM peers WHERE fingerprint=? AND pairing=? AND revoked=0)",
            params![fp, epoch],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Test = std::result::Result<(), Box<dyn std::error::Error>>;
    fn lab() -> Result<(tempfile::TempDir, Engine, Engine)> {
        let temp = tempfile::tempdir()?;
        let a = Engine::open_profile(temp.path(), Some("a"), true)?;
        let b = Engine::open_profile(temp.path(), Some("b"), true)?;
        for e in [&a, &b] {
            e.initialize_identity(false)?;
        }
        Ok((temp, a, b))
    }

    #[test]
    fn expiry_cancel_replay_mismatch_and_attempt_limit() -> Test {
        let (_home, a, b) = lab()?;
        let mut offer = a.invite(60)?;
        offer.expires = now()? - 1;
        assert!(b.accept(offer).is_err());
        let offer = a.invite(60)?;
        let id = offer.id;
        let saved = serde_json::to_vec(&offer)?;
        let reply = b.accept(offer)?;
        assert!(b.accept(serde_json::from_slice(&saved)?).is_err());
        a.cancel(id)?;
        assert!(
            a.approve_response(id, &reply.fingerprint.clone(), reply)
                .is_err()
        );
        let offer = a.invite(60)?;
        let id = offer.id;
        let join = b.accept(offer)?;
        let bytes = serde_json::to_vec(&join)?;
        for _ in 0..5 {
            assert!(
                a.approve_response(id, "bad", serde_json::from_slice(&bytes)?)
                    .is_err()
            );
        }
        assert!(
            a.approve_response(id, &join.fingerprint.clone(), join)
                .is_err()
        );
        assert!(a.peers()?.is_empty() && b.peers()?.is_empty());
        Ok(())
    }

    #[test]
    fn approved_is_not_trusted_and_a_lost_ack_cannot_undo_revocation() -> Test {
        let (_home, mut a, b) = lab()?;
        let card = a.invite(60)?;
        let id = card.id;
        let a_fp = card.fingerprint.clone();
        let response = b.accept(card)?;
        let b_fp = response.fingerprint.clone();
        a.approve_response(id, &b_fp, response)?;
        assert!(a.peers()?.is_empty() && b.peers()?.is_empty());
        let server = b.joining(id, &a_fp)?;
        let leaf = b.signing_key()?.cert[0].to_vec();
        assert!(a.complete(id, &server, true).is_err());
        a.complete(id, &leaf, true)?;
        a.complete(id, &leaf, true)?;
        b.complete(id, &server, false)?;
        let vol = a.register("demo", false)?;
        let share = a.grant(vol.id, Access::ReadOnly)?;
        assert!(a.grant_peer(share.id, &b_fp, Access::ReadWrite).is_err());
        a.grant_peer(share.id, &b_fp, Access::ReadOnly)?;
        a.revoke_peer(&b_fp, false)?;
        assert!(a.complete(id, &leaf, true).is_err());
        assert!(a.permissions(share.id)?.is_empty());
        assert!(!a.is_trusted(&b_fp, &id.to_string())?);
        assert!(a.grant_peer(share.id, &b_fp, Access::ReadOnly).is_err());
        b.initialize_identity(true)?;
        assert!(b.peers()?.is_empty());
        Ok(())
    }

    #[test]
    fn lost_identity_row_never_attaches_old_authority_to_new_keys() -> Test {
        let (_home, a, b) = lab()?;
        let offer = a.invite(120)?;
        let id = offer.id;
        let response = b.accept(offer)?;
        let fp = response.fingerprint.clone();
        a.approve_response(id, &fp, response)?;
        a.complete(id, &b.signing_key()?.cert[0], true)?;
        a.conn.execute("DELETE FROM identity", [])?;
        assert!(matches!(a.device_info(), Err(Error::Credential)));
        assert!(matches!(
            a.initialize_identity(false),
            Err(Error::Credential)
        ));
        a.initialize_identity(true)?;
        assert!(a.peers()?.is_empty());
        Ok(())
    }
}
