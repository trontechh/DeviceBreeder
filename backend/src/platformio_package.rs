//! Package an existing PlatformIO build. Discovery only reads the selected
//! environment and its build metadata. It never evaluates project scripts.
use crate::{
    config::expand,
    firmware::{
        IMPORT_PREFIX, MANIFEST, MAX_FLASH, chip_name, image_chip, number, part_specs,
        read_limited, relative_path,
    },
    package_import::{publish, safe_folder},
};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Default)]
struct Recipe {
    source: String,
    metadata: Value,
    parts: Vec<(u32, String)>,
    arguments: Vec<String>,
    app_offset: Option<u32>,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>> {
    if value[key].is_null() {
        return Ok(None);
    }
    let s = value[key]
        .as_str()
        .with_context(|| format!("Expected text for {key}"))?
        .trim();
    Ok((!s.is_empty()).then_some(s))
}

fn read_recipe(path: &Path) -> Result<String> {
    let bytes = read_limited(path, 8 * 1024 * 1024)?;
    Ok(String::from_utf8(bytes)?
        .trim_start_matches('\u{feff}')
        .to_owned())
}

fn environment(project: &Path, ini: &str, selected: Option<&str>) -> Result<String> {
    let mut built = BTreeSet::new();
    for entry in
        fs::read_dir(project.join(".pio/build")).context("Build the PlatformIO project first")?
    {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() && !name.starts_with('.') {
            built.insert(name);
        }
    }
    if let Some(name) = selected {
        ensure!(
            built.contains(name),
            "No build found for environment {name}"
        );
        return Ok(name.into());
    }
    let mut sections = Vec::new();
    for line in ini.lines() {
        let line = line.split([';', '#']).next().unwrap().trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "default_envs"
        {
            for candidate in v.split([',', ' ', '\t']) {
                if built.contains(candidate) {
                    return Ok(candidate.into());
                }
            }
        }
        if let Some(name) = line.strip_prefix("[env:").and_then(|s| s.strip_suffix(']'))
            && built.contains(name)
        {
            sections.push(name.to_owned());
        }
    }
    sections
        .into_iter()
        .next()
        .or_else(|| built.pop_first())
        .context("Build a PlatformIO environment first")
}

fn chip_hint(text: &str) -> Result<Option<String>> {
    static CHIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)esp32(?:[-_ ]?[schp][0-9]+)?").unwrap());
    let mut generic = None;
    for m in CHIP.find_iter(text) {
        let chip = chip_name(m.as_str())?;
        if chip.as_deref() != Some("esp32") {
            return Ok(chip);
        }
        generic = chip;
    }
    Ok(generic)
}

fn board_chip(ini: &str, environment: &str) -> Result<Option<String>> {
    for section in [&format!("[env:{environment}]"), "[env]"] {
        let mut active = false;
        let mut board = None;
        for line in ini.lines() {
            let line = line.split([';', '#']).next().unwrap().trim();
            if line.starts_with('[') {
                active = line == section;
            }
            if active && let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "board_build.mcu" => {
                        if let Some(c) = chip_hint(v)? {
                            return Ok(Some(c));
                        }
                    }
                    "board" => board = Some(v.trim()),
                    _ => {}
                }
            }
        }
        if let Some(board) = board {
            if matches!(board, "nodemcu-32s" | "esp-wrover-kit") {
                return Ok(Some("esp32".into()));
            }
            if let Some(chip) = chip_hint(board)? {
                return Ok(Some(chip));
            }
        }
    }
    Ok(None)
}

fn arguments(tokens: &[String], recipe: &mut Recipe, allow_parts: bool) -> Result<()> {
    let mut tokens = tokens.iter();
    while let Some(token) = tokens.next() {
        let key = token.replace('_', "-");
        match key.as_str() {
            "--skip-flashed" | "-s" => recipe.metadata["skip_flashed"] = json!(true),
            "--erase-all" | "-e" => bail!("Use the explicit erase_all field for a full erase"),
            "--flash-size" | "--flash-mode" | "--flash-freq" => {
                recipe.arguments.push(key);
                recipe
                    .arguments
                    .push(tokens.next().context("Missing flash option value")?.clone());
            }
            _ if token.starts_with('-') => recipe.arguments.push(key),
            _ if allow_parts => recipe.parts.push((
                number(&json!(token))?,
                tokens.next().context("Missing flash filename")?.clone(),
            )),
            _ => bail!("Invalid flash argument {token}"),
        }
    }
    Ok(())
}

