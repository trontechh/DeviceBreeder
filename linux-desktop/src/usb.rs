use crate::firmware::{Package, Record, Saved, Store, has_completed_flash, mac_key};
use anyhow::{Context, Result, bail, ensure};
use espflash::{
    connection::{Connection, ResetAfterOperation, ResetBeforeOperation},
    flasher::Flasher,
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use serialport::{SerialPort, SerialPortType, TTYPort, UsbPortInfo};
use std::{
    borrow::Cow,
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub struct Port {
    pub path: String,
    pub usb: UsbPortInfo,
}

impl Port {
    pub fn key(&self) -> String {
        format!(
            "{}:{:04x}:{:04x}:{}",
            self.path,
            self.usb.vid,
            self.usb.pid,
            self.usb.serial_number.as_deref().unwrap_or_default()
        )
    }

    pub fn same_board(&self, other: &Self) -> bool {
        if self.usb.vid != other.usb.vid || self.usb.pid != other.usb.pid {
            return false;
        }
        match (&self.usb.serial_number, &other.usb.serial_number) {
            (Some(a), Some(b)) => a == b,
            _ => self.path == other.path,
        }
    }

    fn native_usb(&self) -> bool {
        self.usb.vid == 0x303a && self.usb.pid == 0x1001
    }

    fn native_mac(&self) -> Option<String> {
        if !self.native_usb() {
            return None;
        }
        let key = self.usb.serial_number.as_deref().and_then(mac_key)?;
        Some(
            key.as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| std::str::from_utf8(pair).unwrap())
                .collect::<Vec<_>>()
                .join(":"),
        )
    }

    pub fn auto_supported(&self) -> bool {
        self.native_usb()
            || matches!(
                (self.usb.vid, self.usb.pid),
                (0x10c4, 0xea60 | 0xea70 | 0xea71)
                    | (0x1a86, 0x7523 | 0x5523 | 0x55d3 | 0x55d4)
                    | (0x0403, 0x6001 | 0x6010 | 0x6011 | 0x6014 | 0x6015)
            )
    }

    fn open(&self, baud: u32, timeout: Duration) -> Result<TTYPort> {
        let mut port = serialport::new(&self.path, baud)
            .preserve_dtr_on_open()
            .timeout(timeout)
            .open_native()
            .with_context(|| {
                format!(
                    "Cannot open {}. Check serial port permissions and close other serial apps.",
                    self.path
                )
            })?;
        port.set_exclusive(true)?;
        Ok(port)
    }
}

pub fn ports() -> Result<Vec<Port>> {
    let mut ports: Vec<_> = serialport::available_ports()?
        .into_iter()
        .filter_map(|port| match port.port_type {
            SerialPortType::UsbPort(usb) => Some(Port {
                path: port.port_name,
                usb,
            }),
            _ => None,
        })
        .collect();
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ports)
}

pub enum FlashEvent {
    Progress(String, f64),
    Done(Record, Result<Vec<Record>>),
    Skipped,
}

pub const ALREADY_LOGGED: &str =
    "Device already flashed successfully. Clear logs to flash it again.";

#[derive(Debug)]
struct AlreadyLogged;

impl std::fmt::Display for AlreadyLogged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(ALREADY_LOGGED)
    }
}

impl std::error::Error for AlreadyLogged {}

pub fn flash(store: Store, saved: Saved, port: Port, manual_boot: bool) -> Receiver<FlashEvent> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut record = Record {
            time: 0,
            chip: None,
            mac: port.native_mac(),
            package: saved.title(),
            port: port.path.clone(),
            completed: false,
            detail: String::new(),
        };
        let _ = send.send(FlashEvent::Progress(
            "Connecting to bootloader…".into(),
            0.0,
        ));
        let result = (|| {
            let history = store.history()?;
            if has_completed_flash(&history, record.mac.as_deref()) {
                bail!(AlreadyLogged);
            }
            let package = store.package(&saved)?;
            write_package(
                &package,
                &saved,
                &port,
                manual_boot,
                &send,
                &mut record,
                &history,
            )
        })();
        if result
            .as_ref()
            .is_err_and(|error| error.is::<AlreadyLogged>())
        {
            let _ = send.send(FlashEvent::Skipped);
            return;
        }
        record.time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        record.completed = result.is_ok();
        record.detail = result.unwrap_or_else(|error| format!("{error:#}"));
        let history = store.save_record(record.clone());
        let _ = send.send(FlashEvent::Done(record, history));
    });
    receive
}

