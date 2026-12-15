use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub fn config_dir() -> Result<PathBuf> {
    if let Some(path) = env::var_os("DEVICEBREEDER_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return Ok(expand(Path::new(&path)));
    }
    let name = if cfg!(any(windows, target_os = "macos")) {
        "DeviceBreeder"
    } else {
        "devicebreeder"
    };
    Ok(dirs::config_dir()
        .context("Could not locate configuration directory")?
        .join(name))
}

pub fn expand(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    path.to_owned()
}

pub fn library_dir(path: &Path) -> Result<PathBuf> {
    let dir = expand(path);
    ensure!(
        !path.as_os_str().is_empty() && dir.is_dir(),
        "Choose an existing library folder. Use Import ZIP for archives."
    );
    let dir = fs::canonicalize(dir)?;
    ensure!(
        dir.parent().is_some(),
        "Choose a firmware folder instead of a filesystem root."
    );
    Ok(dir)
}

pub fn save_json(dir: &Path, file: &str, data: &impl Serialize) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut temp, data)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(file))?;
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub auto_flash: bool,
    pub max_parallel: usize,
    pub poll_interval: f64,
    pub baud_override: Option<u32>,
    pub skip_flashed_override: Option<bool>,
    pub erase_all_override: Option<bool>,
    pub package_scan_dir: PathBuf,
    pub last_package_path: Option<PathBuf>,
    pub remember_last_package: bool,
    logo_path: Option<PathBuf>,
    favicon_path: Option<PathBuf>,
    pub default_monitor_baud: u32,
    pub reopen_monitor_after_flash: bool,
    pub monitor_buffer_lines: usize,
}

impl Settings {
    pub fn load(dir: &Path) -> Result<Self> {
        let library = dir.join("firmware");
        fs::create_dir_all(&library)?;
        let defaults = Self {
            auto_flash: false,
            max_parallel: 4,
            poll_interval: 1.,
            baud_override: None,
            skip_flashed_override: None,
            erase_all_override: None,
            package_scan_dir: library_dir(&library)?,
            last_package_path: None,
            remember_last_package: true,
            logo_path: None,
            favicon_path: None,
            default_monitor_baud: 115200,
            reopen_monitor_after_flash: false,
            monitor_buffer_lines: 1200,
        };
        let path = dir.join("settings.json");
        if !path.try_exists()? {
            return Ok(defaults);
        }
        // Older builds persisted a partial object. A stale or malformed file
        // must never arm auto flash, erase or silently choose a new library.
        let mut data: Value = serde_json::from_slice(&fs::read(&path)?)
            .with_context(|| format!("Invalid {}", path.display()))?;
        ensure!(data.is_object(), "Invalid settings file");
        data["auto_flash"] = false.into();
        data["erase_all_override"] = Value::Null;
        defaults
            .merge(data)
            .with_context(|| format!("Check {}", path.display()))
    }

    pub fn merge(&self, updates: Value) -> Result<Self> {
        let mut data = serde_json::to_value(self)?;
        data.as_object_mut().unwrap().extend(
            updates
                .as_object()
                .context("Expected settings object")?
                .clone(),
        );
        let next: Self = serde_json::from_value(data)?;
        ensure!(
            (1..=64).contains(&next.max_parallel),
            "max_parallel must be between 1 and 64"
        );
        ensure!(
            (0.25..=10.).contains(&next.poll_interval),
            "poll_interval must be between 0.25 and 10 seconds"
        );
        ensure!(
            (100..=5000).contains(&next.monitor_buffer_lines),
            "monitor_buffer_lines must be between 100 and 5000"
        );
        check_baud(next.default_monitor_baud)?;
        if let Some(baud) = next.baud_override {
            check_baud(baud)?;
        }
        Ok(next)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let mut settings = self.clone();
        settings.auto_flash = false;
        settings.erase_all_override = None;
        if !settings.remember_last_package {
            settings.last_package_path = None;
        }
        save_json(dir, "settings.json", &settings)
    }
}

pub fn check_baud(baud: u32) -> Result<()> {
    ensure!(
        (1200..=4_000_000).contains(&baud),
        "Baud rate must be between 1200 and 4000000"
    );
    Ok(())
}

pub struct Branding {
    pub logo: Option<PathBuf>,
    pub favicon: Option<PathBuf>,
}

impl Branding {
    pub fn resolve(settings: &Settings) -> Self {
        // Never pick up a logo or favicon from an arbitrary launch directory.
        fn asset(path: &Option<PathBuf>) -> Option<PathBuf> {
            const EXT: [&str; 6] = ["png", "ico", "jpg", "jpeg", "webp", "svg"];
            path.iter()
                .map(|p| expand(p))
                .filter_map(|p| fs::canonicalize(p).ok())
                .find(|p| {
                    p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|e| EXT.contains(&e.to_ascii_lowercase().as_str()))
                        && p.metadata()
                            .is_ok_and(|m| m.is_file() && m.len() <= 8 * 1024 * 1024)
                })
        }
        Self {
            logo: asset(&settings.logo_path),
            favicon: asset(&settings.favicon_path),
        }
    }

    pub fn snapshot(&self) -> Value {
        fn version(path: &Option<PathBuf>) -> Option<String> {
            let path = path.as_ref()?;
            let ts = path
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?;
            Some(format!("{}:{}", path.display(), ts.as_nanos()))
        }
        json!({
            "company_name":"DeviceBreeder", "app_name":"DeviceBreeder",
            "has_logo":self.logo.is_some(), "logo_path":self.logo, "logo_version":version(&self.logo),
            "has_favicon":self.favicon.is_some(), "favicon_path":self.favicon, "favicon_version":version(&self.favicon),
        })
    }
}
