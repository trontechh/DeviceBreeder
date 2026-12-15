//! DeviceBreeder's local service, shared by the native shell and CLI.
mod api;
mod config;
mod coordinator;
pub mod firmware;
mod package_import;
pub mod platformio_package;
mod state;
mod usb;

use anyhow::{Context, Result, ensure};
use coordinator::App;
use state::State;
use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{atomic::Ordering, mpsc::Sender},
    time::Duration,
};
use tokio::{net::TcpListener, time::sleep};

#[derive(Clone)]
pub struct DesktopHandle(App);

impl DesktopHandle {
    /// Atomically refuse to quit during a flash or library mutation. When safe,
    /// disarm discovery before a watcher tick or an HTTP request can start work.
    pub async fn prepare_close(&self) -> bool {
        let Ok(_gate) = self.0.operations.try_lock() else {
            return false;
        };
        {
            let mut state = self.0.state();
            if state.busy() {
                return false;
            }
            self.0.closing.store(true, Ordering::Release);
            state.watcher = false;
            state.disarm();
        }
        self.0.shutdown();
        true
    }
}

pub async fn serve_desktop(ready: Sender<(u16, DesktopHandle)>) -> Result<()> {
    run(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), Some(ready)).await
}

pub async fn serve(host: &str, port: u16) -> Result<()> {
    let ip: IpAddr = match host {
        "localhost" => Ipv4Addr::LOCALHOST.into(),
        _ => host.parse()?,
    };
    ensure!(
        ip.is_loopback(),
        "DeviceBreeder only listens on a loopback interface"
    );
    run(SocketAddr::new(ip, port), None).await
}

// A second watcher must never contend for a board or overwrite the same history.
// The OS releases this lock on process exit, including after a crash.
fn lock_profile(dir: &std::path::Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("service.lock"))?;
    lock.try_lock().context("Another DeviceBreeder service may be using this profile. Close it before starting a second instance.")?;
    Ok(lock)
}

#[test]
fn control_of_a_profile_is_exclusive_and_released_on_exit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = lock_profile(dir.path())?;
    assert!(lock_profile(dir.path()).is_err());
    drop(first);
    lock_profile(dir.path())?;
    Ok(())
}

async fn run(bind: SocketAddr, ready: Option<Sender<(u16, DesktopHandle)>>) -> Result<()> {
    let listener = TcpListener::bind(bind).await?;
    let addr = listener.local_addr()?;
    let (state, _profile_lock) = tokio::task::spawn_blocking(|| -> Result<_> {
        let dir = config::config_dir()?;
        let guard = lock_profile(&dir)?;
        Ok((State::load(dir)?, guard))
    })
    .await??;
    let app = App::new(state);
    let router = api::router(app.clone(), addr);
    let desktop = ready.is_some();
    if let Some(sender) = ready {
        sender
            .send((addr.port(), DesktopHandle(app.clone())))
            .map_err(|_| anyhow::anyhow!("Native window closed during startup"))?;
    } else {
        println!("DeviceBreeder http://{addr}");
        std::io::stdout().flush()?;
    }
    app.start();
    let shutdown = app.clone();
    let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            if desktop {
                while !shutdown.closing.load(Ordering::Acquire) {
                    sleep(Duration::from_millis(100)).await;
                }
            } else {
                let _ = tokio::signal::ctrl_c().await;
                shutdown.shutdown();
            }
        })
        .await;
    app.shutdown();
    while app.state().busy() {
        sleep(Duration::from_millis(50)).await;
    }
    result?;
    Ok(())
}

pub async fn monitor(path: String, baud: u32) -> Result<()> {
    config::check_baud(baud)?;
    let port = usb::ports()?
        .into_iter()
        .find(|p| p.path == path)
        .ok_or_else(|| anyhow::anyhow!("No USB serial device found on {path}"))?;
    let (send, events) = usb::monitor(port, baud);
    let mut opened = false;
    let mut stop = false;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c(), if !stop => {
                stop = true;
                let _ = send.send(usb::SerialCommand::Close);
            }
            _ = sleep(Duration::from_millis(25)) => {
                for _ in 0..512 {
                    match events.try_recv() {
                        Ok(usb::SerialEvent::Opened) => {
                            println!("Monitoring {path} at {baud} baud. Press Ctrl+C to stop.");
                            opened = true;
                        }
                        Ok(usb::SerialEvent::Line(line)) => println!("{line}"),
                        Ok(usb::SerialEvent::Closed(message)) => {
                            ensure!(opened && stop,"{message}");
                            return Ok(());
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(_) => anyhow::bail!("Serial monitor stopped unexpectedly"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
