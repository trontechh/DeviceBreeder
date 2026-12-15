//! Native USB transport. One worker owns its open port from identification
//! through the final verification. Never reconnect after starting an erase/write.
use crate::firmware::{Package, read_limited};
use anyhow::{Context, Result, bail, ensure};
use espflash::{
    connection::{Connection, Port as SerialPort, ResetAfterOperation, ResetBeforeOperation},
    flasher::{FlashFrequency, FlashMode, FlashSize, Flasher},
    target::{
        Chip, ProgressCallbacks,
        efuse::{esp32, esp32s3},
    },
};
use serialport::{SerialPortType, UsbPortInfo};
use sha2::{Digest, Sha256};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[path = "serial_monitor.rs"]
mod serial_monitor;
pub use serial_monitor::{SerialCommand, SerialEvent, monitor};

#[derive(Clone, Debug)]
pub struct Port {
    pub path: String,
    pub usb: UsbPortInfo,
}

impl Port {
    fn serial(&self) -> Option<&str> {
        self.usb
            .serial_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn same_board(&self, other: &Self) -> bool {
        self.usb.vid == other.usb.vid
            && self.usb.pid == other.usb.pid
            && self.serial() == other.serial()
            && (self.serial().is_some() || self.path == other.path)
    }

    pub fn native_usb(&self) -> bool {
        (self.usb.vid, self.usb.pid) == (0x303a, 0x1001)
    }

    pub fn auto_supported(&self) -> bool {
        // USB Serial/JTAG, CP210x, CH34x/CH91xx and FTDI bridges.
        self.native_usb()
            || matches!(
                (self.usb.vid, self.usb.pid),
                (0x10c4, 0xea60 | 0xea70 | 0xea71)
                    | (0x1a86, 0x7523 | 0x5523 | 0x55d3 | 0x55d4)
                    | (0x0403, 0x6001 | 0x6010 | 0x6011 | 0x6014 | 0x6015)
            )
    }

    fn check_attached(&self, attached: &[Port]) -> Result<()> {
        ensure!(
            attached
                .iter()
                .any(|p| p.path == self.path && self.same_board(p)),
            "{} disconnected or a different USB device took its place. Rescan and select the board again.",
            self.path
        );
        Ok(())
    }

    fn open(&self, baud: u32, timeout: Duration) -> Result<SerialPort> {
        // A device path may have been recycled while this job was queued.
        self.check_attached(&ports()?)?;
        let port = serialport::new(&self.path, baud)
            .preserve_dtr_on_open()
            .timeout(timeout)
            .open_native()
            .with_context(|| {
                format!(
                    "Cannot open {}. Check port permissions and close other serial apps.",
                    self.path
                )
            })?;
        #[cfg(unix)]
        let port = {
            let mut port = port;
            port.set_exclusive(true)?;
            port
        };
        self.check_attached(&ports()?)?;
        Ok(port)
    }

    fn verify_mac(&self, mac: &str) -> Result<String> {
        let mac = canonical_mac(mac).context("Invalid bootloader MAC address")?;
        ensure!(
            mac != "00:00:00:00:00:00" && mac != "FF:FF:FF:FF:FF:FF",
            "Empty bootloader MAC address"
        );
        if self.native_usb()
            && let Some(expected) = self.serial().and_then(canonical_mac)
        {
            ensure!(
                expected == mac,
                "Bootloader MAC differs from USB serial number. Check the attached board."
            );
        }
        Ok(mac)
    }
}

fn canonical_mac(raw: &str) -> Option<String> {
    let key = raw.replace([':', '-'], "");
    if key.len() != 12 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let key = key.to_ascii_uppercase();
    Some(
        (0..12)
            .step_by(2)
            .map(|start| &key[start..start + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

pub fn ports() -> Result<Vec<Port>> {
    let mut ports: Vec<_> = serialport::available_ports()?
        .into_iter()
        .filter_map(|p| {
            // macOS lists both dial-in and call-out names for a single port.
            if cfg!(target_os = "macos") && p.port_name.starts_with("/dev/tty.") {
                return None;
            }
            match p.port_type {
                SerialPortType::UsbPort(usb) => Some(Port {
                    path: p.port_name,
                    usb,
                }),
                _ => None,
            }
        })
        .collect();
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    ports.dedup_by(|a, b| a.path == b.path);
    Ok(ports)
}

#[derive(Debug)]
pub enum FlashEvent {
    Identity { chip: String, mac: String },
    Progress { message: String, percent: u8 },
}

fn progress(message: impl Into<String>, percent: u8) -> FlashEvent {
    FlashEvent::Progress {
        message: message.into(),
        percent,
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "Flashing cancelled");
    Ok(())
}

struct Image {
    address: u32,
    data: Vec<u8>,
}

fn load_images(package: &Package, cancel: &AtomicBool) -> Result<Vec<Image>> {
    ensure!(!package.parts.is_empty(), "Package has no firmware images");
    ensure!(
        !(package.application_only && package.erase_all),
        "Cannot erase the whole board with an application-only package"
    );
    // Freeze the exact bytes being written before touching the device. A same-size
    // substitution must not get past the package review or the duplicate guard.
    package
        .parts
        .iter()
        .map(|part| {
            check_cancel(cancel)?;
            let data = read_limited(&part.file, u64::from(part.size))
                .with_context(|| format!("Cannot read {}", part.file.display()))?;
            ensure!(
                !data.is_empty()
                    && data.len() == part.size as usize
                    && format!("{:x}", Sha256::digest(&data)) == part.sha256,
                "Firmware changed after selection. Review the package and select it again."
            );
            Ok(Image {
                address: part.address,
                data,
            })
        })
        .collect()
}

fn validate_target(package: &Package, chip: Chip, capacity: u32) -> Result<()> {
    ensure!(
        matches!(chip, Chip::Esp32 | Chip::Esp32s3),
        "Unsupported target {chip}"
    );
    if let Some(expected) = package.chip.as_deref() {
        ensure!(
            chip.to_string() == expected,
            "Wrong chip. Package requires {expected}, detected {chip}."
        );
    }
    ensure!(
        package.declared_size <= capacity && package.parts.iter().all(|p| p.sector_end <= capacity),
        "Package exceeds detected flash capacity ({capacity} bytes)"
    );
    Ok(())
}

fn check_security(chip: Chip, connection: &mut Connection) -> Result<()> {
    let (encryption, secure) = match chip {
        Chip::Esp32 => (
            chip.read_efuse_le::<u32>(connection, esp32::FLASH_CRYPT_CNT)?,
            chip.read_efuse_le::<u32>(connection, esp32::ABS_DONE_0)?
                | chip.read_efuse_le::<u32>(connection, esp32::ABS_DONE_1)?,
        ),
        Chip::Esp32s3 => (
            chip.read_efuse_le::<u32>(connection, esp32s3::SPI_BOOT_CRYPT_CNT)?,
            chip.read_efuse_le::<u32>(connection, esp32s3::SECURE_BOOT_EN)?,
        ),
        _ => bail!("Unsupported target {chip}"),
    };
    ensure!(
        encryption.count_ones().is_multiple_of(2) && secure == 0,
        "This board has flash encryption or secure boot enabled. Use its provisioning workflow."
    );
    Ok(())
}

// The IDF image ends with a checksum in the last byte of a 16-byte block,
// followed by an optional SHA-256. Merged binaries can contain more data after it.
fn digest_offset(image: &[u8]) -> Result<usize> {
    let invalid = "Invalid ESP bootloader segment table";
    ensure!(image.len() >= 24 && (1..=16).contains(&image[1]), invalid);
    let mut end = 24;
    let mut checksum = 0xef;
    for _ in 0..image[1] {
        let len = u32::from_le_bytes(image.get(end + 4..end + 8).context(invalid)?.try_into()?);
        let start = end + 8;
        end = start.checked_add(len as usize).context(invalid)?;
        ensure!(end < image.len(), invalid);
        for &byte in &image[start..end] {
            checksum ^= byte;
        }
    }
    let offset = (end + 1).next_multiple_of(16);
    ensure!(
        image.get(offset - 1) == Some(&checksum),
        "Bootloader checksum mismatch"
    );
    Ok(offset)
}

// Match the ESP-IDF write-flash options. Only adjust the in-memory copy of a
// bootloader, never an application's header or the user's archived file.
fn apply_flash_settings(
    images: &mut [Image],
    args: &[String],
    chip: Chip,
    capacity: FlashSize,
) -> Result<()> {
    let mut mode = None;
    let mut frequency = None;
    let mut size = None;
    let mut args = args.iter().map(String::as_str);
    while let Some(option) = args.next() {
        if matches!(option, "-z" | "--compress") {
            continue;
        }
        match (option, args.next()) {
            ("--flash-mode", Some("keep")) => mode = None,
            ("--flash-mode", Some("qio")) => mode = Some(FlashMode::Qio),
            ("--flash-mode", Some("qout")) => mode = Some(FlashMode::Qout),
            ("--flash-mode", Some("dio")) => mode = Some(FlashMode::Dio),
            ("--flash-mode", Some("dout")) => mode = Some(FlashMode::Dout),
            ("--flash-freq", Some("keep")) => frequency = None,
            ("--flash-freq", Some("20m")) => frequency = Some(FlashFrequency::_20Mhz),
            ("--flash-freq", Some("26m")) => frequency = Some(FlashFrequency::_26Mhz),
            ("--flash-freq", Some("40m")) => frequency = Some(FlashFrequency::_40Mhz),
            ("--flash-freq", Some("80m")) => frequency = Some(FlashFrequency::_80Mhz),
            ("--flash-size", Some("keep")) => size = None,
            ("--flash-size", Some("detect")) => size = Some(capacity),
            ("--flash-size", Some("1MB")) => size = Some(FlashSize::_1Mb),
            ("--flash-size", Some("2MB")) => size = Some(FlashSize::_2Mb),
            ("--flash-size", Some("4MB")) => size = Some(FlashSize::_4Mb),
            ("--flash-size", Some("8MB")) => size = Some(FlashSize::_8Mb),
            ("--flash-size", Some("16MB")) => size = Some(FlashSize::_16Mb),
            ("--flash-size", Some("32MB")) => size = Some(FlashSize::_32Mb),
            _ => bail!("Unsupported flash option {option}"),
        }
    }
    if let Some(size) = size {
        ensure!(
            size.size() <= capacity.size()
                && images
                    .iter()
                    .all(|i| u64::from(i.address) + i.data.len() as u64 <= u64::from(size.size())),
            "Requested flash size does not match the package or board capacity"
        );
    }
    let Some(boot) = images.iter_mut().find_map(|img| {
        let offset = chip.boot_address().checked_sub(img.address)? as usize;
        img.data.get_mut(offset..).filter(|bytes| !bytes.is_empty())
    }) else {
        return Ok(());
    };
    ensure!(
        boot.len() >= 24
            && boot[0] == 0xe9
            && u16::from_le_bytes([boot[12], boot[13]]) == chip.id(),
        "Invalid bootloader for {chip}"
    );
    let new_mode = mode.map_or(boot[2], |mode| mode as u8);
    let new_frequency = match frequency {
        Some(f) => f.encode_flash_frequency(chip)?,
        None => boot[3] & 0x0f,
    };
    let new_size = match size {
        Some(s) => s.encode_flash_size()?,
        None => boot[3] >> 4,
    };
    ensure!(
        new_size <= capacity.encode_flash_size()?,
        "Bootloader requires more flash memory than this board provides"
    );
    let config = (new_size << 4) | new_frequency;
    let offset = digest_offset(boot)?;
    ensure!(
        offset <= boot.len() && boot[23] <= 1,
        "Malformed bootloader checksum"
    );
    if boot[23] == 1 {
        let digest = boot
            .get(offset..offset + 32)
            .context("Missing bootloader SHA-256")?;
        ensure!(
            digest == &Sha256::digest(&boot[..offset])[..],
            "Bootloader SHA-256 mismatch"
        );
    }
    if (new_mode, config) != (boot[2], boot[3]) {
        boot[2] = new_mode;
        boot[3] = config;
        if boot[23] == 1 {
            let digest = Sha256::digest(&boot[..offset]);
            boot[offset..offset + 32].copy_from_slice(&digest);
        }
    }
    Ok(())
}

const SYNC_BAUD: u32 = 115_200;
const BOOT_HELP: &str = "Bootloader connection failed. Hold BOOT, tap EN/RESET, release BOOT, then retry in manual bootloader mode.";

fn connect(port: &Port, before: ResetBeforeOperation, skip: bool) -> Result<Flasher> {
    let serial = port.open(SYNC_BAUD, Duration::from_secs(3))?;
    let connection = Connection::new(
        serial,
        port.usb.clone(),
        // Keep the stub alive until every block has been verified.
        ResetAfterOperation::NoResetNoStub,
        before,
        SYNC_BAUD,
    );
    // Load the RAM stub and always verify the MD5 of written data.
    Ok(Flasher::connect(connection, true, true, skip, None, None)?)
}

fn bootloader(
    port: &Port,
    before: ResetBeforeOperation,
    skip: bool,
    cancel: &AtomicBool,
    report: &dyn Fn(FlashEvent),
) -> Result<Flasher> {
    // espflash already retries sync on the same handle. A native USB reset
    // can also cause re-enumeration. Only retry an unambiguous original board.
    match connect(port, before, skip) {
        Ok(flasher) => Ok(flasher),
        Err(original)
            if port.native_usb()
                && port.serial().is_some()
                && before != ResetBeforeOperation::NoReset =>
        {
            report(progress("Waiting for USB bootloader", 2));
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                check_cancel(cancel)?;
                let mut matches = ports()?.into_iter().filter(|p| port.same_board(p));
                if let Some(candidate) = matches.next() {
                    ensure!(
                        matches.next().is_none(),
                        "Multiple connected boards share a USB serial number"
                    );
                    return connect(&candidate, ResetBeforeOperation::NoReset, skip)
                        .context(BOOT_HELP);
                }
                thread::sleep(Duration::from_millis(150));
            }
            Err(original).context(BOOT_HELP)
        }
        Err(error) => Err(error).context(BOOT_HELP),
    }
}

pub fn flash(
    package: &Package,
    port: &Port,
    manual_boot: bool,
    cancel: &AtomicBool,
    skip: &AtomicBool,
    report: impl Fn(FlashEvent),
) -> Result<()> {
    check_cancel(cancel)?;
    report(progress("Checking firmware files", 0));
    let mut images = load_images(package, cancel)?;
    let before = match package.before.as_str() {
        _ if manual_boot => ResetBeforeOperation::NoReset,
        "no-reset" => ResetBeforeOperation::NoReset,
        "usb-reset" => ResetBeforeOperation::UsbReset,
        "default-reset" => ResetBeforeOperation::DefaultReset,
        _ => bail!("Unsupported bootloader reset mode"),
    };
    let after = match package.after.as_str() {
        "hard-reset" => ResetAfterOperation::HardReset,
        "no-reset" => ResetAfterOperation::NoReset,
        "no-reset-stub" => ResetAfterOperation::NoResetNoStub,
        _ => bail!("Unsupported post-flash reset mode"),
    };
    report(progress("Connecting to bootloader", 1));
    check_cancel(cancel)?;
    let mut flasher = bootloader(port, before, package.skip_flashed, cancel, &report)?;
    check_cancel(cancel)?;
    ensure!(
        !flasher.secure_download_mode(),
        "Secure download mode requires a compatible provisioning workflow"
    );
    let chip = flasher.chip();
    let info = flasher
        .device_info()
        .context("Could not read board identity and capacity")?;
    let mac = port.verify_mac(
        info.mac_address
            .as_deref()
            .context("Missing bootloader MAC address")?,
    )?;
    // Synchronous callback lets the coordinator veto duplicate MACs before any erase.
    report(FlashEvent::Identity {
        chip: chip.to_string(),
        mac,
    });
    if skip.load(Ordering::Acquire) {
        // Re-enter the existing application after a history skip. Never send
        // a reset on an active duplicate or after an interrupted write.
        if after == ResetAfterOperation::HardReset {
            flasher
                .connection()
                .reset()
                .context("Already flashed. Press EN/RESET to run.")?;
        }
        return Ok(());
    }
    check_cancel(cancel)?;
    validate_target(package, chip, info.flash_size.size())?;
    check_security(chip, flasher.connection()).context("Checking flash protection")?;
    apply_flash_settings(
        &mut images,
        &package.extra_esptool_args,
        chip,
        info.flash_size,
    )?;

    if !port.native_usb() && package.baud_rate != SYNC_BAUD {
        flasher
            .change_baud(package.baud_rate)
            .context("Could not switch to the selected baud rate")?;
    }
    program(&mut flasher, &images, package.erase_all, cancel, &report)?;
    // Restore the requested final reset mode on the same handle, with no new
    // handshake. A failed reset is not a failed flash and should never retry it.
    let message = match after {
        ResetAfterOperation::NoResetNoStub => "Verified. Board left in the flasher stub.",
        _ => {
            let serial = flasher.into_connection().into_serial();
            let mut connection =
                Connection::new(serial, port.usb.clone(), after, before, SYNC_BAUD);
            match connection.reset_after(true, chip) {
                Err(_) => "Verified. Automatic reset failed. Press EN/RESET to restart.",
                Ok(()) if after == ResetAfterOperation::NoReset => {
                    "Verified. Board left in the bootloader."
                }
                Ok(()) if port.native_usb() => {
                    "Flash verified. If the app does not start, press EN/RESET."
                }
                Ok(()) => "Flash verified. Board reset requested.",
            }
        }
    };
    report(progress(message, 100));
    Ok(())
}

trait Writer {
    fn erase(&mut self) -> Result<()>;
    fn write_verified(
        &mut self,
        address: u32,
        data: &[u8],
        callbacks: &mut dyn ProgressCallbacks,
    ) -> Result<()>;
}

impl Writer for Flasher {
    fn erase(&mut self) -> Result<()> {
        Ok(self.erase_flash()?)
    }

    fn write_verified(
        &mut self,
        address: u32,
        data: &[u8],
        callbacks: &mut dyn ProgressCallbacks,
    ) -> Result<()> {
        Ok(self.write_bin_to_flash(address, data, callbacks)?)
    }
}

// espflash has no abort callback. Finish and verify each sector-aligned batch
// before honoring cancellation, leaving no partial transaction on the wire.
const WRITE_BATCH: usize = 64 * 1024;
fn program(
    writer: &mut impl Writer,
    images: &[Image],
    erase_all: bool,
    cancel: &AtomicBool,
    report: &dyn Fn(FlashEvent),
) -> Result<()> {
    check_cancel(cancel)?;
    if erase_all {
        report(progress("Erasing board flash", 4));
        check_cancel(cancel)?;
        writer.erase().context("Could not erase flash")?;
    }
    let mut callbacks = WriteProgress {
        report,
        total: images.iter().map(|image| image.data.len()).sum(),
        completed: 0,
        length: 0,
        blocks: 1,
        last: 0,
    };
    for image in images {
        for (i, data) in image.data.chunks(WRITE_BATCH).enumerate() {
            check_cancel(cancel)?;
            let address = image.address + (i * WRITE_BATCH) as u32;
            callbacks.length = data.len();
            writer
                .write_verified(address, data, &mut callbacks)
                .with_context(|| format!("Write or verification failed at {address:#x}"))?;
            callbacks.completed += data.len();
        }
    }
    check_cancel(cancel)
}

struct WriteProgress<'a> {
    report: &'a dyn Fn(FlashEvent),
    total: usize,
    completed: usize,
    length: usize,
    blocks: usize,
    last: u8,
}

impl WriteProgress<'_> {
    fn emit(&mut self, message: &'static str, offset: usize) {
        let done = (self.completed + offset) as u64;
        let percent = 5 + (done * 94 / self.total.max(1) as u64) as u8;
        if percent > self.last {
            self.last = percent;
            (self.report)(progress(message, percent));
        }
    }
}

impl ProgressCallbacks for WriteProgress<'_> {
    fn init(&mut self, _address: u32, total: usize) {
        self.blocks = total.max(1);
        self.emit("Writing firmware", 0);
    }

    fn update(&mut self, current: usize) {
        self.emit("Writing firmware", self.length * current / self.blocks);
    }

    fn verifying(&mut self) {
        if self.last == 99 {
            (self.report)(progress("Verifying firmware", 99));
        }
    }

    fn finish(&mut self, skipped: bool) {
        if skipped {
            self.emit("Verified matching data, skipping write", self.length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware;
    use std::{cell::RefCell, fs};

    fn port() -> Port {
        Port {
            path: "USB1".into(),
            usb: UsbPortInfo {
                vid: 0x303a,
                pid: 0x1001,
                serial_number: Some("aa:bb:cc:dd:ee:ff".into()),
                manufacturer: None,
                product: None,
            },
        }
    }

    #[test]
    fn checks_usb_identity_even_when_port_is_reused() {
        let original = port();
        let mut other = port();
        other.path = "USB2".into();
        assert!(original.same_board(&other));
        assert!(original.check_attached(&[other]).is_err());
        let mut replacement = port();
        replacement.usb.serial_number = None;
        assert!(!original.same_board(&replacement));
        assert!(original.check_attached(&[replacement.clone()]).is_err());
        let mut anonymous = replacement.clone();
        assert!(anonymous.same_board(&replacement));
        anonymous.path = "USB2".into();
        assert!(!anonymous.same_board(&replacement));
        assert!(original.auto_supported());
        replacement.usb.pid = 0x1234;
        assert!(!replacement.auto_supported());
        replacement.usb.vid = 0x10c4;
        replacement.usb.pid = 0xea60;
        assert!(replacement.auto_supported());
    }

    #[test]
    fn compares_native_usb_identity_with_actual_chip_mac() {
        let mut p = port();
        assert_eq!(p.verify_mac("AABBCCDDEEFF").unwrap(), "AA:BB:CC:DD:EE:FF");
        assert!(p.verify_mac("AA:BB:CC:DD:EE:00").is_err());
        // The serial belongs to the adapter for UART bridges.
        p.usb.vid = 0x0403;
        assert!(p.verify_mac("AA:BB:CC:DD:EE:00").is_ok());
        assert!(p.verify_mac("bad identifier").is_err());
        assert!(p.verify_mac("00:00:00:00:00:00").is_err());
    }

    #[test]
    fn validates_contents_target_and_erase_override_before_opening_usb() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join(firmware::MANIFEST);
        let binary = root.path().join("app.bin");
        fs::write(&binary, b"original").unwrap();
        fs::write(
            &manifest,
            r#"{"chip":"esp32s3","application_only":true,"parts":[["0x10000","app.bin"]]}"#,
        )
        .unwrap();
        let mut package = firmware::load(&manifest).unwrap();
        assert!(validate_target(&package, Chip::Esp32s3, 0x200000).is_ok());
        assert!(validate_target(&package, Chip::Esp32, 0x200000).is_err());
        assert!(validate_target(&package, Chip::Esp32s3, 0x10000).is_err());
        let cancel = AtomicBool::new(false);
        assert!(load_images(&package, &cancel).is_ok());
        package.erase_all = true;
        assert!(load_images(&package, &cancel).is_err());
        package.erase_all = false;
        fs::write(&binary, b"replaced").unwrap();
        assert!(load_images(&package, &cancel).is_err());
    }

    #[test]
    fn merged_image_updates_only_bootloader_configuration_and_digest() {
        let mut bytes = vec![0xff; 0x8000];
        let boot = &mut bytes[0x1000..];
        boot[..48].fill(0);
        boot[..4].copy_from_slice(&[0xe9, 1, 0, 0x20]);
        boot[23] = 1;
        boot[28] = 4;
        boot[47] = 0xef;
        let digest = Sha256::digest(&boot[..48]);
        boot[48..80].copy_from_slice(&digest);
        let mut images = [Image {
            address: 0,
            data: bytes,
        }];
        let args = [
            "-z",
            "--flash-mode",
            "dio",
            "--flash-size",
            "detect",
            "--flash-freq",
            "80m",
        ]
        .map(String::from);
        apply_flash_settings(&mut images, &args, Chip::Esp32, FlashSize::_8Mb).unwrap();
        let changed = &images[0].data;
        assert!(changed[..0x1000].iter().all(|&b| b == 0xff));
        let boot = &changed[0x1000..];
        assert_eq!(&boot[..4], &[0xe9, 1, 2, 0x3f]);
        assert_eq!(&boot[48..80], &Sha256::digest(&boot[..48])[..]);
        assert!(boot[80..].iter().all(|&b| b == 0xff));
        images[0].data[0x1024] = 1;
        assert!(apply_flash_settings(&mut images, &args, Chip::Esp32, FlashSize::_8Mb).is_err());
        images[0].data[0x101c..0x1020].fill(0xff);
        assert!(apply_flash_settings(&mut images, &args, Chip::Esp32, FlashSize::_8Mb).is_err());
    }

    #[derive(Default)]
    struct Device {
        erases: usize,
        writes: Vec<(u32, usize)>,
        fail: bool,
    }

    impl Writer for Device {
        fn erase(&mut self) -> Result<()> {
            self.erases += 1;
            Ok(())
        }

        fn write_verified(
            &mut self,
            address: u32,
            data: &[u8],
            cb: &mut dyn ProgressCallbacks,
        ) -> Result<()> {
            self.writes.push((address, data.len()));
            cb.init(address, 1);
            cb.update(1);
            cb.verifying();
            ensure!(!self.fail, "MD5 mismatch");
            cb.finish(false);
            Ok(())
        }
    }

    fn images() -> [Image; 1] {
        [Image {
            address: 0x10000,
            data: vec![1; WRITE_BATCH + 13],
        }]
    }

    #[test]
    fn cancels_before_erase_and_at_verified_sector_boundaries() {
        let mut device = Device::default();
        let cancel = AtomicBool::new(true);
        assert!(program(&mut device, &images(), true, &cancel, &|_| {}).is_err());
        assert_eq!(device.erases, 0);
        assert!(device.writes.is_empty());
        cancel.store(false, Ordering::Release);
        let result = program(&mut device, &images(), false, &cancel, &|_| {
            cancel.store(true, Ordering::Release);
        });
        assert!(result.is_err());
        assert_eq!(device.writes, [(0x10000, WRITE_BATCH)]);
    }

    #[test]
    fn never_retries_verification_failure_or_writes_later_regions() {
        let mut device = Device {
            fail: true,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let error = program(&mut device, &images(), true, &cancel, &|_| {}).unwrap_err();
        assert!(format!("{error:#}").contains("MD5 mismatch"));
        assert_eq!(device.erases, 1);
        assert_eq!(device.writes, [(0x10000, WRITE_BATCH)]);
    }

    #[test]
    fn reports_monotonic_progress_and_reserves_completion_for_reset() {
        let mut device = Device::default();
        let values = RefCell::new(Vec::new());
        program(
            &mut device,
            &images(),
            true,
            &AtomicBool::new(false),
            &|event| {
                if let FlashEvent::Progress { percent, .. } = event {
                    values.borrow_mut().push(percent);
                }
            },
        )
        .unwrap();
        assert_eq!(device.erases, 1);
        assert_eq!(device.writes, [(0x10000, WRITE_BATCH), (0x20000, 13)]);
        let values = values.into_inner();
        assert!(values.is_sorted());
        assert_eq!(values.last(), Some(&99));
    }
}
