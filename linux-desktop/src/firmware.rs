use anyhow::{Context, Result, bail, ensure};
use espflash::target::Chip;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;
use zip::ZipArchive;

const MANIFEST: &str = "devicebreeder-package.json";
const MAX_FLASH: u32 = 64 * 1024 * 1024;
const MAX_ZIP_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Family {
    Esp32,
    Esp32s3,
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Self::Esp32 => "ESP32",
            Self::Esp32s3 => "ESP32-S3",
        }
    }

    pub fn chip(self) -> Chip {
        match self {
            Self::Esp32 => Chip::Esp32,
            Self::Esp32s3 => Chip::Esp32s3,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub id: Uuid,
    pub folder: String,
    pub name: String,
    pub version: String,
    pub family: Family,
    pub images: usize,
}

impl Saved {
    pub fn title(&self) -> String {
        if self.version.is_empty() {
            return self.name.clone();
        }
        format!("{} {}", self.name, self.version)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Library {
    pub selected: Option<Uuid>,
    pub packages: Vec<Saved>,
}

impl Library {
    pub fn active(&self) -> Option<&Saved> {
        self.packages
            .iter()
            .find(|item| Some(item.id) == self.selected)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub time: i64,
    pub chip: Option<String>,
    pub mac: Option<String>,
    pub package: String,
    pub port: String,
    pub completed: bool,
    pub detail: String,
}

pub fn mac_key(mac: &str) -> Option<String> {
    let key: String = mac
        .trim()
        .chars()
        .filter(|&character| character != ':' && character != '-')
        .map(|character| character.to_ascii_uppercase())
        .collect();
    (key.len() == 12
        && key.bytes().all(|byte| byte.is_ascii_hexdigit())
        && key != "000000000000"
        && key != "FFFFFFFFFFFF")
        .then_some(key)
}

pub fn has_completed_flash(history: &[Record], mac: Option<&str>) -> bool {
    let Some(key) = mac.and_then(mac_key) else {
        return false;
    };
    history.iter().any(|entry| {
        entry.completed && entry.mac.as_deref().and_then(mac_key).as_ref() == Some(&key)
    })
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open() -> Result<Self> {
        let root =
            dirs::data_local_dir().context("Could not find your Linux user data directory")?;
        let root = root.join("devicebreeder-desktop");
        fs::create_dir_all(root.join("firmware"))?;
        Ok(Self { root })
    }

    pub fn library(&self) -> Result<Library> {
        read_json(&self.root.join("library.json"))
    }

    pub fn history(&self) -> Result<Vec<Record>> {
        read_json(&self.root.join("history.json"))
    }

    pub fn save_record(&self, record: Record) -> Result<Vec<Record>> {
        let mut history = self.history()?;
        history.insert(0, record);
        write_json(&self.root.join("history.json"), &history)?;
        Ok(history)
    }

    pub fn clear_history(&self) -> Result<()> {
        write_json(&self.root.join("history.json"), &Vec::<Record>::new())
    }

    pub fn import(
        &self,
        source: &Path,
        mut library: Library,
        family: Option<Family>,
    ) -> Result<Library> {
        let id = Uuid::new_v4();
        let root = self.root.join("firmware");
        let staging = root.join(format!(".import-{id}"));
        let scratch = root.join(format!(".extract-{id}"));
        let destination = root.join(id.to_string());
        let result = (|| {
            fs::create_dir(&staging)?;
            let folder = if source.is_dir() {
                let name = source.file_name().context("Choose a firmware folder")?;
                ensure!(
                    source.join(MANIFEST).is_file(),
                    "Missing {MANIFEST} in the selected folder"
                );
                let folder = name.to_string_lossy().into_owned();
                copy_tree(source, &staging.join(&folder), 0)?;
                folder
            } else {
                let package_root = extract_zip(source, &scratch)?;
                let name = if package_root == scratch {
                    source.file_stem()
                } else {
                    package_root.file_name()
                };
                let folder = name
                    .filter(|name| !name.is_empty() && *name != "." && *name != "..")
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "firmware".into());
                fs::rename(package_root, staging.join(&folder))?;
                folder
            };
            let package = Package::read(&staging.join(&folder), family)?;
            let family = package.family.ok_or(ChooseChip)?;
            let saved = Saved {
                id,
                folder,
                name: package.name,
                version: package.version,
                family,
                images: package.parts.len(),
            };
            fs::rename(&staging, &destination)?;
            library.selected = Some(id);
            library.packages.insert(0, saved);
            self.save_library(&library)?;
            Ok(library)
        })();
        let _ = fs::remove_dir_all(scratch);
        if result.is_err() {
            let _ = fs::remove_dir_all(staging);
            let _ = fs::remove_dir_all(destination);
        }
        result
    }

    pub fn select(&self, mut library: Library, id: Uuid) -> Result<Library> {
        ensure!(
            library.packages.iter().any(|item| item.id == id),
            "Firmware no longer exists"
        );
        library.selected = Some(id);
        self.save_library(&library)?;
        Ok(library)
    }

    pub fn remove(&self, mut library: Library, id: Uuid) -> Result<Library> {
        let index = library
            .packages
            .iter()
            .position(|item| item.id == id)
            .context("Firmware no longer exists")?;
        library.packages.remove(index);
        if library.selected == Some(id) {
            library.selected = None;
        }
        self.save_library(&library)?;
        let folder = self.root.join("firmware").join(id.to_string());
        if let Err(error) = fs::remove_dir_all(&folder)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Could not remove {}: {error}", folder.display());
        }
        Ok(library)
    }

    pub fn package(&self, saved: &Saved) -> Result<Package> {
        let root = self.root.join("firmware").join(saved.id.to_string());
        ensure!(
            Path::new(&saved.folder).components().count() == 1
                && matches!(
                    Path::new(&saved.folder).components().next(),
                    Some(Component::Normal(_))
                ),
            "Invalid saved firmware folder"
        );
        Package::read(&root.join(&saved.folder), Some(saved.family))
    }

    fn save_library(&self, library: &Library) -> Result<()> {
        write_json(&self.root.join("library.json"), library)
    }
}

#[derive(Debug)]
pub struct ChooseChip;

impl std::fmt::Display for ChooseChip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Choose the target chip")
    }
}

