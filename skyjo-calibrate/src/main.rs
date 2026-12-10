//! `skyjo-calibrate`: fit fixed bot ratings for `skyjo:ffa` (design §7.6).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use game_ratings::calibrate::{CalibrationFile, validate_import};
use skyjo_calibrate::{Config, report, restamp, run};

#[derive(Parser)]
#[command(about = "Bot calibration for the skyjo:ffa rating pool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Play the calibration games, fit, run every acceptance test and write the file.
    Run {
        /// Git SHA of the engine being calibrated.
        #[arg(long)]
        engine_build: String,
        #[arg(long, default_value = "calibration/skyjo-ffa.json")]
        out: PathBuf,
        #[arg(long, default_value = "calibration/skyjo-ffa.md")]
        report: PathBuf,
        #[arg(long, default_value_t = 10_000)]
        games_per_seed: usize,
        #[arg(long, default_value_t = 2_000)]
        held_out_games: usize,
    },
    /// Re-bind a calibration to the deployed build, after replaying the golden
    /// run on this binary's engine and checking it is byte-identical.
    Restamp {
        #[arg(long)]
        engine_build: String,
        #[arg(long, default_value = "calibration/skyjo-ffa.json")]
        file: PathBuf,
        /// Where to write the re-stamped file (stdout when omitted).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Check a file against `validate_import` for a deployed build.
    Verify {
        #[arg(long)]
        engine_build: String,
        #[arg(long, default_value = "calibration/skyjo-ffa.json")]
        file: PathBuf,
    },
}

fn load(path: &PathBuf) -> Result<CalibrationFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn to_json(file: &CalibrationFile) -> Result<String, String> {
    serde_json::to_string_pretty(file)
        .map(|s| s + "\n")
        .map_err(|e| e.to_string())
}

fn main_inner() -> Result<(), String> {
    match Cli::parse().command {
        Command::Run {
            engine_build,
            out,
            report: report_path,
            games_per_seed,
            held_out_games,
        } => {
            let config = Config {
                games_per_seed,
                held_out_games,
                ..Config::standard(engine_build)
            };
            let outcome =
                run(&config, &mut |line| eprintln!("{line}")).map_err(|e| e.to_string())?;
            std::fs::write(&out, to_json(&outcome.file)?).map_err(|e| e.to_string())?;
            std::fs::write(&report_path, report(&outcome.file, Some(outcome.passes)))
                .map_err(|e| e.to_string())?;
            eprintln!("wrote {} and {}", out.display(), report_path.display());
            outcome
                .import_check
                .map_err(|e| format!("acceptance failed: {e}"))
        }
        Command::Restamp {
            engine_build,
            file,
            out,
        } => {
            let stamped = restamp(&load(&file)?, &engine_build).map_err(|e| e.to_string())?;
            let json = to_json(&stamped)?;
            match out {
                Some(path) => std::fs::write(path, json).map_err(|e| e.to_string()),
                None => {
                    print!("{json}");
                    Ok(())
                }
            }
        }
        Command::Verify { engine_build, file } => {
            validate_import(
                &load(&file)?,
                &engine_build,
                &skyjo_core::RULES_REV.to_string(),
            )
            .map_err(|e| e.to_string())?;
            eprintln!("ok");
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match main_inner() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
