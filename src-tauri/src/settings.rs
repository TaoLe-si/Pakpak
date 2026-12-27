use crate::types::AppSettings;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct SettingsManager {
    path: PathBuf,
    inner: Mutex<AppSettings>,
}

impl SettingsManager {
    pub fn load() -> Self {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("Pakpak");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let mut settings = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default();
        if settings.associated_extensions.is_empty() {
            settings.associated_extensions = crate::detect::default_association_exts();
        }
        Self {
            path,
            inner: Mutex::new(settings),
        }
    }

    pub fn get(&self) -> AppSettings {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn update(&self, next: AppSettings) -> AppSettings {
        if let Ok(mut g) = self.inner.lock() {
            *g = next.clone();
        }
        let _ = self.save_to_disk(&next);
        next
    }

    fn save_to_disk(&self, s: &AppSettings) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_string_pretty(s).unwrap_or_else(|_| "{}".into());
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &self.path).or_else(|_| fs::write(&self.path, fs::read(&tmp)?))
    }

    pub fn add_recent(&self, archive_path: &str) {
        let mut s = self.get();
        s.recent_archives.retain(|p| !p.eq_ignore_ascii_case(archive_path));
        s.recent_archives.insert(0, archive_path.to_string());
        s.recent_archives.truncate(20);
        self.update(s);
    }

    pub fn clear_recent(&self) {
        let mut s = self.get();
        s.recent_archives.clear();
        self.update(s);
    }
}
