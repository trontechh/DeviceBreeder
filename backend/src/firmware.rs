//! Local manifest validation, library operations and flash plans.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

pub const MANIFEST: &str = "devicebreeder-package.json";
pub const MAX_FLASH: u32 = 64 * 1024 * 1024;
pub const IMPORT_PREFIX: &str = ".devicebreeder-import-";
const TRASH: &str = ".devicebreeder-trash";
const SECTOR: u32 = 4096;
const PART_KEYS: [&str; 5] = ["parts", "images", "flash_files", "flash_images", "segments"];

#[derive(Clone, Debug)]
pub struct Part {
    pub address: u32,
    pub file: PathBuf,
    pub size: u32,
    pub sector_end: u32,
    pub sha256: String,
}

impl Part {
    fn relative(&self, base: &Path) -> Value {
        let file = self.file.strip_prefix(base).unwrap_or(&self.file);
        json!({"address": format!("0x{:08x}", self.address), "file": file.to_string_lossy().replace('\\', "/")})
    }
}

#[derive(Clone, Debug)]
pub struct Package {
    pub manifest_path: PathBuf,
    pub name: String,
    pub version: Option<String>,
    pub fingerprint: String,
    pub baud_rate: u32,
    pub erase_all: bool,
    pub skip_flashed: bool,
    pub application_only: bool,
    pub chip: Option<String>,
    pub before: String,
    pub after: String,
    pub declared_size: u32,
    pub extra_esptool_args: Vec<String>,
    /// Exact write plan. When a merged image is provided, flash only that file.
    pub parts: Vec<Part>,
    merged: bool,
    alternate_parts: Vec<Part>,
    warnings: Vec<String>,
    source_environment: Option<String>,
    source_project_dir: Option<String>,
}

impl Package {
    pub fn images(&self) -> impl Iterator<Item = &Part> {
        self.parts.iter().chain(&self.alternate_parts)
    }

    /// A same-volume rename preserves the exact bytes we validated in staging.
    pub fn relocate(&mut self, destination: &Path) -> Result<()> {
        let base = self.manifest_path.parent().unwrap();
        for part in self.parts.iter_mut().chain(&mut self.alternate_parts) {
            part.file = destination.join(part.file.strip_prefix(base)?);
        }
        self.manifest_path = destination.join(MANIFEST);
        Ok(())
    }

    fn metadata(&self) -> Value {
        json!({
            "name": self.name, "version": self.version, "chip": self.chip.as_deref().unwrap_or("auto"),
            "baud_rate": self.baud_rate, "before": self.before, "after": self.after,
            "application_only": self.application_only, "erase_all": self.erase_all,
            "skip_flashed": self.skip_flashed, "extra_esptool_args": self.extra_esptool_args,
            "declared_size": self.declared_size,
        })
    }

    pub fn to_dict(&self) -> Value {
        let mut info = self.metadata();
        let base = self.manifest_path.parent().unwrap();
        let listed = if self.merged {
            &self.alternate_parts
        } else {
            &self.parts
        };
        info["manifest_path"] = json!(self.manifest_path);
        info["base_dir"] = json!(base);
        info["parts"] = Value::Array(listed.iter().map(|p| p.relative(base)).collect());
        if self.merged {
            info["merged_file"] = self.parts[0].relative(base);
        } else {
            info["merged_file"] = Value::Null;
        }
        info["fingerprint"] = json!(self.fingerprint);
        info["validation_errors"] = json!([]);
        info["validation_warnings"] = json!(self.warnings);
        info["source_environment"] = json!(self.source_environment);
        info["source_project_dir"] = json!(self.source_project_dir);
        info
    }

    // Stable across moves, sensitive to image contents, layout and every flash option.
    fn fingerprint(&self) -> String {
        let base = self.manifest_path.parent().unwrap();
        let images: Vec<_> = self
            .images()
            .map(|p| json!([p.relative(base), p.sha256]))
            .collect();
        let payload = json!([self.metadata(), self.merged, images]);
        format!("{:x}", Sha256::digest(payload.to_string()))
    }
}

fn reserved(component: &str) -> bool {
    component.eq_ignore_ascii_case(TRASH)
        || component.to_ascii_lowercase().starts_with(IMPORT_PREFIX)
}

