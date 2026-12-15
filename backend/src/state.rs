//! Mutable state belongs to one coordinator. Jobs own a snapshot of the firmware
//! and settings that were selected when they were queued.
use crate::{
    config::{self, Branding, Settings},
    firmware::{self, Package},
    usb::{Port, SerialCommand, SerialEvent},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{Receiver, Sender},
    },
};
use tokio::sync::watch;

pub struct Monitor {
    pub previous_status: &'static str,
    pub send: Sender<SerialCommand>,
    pub events: Receiver<SerialEvent>,
    pub closing: bool,
    pub opened: bool,
}

pub struct Device {
    pub port: Port,
    pub connected: bool,
    pub status: &'static str,
    pub message: String,
    pub progress: u8,
    pub attempts: usize,
    pub mac: Option<String>,
    pub chip: Option<String>,
    pub logs: VecDeque<String>,
    pub monitor_logs: VecDeque<String>,
    pub monitor: Option<Monitor>,
    pub monitor_baud: Option<u32>,
    pub last_success: Option<String>,
    pub last_result: Option<&'static str>,
    pub last_flash_at: Option<DateTime<Utc>>,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub skipped: bool,
    pub remove_when_idle: bool,
}

impl Device {
    pub fn new(port: Port) -> Self {
        let now = Utc::now();
        Self {
            port,
            connected: true,
            status: "ready",
            message: "Ready".into(),
            progress: 0,
            attempts: 0,
            mac: None,
            chip: None,
            logs: VecDeque::new(),
            monitor_logs: VecDeque::new(),
            monitor: None,
            monitor_baud: None,
            last_success: None,
            last_result: None,
            last_flash_at: None,
            first_seen: now,
            last_seen: now,
            updated: now,
            cancel: None,
            skipped: false,
            remove_when_idle: false,
        }
    }

    pub fn active(&self) -> bool {
        self.cancel.is_some()
    }

    pub fn busy(&self) -> bool {
        self.active() || self.status == "queued"
    }

    pub fn update(&mut self, status: &'static str, message: impl Into<String>) {
        self.status = status;
        self.message = message.into();
        self.updated = Utc::now();
    }

    pub fn log(&mut self) {
        self.logs
            .push_back(format!("[{}] {}", self.updated.to_rfc3339(), self.message));
        if self.logs.len() > 500 {
            self.logs.pop_front();
        }
    }

    pub fn close_monitor(&mut self) {
        if let Some(monitor) = &mut self.monitor
            && !monitor.closing
        {
            monitor.closing = true;
            let _ = monitor.send.send(SerialCommand::Close);
        }
    }

    fn snapshot(&self, id: &str, package: Option<&Package>) -> Value {
        let usb = &self.port.usb;
        json!({
            "id":id, "port":self.port.path, "description":usb.product.as_deref().unwrap_or("USB serial device"),
            "hwid":format!("{:04X}:{:04X}",usb.vid,usb.pid),
            "manufacturer":usb.manufacturer, "product":usb.product, "serial_number":usb.serial_number,
            "location":null, "vid":usb.vid, "pid":usb.pid, "auto_supported": self.port.auto_supported(),
            "chip":self.chip, "mac":self.mac, "status":self.status, "progress":self.progress,
            "message":self.message, "last_error": (self.status=="failed").then_some(&self.message),
            "connected":self.connected, "first_seen":self.first_seen, "last_seen":self.last_seen,
            "updated_at":self.updated, "attempts":self.attempts,
            "last_successful_firmware":self.last_success, "last_flash_result":self.last_result,
            "last_flash_at":self.last_flash_at, "selected_package":package.map(label),
            "selected_package_path":package.map(|p| &p.manifest_path), "queued":self.status=="queued",
            "active":self.active(), "monitor_open":self.monitor.as_ref().is_some_and(|m| m.opened && !m.closing),
            "monitor_baud":self.monitor_baud
        })
    }
}

pub fn label(package: &Package) -> String {
    match &package.version {
        Some(version) => format!("{} ({version})", package.name),
        None => package.name.clone(),
    }
}

pub struct Job {
    pub id: String,
    pub port: Port,
    pub package: Package,
    pub force: bool,
    pub manual_boot: bool,
    pub reopen_baud: Option<u32>,
    pub cancel: Arc<AtomicBool>,
    pub skip: AtomicBool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub timestamp: DateTime<Utc>,
    pub mac: Option<String>,
    pub chip: Option<String>,
    pub port: String,
    pub package: String,
    pub version: Option<String>,
    pub status: String,
    pub detail: String,
    pub duration_ms: u64,
}

pub struct State {
    pub dir: PathBuf,
    pub settings: Settings,
    pub branding: Branding,
    pub package: Option<Package>,
    pub catalog: Vec<Value>,
    pub devices: BTreeMap<String, Device>,
    pub watcher: bool,
    pub queue: VecDeque<Job>,
    pub attached_success: HashMap<String, (Port, String)>,
    pub mac_success: HashMap<String, String>,
    pub history: VecDeque<HistoryEntry>,
    pub activity: VecDeque<Value>,
    pub changed: watch::Sender<()>,
    pub discovery_error: Option<String>,
}

