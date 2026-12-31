//! Public device labels are independent of the private credential and trust records.
use crate::{
    DeviceId, Engine, Error, Result,
    credentials::{CredentialStore, Keychain, TestStore},
    fs,
};
use rusqlite::{OptionalExtension, params};
use rustls::{
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    sign::CertifiedKey,
};
use serde::Serialize;
use std::{fs::File, sync::Arc};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Serialize)]
pub struct DeviceInfo {
    pub device_id: DeviceId,
    pub label: String,
    pub fingerprint: Option<String>,
    pub schema_version: i64,
}

pub(crate) fn fingerprint(cert: &[u8]) -> String {
    blake3::hash(cert).to_hex().to_string()
}

pub(crate) fn check_label(label: &str) -> Result<()> {
    if label.trim().is_empty() || label.len() > 80 || label.chars().any(char::is_control) {
        return Err(Error::InvalidId);
    }
    Ok(())
}

impl Engine {
    pub(crate) fn exclusive(&self) -> Result<File> {
        let lock = fs::child(&self.state, ".")?;
        lock.try_lock().map_err(|_| Error::Conflict)?;
        Ok(lock)
    }

    fn store(&self) -> Box<dyn CredentialStore + '_> {
        if self.test_store {
            Box::new(TestStore(&self.state))
        } else {
            Box::new(Keychain)
        }
    }

    pub(crate) fn signing_key(&self) -> Result<Arc<CertifiedKey>> {
        let (account,test,cert):(String,bool,Vec<u8>)=self.conn.query_row(
            "SELECT account,test_store,cert FROM identity JOIN device ON identity.device_id=device.id WHERE identity.singleton=1",
            [],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::Credential)?;
        if test != self.test_store {
            return Err(Error::Credential);
        }
        let mut data = self
            .store()
            .load(account.parse().map_err(|_| Error::Credential)?)?;
        let key = PrivatePkcs8KeyDer::from(std::mem::take(&mut *data));
        let certified = CertifiedKey::from_der(
            vec![CertificateDer::from(cert)],
            key.into(),
            &rustls::crypto::aws_lc_rs::default_provider(),
        )
        .map_err(|_| Error::Credential)?;
        certified.keys_match().map_err(|_| Error::Credential)?;
        Ok(Arc::new(certified))
    }

    fn require_unpaired_catalog(&self) -> Result<()> {
        let orphaned:bool=self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM peers) OR EXISTS(SELECT 1 FROM grants) OR EXISTS(SELECT 1 FROM invitations)",
            [],|r|r.get(0))?;
        if orphaned {
            return Err(Error::Credential);
        }
        Ok(())
    }

    pub fn device_info(&self) -> Result<DeviceInfo> {
        let (label, initialized): (String, bool) = self.conn.query_row(
            "SELECT label,EXISTS(SELECT 1 FROM identity) FROM device WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let fingerprint = if initialized {
            Some(fingerprint(&self.signing_key()?.cert[0]))
        } else {
            self.require_unpaired_catalog()?;
            None
        };
        Ok(DeviceInfo {
            device_id: self.device_id()?,
            label,
            fingerprint,
            schema_version: self.schema_version(),
        })
    }

    /// Explicit initialization only. A reset intentionally severs every remote relationship.
    pub fn initialize_identity(&self, reset: bool) -> Result<DeviceInfo> {
        let exists: bool =
            self.conn
                .query_row("SELECT EXISTS(SELECT 1 FROM identity)", [], |r| r.get(0))?;
        if !reset && exists {
            return self.device_info();
        }
        let _exclusive = self.exclusive()?;
        if !reset {
            self.require_unpaired_catalog()?;
        }
        let pair = rcgen::generate_simple_self_signed(vec!["orbit.invalid".to_owned()])
            .map_err(|_| Error::Credential)?;
        let cert = pair.cert.der().to_vec();
        let secret = Zeroizing::new(pair.signing_key.serialize_der());
        let account = Uuid::new_v4();
        // Store first. A failed DB commit may orphan this random account, but never replaces
        // the previous credential or aliases its trust. No key material enters SQLite.
        self.store().insert(account, &secret)?;
        let tx = self.writer()?;
        if !reset {
            self.require_unpaired_catalog()?;
        }
        if reset {
            tx.execute_batch("DELETE FROM invitations; DELETE FROM grants; DELETE FROM peers; DELETE FROM identity;")?;
            tx.execute(
                "UPDATE device SET id=? WHERE singleton=1",
                [DeviceId::generate().to_string()],
            )?;
        }
        tx.execute(
            "INSERT INTO identity VALUES(1,?,?,?,?)",
            params![
                self.device_id()?.to_string(),
                account.to_string(),
                self.test_store,
                cert
            ],
        )?;
        let info = self.device_info()?;
        tx.commit()?;
        Ok(info)
    }

    pub fn rename_device(&self, label: &str) -> Result<DeviceInfo> {
        check_label(label)?;
        let tx = self.writer()?;
        tx.execute("UPDATE device SET label=? WHERE singleton=1", [label])?;
        let info = self.device_info()?;
        tx.commit()?;
        Ok(info)
    }
}