/// Validate the original spelling before joining paths, including Windows paths
/// supplied by a browser or ZIP file on a Unix host.
pub fn relative_path(name: &str) -> Result<&Path> {
    ensure!(
        !name.starts_with('~')
            && !name.contains(['\\', ':', '\0'])
            && name.split('/').count() <= 64
            && name
                .split('/')
                .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']) && !reserved(part)),
        "Invalid package path {name:?}"
    );
    Ok(Path::new(name))
}

fn resolve(base: &Path, name: &str) -> Result<PathBuf> {
    let mut file = base.to_owned();
    for component in relative_path(name)? {
        file.push(component);
        ensure!(!file.is_symlink(), "Package files cannot be symbolic links");
    }
    ensure!(
        file.is_file() && file.canonicalize()?.starts_with(base),
        "Missing or invalid package file {name}"
    );
    Ok(file)
}

pub fn library_path(library: &Path, path: &Path) -> Result<PathBuf> {
    let library = library.canonicalize()?;
    let path = library.join(path);
    ensure!(!path.is_symlink(), "Invalid firmware manifest link");
    let manifest = path.canonicalize().context("Manifest not found")?;
    let relative = manifest
        .strip_prefix(&library)
        .context("Choose a manifest in the firmware library")?;
    ensure!(
        relative.file_name().is_some_and(|name| name == MANIFEST)
            && relative.iter().all(|p| !reserved(&p.to_string_lossy()))
            && manifest.is_file(),
        "Choose a firmware package from the library"
    );
    Ok(manifest)
}

pub fn read_limited(file: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = file.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "Invalid or oversized file {}",
        file.display()
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(file)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == meta.len(),
        "File changed while reading {}",
        file.display()
    );
    Ok(bytes)
}

pub fn manifest_json(path: &Path) -> Result<Value> {
    let bytes = read_limited(path, 1024 * 1024)?;
    let raw: Value = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .context("Invalid JSON in firmware manifest")?;
    ensure!(raw.is_object(), "Manifest must be a JSON object");
    Ok(raw)
}

fn field<'a>(raw: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|key| raw.get(key))
        .find(|v| !v.is_null())
}

fn flag(raw: &Value, keys: &[&str]) -> Result<bool> {
    let mut result = None;
    for key in keys {
        if let Some(value) = raw.get(key) {
            let value = value
                .as_bool()
                .with_context(|| format!("{key} must be a JSON boolean"))?;
            ensure!(
                result.is_none_or(|old| old == value),
                "Conflicting {} options",
                keys[0]
            );
            result = Some(value);
        }
    }
    Ok(result.unwrap_or(false))
}

pub fn number(value: &Value) -> Result<u32> {
    if let Some(num) = value.as_u64() {
        return Ok(num.try_into()?);
    }
    let text = value.as_str().context("Expected an integer")?.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return Ok(u32::from_str_radix(hex, 16)?);
    }
    Ok(text.parse()?)
}

fn capacity(value: &Value) -> Result<u32> {
    let text = value
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .replace(' ', "");
    if matches!(text.as_str(), "keep" | "detect") {
        return Ok(0);
    }
    for (suffix, scale) in [("mb", 1024 * 1024), ("kb", 1024)] {
        if let Some(size) = text.strip_suffix(suffix) {
            return size
                .parse::<u32>()?
                .checked_mul(scale)
                .filter(|size| (1..=MAX_FLASH).contains(size))
                .context("Invalid declared flash size");
        }
    }
    let size = number(value)?;
    ensure!(
        (1..=MAX_FLASH).contains(&size),
        "Invalid declared flash size"
    );
    Ok(size)
}

pub fn chip_name(name: &str) -> Result<Option<String>> {
    let name = name
        .split('(')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "");
    if matches!(name.as_str(), "auto" | "") {
        return Ok(None);
    }
    if name.starts_with("esp32s3") {
        return Ok(Some("esp32s3".into()));
    }
    if name == "esp32"
        || [
            "esp32d0",
            "esp32d2",
            "esp32s0",
            "esp32u4",
            "esp32pic",
            "esp32wroom",
            "esp32wrover",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return Ok(Some("esp32".into()));
    }
    bail!("Unsupported target chip {name}")
}

pub fn image_chip(data: &[u8]) -> Result<Option<&'static str>> {
    if data.len() < 24 || data[0] != 0xe9 || !(1..=16).contains(&data[1]) {
        return Ok(None);
    }
    match u16::from_le_bytes([data[12], data[13]]) {
        0 => Ok(Some("esp32")),
        9 => Ok(Some("esp32s3")),
        id => bail!("Unsupported firmware chip ID {id}"),
    }
}

