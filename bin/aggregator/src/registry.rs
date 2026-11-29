// BLACKER - microstructure
// Copyright (C) 2026 Juan José Caballero Rey
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation version 3 of the License.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct IdRegistry {
    sources: BTreeMap<String, u8>,
    symbols: BTreeMap<String, u16>,
    #[serde(skip)]
    path: PathBuf,
}

impl IdRegistry {
    pub fn load(path: PathBuf) -> Result<Self> {
        let mut registry = if path.is_file() {
            let bytes = fs::read(&path)
                .with_context(|| format!("Failed to read ID registry {}", path.display()))?;
            serde_json::from_slice(&bytes)
                .with_context(|| format!("Invalid ID registry {}", path.display()))?
        } else {
            Self::default()
        };
        registry.path = path;
        Ok(registry)
    }

    pub fn ids_for(&mut self, source: &str, symbol: &str) -> Result<(u8, u16)> {
        if let (Some(source_id), Some(symbol_id)) =
            (self.sources.get(source), self.symbols.get(symbol))
        {
            return Ok((*source_id, *symbol_id));
        }

        let _lock = lock_registry(&self.path)?;
        let mut latest = Self::load(self.path.clone())?;
        let mut changed = false;
        let source_id = match latest.sources.get(source) {
            Some(id) => *id,
            None => {
                let id = next_id(
                    latest.sources.values().copied().map(u16::from),
                    u8::MAX.into(),
                )?;
                let id = u8::try_from(id)?;
                latest.sources.insert(source.to_string(), id);
                changed = true;
                id
            }
        };
        let symbol_id = match latest.symbols.get(symbol) {
            Some(id) => *id,
            None => {
                let id = next_id(latest.symbols.values().copied(), u16::MAX)?;
                latest.symbols.insert(symbol.to_string(), id);
                changed = true;
                id
            }
        };
        if changed {
            latest.save()?;
        }
        self.sources = latest.sources;
        self.symbols = latest.symbols;
        Ok((source_id, symbol_id))
    }

    fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("ID registry path has no parent directory")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
        let temp_path = self.path.with_extension("json.tmp");
        let contents = serde_json::to_vec_pretty(self).context("Failed to encode ID registry")?;
        fs::write(&temp_path, contents)
            .with_context(|| format!("Failed to write {}", temp_path.display()))?;
        fs::rename(&temp_path, &self.path).with_context(|| {
            format!(
                "Failed to atomically replace ID registry {}",
                self.path.display()
            )
        })?;
        Ok(())
    }
}

fn lock_registry(path: &Path) -> Result<File> {
    let parent = path
        .parent()
        .context("ID registry path has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("Failed to create {}", parent.display()))?;
    let mut lock_name = path
        .file_name()
        .context("ID registry path has no filename")?
        .to_os_string();
    lock_name.push(".lock");
    let lock_path = path.with_file_name(lock_name);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("Failed to open ID registry lock {}", lock_path.display()))?;
    #[cfg(unix)]
    {
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if result != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("Failed to lock ID registry {}", path.display()));
        }
    }
    Ok(file)
}

fn next_id(values: impl Iterator<Item = u16>, max: u16) -> Result<u16> {
    let used: HashSet<u16> = values.collect();
    (1..=max)
        .find(|candidate| !used.contains(candidate))
        .ok_or_else(|| anyhow::anyhow!("ID registry capacity ({max}) exhausted"))
}

#[allow(dead_code)]
fn validate_registry_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        bail!("ID registry path cannot be empty");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::IdRegistry;

    #[test]
    fn ids_are_stable_and_unique() {
        let path = std::env::temp_dir().join(format!(
            "aggregator-ids-{}-{}.json",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let lock_path = path.with_file_name(format!(
            "aggregator-ids-{}-{}.json.lock",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&lock_path);

        let mut registry = IdRegistry::load(path.clone()).unwrap();
        let first = registry.ids_for("binance", "BTCUSDT").unwrap();
        let second = registry.ids_for("dydx", "BTC-USD").unwrap();
        assert_ne!(first.0, second.0);
        assert_ne!(first.1, second.1);
        drop(registry);

        let mut reloaded = IdRegistry::load(path.clone()).unwrap();
        assert_eq!(reloaded.ids_for("binance", "BTCUSDT").unwrap(), first);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(lock_path);
    }

    #[test]
    fn independent_registry_instances_allocate_unique_ids_under_contention() {
        let unique = std::process::id();
        let path = std::env::temp_dir().join(format!("aggregator-ids-shared-{unique}.json"));
        let lock_path = path.with_file_name(format!("aggregator-ids-shared-{unique}.json.lock"));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&lock_path);

        let first_path = path.clone();
        let first = std::thread::spawn(move || {
            IdRegistry::load(first_path)
                .unwrap()
                .ids_for("binance", "BTCUSDT")
                .unwrap()
        });
        let second_path = path.clone();
        let second = std::thread::spawn(move || {
            IdRegistry::load(second_path)
                .unwrap()
                .ids_for("dydx", "BTC-USD")
                .unwrap()
        });

        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_ne!(first.0, second.0);
        assert_ne!(first.1, second.1);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(lock_path);
    }
}