impl State {
    pub fn load(dir: PathBuf) -> Result<Self> {
        let mut settings = Settings::load(&dir)?;
        let history_path = dir.join("history.json");
        let history = if history_path.try_exists()? {
            serde_json::from_slice(&fs::read(history_path)?)
                .context("Could not read flash history")?
        } else {
            VecDeque::new()
        };
        let catalog = firmware::scan(&settings.package_scan_dir);
        let mut state = Self {
            dir,
            branding: Branding::resolve(&settings),
            package: None,
            catalog: Vec::new(),
            devices: BTreeMap::new(),
            watcher: true,
            queue: VecDeque::new(),
            attached_success: HashMap::new(),
            mac_success: HashMap::new(),
            history,
            activity: VecDeque::new(),
            changed: watch::channel(()).0,
            discovery_error: None,
            settings: settings.clone(),
        };
        state.prune_history();
        match catalog {
            Ok(entries) => state.catalog = entries,
            Err(error) => state.activity("package_scan", "error", error.to_string()),
        }
        if settings.remember_last_package
            && let Some(path) = settings.last_package_path.take()
        {
            match state.load_package(&path) {
                Ok(package) => state.package = Some(package),
                Err(error) => state.activity(
                    "package_restore",
                    "warning",
                    format!("Unable to restore last package: {error}"),
                ),
            }
        }
        Ok(state)
    }

    pub fn load_package(&self, path: &Path) -> Result<Package> {
        let path = firmware::library_path(&self.settings.package_scan_dir, &config::expand(path))?;
        firmware::load(&path)
    }

    pub fn notify(&self) {
        self.changed.send_replace(());
    }

    pub fn activity(&mut self, category: &str, level: &str, message: impl Into<String>) {
        self.activity.push_back(json!({
            "category":category, "level":level, "message":message.into(), "timestamp":Utc::now(),
            "device_id":null, "port":null, "data":{},
        }));
        if self.activity.len() > 600 {
            self.activity.pop_front();
        }
        self.notify();
    }

    pub fn active_count(&self) -> usize {
        self.devices.values().filter(|d| d.active()).count()
    }

    pub fn busy(&self) -> bool {
        !self.queue.is_empty() || self.active_count() > 0
    }

    pub fn disarm(&mut self) {
        if self.settings.auto_flash {
            self.settings.auto_flash = false;
            self.notify();
        }
    }

    pub fn set_package(&mut self, package: Option<Package>) {
        self.disarm();
        self.settings.erase_all_override = None;
        self.settings.last_package_path = package.as_ref().map(|p| p.manifest_path.clone());
        for device in self.devices.values_mut() {
            if device.connected
                && !device.busy()
                && device.monitor.is_none()
                && device.last_success.as_ref() != package.as_ref().map(|p| &p.fingerprint)
            {
                device.progress = 0;
                device.update("ready", "Firmware selection changed");
            }
        }
        self.package = package;
        self.notify();
    }

    pub fn select(&mut self, package: Package) -> Result<()> {
        ensure!(
            !self.busy(),
            "Wait for queued and active flashes to finish before changing firmware."
        );
        let name = label(&package);
        let mut next = self.settings.clone();
        next.last_package_path = Some(package.manifest_path.clone());
        next.save(&self.dir)?;
        self.set_package(Some(package));
        self.activity("package_select", "info", format!("Selected {name}"));
        Ok(())
    }

    pub fn persist_history(&mut self) {
        if let Err(error) = config::save_json(&self.dir, "history.json", &self.history) {
            self.activity(
                "history",
                "error",
                format!("Could not save history: {error}"),
            );
        }
    }

    pub fn prune_history(&mut self) {
        let cutoff = Utc::now() - TimeDelta::days(1);
        let len = self.history.len();
        self.history.retain(|entry| entry.timestamp > cutoff);
        if self.history.len() != len {
            self.persist_history();
            self.notify();
        }
    }

    pub fn snapshot(&self) -> Value {
        let package = self.package.as_ref();
        let mut devices: Vec<_> = self.devices.iter().collect();
        devices.sort_by_key(|(_, device)| &device.port.path);
        let devices: Vec<_> = devices
            .iter()
            .map(|(id, d)| d.snapshot(id, package))
            .collect();
        let logs: BTreeMap<_, _> = self.devices.iter().map(|(id, d)| (id, &d.logs)).collect();
        let monitor_logs: BTreeMap<_, _> = self
            .devices
            .iter()
            .map(|(id, d)| (id, &d.monitor_logs))
            .collect();
        let open_monitors = self
            .devices
            .values()
            .filter(|d| d.monitor.is_some())
            .count();
        let status = if self.watcher && self.discovery_error.is_none() {
            "healthy"
        } else {
            "degraded"
        };
        json!({
            "devices":devices, "logs":logs, "monitor_logs":monitor_logs, "activity":self.activity,
            "package":package.map(Package::to_dict), "package_catalog":self.catalog,
            "settings":self.settings, "branding":self.branding.snapshot(), "watcher_running":self.watcher,
            "health":{"server_ok":true,"watcher_running":self.watcher,"status":status,
                "active_jobs":self.active_count(),"queued_jobs":self.queue.len(),
                "open_monitors":open_monitors,"discovery_error":self.discovery_error},
            "generated_at":Utc::now(), "history":self.history.iter().take(100).collect::<Vec<_>>(),
        })
    }
}