fn text_recipe(input: &str, require_command: bool) -> Result<Recipe> {
    let tokens = shlex::split(&input.replace("\\\r\n", " ").replace("\\\n", " "))
        .context("Invalid upload recipe quoting")?;
    let mut recipe = Recipe::default();
    let mut args = &tokens[..];
    if let Some(i) = tokens
        .iter()
        .position(|s| matches!(s.as_str(), "write-flash" | "write_flash"))
    {
        for pair in tokens[..i].windows(2) {
            let key = match pair[0].as_str() {
                "--chip" | "-c" => "chip",
                "--baud" | "-b" => "baud_rate",
                "--before" => "before",
                "--after" => "after",
                _ => continue,
            };
            recipe.metadata[key] = json!(pair[1]);
        }
        args = &tokens[i + 1..];
    } else if require_command {
        bail!("Input does not contain an esptool write-flash command");
    }
    arguments(args, &mut recipe, true)?;
    Ok(recipe)
}

fn json_recipe(value: &Value, recipe: &mut Recipe) -> Result<()> {
    match value {
        Value::Array(items) => {
            for v in items {
                json_recipe(v, recipe)?;
            }
        }
        Value::Object(object) => {
            for (key, v) in object {
                if v.is_null() {
                    continue;
                }
                match key.to_ascii_lowercase().as_str() {
                    "flash_files" | "parts" | "flash_images" | "images" | "segments" => {
                        recipe.parts.extend(part_specs(v)?);
                    }
                    "bootloader" | "partition_table" | "partitions" | "app" | "application"
                        if v.is_object()
                            && (v.get("offset").is_some() || v.get("address").is_some()) =>
                    {
                        ensure!(
                            v["encrypted"] != true && v["encrypted"] != "true",
                            "Encrypted firmware images are unsupported"
                        );
                        recipe.parts.extend(part_specs(v)?);
                    }
                    "write_flash_args" | "upload_flags" | "extra_esptool_args" if v.is_array() => {
                        let args: Vec<String> = serde_json::from_value(v.clone())?;
                        arguments(&args, recipe, false)?;
                    }
                    "application_offset" | "app_offset" | "firmware_offset" => {
                        recipe.app_offset = Some(number(v)?)
                    }
                    "chip" | "mcu" | "board_build.mcu" if v.is_string() => {
                        recipe.metadata["chip"] = v.clone()
                    }
                    "baud_rate" | "upload_speed" => recipe.metadata["baud_rate"] = v.clone(),
                    "reset_before" | "before" => recipe.metadata["before"] = v.clone(),
                    "reset_after" | "after" => recipe.metadata["after"] = v.clone(),
                    "skip_flashed" | "skip" => recipe.metadata["skip_flashed"] = v.clone(),
                    "erase_all" | "erase" => recipe.metadata["erase_all"] = v.clone(),
                    "encrypt" | "encrypted" if v == true || v == "true" => {
                        bail!("Encrypted firmware images are unsupported")
                    }
                    _ => json_recipe(v, recipe)?,
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn discover(build: &Path) -> Result<Recipe> {
    for name in [
        "flasher_args.json",
        "flash_args",
        "flash_project_args",
        "upload_args",
        "upload_flags.json",
        "idedata.json",
    ] {
        let path = build.join(name);
        if !path.is_file() {
            continue;
        }
        let data = read_recipe(&path)?;
        let mut recipe = if name.ends_with(".json") {
            let mut result = Recipe::default();
            let raw = serde_json::from_str(&data).with_context(|| format!("Invalid {name}"))?;
            json_recipe(&raw, &mut result)?;
            result
        } else {
            text_recipe(&data, false)?
        };
        if !recipe.parts.is_empty() || name == "idedata.json" {
            recipe.source = if recipe.parts.is_empty() {
                "build-artifact-fallback".into()
            } else {
                path.display().to_string()
            };
            return Ok(recipe);
        }
    }
    Ok(Recipe {
        source: "build-artifact-fallback".into(),
        ..Recipe::default()
    })
}

fn boot_app0(project: &Path, build: &Path) -> Option<PathBuf> {
    [
        build.join("boot_app0.bin"),
        project.join("boot_app0.bin"),
        project.join("tools/boot_app0.bin"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .or_else(|| {
        let framework = dirs::home_dir()?.join(".platformio/packages/framework-arduinoespressif32");
        let path = framework.join("tools/partitions/boot_app0.bin");
        path.is_file().then_some(path)
    })
}

// Build folders are often copied from a different host. Prefer bytes in the
// selected environment and never trust an arbitrary absolute metadata path.
fn resolve_image(project: &Path, build: &Path, raw: &str) -> Result<PathBuf> {
    let raw = raw.replace('\\', "/");
    let path = Path::new(&raw);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid PlatformIO filename")?;
    ensure!(
        name.to_ascii_lowercase().ends_with(".bin"),
        "Expected a BIN image: {name}"
    );
    let candidate = if let Some((_, suffix)) = raw
        .split_once("/.pio/build/")
        .or_else(|| raw.split_once(".pio/build/"))
    {
        let (env, relative) = suffix.split_once('/').context("Incomplete build path")?;
        ensure!(
            build.file_name().is_some_and(|n| n == env),
            "Recipe refers to a different build environment"
        );
        build.join(relative_path(relative)?)
    } else if path.is_absolute() || raw.contains(':') {
        build.join(name)
    } else {
        [build, project]
            .iter()
            .map(|dir| dir.join(path))
            .find(|p| p.is_file())
            .unwrap_or_else(|| build.join(name))
    };
    if name == "boot_app0.bin" && !candidate.is_file() {
        return boot_app0(project, build).context(
            "Build requires boot_app0.bin. Place the matching framework file in the build folder.",
        );
    }
    let canonical = candidate
        .canonicalize()
        .with_context(|| format!("Missing build image {name}"))?;
    ensure!(
        canonical.starts_with(project) && canonical.is_file() && !candidate.is_symlink(),
        "Build image must be a regular file inside the selected project: {name}"
    );
    if canonical.starts_with(project.join(".pio/build")) {
        ensure!(
            canonical.starts_with(build),
            "Recipe refers to a different build environment"
        );
    }
    Ok(canonical)
}

fn target_chip(
    options: &Value,
    recipe: &Recipe,
    build: &Path,
    ini: &str,
    env: &str,
) -> Result<Option<String>> {
    let requested = chip_name(text(options, "chip")?.unwrap_or(""))?;
    let mut chip = chip_name(text(&recipe.metadata, "chip")?.unwrap_or(""))?;
    let mut hints = None;
    if build.join("idedata.json").is_file() {
        let data = read_recipe(&build.join("idedata.json"))?;
        let raw: Value = serde_json::from_str(&data)?;
        if let Some(defines) = raw.get("defines") {
            hints = chip_hint(&defines.to_string())?;
        }
    }
    let board = board_chip(ini, env)?;
    if chip.is_none() {
        chip = board
            .or(hints.filter(|hint| hint != "esp32"))
            .or(chip_hint(env)?);
    }
    // The firmware itself can identify the MCU even with no platformio.ini.
    for name in ["firmware.bin", "application.bin", "bootloader.bin"] {
        let path = build.join(name);
        if !path.is_file() || path.is_symlink() {
            continue;
        }
        let mut header = [0; 24];
        if File::open(path)?.read_exact(&mut header).is_ok()
            && let Some(id) = image_chip(&header)?
        {
            ensure!(
                chip.as_deref().is_none_or(|c| c == id),
                "Build target conflicts with {name}"
            );
            chip = Some(id.into());
        }
    }
    ensure!(
        requested.is_none() || chip.is_none() || requested == chip,
        "Selected chip conflicts with build target"
    );
    Ok(requested.or(chip))
}

fn images(
    project: &Path,
    build: &Path,
    recipe: &Recipe,
    chip: Option<&str>,
) -> Result<Vec<(u32, PathBuf)>> {
    let mut result = BTreeSet::new();
    let boot_offset = if chip == Some("esp32s3") { 0 } else { 0x1000 };
    let mut has_app = false;
    let mut has_boot_app0 = false;
    for (address, name) in &recipe.parts {
        let path = resolve_image(project, build, name)?;
        let file = path.file_name().unwrap();
        has_app |= file == "firmware.bin"
            || file == "application.bin"
            || *address == recipe.app_offset.unwrap_or(0x10000);
        has_boot_app0 |= file == "boot_app0.bin";
        let offset = if file == "bootloader.bin" && *address == 0x1000 {
            boot_offset
        } else {
            *address
        };
        result.insert((offset, path));
    }
    if recipe.parts.is_empty() {
        if build.join("bootloader.bin").is_file() {
            ensure!(
                chip.is_some(),
                "Select the target chip to determine the bootloader offset"
            );
            result.insert((boot_offset, build.join("bootloader.bin")));
        }
        if let Some(name) = ["partitions.bin", "partition-table.bin"]
            .into_iter()
            .find(|name| build.join(name).is_file())
        {
            result.insert((0x8000, build.join(name)));
        }
    }
    if !has_app {
        if let Some(name) = ["firmware.bin", "application.bin"]
            .into_iter()
            .find(|name| build.join(name).is_file())
        {
            result.insert((recipe.app_offset.unwrap_or(0x10000), build.join(name)));
        } else {
            ensure!(
                !recipe.parts.is_empty() && result.iter().any(|p| p.0 >= 0x10000),
                "Build is missing firmware.bin"
            );
        }
    }
    if !has_boot_app0
        && chip.is_some()
        && result.iter().any(|p| p.0 < 0xe000)
        && let Some(boot) = boot_app0(project, build)
    {
        result.insert((0xe000, boot));
    }
    Ok(result.into_iter().collect())
}

fn output_path(library: &Path, options: &Value, name: &str) -> Result<PathBuf> {
    let library = library.canonicalize()?;
    let Some(raw) = text(options, "output_dir")? else {
        return Ok(library.join(safe_folder(name)));
    };
    let path = expand(Path::new(raw));
    let path = library.join(path);
    let parent = path
        .parent()
        .context("Invalid output folder")?
        .canonicalize()?;
    ensure!(
        parent.starts_with(&library),
        "Choose an output folder in the firmware library"
    );
    let leaf = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid output folder")?;
    let destination = parent.join(relative_path(leaf)?);
    for c in destination.strip_prefix(&library)?.iter() {
        relative_path(c.to_str().context("Invalid output folder")?)?;
    }
    Ok(destination)
}

pub fn create(options: &Value, library: &Path) -> Result<Value> {
    let name = text(options, "name")?.context("Provide a package name")?;
    let destination = output_path(library, options, name)?;
    let mut project = expand(Path::new(
        text(options, "project_dir")?.context("Choose a PlatformIO project")?,
    ));
    while !project.join(".pio/build").is_dir()
        && project.file_name().is_some()
        && project.file_name() == project.parent().and_then(Path::file_name)
    {
        project.pop();
    }
    let project = project
        .canonicalize()
        .context("PlatformIO project not found")?;
    let ini = if project.join("platformio.ini").is_file() {
        read_recipe(&project.join("platformio.ini"))?
    } else {
        String::new()
    };
    let env = environment(&project, &ini, text(options, "environment")?)?;
    let build = project
        .join(".pio/build")
        .join(relative_path(&env)?)
        .canonicalize()?;
    ensure!(
        build.starts_with(&project),
        "Build must be within the project"
    );
    let recipe = discover(&build)?;
    let chip = target_chip(options, &recipe, &build, &ini, &env)?;
    let sources = images(&project, &build, &recipe, chip.as_deref())?;
    let metadata = json!({"name":name, "version":options["version"], "chip":chip,
        "source_environment":env, "source_project_dir":project});
    let package = publish_sources(options, &destination, &recipe, sources, metadata)?;
    Ok(
        json!({"ok":true, "manifest_path":package.manifest_path, "package":package.to_dict(), "source":recipe.source}),
    )
}

/// CLI-only import. Treat the command as data, including everything preceding
/// write-flash. No process is launched and no serial port is ever opened.
pub fn from_esptool_command(options: &Value) -> Result<Value> {
    let name = text(options, "name")?.context("Provide a package name")?;
    let cwd = std::env::current_dir()?;
    let (input, base) = match (text(options, "command")?, text(options, "command_file")?) {
        (Some(command), None) => (command.to_owned(), cwd.clone()),
        (None, Some(path)) => {
            let path = cwd.join(expand(Path::new(path)));
            let contents = read_recipe(&path).context("Cannot read esptool command file")?;
            (
                contents,
                path.parent().context("Invalid command file")?.to_owned(),
            )
        }
        _ => bail!("Supply either --command or --command-file"),
    };
    let recipe = text_recipe(&input, true)?;
    ensure!(
        !recipe.parts.is_empty(),
        "Expected at least one flash address and file"
    );
    let chip = text(options, "chip")?
        .or(text(&recipe.metadata, "chip")?)
        .unwrap_or("auto");
    let mut sources = Vec::new();
    for (address, filename) in &recipe.parts {
        let path = base.join(expand(Path::new(filename)));
        ensure!(
            path.is_file() && !path.is_symlink(),
            "Missing or invalid firmware image {}",
            path.display()
        );
        sources.push((*address, path));
    }
    let out = text(options, "output_dir")?.context("Choose a package output folder")?;
    let out = cwd.join(expand(Path::new(out)));
    let leaf = out
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid output folder")?;
    let parent = out.parent().context("Invalid output folder")?;
    fs::create_dir_all(parent)?;
    let destination = parent.canonicalize()?.join(relative_path(leaf)?);
    let metadata = json!({"name":name,"version":options["version"],"chip":chip_name(chip)?});
    let package = publish_sources(options, &destination, &recipe, sources, metadata)?;
    let manifest = crate::firmware::manifest_json(&package.manifest_path)?;
    Ok(
        json!({"ok":true, "manifest_path":package.manifest_path, "part_count":package.parts.len(),
        "manifest":manifest, "package":package.to_dict()}),
    )
}

fn publish_sources(
    options: &Value,
    destination: &Path,
    recipe: &Recipe,
    sources: Vec<(u32, PathBuf)>,
    mut raw: Value,
) -> Result<crate::firmware::Package> {
    let tmp = tempfile::Builder::new()
        .prefix(IMPORT_PREFIX)
        .tempdir_in(destination.parent().unwrap())?;
    let ready = tmp.path().join("ready");
    fs::create_dir(&ready)?;
    let mut names = HashSet::new();
    let mut parts = Vec::new();
    let mut remaining = MAX_FLASH as u64;
    for (address, file) in sources {
        let metadata = file.symlink_metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= remaining,
            "Invalid or oversized firmware image"
        );
        let mut filename = file.file_name().unwrap().to_string_lossy().into_owned();
        ensure!(
            !filename.eq_ignore_ascii_case(MANIFEST),
            "A manifest cannot be a flash image"
        );
        let mut index = 1;
        while !names.insert(filename.to_ascii_lowercase()) {
            filename = format!(
                "{}_{index}.bin",
                file.file_stem().unwrap().to_string_lossy()
            );
            index += 1;
        }
        let mut out = File::create_new(ready.join(relative_path(&filename)?))?;
        let size = io::copy(&mut File::open(&file)?.take(metadata.len() + 1), &mut out)?;
        ensure!(
            size == metadata.len(),
            "Build changed while reading {}",
            file.display()
        );
        remaining -= size;
        parts.push(json!({"address":format!("0x{address:08x}"),"file":filename}));
    }
    let application_only = parts.len() == 1 && number(&parts[0]["address"])? >= 0x10000;
    raw["parts"] = Value::Array(parts);
    raw["extra_esptool_args"] = json!(recipe.arguments);
    raw["application_only"] = json!(application_only);
    for key in ["baud_rate", "before", "after", "skip_flashed", "erase_all"] {
        if !options[key].is_null() {
            raw[key] = options[key].clone();
        } else if !recipe.metadata[key].is_null() {
            raw[key] = recipe.metadata[key].clone();
        }
    }
    if !raw["baud_rate"].is_null() {
        raw["baud_rate"] = json!(number(&raw["baud_rate"])?);
    }
    fs::write(ready.join(MANIFEST), serde_json::to_vec_pretty(&raw)?)?;
    let package = crate::firmware::load(&ready.join(MANIFEST))?;
    let (package, _) = publish(&ready, destination, package, false)?;
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firmware::{load, scan};

    #[test]
    fn command_import_uses_literal_arguments_and_validated_overrides() -> Result<()> {
        let root = tempfile::tempdir()?;
        let app = root.path().join("firmware image.bin");
        let marker = root.path().join("must-not-exist");
        fs::write(&app, b"image")?;
        let command = format!(
            "touch '{}' && esptool --chip esp32 --port COM4 --baud 921600 \
             --before default-reset --after hard-reset write-flash -z --flash-mode dio \
             --flash-size detect --flash-freq 40m 0x10000 '{}'",
            marker.display(),
            app.display()
        );
        let result = from_esptool_command(&json!({
            "name":"Build","version":"1","command":command,
            "output_dir":root.path().join("nested/release"),
            "baud_rate":460800, "before":"no-reset"
        }))?;
        assert!(!marker.exists());
        assert_eq!(result["part_count"], 1);
        let manifest = &result["manifest"];
        assert_eq!(manifest["chip"], "esp32");
        assert_eq!(manifest["baud_rate"], 460800);
        assert_eq!(manifest["before"], "no-reset");
        assert_eq!(manifest["parts"][0]["address"], "0x00010000");
        assert_eq!(manifest["parts"][0]["file"], "firmware image.bin");
        assert!(
            root.path()
                .join("nested/release/firmware image.bin")
                .is_file()
        );
        assert_eq!(result["package"]["application_only"], true);
        Ok(())
    }

    #[test]
    fn command_file_resolves_relative_images_without_filename_collisions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("upload.txt");
        let output = root.path().join("out");
        for folder in ["boot", "app"] {
            fs::create_dir(root.path().join(folder))?;
            fs::write(root.path().join(folder).join("image.bin"), folder)?;
        }
        fs::write(
            &path,
            "esptool.py -c esp32s3 write_flash --skip-flashed \\\n0x0 boot/image.bin 0x10000 app/image.bin",
        )?;
        let options = json!({"name":"release","command_file":path,"output_dir":output});
        let result = from_esptool_command(&options)?;
        assert_eq!(result["part_count"], 2);
        assert_eq!(result["manifest"]["skip_flashed"], true);
        assert_eq!(fs::read(output.join("image.bin"))?, b"boot");
        assert_eq!(fs::read(output.join("image_1.bin"))?, b"app");
        for bad in [
            "esptool erase-flash",
            "esptool write-flash",
            "esptool write-flash 0x0",
            "esptool write-flash --force 0x0 app/image.bin",
            "esptool write-flash 0x0 boot/image.bin 0x0 app/image.bin",
            "esptool write-flash 0x10000 missing.bin",
        ] {
            fs::write(&path, bad)?;
            assert!(from_esptool_command(&options).is_err());
        }
        assert_eq!(fs::read(output.join("image.bin"))?, b"boot");
        Ok(())
    }

    fn build(project: &Path, env: &str) -> Result<PathBuf> {
        let path = project.join(".pio/build").join(env);
        fs::create_dir_all(&path)?;
        for name in [
            "firmware.bin",
            "bootloader.bin",
            "partitions.bin",
            "boot_app0.bin",
        ] {
            fs::write(path.join(name), b"build data")?;
        }
        Ok(path)
    }

    #[test]
    fn selects_environment_and_corrects_legacy_s3_upload_offset() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let s3 = build(&project, "s3")?;
        let classic = build(&project, "classic")?;
        fs::write(
            project.join("platformio.ini"),
            "[platformio]\ndefault_envs = s3\n[env:classic]\nboard = esp32dev\n[env:s3]\nboard = esp32-s3-devkitc-1\n",
        )?;
        fs::write(
            classic.join("idedata.json"),
            r#"{"defines":["ARDUINO_ARCH_ESP32"]}"#,
        )?;
        fs::write(
            s3.join("flash_args"),
            "esptool --chip esp32s3 --baud 460800 write-flash -z --flash-mode dio 0x1000 bootloader.bin 0x8000 partitions.bin 0x10000 firmware.bin",
        )?;
        let mut options = json!({"name":"Build","project_dir":project.join("project")});
        let package = create(&options, root.path())?["package"].clone();
        assert_eq!(package["source_environment"], "s3");
        assert_eq!(package["chip"], "esp32s3");
        assert_eq!(package["baud_rate"], 460800);
        assert_eq!(package["parts"][0]["address"], "0x00000000");
        assert_eq!(package["parts"][2]["address"], "0x0000e000");
        options["environment"] = json!("classic");
        let next = create(&options, root.path())?["package"].clone();
        assert_eq!(next["chip"], "esp32");
        assert_eq!(next["parts"][0]["address"], "0x00001000");
        options["chip"] = json!("esp32s3");
        assert!(create(&options, root.path()).is_err());
        assert_eq!(scan(root.path())?.len(), 2);
        Ok(())
    }

    #[test]
    fn relocated_build_uses_local_files_and_preserves_revisions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let build = build(&project, "s3")?;
        let raw = json!({"mcu":"esp32s3", "extra":{"application_offset":"0x20000","flash_images":[
            {"offset":0,"path":"C:\\other\\.pio\\build\\s3\\bootloader.bin"},
            {"offset":32768,"path":"/old/.pio/build/s3/partitions.bin"},
            {"offset":57344,"path":"/old/framework/boot_app0.bin"}
        ]}});
        fs::write(build.join("idedata.json"), raw.to_string())?;
        let options = json!({"name":"factory","project_dir":project, "output_dir":root.path().join("release")});
        let result = create(&options, root.path())?;
        assert_eq!(result["package"]["parts"][3]["address"], "0x00020000");
        let first = Path::new(result["manifest_path"].as_str().unwrap());
        assert_eq!(
            result["manifest_path"],
            create(&options, root.path())?["manifest_path"]
        );
        fs::write(build.join("firmware.bin"), b"new")?;
        let next = create(&options, root.path())?;
        assert_ne!(result["manifest_path"], next["manifest_path"]);
        fs::remove_file(build.join("partitions.bin"))?;
        assert!(create(&options, root.path()).is_err());
        assert_eq!(load(first)?.fingerprint, result["package"]["fingerprint"]);
        assert_eq!(
            fs::read(first.with_file_name("firmware.bin"))?,
            b"build data"
        );
        Ok(())
    }

    #[test]
    fn rejects_unsafe_paths_and_implicit_erase() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let build = build(&project, "custom")?;
        let library = root.path().join("library");
        fs::create_dir(&library)?;
        let mut options = json!({"name":"safe","project_dir":project,"chip":"ESP32-S3",
            "output_dir":root.path().join("outside")});
        assert!(create(&options, &library).is_err());
        options["output_dir"] = Value::Null;
        for recipe in [
            "-e 0x10000 firmware.bin",
            "0x10000 /old/.pio/build/other/firmware.bin",
            "0x10000 ../../../../outside.bin",
            "0x10000 ../../../../notes.txt",
        ] {
            fs::write(build.join("flash_args"), recipe)?;
            assert!(create(&options, &library).is_err());
        }
        assert_eq!(fs::read_dir(&library)?.count(), 0);
        fs::remove_file(build.join("flash_args"))?;
        assert_eq!(
            create(&options, &library)?["package"]["parts"][0]["address"],
            "0x00000000"
        );
        Ok(())
    }
}