impl std::error::Error for ChooseChip {}

pub struct Package {
    pub name: String,
    pub version: String,
    pub family: Option<Family>,
    pub baud: u32,
    pub reset_before: bool,
    pub reset_after: bool,
    pub declared_size: u32,
    pub parts: Vec<Part>,
}

pub struct Part {
    pub address: u32,
    pub file: PathBuf,
    pub size: u32,
    pub sector_end: u32,
}

impl Package {
    fn read(root: &Path, selected: Option<Family>) -> Result<Self> {
        let manifest = resolve(root, MANIFEST)?;
        ensure!(
            manifest.metadata()?.len() <= 1024 * 1024,
            "Firmware manifest is too large"
        );
        let raw: Value =
            serde_json::from_reader(File::open(&manifest)?).context("Invalid firmware manifest")?;
        ensure!(raw.is_object(), "Invalid firmware manifest");
        validate_options(&raw)?;
        let field = |keys: &[&str]| lookup(&raw, keys);
        let merged = field(&["merged_file", "merged"]);
        let mut parts = match merged {
            Some(value @ Value::Object(_)) => vec![parse_part(root, value)?],
            Some(_) => bail!("Invalid merged firmware entry"),
            None => match field(&["parts", "images", "flash_files", "flash_images", "segments"]) {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| parse_part(root, item))
                    .collect::<Result<_>>()?,
                Some(Value::Object(items)) => items
                    .iter()
                    .map(|(addr, file)| make_part(root, &Value::String(addr.clone()), file))
                    .collect::<Result<_>>()?,
                _ => bail!("The manifest needs at least one flash part"),
            },
        };
        ensure!(
            !parts.is_empty(),
            "The manifest needs at least one flash part"
        );
        parts.sort_by_key(|part| part.address);
        let mut family = field(&["chip"])
            .map(parse_family)
            .transpose()?
            .flatten()
            .or(selected);
        let mut end = 0;
        for part in &parts {
            ensure!(
                part.address / 4096 * 4096 >= end,
                "Images share a flash erase sector at {:#X}",
                part.address
            );
            end = part.sector_end;
            if let Some(image) = image_family(part, merged.is_some())? {
                ensure!(
                    family.is_none_or(|known| known == image),
                    "Image chip mismatch in {}",
                    part.file.display()
                );
                family = Some(image);
            }
        }
        let declared_size = field(&["flashSize", "flash_size"])
            .map(capacity)
            .transpose()?
            .unwrap_or(0);
        ensure!(
            declared_size == 0 || end <= declared_size,
            "An image exceeds the declared flash size"
        );
        let baud = field(&["baud_rate", "baud"])
            .map(number)
            .transpose()?
            .unwrap_or(921600);
        ensure!(
            (115200..=3000000).contains(&baud),
            "Unsupported flash baud rate"
        );
        let name = raw["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                root.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Firmware")
            });
        let version = raw["version"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| raw["version"].as_number().map(ToString::to_string))
            .unwrap_or_default();
        Ok(Self {
            name: name.to_owned(),
            version,
            family,
            baud,
            declared_size,
            parts,
            reset_before: reset_option(
                field(&["before", "reset_before"]),
                &["default-reset", "usb-reset"],
            )?,
            reset_after: reset_option(field(&["after", "reset_after"]), &["hard-reset"])?,
        })
    }
}

