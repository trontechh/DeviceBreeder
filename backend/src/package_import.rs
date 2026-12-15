//! Import a selected ZIP, browser directory or ESP-IDF application. All work
//! occurs in a hidden directory on the library volume until a final rename.
use crate::firmware::{
    IMPORT_PREFIX, MANIFEST, MAX_FLASH, Package, image_chip, load, manifest_json, relative_path,
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Cursor, Read},
    path::Path,
};
use walkdir::WalkDir;
use zip::ZipArchive;

pub const MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 4096;

fn application(data: &[u8], root: &Path, stem: &str) -> Result<()> {
    ensure!(
        data.len() <= MAX_FLASH as usize && data.get(32..36) == Some(b"\x32\x54\xcd\xab"),
        "Choose an ESP32 or ESP32-S3 application BIN, or a ZIP containing a manifest"
    );
    let chip = image_chip(data)?.context("Invalid ESP application header")?;
    let digest = data[23];
    ensure!(digest <= 1, "Invalid application digest flag");

    let mut cursor = 24;
    let mut checksum = 0xef;
    for index in 0..data[1] {
        let header = data
            .get(cursor..cursor + 8)
            .context("Incomplete application segment")?;
        let length = u32::from_le_bytes(header[4..].try_into()?) as usize;
        cursor += 8;
        ensure!(
            length <= data.len() - cursor
                && length.is_multiple_of(4)
                && (index != 0 || length >= 4),
            "Invalid application segment length"
        );
        for byte in &data[cursor..cursor + length] {
            checksum ^= byte;
        }
        cursor += length;
    }
    // The checksum occupies the last byte of the next 16-byte block.
    let length = (cursor + 1).next_multiple_of(16);
    ensure!(
        data.len() == length + 32 * digest as usize,
        "Incomplete application BIN or trailing data"
    );
    ensure!(
        checksum == data[length - 1],
        "Application checksum mismatch"
    );
    if digest == 1 {
        ensure!(
            Sha256::digest(&data[..length])[..] == data[length..],
            "Application SHA-256 mismatch"
        );
    }

    fs::write(root.join("firmware.bin"), data)?;
    let raw = json!({"name": stem, "chip":chip, "application_only":true, "erase_all":false,
        "parts":[{"address":"0x10000","file":"firmware.bin"}]});
    fs::write(root.join(MANIFEST), serde_json::to_vec_pretty(&raw)?)?;
    Ok(())
}

fn copy(source: impl Read, target: &Path, expected: u64, remaining: &mut u64) -> Result<()> {
    ensure!(expected <= *remaining, "Expanded package exceeds 256 MiB");
    fs::create_dir_all(target.parent().unwrap())?;
    let mut file = File::create_new(target).context("Duplicate or invalid package filename")?;
    let written = io::copy(&mut source.take(expected + 1), &mut file)?;
    ensure!(
        written == expected,
        "Unexpected file length in firmware package"
    );
    *remaining -= written;
    Ok(())
}

fn unpack(files: &[(String, Vec<u8>)], root: &Path, stem: &str) -> Result<()> {
    ensure!(
        (1..=MAX_ENTRIES).contains(&files.len()),
        "Choose 1 to 4096 package files"
    );
    let mut remaining = MAX_BYTES;
    if let [(name, data)] = files {
        let name = name.to_ascii_lowercase();
        if name.ends_with(".bin") {
            return application(data, root, stem);
        }
        if name.ends_with(".zip") {
            ensure!(
                data.len() as u64 <= MAX_BYTES,
                "Firmware ZIP exceeds 256 MiB"
            );
            let mut zip = ZipArchive::new(Cursor::new(data)).context("Invalid firmware ZIP")?;
            ensure!(
                zip.len() <= MAX_ENTRIES && !zip.has_duplicate_names(),
                "Too many or duplicate ZIP entries"
            );
            for i in 0..zip.len() {
                let entry = zip.by_index(i)?;
                ensure!(
                    !entry.is_symlink() && !entry.encrypted(),
                    "ZIP contains a link or encrypted file"
                );
                let name = entry.name()?;
                let target = root.join(relative_path(name.strip_suffix('/').unwrap_or(&name))?);
                let size = entry.size();
                if entry.is_dir() {
                    ensure!(size == 0, "Invalid directory in ZIP");
                    continue;
                }
                copy(entry, &target, size, &mut remaining)?;
            }
            return Ok(());
        }
    }
    for (name, bytes) in files {
        copy(
            &bytes[..],
            &root.join(relative_path(name)?),
            bytes.len() as u64,
            &mut remaining,
        )?;
    }
    Ok(())
}

pub fn safe_folder(name: &str) -> String {
    let mut folder = String::new();
    let mut separator = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            folder.push(ch);
            separator = false;
        } else if !separator {
            folder.push('-');
            separator = true;
        }
        if folder.len() == 80 {
            break;
        }
    }
    match folder.trim_matches(['-', '.']) {
        "" => "firmware".into(),
        value => value.to_owned(),
    }
}

