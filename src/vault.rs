//! `vault.age`: passwords and key passphrases, encrypted with a master password.
//!
//! The file is a plain age file (scrypt recipient), so `age -d vault.age` can
//! always get the data back without Scomber. Inside is JSON. Nothing about the
//! entries, not even their names, is stored unencrypted.

use std::io::Write;
use std::path::{Path, PathBuf};

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::fsutil;

#[derive(Debug)]
pub enum VaultError {
    WrongPassword,
    Exists(PathBuf),
    Missing,
    Corrupt(String),
    Write(String),
    Io(std::io::Error),
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            VaultError::WrongPassword => t!("неверный мастер-пароль", "wrong master password").to_string(),
            VaultError::Exists(p) => tf!("хранилище {} уже существует", "vault {} already exists", p.display()),
            VaultError::Missing => t!("хранилища ещё нет", "there is no vault yet").to_string(),
            VaultError::Corrupt(e) => tf!("хранилище повреждено: {e}", "the vault is damaged: {e}"),
            VaultError::Write(e) => tf!("не удалось записать хранилище: {e}", "cannot write the vault: {e}"),
            VaultError::Io(e) => e.to_string(),
        };
        f.write_str(&s)
    }
}

impl std::error::Error for VaultError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            VaultError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for VaultError {
    fn from(e: std::io::Error) -> Self {
        VaultError::Io(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// Login password, `name` is `user@host[:port]`.
    Password,
    /// Key passphrase, `name` is the key path.
    Passphrase,
}

impl EntryKind {
    pub fn label(self) -> &'static str {
        match self {
            EntryKind::Password => t!("пароль", "password"),
            EntryKind::Passphrase => t!("парольная фраза ключа", "key passphrase"),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub kind: EntryKind,
    pub name: String,
    secret: String,
    pub added: i64,
    #[serde(default)]
    pub used: Option<i64>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Contents {
    version: u32,
    entries: Vec<Entry>,
}

/// An unlocked vault. Dropping it forgets the secrets.
pub struct Vault {
    path: PathBuf,
    master: SecretString,
    contents: Contents,
}

#[cfg(not(test))]
const WORK_FACTOR: u8 = 18;
#[cfg(test)]
const WORK_FACTOR: u8 = 10;

impl Vault {
    pub fn exists(path: &Path) -> bool {
        path.exists()
    }

    pub fn create(path: &Path, master: &str) -> Result<Self, VaultError> {
        if path.exists() {
            return Err(VaultError::Exists(path.to_path_buf()));
        }
        let v = Self {
            path: path.to_path_buf(),
            master: SecretString::from(master.to_owned()),
            contents: Contents {
                version: 1,
                entries: Vec::new(),
            },
        };
        v.save()?;
        Ok(v)
    }

    pub fn open(path: &Path, master: &str) -> Result<Self, VaultError> {
        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(VaultError::Missing),
            Err(e) => return Err(e.into()),
        };
        let master = SecretString::from(master.to_owned());
        let identity = age::scrypt::Identity::new(master.clone());
        let mut plain = age::decrypt(&identity, &data).map_err(|e| match e {
            age::DecryptError::DecryptionFailed | age::DecryptError::NoMatchingKeys => VaultError::WrongPassword,
            other => VaultError::Corrupt(other.to_string()),
        })?;
        let parsed = serde_json::from_slice::<Contents>(&plain);
        plain.zeroize();
        let contents = parsed.map_err(|e| VaultError::Corrupt(e.to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            master,
            contents,
        })
    }

    fn save(&self) -> Result<(), VaultError> {
        let mut plain = serde_json::to_vec(&self.contents).map_err(|e| VaultError::Corrupt(e.to_string()))?;
        let mut recipient = age::scrypt::Recipient::new(self.master.clone());
        recipient.set_work_factor(WORK_FACTOR);
        let encryptor = age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|e| VaultError::Corrupt(e.to_string()))?;
        let mut out = Vec::new();
        let mut w = encryptor.wrap_output(&mut out)?;
        w.write_all(&plain)?;
        w.finish()?;
        plain.zeroize();
        if let Some(dir) = self.path.parent() {
            fsutil::ensure_private_dir(dir).map_err(|e| VaultError::Write(format!("{e:#}")))?;
        }
        fsutil::atomic_write(&self.path, &out).map_err(|e| VaultError::Write(format!("{e:#}")))?;
        Ok(())
    }

    pub fn get(&self, kind: EntryKind, name: &str) -> Option<&str> {
        self.contents
            .entries
            .iter()
            .find(|e| e.kind == kind && e.name == name)
            .map(|e| e.secret.as_str())
    }

    pub fn set(&mut self, kind: EntryKind, name: &str, secret: &str, now: i64) -> Result<(), VaultError> {
        match self
            .contents
            .entries
            .iter_mut()
            .find(|e| e.kind == kind && e.name == name)
        {
            Some(e) => {
                e.secret.zeroize();
                e.secret = secret.to_owned();
                e.added = now;
            }
            None => self.contents.entries.push(Entry {
                kind,
                name: name.to_owned(),
                secret: secret.to_owned(),
                added: now,
                used: None,
            }),
        }
        self.save()
    }

    pub fn remove(&mut self, kind: EntryKind, name: &str) -> Result<bool, VaultError> {
        let before = self.contents.entries.len();
        self.contents.entries.retain(|e| !(e.kind == kind && e.name == name));
        let removed = self.contents.entries.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn mark_used(&mut self, kind: EntryKind, name: &str, now: i64) {
        if let Some(e) = self
            .contents
            .entries
            .iter_mut()
            .find(|e| e.kind == kind && e.name == name)
        {
            e.used = Some(now);
            let _ = self.save();
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.contents.entries.iter()
    }

    pub fn change_master(&mut self, new: &str) -> Result<(), VaultError> {
        self.master = SecretString::from(new.to_owned());
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_wrong_password_and_privacy() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("vault.age");
        let mut v = Vault::create(&p, "мастер").unwrap();
        v.set(EntryKind::Password, "root@lab", "s3cr3t", 1).unwrap();
        v.set(EntryKind::Passphrase, "/k/laba", "фраза", 2).unwrap();
        drop(v);

        let raw = std::fs::read(&p).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.starts_with("age-encryption.org/v1"), "plain age file");
        assert!(
            !text.contains("root@lab") && !text.contains("s3cr3t"),
            "nothing in the clear"
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);

        assert!(matches!(Vault::open(&p, "не тот"), Err(VaultError::WrongPassword)));
        let mut v = Vault::open(&p, "мастер").unwrap();
        assert_eq!(v.get(EntryKind::Password, "root@lab"), Some("s3cr3t"));
        assert_eq!(v.get(EntryKind::Passphrase, "/k/laba"), Some("фраза"));
        assert_eq!(v.get(EntryKind::Password, "/k/laba"), None);
        assert!(v.remove(EntryKind::Password, "root@lab").unwrap());
        v.change_master("новый").unwrap();
        drop(v);
        let v = Vault::open(&p, "новый").unwrap();
        assert_eq!(v.entries().count(), 1);
        assert!(matches!(Vault::create(&p, "x"), Err(VaultError::Exists(_))));
    }
}
