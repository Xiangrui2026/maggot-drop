use std::{
    collections::BTreeMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::RwLock,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub type AccountId = [u8; 32];

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: Uuid,
    pub name: String,
    pub is_web: bool,
}

#[derive(Serialize)]
pub struct CreatedDevice {
    pub device: Device,
    pub access_token: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    device: Device,
    owner: AccountId,
    token_hash: Option<[u8; 32]>,
}

#[derive(Clone)]
pub struct Actor {
    pub owner: AccountId,
    pub device: Device,
}

pub struct Devices {
    path: PathBuf,
    entries: RwLock<BTreeMap<Uuid, Entry>>,
}

impl Devices {
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join("devices.json");
        let entries: Vec<Entry> = match File::open(&path) {
            Ok(file) => {
                serde_json::from_reader(BufReader::new(file)).context("reading devices.json")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path,
            entries: RwLock::new(
                entries
                    .into_iter()
                    .map(|entry| (entry.device.id, entry))
                    .collect(),
            ),
        })
    }

    pub fn web(&self, owner: AccountId) -> Result<Actor> {
        let mut entries = self.entries.write().unwrap();
        if let Some(entry) = entries
            .values()
            .find(|entry| entry.owner == owner && entry.device.is_web)
        {
            return Ok(Actor {
                owner,
                device: entry.device.clone(),
            });
        }
        let entry = Entry {
            device: Device {
                id: Uuid::new_v4(),
                name: "Web".into(),
                is_web: true,
            },
            owner,
            token_hash: None,
        };
        self.insert(&mut entries, entry.clone())?;
        Ok(Actor {
            owner,
            device: entry.device,
        })
    }

    pub fn create(&self, owner: AccountId, name: String) -> Result<CreatedDevice> {
        let access_token = format!("md_{}", random_token()?);
        let entry = Entry {
            device: Device {
                id: Uuid::new_v4(),
                name,
                is_web: false,
            },
            owner,
            token_hash: Some(digest(&access_token)),
        };
        self.insert(&mut self.entries.write().unwrap(), entry.clone())?;
        Ok(CreatedDevice {
            device: entry.device,
            access_token,
        })
    }

    fn insert(&self, entries: &mut BTreeMap<Uuid, Entry>, entry: Entry) -> Result<()> {
        let mut file =
            NamedTempFile::new_in(self.path.parent().context("missing data directory")?)?;
        serde_json::to_writer(
            file.as_file_mut(),
            &entries.values().chain([&entry]).collect::<Vec<_>>(),
        )?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        entries.insert(entry.device.id, entry);
        Ok(())
    }

    pub fn list(&self, owner: AccountId) -> Vec<Device> {
        let mut devices: Vec<_> = self
            .entries
            .read()
            .unwrap()
            .values()
            .filter(|entry| entry.owner == owner)
            .map(|entry| entry.device.clone())
            .collect();
        devices.sort_by(|a, b| b.is_web.cmp(&a.is_web).then_with(|| a.name.cmp(&b.name)));
        devices
    }

    pub fn belongs_to(&self, id: Uuid, owner: AccountId) -> bool {
        self.entries
            .read()
            .unwrap()
            .get(&id)
            .is_some_and(|entry| entry.owner == owner)
    }

    pub fn authenticate(&self, token: &str) -> Option<Actor> {
        let secret = token.strip_prefix("md_")?;
        if secret.len() != 64 || !secret.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let hash = digest(token);
        self.entries
            .read()
            .unwrap()
            .values()
            .find(|entry| entry.token_hash == Some(hash))
            .map(|entry| Actor {
                owner: entry.owner,
                device: entry.device.clone(),
            })
    }
}

pub fn random_token() -> Result<String> {
    let mut entropy = [0u8; 32];
    getrandom::fill(&mut entropy)
        .map_err(|error| anyhow::anyhow!("could not generate token: {error}"))?;
    Ok(entropy.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}