fn reset(raw: &Value, keys: &[&str], allowed: &[&str]) -> Result<String> {
    let Some(value) = field(raw, keys) else {
        return Ok(allowed[0].to_owned());
    };
    let value = value
        .as_str()
        .context("Invalid reset option")?
        .replace('_', "-");
    ensure!(
        allowed.contains(&value.as_str()),
        "Unsupported reset option {value}"
    );
    Ok(value)
}

// Only settings the native USB writer can actually honor may reach a flash job.
fn extra_args(raw: &Value) -> Result<Vec<String>> {
    ensure!(
        !flag(raw, &["encrypt"])? && !flag(raw, &["force"])?,
        "Unsupported encryption or force option"
    );
    let mut args: Vec<String> = match field(raw, &["extra_esptool_args", "extra_args"]) {
        Some(args) => {
            serde_json::from_value(args.clone()).context("Expected an array of flash options")?
        }
        None => Vec::new(),
    };
    for (keys, option) in [
        (["flash_mode", "flashMode"], "--flash-mode"),
        (["flash_freq", "flashFreq"], "--flash-freq"),
    ] {
        if let Some(v) = field(raw, &keys) {
            args.extend([
                option.to_owned(),
                v.as_str().context("Invalid flash option")?.to_owned(),
            ]);
        }
    }
    let mut iter = args.iter();
    let mut result = Vec::new();
    while let Some(option) = iter.next() {
        let allowed: &[&str] = match option.as_str() {
            "--compress" | "-z" => {
                result.push(option.clone());
                continue;
            }
            "--flash-size" => &["keep", "detect", "1MB", "2MB", "4MB", "8MB", "16MB", "32MB"],
            "--flash-mode" => &["keep", "qio", "qout", "dio", "dout"],
            "--flash-freq" => &["keep", "20m", "26m", "40m", "80m"],
            _ => bail!(
                "Unsupported flash option {option}. Use the dedicated erase_all and skip_flashed fields."
            ),
        };
        ensure!(!result.contains(option), "Duplicate flash option {option}");
        let value = iter
            .next()
            .and_then(|v| allowed.iter().find(|item| item.eq_ignore_ascii_case(v)))
            .with_context(|| format!("Invalid or missing value for {option}"))?;
        result.extend([option.clone(), (*value).to_owned()]);
    }
    Ok(result)
}

pub fn part_specs(value: &Value) -> Result<Vec<(u32, String)>> {
    fn entry(value: &Value) -> Result<(u32, String)> {
        let (address, file) = if let Some([address, file]) = value.as_array().map(Vec::as_slice) {
            (address, file)
        } else {
            (
                field(value, &["address", "offset"]).context("Missing flash address")?,
                field(value, &["file", "path", "image"]).context("Missing flash filename")?,
            )
        };
        Ok((
            number(address)?,
            file.as_str().context("Invalid flash filename")?.to_owned(),
        ))
    }
    match value {
        Value::Array(items) => items.iter().map(entry).collect(),
        Value::Object(map) if map.contains_key("address") || map.contains_key("offset") => {
            Ok(vec![entry(value)?])
        }
        Value::Object(map) => map
            .iter()
            .map(|(key, file)| {
                let file = field(file, &["file", "path", "image"]).unwrap_or(file);
                Ok((
                    number(&json!(key))?,
                    file.as_str().context("Invalid flash filename")?.to_owned(),
                ))
            })
            .collect(),
        _ => bail!("Firmware parts must be a list or object"),
    }
}

