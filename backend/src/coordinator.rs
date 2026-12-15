//! USB discovery and scheduling. Never hold the state mutex during a USB
//! operation, a package scan, or file upload.
use crate::{
    config,
    state::{Device, HistoryEntry, Job, Monitor, State, label},
    usb::{self, FlashEvent, Port, SerialCommand, SerialEvent},
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::TryRecvError,
    },
    time::{Duration, Instant},
};
use tokio::{task, time};
use uuid::Uuid;

#[derive(Clone)]
pub struct App {
    inner: Arc<Mutex<State>>,
    pub operations: Arc<tokio::sync::Mutex<()>>,
    scan: Arc<tokio::sync::Mutex<()>>,
    pub closing: Arc<AtomicBool>,
}

impl App {
    pub fn new(state: State) -> Self {
        Self {
            inner: Arc::new(Mutex::new(state)),
            operations: Arc::default(),
            scan: Arc::default(),
            closing: Arc::default(),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().expect("state lock poisoned")
    }

    pub async fn discover(&self, manual: bool) -> Result<()> {
        let _scan = self.scan.lock().await;
        let ports = task::spawn_blocking(usb::ports).await?;
        let mut state = self.state();
        if (!manual && !state.watcher) || self.closing.load(Ordering::Acquire) {
            return Ok(());
        }
        match ports {
            Ok(ports) => {
                if state.discovery_error.take().is_some() {
                    state.notify();
                }
                state.reconcile(ports);
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                if state.discovery_error.as_ref() != Some(&message) {
                    state.discovery_error = Some(message.clone());
                    state.activity("device_scan", "error", message);
                }
                Err(error)
            }
        }
    }

    pub fn start(&self) {
        let watcher = self.clone();
        tokio::spawn(async move {
            while !watcher.closing.load(Ordering::Acquire) {
                if watcher.state().watcher {
                    let _ = watcher.discover(false).await;
                }
                let delay = watcher.state().settings.poll_interval;
                time::sleep(Duration::from_secs_f64(delay)).await;
            }
        });

        let app = self.clone();
        tokio::spawn(async move {
            let mut timer = time::interval(Duration::from_millis(50));
            timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
            let mut cleanup = Instant::now();
            loop {
                timer.tick().await;
                let mut state = app.state();
                state.poll_monitors();
                if cleanup.elapsed() >= Duration::from_secs(10) {
                    state.prune_history();
                    cleanup = Instant::now();
                }
                if app.closing.load(Ordering::Acquire) {
                    if !state.busy() && state.devices.values().all(|d| d.monitor.is_none()) {
                        break;
                    }
                    continue;
                }
                while let Some(job) = state.next_job() {
                    let worker = app.clone();
                    tokio::spawn(async move {
                        let start = Instant::now();
                        let job = Arc::new(job);
                        let request = job.clone();
                        let sender = worker.clone();
                        let result = task::spawn_blocking(move || {
                            usb::flash(
                                &request.package,
                                &request.port,
                                request.manual_boot,
                                &request.cancel,
                                &request.skip,
                                |event| sender.state().on_progress(&request, event),
                            )
                        })
                        .await
                        .context("USB worker stopped unexpectedly")
                        .and_then(|result| result);
                        worker.state().finish(&job, start.elapsed(), result);
                    });
                }
            }
        });
    }

    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        let mut state = self.state();
        state.stop_watcher();
        for d in state.devices.values_mut() {
            d.close_monitor();
        }
        state.notify();
    }
}

impl Device {
    pub fn open_monitor(&mut self, baud: u32) -> Result<()> {
        config::check_baud(baud)?;
        ensure!(
            self.connected && !self.busy(),
            "Device is disconnected, queued or flashing"
        );
        ensure!(self.monitor.is_none(), "Close the existing monitor first");
        let (send, events) = usb::monitor(self.port.clone(), baud);
        self.monitor = Some(Monitor {
            previous_status: self.status,
            send,
            events,
            closing: false,
            opened: false,
        });
        self.monitor_baud = Some(baud);
        self.update("monitoring", "Opening serial monitor");
        Ok(())
    }

