//! What the program keeps on this computer: which Android belongs to which
//! pairing. The token opens only the work of that device in that shop.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use shopper_domain::DeviceId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: DeviceId,
    pub name: String,
    pub serial: String,
    pub shop: String,
    pub token: String,
    /// A certificate in PEM, when the system does not know the shop's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: Vec<PairedDevice>,
}

pub fn default_path() -> Result<PathBuf> {
    let folders = directories::ProjectDirs::from("", "", "PaapeShopper")
        .context("não encontrei a pasta de configuração; use --configuracao")?;
    Ok(folders.data_local_dir().join("aparelhos.json"))
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} não está inteiro", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("não pude ler {}", path.display())),
        }
    }

    /// Writes beside and renames, so that a power cut leaves the old one.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let beside = path.with_extension("novo");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // On Windows the folder of the person's own data is already only hers.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&beside)?;
        std::io::Write::write_all(&mut file, serde_json::to_string_pretty(self)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&beside, path)?;
        Ok(())
    }

    /// One Android has one pairing: the new one takes the place of the old.
    pub fn put(&mut self, device: PairedDevice) {
        self.devices.retain(|held| held.serial != device.serial);
        self.devices.push(device);
    }
}