fn layout(
    base: &Path,
    mut specs: Vec<(u32, String)>,
    merged: bool,
    declared: u32,
    chip: &mut Option<String>,
) -> Result<Vec<Part>> {
    specs.sort_by_key(|p| p.0);
    let capacity = if declared == 0 { MAX_FLASH } else { declared };
    let mut parts = Vec::new();
    let mut end = 0;
    for (address, name) in specs {
        ensure!(
            address.is_multiple_of(SECTOR) && address < capacity,
            "Invalid or unaligned flash address {address:#x}"
        );
        ensure!(
            address >= end,
            "Flash parts overlap or share an erase sector at {address:#x}"
        );
        let file = resolve(base, &name)?;
        ensure!(
            file.file_name().is_none_or(|s| s != MANIFEST),
            "A manifest cannot be a flash image"
        );
        let data = read_limited(&file, (capacity - address) as u64)?;
        ensure!(!data.is_empty(), "Empty flash image {name}");
        let size = data.len() as u32;
        end = (address + size).next_multiple_of(SECTOR);
        let offset = if merged && address == 0 && data[0] == 0xff && size > SECTOR {
            SECTOR as usize
        } else {
            0
        };
        if let Some(family) = image_chip(&data[offset..])? {
            ensure!(
                chip.as_deref().is_none_or(|c| c == family),
                "Mismatched image chip in {name}"
            );
            *chip = Some(family.into());
        }
        parts.push(Part {
            address,
            file,
            size,
            sector_end: end,
            sha256: format!("{:x}", Sha256::digest(&data)),
        });
    }
    Ok(parts)
}

pub fn load(path: &Path) -> Result<Package> {
    ensure!(!path.is_symlink(), "A manifest cannot be a symbolic link");
    let manifest_path = path.canonicalize().context("Manifest not found")?;
    let base = manifest_path.parent().context("Invalid manifest path")?;
    let raw = manifest_json(&manifest_path)?;
    let mut chip = match field(&raw, &["chip"]) {
        Some(v) => chip_name(v.as_str().context("Invalid chip name")?)?,
        None => None,
    };
    let extra_esptool_args = extra_args(&raw)?;
    let mut declared_size = field(&raw, &["flash_size", "flashSize"])
        .map(capacity)
        .transpose()?
        .unwrap_or(0);
    if let Some(pair) = extra_esptool_args
        .windows(2)
        .find(|pair| pair[0] == "--flash-size")
    {
        let size = capacity(&json!(pair[1]))?;
        ensure!(
            size == 0 || declared_size == 0 || size == declared_size,
            "Conflicting flash sizes"
        );
        declared_size = declared_size.max(size);
    }
    let mut warnings = Vec::new();
    let mut parts = Vec::new();
    if let Some(key) = PART_KEYS.iter().find(|&&key| !raw[key].is_null()) {
        if *key != "parts" {
            warnings.push(format!("Using legacy manifest key '{key}'."));
        }
        parts = layout(
            base,
            part_specs(&raw[*key])?,
            false,
            declared_size,
            &mut chip,
        )?;
    }
    let merged = field(&raw, &["merged_file", "merged"]);
    let mut alternate_parts = Vec::new();
    if let Some(value) = merged {
        let specs = part_specs(value)?;
        ensure!(
            value.is_object() && specs.len() == 1,
            "Invalid merged image"
        );
        alternate_parts = parts;
        parts = layout(base, specs, true, declared_size, &mut chip)?;
    }
    ensure!(
        !parts.is_empty(),
        "Manifest must define at least one flash part"
    );
    let baud_rate = field(&raw, &["baud_rate", "baud"])
        .map(number)
        .transpose()?
        .unwrap_or(921600);
    ensure!((1200..=4_000_000).contains(&baud_rate), "Invalid baud rate");
    let erase_all = flag(&raw, &["erase_all", "erase"])?;
    let application_only = flag(&raw, &["application_only"])?;
    ensure!(
        !application_only || !erase_all,
        "Cannot erase the whole chip for an application-only update"
    );
    let name = raw["name"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| base.file_name()?.to_str())
        .unwrap_or("Firmware")
        .to_owned();
    let version = match &raw["version"] {
        Value::String(v) => Some(v.clone()),
        Value::Number(v) => Some(v.to_string()),
        Value::Null => None,
        _ => bail!("Invalid firmware version"),
    };
    let mut package = Package {
        manifest_path,
        name,
        version,
        chip,
        baud_rate,
        declared_size,
        erase_all,
        application_only,
        skip_flashed: flag(&raw, &["skip_flashed", "skip"])?,
        before: reset(
            &raw,
            &["before", "reset_before"],
            &["default-reset", "no-reset", "usb-reset"],
        )?,
        after: reset(
            &raw,
            &["after", "reset_after"],
            &["hard-reset", "no-reset", "no-reset-stub"],
        )?,
        extra_esptool_args,
        parts,
        merged: merged.is_some(),
        alternate_parts,
        warnings,
        fingerprint: String::new(),
        source_environment: raw["source_environment"].as_str().map(str::to_owned),
        source_project_dir: raw["source_project_dir"].as_str().map(str::to_owned),
    };
    package.fingerprint = package.fingerprint();
    Ok(package)
}

