use clap::{Parser, Subcommand};
use fretwire_core::{Session, backup::Backup};
use fretwire_mcp::{device::UsbDevice, document, install, snapshot_stomps};
#[derive(Parser)]
#[command(about = "Helix Floor offline diagnostics and read-only empty-bank discovery")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Prepare momentary FS8–FS11 commands for snapshots 1–4 using a verified donor.
    PrepareSnapshotStomps {
        #[arg(long)]
        target: String,
        #[arg(long)]
        donor: String,
        /// One-based donor scene with fully populated type-15 command records.
        #[arg(long)]
        donor_snapshot: usize,
        #[arg(long)]
        output: String,
    },
    ValidateExport {
        path: String,
    },
    Compare {
        expected: String,
        actual: String,
    },
    FindEmpty {
        #[arg(long)]
        setlist: i64,
        #[arg(long, default_value_t = 1)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        start_bank: i64,
    },
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let result: Result<(), String> = (|| {
        match Args::parse().command {
            Command::PrepareSnapshotStomps {
                target,
                donor,
                donor_snapshot,
                output,
            } => {
                use std::io::Write;
                let raw = snapshot_stomps::prepare(
                    &std::fs::read(target).map_err(|e| e.to_string())?,
                    &std::fs::read(donor).map_err(|e| e.to_string())?,
                    donor_snapshot,
                )?;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(output).map_err(|e| e.to_string())?;
                file.write_all(&raw).map_err(|e| e.to_string())?;
                println!(
                    "Prepared an offline candidate with momentary FS8–FS11 snapshot commands. Stage and verify on the device before saving."
                );
            }
            Command::ValidateExport { path } => {
                let b =
                    Backup::from_json(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                for p in &b.presets {
                    document::validate_source(&p.raw)?;
                    println!("Validated source {}:{} {}", p.bank, p.index, p.name);
                }
                if b.presets.is_empty() {
                    return Err("No presets".into());
                }
            }
            Command::Compare { expected, actual } => {
                document::equivalent(
                    &std::fs::read(expected).map_err(|e| e.to_string())?,
                    &std::fs::read(actual).map_err(|e| e.to_string())?,
                )?;
                println!("Models, parameters, routing, controllers and all eight snapshots match");
            }
            Command::FindEmpty {
                setlist,
                count,
                start_bank,
            } => {
                let mut s = Session::connect().map_err(|e| e.to_string())?;
                let result =
                    install::find_empty_banks(&mut UsbDevice(&mut s), setlist, count, start_bank);
                let closed = s.close().map_err(|e| e.to_string());
                println!(
                    "{}",
                    serde_json::json!({"setlist":setlist,"display_banks":result?})
                );
                closed?;
            }
        }
        Ok(())
    })();
    result.map_err(Into::into)
}
