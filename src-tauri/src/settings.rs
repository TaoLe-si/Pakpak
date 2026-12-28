use crate::types::AppSettings;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct SettingsManager {
    path: Option<PathBuf>,
    inner: Mutex<AppSettings>,
}

impl SettingsManager {
    pub fn load() -> Self {
        Self::load_with_persistence(true)
    }

    pub fn load_with_persistence(persist: bool) -> Self {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("Pakpak");
        let path = dir.join("settings.json");
        let mut settings = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default();
        if settings.associated_extensions.is_empty() {
            settings.associated_extensions = crate::detect::default_association_exts();
        }
        Self {
            path: persist.then_some(path),
            inner: Mutex::new(settings),
        }
    }

    pub fn get(&self) -> AppSettings {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    // Only add_recent and clear_recent own the archive list. A settings dialog
    // may still have a snapshot from before another task opened an archive.
    pub fn update(&self, mut next: AppSettings) -> AppSettings {
        self.modify(|current| {
            next.recent_archives = std::mem::take(&mut current.recent_archives);
            *current = next;
        })
    }

    fn modify(&self, change: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let mut current = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        change(&mut current);
        if let Some(path) = &self.path {
            if let Err(err) = Self::save_to_disk(path, &current) {
                eprintln!("Pakpak settings: {err}");
            }
        }
        current.clone()
    }

    fn save_to_disk(path: &std::path::Path, s: &AppSettings) -> std::io::Result<()> {
        let parent = path.parent().unwrap_or(std::path::Path::new("."));
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut tmp, s)?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn add_recent(&self, archive_path: &str) {
        self.modify(|s| {
            s.recent_archives.retain(|p| !p.eq_ignore_ascii_case(archive_path));
            s.recent_archives.insert(0, archive_path.to_string());
            s.recent_archives.truncate(20);
        });
    }

    pub fn clear_recent(&self) {
        self.modify(|s| s.recent_archives.clear());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_preferences_cannot_clear_or_resurrect_recent_archives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let manager = SettingsManager {
            path: Some(path.clone()),
            inner: Mutex::new(AppSettings::default()),
        };
        let stale = manager.get();
        manager.add_recent("包.zip");
        let saved = manager.update(stale);
        assert_eq!(saved.recent_archives, ["包.zip"]);
        manager.clear_recent();
        manager.update(saved);
        let stored: AppSettings = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(stored.recent_archives.is_empty());
    }
}