pub fn validate(path: &Path) -> Value {
    let base = path.parent().unwrap_or(Path::new(""));
    match load(path) {
        Ok(package) => {
            let parts: Vec<_> = package
                .images()
                .map(|part| part.relative(package.manifest_path.parent().unwrap()))
                .collect();
            json!({"manifest_path":package.manifest_path, "folder_path":package.manifest_path.parent(),
                "ok":true, "errors":[], "warnings":package.warnings, "parts":parts,
                "name":package.name, "version":package.version, "chip":package.chip.as_deref().unwrap_or("auto"),
                "metadata":package.metadata(), "fingerprint":package.fingerprint})
        }
        Err(e) => {
            json!({"manifest_path":path, "folder_path":base, "ok":false, "errors":[format!("{e:#}")],
            "warnings":[], "parts":[], "metadata":{}, "name":base.file_name().unwrap_or_default().to_string_lossy(),
            "version":null,"chip":"auto","fingerprint":null})
        }
    }
}

fn manifests(library: &Path) -> Result<Vec<PathBuf>> {
    ensure!(library.is_dir(), "Choose an existing firmware library");
    let mut paths = Vec::new();
    for entry in WalkDir::new(library.canonicalize()?)
        .into_iter()
        .filter_entry(|e| !reserved(&e.file_name().to_string_lossy()))
    {
        let entry = entry?;
        if entry.file_type().is_file() && entry.file_name() == MANIFEST {
            paths.push(entry.into_path());
        }
    }
    Ok(paths)
}

pub fn scan(library: &Path) -> Result<Vec<Value>> {
    let mut entries: Vec<_> = manifests(library)?.iter().map(|p| validate(p)).collect();
    entries.sort_by_cached_key(|v| {
        (
            v["ok"] != true,
            v["name"].as_str().unwrap_or("").to_lowercase(),
            v["manifest_path"].to_string(),
        )
    });
    Ok(entries)
}