fn write_package(
    package: &Package,
    saved: &Saved,
    port: &Port,
    manual_boot: bool,
    send: &Sender<FlashEvent>,
    record: &mut Record,
    history: &[Record],
) -> Result<String> {
    // Read the complete payload before connecting so a missing image cannot interrupt a write.
    let mut segments = Vec::new();
    for part in &package.parts {
        let mut data = fs::read(&part.file)?;
        ensure!(
            data.len() == part.size as usize,
            "The saved image size changed. Import the package again."
        );
        data.resize(data.len().next_multiple_of(4), 0xff);
        segments.push(Segment {
            addr: part.address,
            data: Cow::Owned(data),
        });
    }
    let already_in_bootloader = manual_boot || !package.reset_before;
    let before = if already_in_bootloader {
        ResetBeforeOperation::NoReset
    } else {
        ResetBeforeOperation::DefaultReset
    };
    let serial = port.open(115200, Duration::from_secs(3))?;
    let mut manual_reset_after = port.native_usb() && already_in_bootloader;
    let mut flasher = match connect(serial, port, before) {
        Ok(flasher) => flasher,
        Err(original) if port.native_usb() && !already_in_bootloader => {
            let _ = send.send(FlashEvent::Progress(
                "Waiting for native USB bootloader…".into(),
                0.0,
            ));
            // Only reconnect to the original board, and only before writing anything.
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let attached = ports()?;
                let candidate = attached.into_iter().find(|candidate| {
                    port.usb.serial_number.is_some() && port.same_board(candidate)
                });
                if let Some(candidate) = candidate {
                    let serial = candidate.open(115200, Duration::from_secs(3))?;
                    record.port = candidate.path.clone();
                    manual_reset_after = true;
                    break connect(serial, &candidate, ResetBeforeOperation::NoReset)
                        .context(BOOT_HELP)?;
                }
                if Instant::now() >= deadline {
                    return Err(original).context(BOOT_HELP);
                }
                thread::sleep(Duration::from_millis(150));
            }
        }
        Err(error) => return Err(error).context(BOOT_HELP),
    };
    let chip = flasher.chip();
    record.chip = Some(chip.to_string());
    ensure!(
        !flasher.secure_download_mode(),
        "Secure download mode requires a compatible provisioning workflow"
    );
    let detected = chip
        .mac_address(flasher.connection())
        .ok()
        .filter(|mac| mac_key(mac).is_some())
        .map(|mac| mac.to_ascii_uppercase());
    if let Some(detected) = detected {
        ensure!(
            record
                .mac
                .as_deref()
                .is_none_or(|descriptor| mac_key(descriptor) == mac_key(&detected)),
            "USB serial and bootloader MAC disagree. Check the connected board."
        );
        record.mac = Some(detected);
    }
    ensure!(
        record.mac.is_some(),
        "Could not identify the board's MAC address"
    );
    if has_completed_flash(history, record.mac.as_deref()) {
        bail!(AlreadyLogged);
    }
    ensure!(
        chip == saved.family.chip(),
        "Wrong chip. This package requires {}, detected {chip}.",
        saved.family.label()
    );
    check_security(chip, flasher.connection())?;
    let capacity = flasher.device_info()?.flash_size.size();
    ensure!(
        package.declared_size <= capacity
            && package.parts.iter().all(|part| part.sector_end <= capacity),
        "Package exceeds the board's detected flash capacity ({capacity} bytes)"
    );
    if !port.native_usb() && package.baud > 115200 {
        flasher.change_baud(package.baud)?;
    }
    let mut progress = FlashProgress {
        send,
        index: 0,
        count: segments.len(),
        blocks: 1,
        last: 0,
    };
    flasher
        .write_bins_to_flash(&segments, &mut progress)
        .context("Flash write or verification failed")?;
    if !package.reset_after {
        return Ok("Verified. Board left in download mode.".into());
    }
    if manual_reset_after || flasher.connection().reset().is_err() {
        return Ok("Verified. Tap EN/RESET to run.".into());
    }
    Ok("Verified".into())
}