    pub fn send_serial(&self, text: String) -> Result<()> {
        ensure!(
            !text.is_empty() && text.len() <= 4096,
            "Enter 1 to 4096 bytes"
        );
        let monitor = self
            .monitor
            .as_ref()
            .filter(|m| m.opened && !m.closing)
            .context("Serial monitor is not open")?;
        monitor
            .send
            .send(SerialCommand::Send(text))
            .map_err(|_| anyhow::anyhow!("Monitor closed"))?;
        Ok(())
    }

    fn poll_monitor(&mut self, limit: usize) -> bool {
        let mut changed = false;
        // Bound work per port so a noisy serial device cannot starve other jobs.
        for _ in 0..256 {
            let Some(monitor) = &mut self.monitor else {
                break;
            };
            let event = match monitor.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Disconnected) => {
                    SerialEvent::Closed("Serial monitor closed".into())
                }
                Err(TryRecvError::Empty) => break,
            };
            changed = true;
            match event {
                SerialEvent::Opened => {
                    monitor.opened = true;
                    if !self.busy() {
                        self.update("monitoring", "Serial monitor open");
                    }
                }
                SerialEvent::Line(line) => {
                    self.monitor_logs.push_back(line);
                    while self.monitor_logs.len() > limit {
                        self.monitor_logs.pop_front();
                    }
                }
                SerialEvent::Closed(detail) => {
                    let previous = monitor.previous_status;
                    self.monitor = None;
                    if !self.busy() {
                        self.update(
                            if self.connected {
                                previous
                            } else {
                                "disconnected"
                            },
                            detail,
                        );
                        self.log();
                    }
                    break;
                }
            }
        }
        changed
    }
}

impl State {
    fn poll_monitors(&mut self) {
        let mut changed = false;
        for d in self.devices.values_mut() {
            changed |= d.poll_monitor(self.settings.monitor_buffer_lines);
        }
        self.devices
            .retain(|_, d| !d.remove_when_idle || d.active() || d.monitor.is_some());
        if changed {
            self.notify();
        }
    }

    pub fn reconcile(&mut self, ports: Vec<Port>) {
        // A UI cleanup may have removed a completed row. Keep the physical
        // attachment guard only until that board goes away or is replaced.
        self.attached_success.retain(|path, (board, _)| {
            ports.iter().any(|p| p.path == *path && p.same_board(board))
        });
        let mut detached = Vec::new();
        for (id, d) in &mut self.devices {
            if !d.connected {
                continue;
            }
            if ports
                .iter()
                .any(|p| p.path == d.port.path && d.port.same_board(p))
            {
                d.last_seen = Utc::now();
                continue;
            }
            // ESP USB-JTAG can disappear briefly during reset. An active worker
            // owns its open handle and independently checks any reconnection.
            if d.active() {
                continue;
            }
            d.connected = false;
            d.close_monitor();
            self.attached_success.remove(&d.port.path);
            detached.push(id.clone());
        }
        for id in detached {
            self.cancel(&id);
            let device = self.devices.get_mut(&id).unwrap();
            if !matches!(device.status, "completed" | "failed") {
                device.update("disconnected", "USB device disconnected");
            }
            self.activity(
                "device_disconnect",
                "info",
                format!("{} disconnected", self.devices[&id].port.path),
            );
        }

        for port in ports {
            if port.native_usb()
                && self
                    .devices
                    .values()
                    .any(|d| d.busy() && d.port.same_board(&port))
            {
                continue;
            }
            let existing = self.devices.iter().find(|(_, d)| d.port.path == port.path);
            if existing.is_some_and(|(_, d)| d.active() || d.remove_when_idle) {
                continue;
            }
            let id = if let Some((id, d)) = existing
                && d.port.same_board(&port)
                && d.connected
            {
                id.clone()
            } else {
                if existing.is_some_and(|(_, d)| d.monitor.is_some()) {
                    continue;
                }
                // Never let an action from a stale screen target a replacement
                // board that happens to occupy the same operating-system port.
                if let Some((id, _)) = existing {
                    self.devices.remove(&id.clone());
                }
                let id = Uuid::new_v4().to_string();
                self.activity("device_connect", "info", format!("{} connected", port.path));
                self.devices.insert(id.clone(), Device::new(port));
                id
            };
            if self.watcher && self.settings.auto_flash {
                let _ = self.enqueue(&id, false, false);
            }
        }
    }