fn lookup<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|key| value.get(key))
        .find(|value| !value.is_null())
}

fn number(value: &Value) -> Result<u32> {
    if let Some(value) = value.as_u64() {
        return Ok(value.try_into()?);
    }
    let value = value
        .as_str()
        .context("Expected a flash address or integer")?
        .trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        return Ok(u32::from_str_radix(hex, 16)?);
    }
    Ok(value.parse()?)
}

fn capacity(value: &Value) -> Result<u32> {
    if let Some(text) = value.as_str() {
        let text = text.to_ascii_lowercase().replace(' ', "");
        if matches!(text.as_str(), "keep" | "detect") {
            return Ok(0);
        }
        for (suffix, scale) in [("mb", 1024 * 1024), ("kb", 1024)] {
            if let Some(size) = text.strip_suffix(suffix) {
                let size: u32 = size.parse()?;
                return size
                    .checked_mul(scale)
                    .filter(|size| (1..=MAX_FLASH).contains(size))
                    .context("Invalid declared flash size");
            }
        }
    }
    let size = number(value)?;
    ensure!(
        (1..=MAX_FLASH).contains(&size),
        "Invalid declared flash size"
    );
    Ok(size)
}

fn parse_family(value: &Value) -> Result<Option<Family>> {
    let name = value
        .as_str()
        .context("Invalid chip name")?
        .split('(')
        .next()
        .unwrap_or_default();
    let name: String = name
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_'))
        .collect();
    match name.as_str() {
        "" | "auto" => Ok(None),
        "esp32" => Ok(Some(Family::Esp32)),
        "esp32s3" => Ok(Some(Family::Esp32s3)),
        _ => bail!("Unsupported target chip {name}"),
    }
}

fn parse_part(root: &Path, value: &Value) -> Result<Part> {
    if let Some(items) = value.as_array()
        && let [address, file] = items.as_slice()
    {
        return make_part(root, address, file);
    }
    let address =
        lookup(value, &["address", "offset"]).context("A flash part is missing its address")?;
    let file = lookup(value, &["file", "path", "image"])
        .context("A flash part is missing its filename")?;
    make_part(root, address, file)
}

fn make_part(root: &Path, address: &Value, file: &Value) -> Result<Part> {
    let address = number(address)?;
    let file = resolve(root, file.as_str().context("Invalid flash filename")?)?;
    let size = u32::try_from(file.metadata()?.len())?;
    let end = address
        .checked_add(size)
        .context("Invalid flash address or size")?;
    ensure!(
        size > 0 && end <= MAX_FLASH && address.is_multiple_of(4096),
        "Invalid size or non-sector-aligned flash address for {}",
        file.display()
    );
    Ok(Part {
        address,
        file,
        size,
        sector_end: end.next_multiple_of(4096),
    })
}