/// Keep older versions and recovery archives in place. Never overwrite an
/// existing package, even if its files have since become invalid.
pub fn publish(
    ready: &Path,
    preferred: &Path,
    mut package: Package,
    hashed_name: bool,
) -> Result<(Package, bool)> {
    let base = preferred.parent().context("Invalid package destination")?;
    let name = preferred
        .file_name()
        .context("Invalid package destination")?
        .to_string_lossy();
    let stem = format!("{name}-{}", &package.fingerprint[..16]);
    // Older versions used a different fingerprint. Revalidate matching release
    // directories before creating a second copy under the new hash.
    if hashed_name && !base.join(&stem).exists() {
        let prefix = format!("{name}-");
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let leaf = entry.file_name();
            let Some(hash) = leaf
                .to_str()
                .and_then(|s| s.strip_prefix(prefix.as_str()))
                .and_then(|s| s.split('-').next())
            else {
                continue;
            };
            if hash.len() == 16
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && entry.file_type()?.is_dir()
                && let Ok(existing) = load(&entry.path().join(MANIFEST))
                && existing.fingerprint == package.fingerprint
            {
                return Ok((existing, false));
            }
        }
    }
    let mut index: u32 = 0;
    let mut destination = if hashed_name {
        base.join(&stem)
    } else {
        preferred.to_owned()
    };
    loop {
        let saved = destination.join(MANIFEST);
        ensure!(
            !destination.is_symlink() && !saved.is_symlink(),
            "Invalid package destination link"
        );
        if !destination.try_exists()? {
            package.relocate(&destination)?;
            fs::rename(ready, &destination)?;
            return Ok((package, true));
        }
        if saved.is_file()
            && let Ok(existing) = load(&saved)
            && existing.fingerprint == package.fingerprint
        {
            return Ok((existing, false));
        }
        // A deleted release can leave a .devicebreeder-trash in its old folder.
        if !hashed_name && index == 0 {
            destination = base.join(&stem);
        } else {
            let suffix = if hashed_name { index + 1 } else { index };
            destination = base.join(format!("{stem}-{suffix}"));
        }
        index += 1;
    }
}

