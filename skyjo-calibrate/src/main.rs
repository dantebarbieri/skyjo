//! `skyjo-calibrate`: fit fixed bot ratings for `skyjo:ffa` (design §7.6).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use game_ratings::calibrate::{CalibrationFile, validate_import};
use skyjo_calibrate::networks::{compare, mean, networks};
use skyjo_calibrate::{Config, STRATEGIES, add, report, restamp, run};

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
    /// Rate one more bot against the ratings in the file, which all stay as they are.
    Add {
        #[arg(long)]
        bot: String,
        #[arg(long, default_value = "calibration/skyjo-ffa.json")]
        file: PathBuf,
        #[arg(long, default_value = "calibration/skyjo-ffa.md")]
        report: PathBuf,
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
    /// Compare the networks of a Genetic model file (`GET /api/genetic/model`).
    Networks {
        #[arg(long)]
        model: PathBuf,
        #[arg(long)]
        blocks: usize,
        #[arg(long)]
        seed: u64,
        /// Only networks with one of these names.
        #[arg(long)]
        only: Vec<String>,
        /// Also play two-player games against each bot.
        #[arg(long)]
        duels: bool,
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
        Command::Add {
            bot,
            file: path,
            report: report_path,
        } => {
            let file = add(&load(&path)?, &bot, &mut |line| eprintln!("{line}"))
                .map_err(|e| e.to_string())?;
            std::fs::write(&path, to_json(&file)?).map_err(|e| e.to_string())?;
            std::fs::write(&report_path, report(&file, None)).map_err(|e| e.to_string())?;
            validate_import(
                &file,
                &file.engine_build,
                &skyjo_core::RULES_REV.to_string(),
            )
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
        Command::Networks {
            model,
            blocks,
            seed,
            only,
            duels,
        } => compare_networks(&model, blocks, seed, &only, duels),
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

fn compare_networks(
    model: &PathBuf,
    blocks: usize,
    seed: u64,
    only: &[String],
    duels: bool,
) -> Result<(), String> {
    let text = std::fs::read_to_string(model).map_err(|e| format!("{}: {e}", model.display()))?;
    let model = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut all = networks(&model)?;
    all.retain(|n| only.is_empty() || n.names.iter().any(|name| only.contains(name)));
    let rated: Vec<&str> = STRATEGIES.into_iter().filter(|s| *s != "Random").collect();
    let run = |opponents: &[&str], players| {
        compare(&all, opponents, players, seed, blocks).map_err(|e| e.to_string())
    };
    let results = run(&rated, None)?;
    let best = (0..all.len())
        .max_by(|a, b| {
            let ahead = |i: usize| mean(results[i].iter().map(|r| r.ahead)).0;
            ahead(*a).total_cmp(&ahead(*b))
        })
        .ok_or("no networks")?;
    println!(
        "| Network | Finishes ahead of an opponent | Games won | Final score | Behind the best |"
    );
    println!("|---|---:|---:|---:|---:|");
    for (n, r) in all.iter().zip(&results) {
        let (ahead, ahead_se) = mean(r.iter().map(|r| r.ahead));
        let (won, won_se) = mean(r.iter().map(|r| r.won));
        let (score, score_se) = mean(r.iter().map(|r| r.score));
        let (gap, gap_se) = mean(results[best].iter().zip(r).map(|(b, r)| b.ahead - r.ahead));
        println!(
            "| {} | {:.2} ± {:.2} % | {:.2} ± {:.2} % | {score:.2} ± {score_se:.2} | {:.2} ± {:.2} |",
            n.names.join(", "),
            100.0 * ahead,
            100.0 * ahead_se,
            100.0 * won,
            100.0 * won_se,
            100.0 * gap,
            100.0 * gap_se,
        );
    }
    let games: usize = results[0].iter().map(|r| r.players).sum();
    println!(
        "\n{} deals, {games} games for each network. {} deals left out.",
        results[0].len(),
        blocks - results[0].len()
    );
    let names: Vec<&str> = all.iter().map(|n| n.names[0].as_str()).collect();
    println!("\n| Players | {} |", names.join(" | "));
    println!("|---|{}", "---:|".repeat(all.len()));
    for players in 2..=8 {
        let cells: Vec<String> = results
            .iter()
            .map(|r| {
                let (ahead, se) = mean(r.iter().filter(|r| r.players == players).map(|r| r.ahead));
                format!("{:.2} ± {:.2} %", 100.0 * ahead, 100.0 * se)
            })
            .collect();
        println!("| {players} | {} |", cells.join(" | "));
    }
    if duels {
        println!("\n| Two players, against | {} |", names.join(" | "));
        println!("|---|{}", "---:|".repeat(all.len()));
        for bot in STRATEGIES {
            let cells: Vec<String> = run(&[bot], Some(2))?
                .iter()
                .map(|r| {
                    let (ahead, se) = mean(r.iter().map(|r| r.ahead));
                    format!("{:.1} ± {:.1} %", 100.0 * ahead, 100.0 * se)
                })
                .collect();
            println!("| {bot} | {} |", cells.join(" | "));
        }
    }
    Ok(())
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