fn image_family(part: &Part, merged: bool) -> Result<Option<Family>> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(&part.file)?;
    if part.size < 24 {
        return Ok(None);
    }
    let mut header = [0; 24];
    file.read_exact(&mut header)?;
    if merged && part.address == 0 && header[0] == 0xff && part.size >= 0x1000 + 24 {
        file.seek(SeekFrom::Start(0x1000))?;
        file.read_exact(&mut header)?;
    }
    if header[0] != 0xe9 || !(1..=16).contains(&header[1]) {
        return Ok(None);
    }
    match u16::from_le_bytes([header[12], header[13]]) {
        0 => Ok(Some(Family::Esp32)),
        9 => Ok(Some(Family::Esp32s3)),
        id => bail!("Unsupported image chip ID {id} in {}", part.file.display()),
    }
}

fn validate_options(raw: &Value) -> Result<()> {
    for key in [
        "erase_all",
        "erase",
        "encrypt",
        "force",
        "skip_flashed",
        "skip",
    ] {
        if let Some(value) = lookup(raw, &[key]) {
            ensure!(value == false, "Unsupported manifest option {key}");
        }
    }
    for key in ["flash_mode", "flash_freq", "flashMode", "flashFreq"] {
        if let Some(value) = lookup(raw, &[key]) {
            ensure!(
                value
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case("keep")),
                "Use an image with the intended flash settings ({key})"
            );
        }
    }
    if let Some(options) = lookup(raw, &["extra_esptool_args", "extra_args"]) {
        let mut args = options
            .as_array()
            .context("Invalid esptool options")?
            .iter();
        while let Some(option) = args.next() {
            let name = option.as_str().context("Invalid esptool option")?;
            if matches!(name, "--flash-size" | "--flash-mode" | "--flash-freq")
                && args.next().and_then(Value::as_str) == Some("keep")
            {
                continue;
            }
            bail!("Unsupported esptool option {name}");
        }
    }
    Ok(())
}

fn reset_option(value: Option<&Value>, reset: &[&str]) -> Result<bool> {
    let Some(value) = value else { return Ok(true) };
    let value = value
        .as_str()
        .context("Invalid reset option")?
        .replace('_', "-");
    if reset.contains(&value.as_str()) {
        return Ok(true);
    }
    ensure!(value == "no-reset", "Unsupported reset option {value}");
    Ok(false)
}

fn resolve(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(
        !relative.is_empty()
            && !relative.contains(['\\', ':'])
            && relative
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")),
        "Invalid package path {relative}"
    );
    let file = root
        .join(relative)
        .canonicalize()
        .with_context(|| format!("Missing package file {relative}"))?;
    ensure!(
        file.starts_with(root.canonicalize()?) && file.is_file(),
        "Invalid package path {relative}"
    );
    Ok(file)
}

fn copy_tree(source: &Path, target: &Path, depth: usize) -> Result<()> {
    ensure!(depth <= 64, "Firmware folder is nested too deeply");
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let file = target.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &file, depth + 1)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &file)?;
            File::open(file)?.sync_all()?;
        } else {
            bail!(
                "Unsupported file in package folder: {}",
                entry.path().display()
            );
        }
    }
    Ok(())
}

fn extract_zip(source: &Path, scratch: &Path) -> Result<PathBuf> {
    let metadata = fs::metadata(source)?;
    ensure!(metadata.is_file(), "Choose a firmware ZIP file");
    ensure!(
        metadata.len() <= MAX_ZIP_BYTES,
        "The firmware ZIP exceeds 256 MiB"
    );
    let mut archive =
        ZipArchive::new(File::open(source)?).context("Could not open the firmware ZIP")?;
    ensure!(
        !archive.has_duplicate_names(),
        "The firmware ZIP contains duplicate entries"
    );
    ensure!(
        archive.len() <= MAX_ZIP_ENTRIES,
        "The firmware ZIP contains too many entries"
    );
    fs::create_dir(scratch)?;
    let mut package_root = None;
    let mut remaining = MAX_ZIP_BYTES;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        ensure!(
            !entry.is_symlink(),
            "The firmware ZIP contains a symbolic link"
        );
        let target = {
            let name = entry.name()?;
            let path = name.strip_suffix('/').unwrap_or(&name);
            ensure!(
                !path.contains(['\\', ':', '\0'])
                    && path.split('/').count() <= 64
                    && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
                "The firmware ZIP contains an invalid path"
            );
            scratch.join(path)
        };
        if entry.is_dir() {
            ensure!(entry.size() == 0, "Invalid directory in firmware ZIP");
            fs::create_dir_all(target)?;
            continue;
        }
        ensure!(
            entry.size() <= remaining,
            "The firmware ZIP exceeds 256 MiB"
        );
        let parent = target.parent().context("Invalid file in firmware ZIP")?;
        fs::create_dir_all(parent)?;
        let mut output = File::create_new(&target)?;
        let written = io::copy(&mut (&mut entry).take(remaining + 1), &mut output)?;
        ensure!(written <= remaining, "The firmware ZIP exceeds 256 MiB");
        ensure!(
            written == entry.size(),
            "The firmware ZIP contains a damaged file"
        );
        remaining -= written;
        output.sync_all()?;
        if target.file_name().is_some_and(|name| name == MANIFEST) {
            ensure!(
                package_root.is_none(),
                "The ZIP contains more than one firmware package"
            );
            package_root = Some(parent.to_owned());
        }
    }
    package_root.with_context(|| format!("Missing {MANIFEST} in the ZIP"))
}

fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file)
            .with_context(|| format!("Could not read {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let next = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut file = File::create_new(&next)?;
        serde_json::to_writer(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&next, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(next);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_usb_retries_failures_and_only_skips_completed_boards() -> Result<()> {
        use crate::usb::{FlashEvent, Port, flash};
        use std::time::Duration;

        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root)?;
        let store = Store { root: root.clone() };
        let old = Record {
            time: 0,
            chip: Some("ESP32-S3".into()),
            mac: Some("90:DA:72:00:00:01".into()),
            package: "Previous package".into(),
            port: "/dev/ttyACM0".into(),
            completed: false,
            detail: "Failed verification".into(),
        };
        store.save_record(old.clone())?;
        let port = Port {
            path: "/dev/does-not-exist".into(),
            usb: serialport::UsbPortInfo {
                vid: 0x303a,
                pid: 0x1001,
                serial_number: Some("90-da-72-00-00-01".into()),
                manufacturer: None,
                product: None,
            },
        };
        let saved = Saved {
            id: Uuid::new_v4(),
            folder: "package".into(),
            name: "Different package".into(),
            version: String::new(),
            family: Family::Esp32s3,
            images: 1,
        };
        let events = flash(store.clone(), saved.clone(), port.clone(), false);
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2))?,
            FlashEvent::Progress(..)
        ));
        // The missing test package must reach validation, not be skipped by MAC.
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2))?,
            FlashEvent::Done(entry, Ok(_)) if !entry.completed && entry.package == saved.title()
        ));
        assert_eq!(store.history()?.len(), 2);
        store.save_record(Record {
            completed: true,
            detail: "Verified".into(),
            ..old.clone()
        })?;
        store.save_record(old)?;
        let history = store.history()?;
        assert!(has_completed_flash(&history, Some("90da72000001")));
        assert!(!has_completed_flash(&history, Some("90da72000002")));
        assert!(!has_completed_flash(&history, None));
        let events = flash(store.clone(), saved.clone(), port.clone(), false);
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2))?,
            FlashEvent::Progress(..)
        ));
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2))?,
            FlashEvent::Skipped
        ));
        assert_eq!(store.history()?.len(), 4);

        store.clear_history()?;
        assert!(Store { root: root.clone() }.history()?.is_empty());
        let events = flash(store.clone(), saved, port, false);
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(2))?,
            FlashEvent::Progress(..)
        ));
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(2))?, FlashEvent::Done(entry, Ok(_))
            if !entry.completed)
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn saves_nested_copies_and_removes_only_the_selected_entry() -> Result<()> {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let store = Store {
            root: root.join("data"),
        };
        fs::create_dir_all(store.root.join("firmware"))?;
        let source = root.join("example");
        fs::create_dir_all(source.join("images"))?;
        let mut image = [0; 32];
        image[0] = 0xe9;
        image[1] = 1;
        image[12] = 9;
        fs::write(source.join("images/app.bin"), image)?;
        fs::write(source.join("extra.txt"), "copied")?;
        fs::write(
            source.join(MANIFEST),
            r#"{"chip":"ESP32-S3 (QFN56)","images":[{"address":"0x10000","file":"images/app.bin"}]}"#,
        )?;
        assert_eq!(Package::read(&source, None)?.baud, 921600);
        let mut manifest: Value = serde_json::from_slice(&fs::read(source.join(MANIFEST))?)?;
        manifest["baud_rate"] = 115200.into();
        write_json(&source.join(MANIFEST), &manifest)?;
        let first = store.import(&source, store.library()?, None)?;
        let first_id = first.selected.unwrap();
        let second = store.import(&source, first, None)?;
        let second_id = second.packages[0].id;
        assert_eq!(second.selected, Some(second_id));
        assert_eq!(store.library()?.selected, Some(second_id));
        assert_eq!(second.packages.len(), 2);
        let last = store.remove(second, first_id)?;
        assert_eq!(last.selected, Some(second_id));
        assert!(
            !store
                .root
                .join("firmware")
                .join(first_id.to_string())
                .exists()
        );
        assert!(source.join("images/app.bin").is_file());
        fs::remove_dir_all(source)?;
        let saved = &store.library()?.packages[0];
        let package = store.package(saved)?;
        assert_eq!(package.family, Some(Family::Esp32s3));
        assert_eq!(package.baud, 115200);
        assert_eq!(fs::read(&package.parts[0].file)?, image);
        assert_eq!(
            fs::read_to_string(
                store
                    .root
                    .join("firmware")
                    .join(saved.id.to_string())
                    .join(&saved.folder)
                    .join("extra.txt")
            )?,
            "copied"
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn imports_root_and_wrapped_zips_and_rejects_traversal_without_changing_library() -> Result<()>
    {
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let store = Store {
            root: root.join("data"),
        };
        let firmware = store.root.join("firmware");
        fs::create_dir_all(&firmware)?;
        let archive = root.join("download.ZIP");
        let mut image = [0; 32];
        image[0] = 0xe9;
        image[1] = 1;
        image[12] = 9;
        let mut library = store.library()?;
        for prefix in ["", "wrapper/", "../"] {
            let mut zip = ZipWriter::new(File::create(&archive)?);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file(format!("{prefix}{MANIFEST}"), options)?;
            zip.write_all(br#"{"chip":"esp32s3","parts":[[65536,"images/app.bin"]]}"#)?;
            zip.start_file(format!("{prefix}images/app.bin"), options)?;
            zip.write_all(&image)?;
            zip.finish()?;
            let imported = store.import(&archive, library.clone(), None);
            if prefix == "../" {
                assert!(
                    imported
                        .err()
                        .expect("traversal should fail")
                        .to_string()
                        .contains("invalid path")
                );
            } else {
                library = imported?;
            }
            fs::remove_file(&archive)?;
        }
        let saved = store.library()?;
        assert_eq!(saved.packages.len(), 2);
        let active = saved.active().unwrap();
        assert_eq!(active.folder, "wrapper");
        assert_eq!(saved.packages[0].folder, "wrapper");
        assert_eq!(fs::read(&store.package(active)?.parts[0].file)?, image);
        assert_eq!(fs::read_dir(&firmware)?.count(), 2);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn validates_esp32_and_s3_devicebreeder_manifests() -> Result<()> {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root)?;
        for (family, name, image_chip, boot_address) in [
            (Family::Esp32, "ESP32", 0, 0x1000),
            (Family::Esp32s3, "ESP32-S3 (QFN56)", 9, 0),
        ] {
            let mut image = [0; 32];
            image[0] = 0xe9;
            image[1] = 1;
            image[12] = image_chip;
            fs::write(root.join("bootloader.bin"), image)?;
            fs::write(root.join("app.bin"), image)?;
            fs::write(root.join("partitions.bin"), [0; 32])?;
            fs::write(root.join("boot_app0.bin"), [0; 32])?;
            fs::write(
                root.join(MANIFEST),
                serde_json::to_vec(&serde_json::json!({
                    "chip": name,
                    "parts": [
                        { "address": boot_address, "file": "bootloader.bin" },
                        { "address": "0x8000", "file": "partitions.bin" },
                        { "address": "0xe000", "file": "boot_app0.bin" },
                        { "address": "0x10000", "file": "app.bin" }
                    ]
                }))?,
            )?;
            let package = Package::read(&root, None)?;
            assert_eq!(package.family, Some(family));
            assert_eq!(package.parts.len(), 4);
            assert_eq!(package.parts[0].address, boot_address);
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