const BOOT_HELP: &str = "Bootloader connection failed. Hold BOOT, tap EN/RESET, release BOOT, then use Manual bootloader and Retry.";

fn connect(
    serial: TTYPort,
    port: &Port,
    before: ResetBeforeOperation,
) -> Result<Flasher, espflash::Error> {
    // Defer reboot until all MD5 checks pass so a reset error is reported separately.
    let connection = Connection::new(
        serial,
        port.usb.clone(),
        ResetAfterOperation::NoResetNoStub,
        before,
        115200,
    );
    Flasher::connect(connection, true, true, false, None, None)
}

fn check_security(chip: Chip, connection: &mut Connection) -> Result<()> {
    // Read the eFuse fields esptool uses for these two target families.
    let (crypt, mask, secure) = match chip {
        Chip::Esp32 => (
            0x3ff5_a000,
            0x7f << 20,
            connection.read_reg(0x3ff5_a018)? & 0x30,
        ),
        Chip::Esp32s3 => (
            0x6000_7034,
            0x7 << 18,
            connection.read_reg(0x6000_7038)? & (1 << 20),
        ),
        _ => unreachable!("the selected package already matched the chip"),
    };
    let encrypted = (connection.read_reg(crypt)? & mask).count_ones() % 2 != 0;
    ensure!(
        !encrypted && secure == 0,
        "Flash encryption or secure boot is enabled on this board"
    );
    Ok(())
}

struct FlashProgress<'a> {
    send: &'a Sender<FlashEvent>,
    index: usize,
    count: usize,
    blocks: usize,
    last: usize,
}

impl ProgressCallbacks for FlashProgress<'_> {
    fn init(&mut self, address: u32, total: usize) {
        self.blocks = total.max(1);
        self.last = 0;
        let _ = self.send.send(FlashEvent::Progress(
            format!(
                "Writing image {} of {} at {address:#X}",
                self.index + 1,
                self.count
            ),
            self.index as f64 / self.count as f64,
        ));
    }

    fn update(&mut self, current: usize) {
        let percent = current * 100 / self.blocks;
        if percent != self.last {
            self.last = percent;
            let _ = self.send.send(FlashEvent::Progress(
                format!("Writing image {} of {}", self.index + 1, self.count),
                (self.index as f64 + current as f64 / self.blocks as f64) / self.count as f64,
            ));
        }
    }

    fn verifying(&mut self) {
        let _ = self.send.send(FlashEvent::Progress(
            format!("Verifying image {} of {}", self.index + 1, self.count),
            (self.index + 1) as f64 / self.count as f64,
        ));
    }

    fn finish(&mut self, _skipped: bool) {
        self.index += 1;
    }
}

pub enum SerialCommand {
    Send(String),
    Stop,
}

pub enum SerialEvent {
    Connected,
    Data(Vec<u8>),
    Closed(String),
}

pub fn monitor(port: Port, baud: u32) -> (Sender<SerialCommand>, Receiver<SerialEvent>) {
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    thread::spawn(move || {
        let result: Result<()> = (|| {
            let mut serial = port.open(baud, Duration::from_millis(60))?;
            if port.native_usb() {
                serial.write_data_terminal_ready(true)?;
            }
            let _ = output.send(SerialEvent::Connected);
            let mut bytes = [0; 4096];
            loop {
                match input.try_recv() {
                    Ok(SerialCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        return Ok(());
                    }
                    Ok(SerialCommand::Send(line)) => {
                        serial.write_all(line.as_bytes())?;
                        serial.write_all(b"\n")?;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                match serial.read(&mut bytes) {
                    Ok(count) if count > 0 => {
                        if output
                            .send(SerialEvent::Data(bytes[..count].to_vec()))
                            .is_err()
                        {
                            return Ok(());
                        }
                    }
                    Ok(_) if !Path::new(&port.path).exists() => anyhow::bail!("USB disconnected"),
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        })();
        let detail = result
            .map(|()| "Disconnected".into())
            .unwrap_or_else(|error| format!("{error:#}"));
        let _ = output.send(SerialEvent::Closed(detail));
    });
    (commands, events)
}