pub fn import(files: Vec<(String, Vec<u8>)>, library: &Path) -> Result<(Package, bool)> {
    ensure!(library.is_dir(), "Choose an existing firmware library");
    let library = library.canonicalize()?;
    let tmp = tempfile::Builder::new()
        .prefix(IMPORT_PREFIX)
        .tempdir_in(&library)?;
    let source = tmp.path().join("source");
    fs::create_dir(&source)?;
    let stem = Path::new(&files.first().context("Select a firmware package")?.0)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("firmware");
    unpack(&files, &source, stem)?;
    let mut manifests = Vec::new();
    for entry in WalkDir::new(&source)
        .into_iter()
        .filter_entry(|e| e.file_name() != "__MACOSX")
    {
        let entry = entry?;
        if entry.file_name() == MANIFEST && entry.file_type().is_file() {
            manifests.push(entry.into_path());
        }
    }
    let [manifest] = manifests.as_slice() else {
        anyhow::bail!(
            "Expected one {MANIFEST} with its binaries. Found {}.",
            manifests.len()
        );
    };
    let base = manifest.parent().unwrap();
    let mut raw = manifest_json(manifest)?;
    if raw["name"]
        .as_str()
        .is_none_or(|name| name.trim().is_empty())
    {
        let name = if base == source {
            stem
        } else {
            base.file_name().unwrap().to_str().unwrap_or(stem)
        };
        raw["name"] = json!(name);
        fs::write(manifest, serde_json::to_vec_pretty(&raw)?)?;
    }
    let package = load(manifest)?;
    let display = match &package.version {
        Some(version) => format!("{} ({version})", package.name),
        None => package.name.clone(),
    };
    let ready = tmp.path().join("ready");
    fs::create_dir(&ready)?;
    let images: BTreeSet<_> = package.images().map(|part| &part.file).collect();
    for image in images {
        let destination = ready.join(image.strip_prefix(base)?);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::rename(image, destination)?;
    }
    fs::rename(manifest, ready.join(MANIFEST))?;
    publish(&ready, &library.join(safe_folder(&display)), package, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware::{library_path, remove, scan};
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(binary: &[u8], link: bool) -> Vec<(String, Vec<u8>)> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        zip.start_file(format!("release/{MANIFEST}"), options)
            .unwrap();
        let manifest = json!({"name":"Build","version":1,"chip":"esp32s3","flashSize":"8MB",
             "images":[{"offset":"0x10000","path":"images/app.bin"}]});
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        zip.start_file("release/images/app.bin", options).unwrap();
        zip.write_all(binary).unwrap();
        zip.start_file("release/ignore.txt", options).unwrap();
        zip.write_all(b"not firmware").unwrap();
        if link {
            zip.add_symlink("release/ref", "images/app.bin", options)
                .unwrap();
        }
        vec![("build.ZIP".into(), zip.finish().unwrap().into_inner())]
    }

    #[test]
    fn zip_versions_are_immutable_and_recoverable() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (first, created) = import(archive(b"one", false), root)?;
        assert!(created);
        assert_eq!(first.version.as_deref(), Some("1"));
        assert_eq!(first.declared_size, 8 * 1024 * 1024);
        assert!(
            !first
                .manifest_path
                .parent()
                .unwrap()
                .join("ignore.txt")
                .exists()
        );
        assert!(!import(archive(b"one", false), root)?.1);
        let (second, _) = import(archive(b"two", false), root)?;
        assert_ne!(first.fingerprint, second.fingerprint);
        assert_eq!(scan(root)?.len(), 2);
        let notes = first.manifest_path.with_file_name("notes.txt");
        fs::write(&notes, b"keep")?;
        let recovery = remove(root, &first.manifest_path)?.join(MANIFEST);
        assert_eq!(fs::read(notes)?, b"keep");
        assert_eq!(load(&recovery)?.fingerprint, first.fingerprint);
        assert!(library_path(root, &recovery).is_err());
        assert_eq!(scan(root)?.len(), 1);
        let (again, created) = import(archive(b"one", false), root)?;
        assert!(created && recovery.exists());
        assert_ne!(first.manifest_path, again.manifest_path);
        assert!(!import(archive(b"one", false), root)?.1);
        Ok(())
    }

    #[test]
    fn reimport_finds_packages_named_with_the_previous_digest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let (first, _) = import(archive(b"one", false), root)?;
        let old_dir = first
            .manifest_path
            .parent()
            .unwrap()
            .with_file_name("Build-1-0123456789abcdef");
        fs::rename(first.manifest_path.parent().unwrap(), &old_dir)?;
        let (same, created) = import(archive(b"one", false), root)?;
        assert!(!created);
        assert_eq!(same.manifest_path, old_dir.join(MANIFEST));
        assert_eq!(same.fingerprint, first.fingerprint);
        Ok(())
    }

    #[test]
    fn invalid_imports_leave_no_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let manifest = |file: &str| {
            (
                MANIFEST.into(),
                json!({"parts":[[0,file]]}).to_string().into_bytes(),
            )
        };
        let file = || ("image.bin".into(), vec![1]);
        for files in [
            archive(b"", false),
            archive(b"image", true),
            archive(&application_bytes(0), false),
            vec![("bad.zip".into(), b"invalid".to_vec())],
            vec![manifest("image.bin"), file(), file()],
            vec![
                manifest("image.bin"),
                file(),
                ("../outside".into(), vec![1]),
            ],
            vec![
                manifest("image.bin"),
                file(),
                (format!("more/{MANIFEST}"), vec![1]),
            ],
            vec![manifest("../outside.bin"), file()],
            vec![manifest("C:\\outside.bin"), file()],
            vec![manifest(".devicebreeder-trash/../image.bin"), file()],
        ] {
            assert!(import(files, root.path()).is_err());
            assert_eq!(fs::read_dir(root.path())?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn browser_folder_preserves_subdirectories_and_detects_changed_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let manifest = json!({"parts":[[0,"assets/firmware.bin"]]});
        let (package, _) = import(
            vec![
                (
                    format!("folder/{MANIFEST}"),
                    manifest.to_string().into_bytes(),
                ),
                ("folder/assets/firmware.bin".into(), b"first".to_vec()),
            ],
            root.path(),
        )?;
        assert_eq!(package.name, "folder");
        assert_eq!(package.to_dict()["parts"][0]["file"], "assets/firmware.bin");
        fs::write(&package.parts[0].file, b"other")?;
        assert_ne!(
            load(&package.manifest_path)?.fingerprint,
            package.fingerprint
        );
        Ok(())
    }

    fn application_bytes(chip: u8) -> Vec<u8> {
        // Single ESP-IDF app segment, XOR checksum, padding and SHA-256.
        let mut data = vec![0; 304];
        data[..2].copy_from_slice(&[0xe9, 1]);
        data[12] = chip;
        data[23] = 1;
        data[28..32].copy_from_slice(&256u32.to_le_bytes());
        data[32..36].copy_from_slice(b"\x32\x54\xcd\xab");
        data[303] = data[32..288].iter().fold(0xef, |a, b| a ^ b);
        data.extend_from_slice(&Sha256::digest(&data));
        data
    }

    #[test]
    fn standalone_bin_requires_application_checksum_chip_and_digest() -> Result<()> {
        let root = tempfile::tempdir()?;
        let upload = |data| import(vec![("update.bin".into(), data)], root.path());
        for (id, chip) in [(0, "esp32"), (9, "esp32s3")] {
            let package = upload(application_bytes(id))?.0;
            assert!(package.application_only && !package.erase_all);
            assert_eq!(package.chip.as_deref(), Some(chip));
            assert_eq!(
                package.to_dict()["parts"],
                json!([{"address":"0x00010000","file":"firmware.bin"}])
            );
        }
        for i in [0, 1, 23, 29, 32, 303, 335] {
            let mut data = application_bytes(9);
            data[i] ^= 1;
            assert!(upload(data).is_err());
        }
        assert!(upload(application_bytes(8)).is_err());
        assert!(upload(application_bytes(9)[..334].to_vec()).is_err());
        let mut trailing = application_bytes(9);
        trailing.push(0);
        assert!(upload(trailing).is_err());
        Ok(())
    }
}