pub fn remove(library: &Path, path: &Path) -> Result<PathBuf> {
    let manifest = library_path(library, path)?;
    let base = manifest.parent().unwrap();
    let mut files = BTreeSet::new();
    // Broken manifests remain removable. Never move files from an invalid plan.
    if let Ok(package) = load(&manifest) {
        files.extend(package.images().map(|part| part.file.clone()));
        for other in manifests(library)?.into_iter().filter(|p| p != &manifest) {
            // Protect shared files even in older manifests using ../ references.
            if let Ok(raw) = manifest_json(&other) {
                for key in PART_KEYS.into_iter().chain(["merged_file", "merged"]) {
                    if let Ok(specs) = part_specs(&raw[key]) {
                        for (_, reference) in specs {
                            if let Ok(shared) =
                                other.parent().unwrap().join(reference).canonicalize()
                            {
                                files.remove(&shared);
                            }
                        }
                    }
                }
            }
        }
    }
    let trash = base.join(TRASH);
    ensure!(
        !trash.is_symlink(),
        "Recovery directory cannot be a symbolic link"
    );
    let recovery = trash.join(uuid::Uuid::new_v4().simple().to_string());
    fs::create_dir_all(&recovery)?;
    let mut moved = Vec::new();
    let result: Result<()> = (|| {
        // Move the manifest last. If a file is busy, undo previous moves.
        for source in files.into_iter().chain([manifest.clone()]) {
            let destination = recovery.join(source.strip_prefix(base)?);
            fs::create_dir_all(destination.parent().unwrap())?;
            fs::rename(&source, &destination)?;
            moved.push((source, destination));
        }
        Ok(())
    })();
    if let Err(error) = result {
        for (source, destination) in moved.into_iter().rev() {
            fs::rename(destination, source)
                .with_context(|| format!("Recovery files remain in {}", recovery.display()))?;
        }
        return Err(error.context("Unable to archive package"));
    }
    Ok(recovery)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(root: &Path, name: &str, raw: Value) -> Result<PathBuf> {
        let base = root.join(name);
        fs::create_dir_all(&base)?;
        fs::write(base.join("app.bin"), b"application")?;
        let path = base.join(MANIFEST);
        fs::write(&path, serde_json::to_vec(&raw)?)?;
        Ok(path)
    }

    #[test]
    fn legacy_aliases_and_merged_images_use_the_right_write_plan() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = package(
            dir.path(),
            "build",
            json!({"chip":"ESP32-S3-PICO-1 (LGA56)",
            "flash_files":{"0x10000":"app.bin"}, "merged_file":{"address":0,"file":"merged.bin"},
            "before":"no_reset", "baud":"460800", "extra_args":["-z","--flash-size","8mb"]}),
        )?;
        fs::write(path.with_file_name("merged.bin"), b"merged")?;
        let package = load(&path)?;
        assert_eq!(package.chip.as_deref(), Some("esp32s3"));
        assert_eq!(package.before, "no-reset");
        assert_eq!(package.declared_size, 8 * 1024 * 1024);
        assert_eq!(package.baud_rate, 460800);
        assert_eq!(package.parts.len(), 1);
        assert_eq!(package.parts[0].address, 0);
        assert_eq!(package.to_dict()["merged_file"]["file"], "merged.bin");
        assert_eq!(package.to_dict()["parts"][0]["file"], "app.bin");
        assert!(
            validate(&path)["warnings"][0]
                .as_str()
                .unwrap()
                .contains("legacy")
        );
        assert_eq!(fs::read(&package.parts[0].file)?, b"merged");
        Ok(())
    }

    #[test]
    fn invalid_options_and_layouts_cannot_break_scan() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        package(root, "good", json!({"parts":[[0,"app.bin"]]}))?;
        let invalid = [
            json!({"parts":[[true,"app.bin"]]}),
            json!({"parts":[[-1,"app.bin"]]}),
            json!({"parts":[[0,"app.bin"],[0,"app.bin"]]}),
            json!({"parts":[[4,"app.bin"]]}),
            json!({"flashSize":"4KB","parts":[[4096,"app.bin"]]}),
            json!({"flashSize":"999999999MB"}),
            json!({"erase_all":"false"}),
            json!({"skip":1}),
            json!({"erase":true,"erase_all":false}),
            json!({"erase_all":true,"application_only":true}),
            json!({"extra_args":["--flash-size","-e"]}),
            json!({"extra_args":["--force"]}),
            json!({"extra_args":["--erase-all"]}),
            json!({"chip":"esp32c3"}),
            json!({"baud":0}),
        ];
        for (i, item) in invalid.iter().enumerate() {
            let mut raw = json!({"parts":[[0,"app.bin"]]});
            raw.as_object_mut()
                .unwrap()
                .extend(item.as_object().unwrap().clone());
            package(root, &i.to_string(), raw)?;
        }
        let catalog = scan(root)?;
        assert_eq!(catalog.len(), invalid.len() + 1);
        assert_eq!(catalog[0]["name"], "good");
        assert_eq!(catalog[0]["ok"], true);
        assert!(catalog[1..].iter().all(|item| item["ok"] == false));
        remove(root, &root.join("0").join(MANIFEST))?;
        assert!(root.join("0/app.bin").is_file());
        assert_eq!(scan(root)?.len(), invalid.len());
        Ok(())
    }

    #[test]
    fn chip_compatibility_and_library_boundaries() -> Result<()> {
        for variant in [
            "ESP32-D0WDQ6-V3 (revision v3.1)",
            "ESP32-PICO-D4",
            "ESP32-U4WDH",
            "ESP32-S0WD",
        ] {
            assert_eq!(chip_name(variant)?.as_deref(), Some("esp32"));
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("library");
        let first = package(&root, "a", json!({"chip":"esp32","parts":[[0,"app.bin"]]}))?;
        let second = package(&root, "b", json!({"parts":[[0,"../a/app.bin"]]}))?;
        let outside = package(dir.path(), "outside", json!({"parts":[[0,"app.bin"]]}))?;
        assert!(library_path(&root, &outside).is_err());
        assert!(remove(&root, &outside).is_err());
        assert!(load(&second).is_err());
        remove(&root, &first)?;
        assert!(first.with_file_name("app.bin").exists());
        assert!(outside.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlink_targets_cannot_be_imported_or_archived() -> Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let path = package(root.path(), "folder", json!({"parts":[[0,"alias.bin"]]}))?;
        symlink(
            path.with_file_name("app.bin"),
            path.with_file_name("alias.bin"),
        )?;
        assert!(load(&path).is_err());
        symlink(root.path(), path.with_file_name(TRASH))?;
        assert!(remove(root.path(), &path).is_err());
        assert!(path.exists());
        Ok(())
    }
}
