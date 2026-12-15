use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use devicebreeder::{firmware, platformio_package};
use serde_json::json;
use std::{env, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(version, about = "DeviceBreeder • Local ESP firmware flasher")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the local dashboard and USB watcher
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Pass zero to choose an available port
        #[arg(long, default_value_t = 8787)]
        port: u16,
    },
    /// List validated firmware packages in a library
    ScanPackages {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Inspect a devicebreeder-package.json manifest and verify its images
    ValidatePackage { path: PathBuf },
    /// Create a standalone firmware package from a PlatformIO build
    CreatePackage {
        #[arg(long)]
        project_dir: PathBuf,
        #[arg(long)]
        env: Option<String>,
        #[arg(long)]
        name: String,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        chip: Option<String>,
        #[arg(long)]
        baud_rate: Option<u32>,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        after: Option<String>,
        #[arg(long)]
        skip_flashed: bool,
        #[arg(long)]
        erase_all: bool,
    },
    /// Parse an existing esptool write-flash recipe without executing it
    PackageFromCommand {
        #[arg(
            long,
            required_unless_present = "command_file",
            conflicts_with = "command_file"
        )]
        command: Option<String>,
        #[arg(long, required_unless_present = "command")]
        command_file: Option<PathBuf>,
        #[arg(long)]
        name: String,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        chip: Option<String>,
        #[arg(long, alias = "baud-rate")]
        baud: Option<u32>,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        after: Option<String>,
    },
    /// Print USB serial output until Ctrl+C
    Monitor {
        #[arg(long)]
        port: String,
        #[arg(long, default_value_t = 115200)]
        baud: u32,
    },
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let mut args: Vec<_> = env::args_os().collect();
    if args.get(1).is_none_or(|arg| {
        let arg = arg.to_string_lossy();
        matches!(arg.split('=').next(), Some("--host" | "--port"))
    }) {
        args.insert(1, "serve".into());
    }
    let cli = Cli::parse_from(args);
    let data = match cli.command.unwrap() {
        Command::Serve { host, port } => {
            devicebreeder::serve(&host, port).await?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Monitor { port, baud } => {
            devicebreeder::monitor(port, baud).await?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::ScanPackages { dir } => {
            let dir = dir.canonicalize()?;
            let packages = firmware::scan(&dir)?;
            json!({"scan_dir":dir,"count":packages.len(),"packages":packages})
        }
        Command::ValidatePackage { path } => firmware::validate(&path),
        Command::PackageFromCommand {
            command,
            command_file,
            name,
            version,
            out,
            chip,
            baud,
            before,
            after,
        } => platformio_package::from_esptool_command(&json!({
            "name": name, "version": version,
            "command": command, "command_file": command_file, "output_dir": out,
            "chip": chip, "baud_rate": baud, "before": before, "after": after,
        }))?,
        Command::CreatePackage {
            project_dir,
            env,
            name,
            version,
            out,
            chip,
            baud_rate,
            before,
            after,
            skip_flashed,
            erase_all,
        } => {
            let cwd = env::current_dir()?;
            let output = out.map(|p| cwd.join(p));
            let library = match &output {
                Some(path) => path.parent().context("Choose a package output folder")?,
                None => &cwd,
            };
            let options = json!({
                "project_dir":project_dir,"environment":env,"name":name,"version":version,
                "output_dir":output,"chip":chip,"baud_rate":baud_rate,"before":before,
                "after":after,"skip_flashed":skip_flashed.then_some(true),"erase_all":erase_all.then_some(true),
            });
            platformio_package::create(&options, library)?
        }
    };
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(if data["ok"] == false {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