    pub fn enqueue(&mut self, id: &str, force: bool, manual_boot: bool) -> Result<()> {
        ensure!(self.watcher, "Start the USB watcher first");
        let d = self.devices.get_mut(id).context("Device not found")?;
        ensure!(
            d.connected && !d.busy() && !d.remove_when_idle,
            "Device is already queued, active or disconnected"
        );
        let mut package = self
            .package
            .clone()
            .context("Select a firmware package first")?;
        if !force {
            ensure!(
                d.port.auto_supported() && package.chip.is_some(),
                "Choose this port manually or select a package with an explicit chip"
            );
            ensure!(
                d.monitor.is_none() && d.status == "ready",
                "Device is not ready"
            );
            ensure!(
                self.attached_success.get(&d.port.path).map(|(_, fp)| fp)
                    != Some(&package.fingerprint)
                    && d.last_success.as_ref() != Some(&package.fingerprint),
                "Firmware already flashed"
            );
        }
        package.baud_rate = self.settings.baud_override.unwrap_or(package.baud_rate);
        package.erase_all = self
            .settings
            .erase_all_override
            .unwrap_or(package.erase_all);
        package.skip_flashed = self
            .settings
            .skip_flashed_override
            .unwrap_or(package.skip_flashed);
        ensure!(
            !(package.application_only && package.erase_all),
            "An application-only package cannot erase the whole device"
        );
        let reopen_baud = if self.settings.reopen_monitor_after_flash && d.monitor.is_some() {
            d.monitor_baud
        } else {
            None
        };
        d.close_monitor();
        d.progress = 0;
        d.update("queued", "Waiting for a flashing slot");
        let message = format!("Queued {} for {}", d.port.path, label(&package));
        self.queue.push_back(Job {
            id: id.into(),
            port: d.port.clone(),
            package,
            force,
            manual_boot,
            reopen_baud,
            cancel: Arc::default(),
            skip: AtomicBool::default(),
        });
        self.activity("flash_queue", "info", message);
        Ok(())
    }

    pub fn next_job(&mut self) -> Option<Job> {
        if !self.watcher || self.active_count() >= self.settings.max_parallel {
            return None;
        }
        let index = self
            .queue
            .iter()
            .position(|job| self.devices[&job.id].monitor.is_none())?;
        let job = self.queue.remove(index)?;
        let device = self.devices.get_mut(&job.id)?;
        device.cancel = Some(job.cancel.clone());
        device.mac = None;
        device.chip = None;
        device.skipped = false;
        device.attempts += 1;
        device.update("flashing", format!("Preparing {}", label(&job.package)));
        device.log();
        self.notify();
        Some(job)
    }

    pub fn cancel(&mut self, id: &str) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return false;
        };
        if let Some(cancel) = &d.cancel {
            cancel.store(true, Ordering::Release);
            d.update("flashing", "Stopping at the next safe point");
        } else if d.status == "queued" {
            self.queue.retain(|job| job.id != id);
            d.last_result = Some("cancelled");
            d.update("failed", "Flash cancelled before it started");
        } else {
            return false;
        }
        d.log();
        self.notify();
        true
    }

    pub fn stop_watcher(&mut self) {
        self.watcher = false;
        self.disarm();
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.cancel(&id);
        }
        self.activity("watcher", "info", "USB watcher stopped");
    }

    pub fn clear_devices(&mut self, action: &str) -> usize {
        if action == "clear-all" {
            self.disarm();
        }
        let targets: Vec<_> = self
            .devices
            .iter()
            .filter(|(_, d)| match action {
                "clear-all" => true,
                "clear-completed" => !d.busy() && d.status == "completed",
                "remove-disconnected" => !d.busy() && !d.connected,
                _ => false,
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &targets {
            self.cancel(id);
            let d = self.devices.get_mut(id).unwrap();
            d.close_monitor();
            if d.active() || d.monitor.is_some() {
                d.remove_when_idle = true;
            } else {
                self.devices.remove(id);
            }
        }
        self.notify();
        targets.len()
    }

    pub fn on_progress(&mut self, job: &Job, event: FlashEvent) {
        match event {
            FlashEvent::Identity { chip, mac } => {
                // This callback is synchronous, before the worker may erase or write.
                let duplicate = self
                    .devices
                    .iter()
                    .any(|(id, d)| *id != job.id && d.active() && d.mac.as_ref() == Some(&mac));
                let skip =
                    !job.force && self.mac_success.get(&mac) == Some(&job.package.fingerprint);
                let d = self.devices.get_mut(&job.id).unwrap();
                d.update("flashing", format!("Identified {chip} • {mac}"));
                d.mac = Some(mac);
                d.chip = Some(chip);
                d.skipped = skip && !duplicate;
                job.skip.store(d.skipped, Ordering::Release);
                if skip || duplicate {
                    job.cancel.store(true, Ordering::Release);
                }
                d.log();
            }
            FlashEvent::Progress { message, percent } => {
                let d = self.devices.get_mut(&job.id).unwrap();
                d.progress = percent;
                d.update("flashing", message);
                d.log();
            }
        }
        self.notify();
    }

    pub fn finish(&mut self, job: &Job, duration: Duration, result: Result<()>) {
        let d = self.devices.get_mut(&job.id).unwrap();
        d.cancel = None;
        let now = Utc::now();
        let (status, detail) = match result {
            Err(error) if d.skipped => ("Skipped", format!("{error:#}")),
            Ok(()) if d.skipped => (
                "Skipped",
                "This board already received this firmware in this session.".to_owned(),
            ),
            Ok(()) => (
                "Completed",
                if d.progress == 100 {
                    d.message.clone()
                } else {
                    "Flash verified".into()
                },
            ),
            Err(_) if job.cancel.load(Ordering::Acquire) => (
                "Cancelled",
                "Flash cancelled. Reflash to ensure a complete image.".into(),
            ),
            Err(error) => ("Failed", format!("{error:#}")),
        };
        let success = matches!(status, "Completed" | "Skipped");
        if success {
            d.progress = 100;
            d.last_success = Some(job.package.fingerprint.clone());
            self.attached_success.insert(
                d.port.path.clone(),
                (d.port.clone(), job.package.fingerprint.clone()),
            );
            if let Some(mac) = &d.mac {
                self.mac_success
                    .insert(mac.clone(), job.package.fingerprint.clone());
            }
        } else {
            self.attached_success.remove(&d.port.path);
            d.last_success = None;
            if let Some(mac) = &d.mac {
                self.mac_success.remove(mac);
            }
        }
        d.last_flash_at = Some(now);
        d.last_result = Some(match status {
            "Skipped" => "skipped",
            "Completed" => "completed",
            "Cancelled" => "cancelled",
            _ => "failed",
        });
        d.update(if success { "completed" } else { "failed" }, detail.clone());
        d.log();
        if !d.skipped {
            self.history.push_front(HistoryEntry {
                timestamp: now,
                mac: d.mac.clone(),
                chip: d.chip.clone(),
                port: job.port.path.clone(),
                package: job.package.name.clone(),
                version: job.package.version.clone(),
                status: status.into(),
                detail: detail.clone(),
                duration_ms: duration.as_millis() as u64,
            });
        }
        if let Some(baud) = job.reopen_baud
            && self.watcher
            && d.connected
            && !d.remove_when_idle
        {
            let _ = d.open_monitor(baud);
        }
        if !d.skipped {
            self.persist_history();
        }
        self.activity(
            "flash_result",
            if success { "info" } else { "error" },
            format!("{}: {detail}", job.port.path),
        );
    }
}
