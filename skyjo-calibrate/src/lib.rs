//! Calibration harness for the `skyjo:ffa` Weng-Lin pool (design §7.6).
//!
//! Plays real `skyjo-core` games between bot strategies and fits one latent
//! μ per strategy with `game_ratings::calibrate`. The default bot (Greedy) is
//! anchored at μ = 25 (display 1500). The output is a
//! [`CalibrationFile`] that `accounts-admin calibration import` accepts.
//!
//! Every quantity is derived from fixed seeds, so a run is reproducible.

pub mod networks;

use std::collections::BTreeMap;
use std::fmt;

use game_ratings::calibrate::{
    Acceptance, CalibrationFile, Estimate, Fit, FitSpec, HeldOutCell, Model, Observation,
    Parameter, ParameterKind, Probe, Recovery, SeedSpread, SeededLineups, StrategyWinRate, duel,
    fit, free_for_all, held_out_log_loss, validate_import,
};
use game_ratings::{ALGORITHM_VERSION, RankedPlayer, WengLinRating, update_weng_lin};
use rayon::prelude::*;
use serde::Serialize;
use sha2::{Digest, Sha256};
use skyjo_core::{
    ClearerStrategy, DefensiveStrategy, GamblerStrategy, Game, GeneticStrategy, GreedyStrategy,
    MimicStrategy, RULES_REV, RandomStrategy, RusherStrategy, SaboteurStrategy, StandardRules,
    StatisticianStrategy, Strategy, SurvivorStrategy,
};

pub const POOL: &str = "skyjo:ffa";
/// The manifest's default bot; anchored at the human prior mean.
pub const ANCHOR: &str = "Greedy";
/// Played as a new human through the live update for acceptance test 4.
pub const PROBE: &str = "Statistician";

/// Room strategies that are fitted together, anchor first. Adding one here
/// changes every estimate; [`ADDED`] bots join afterwards without doing so.
pub const STRATEGIES: [&str; 10] = [
    "Greedy",
    "Random",
    "Gambler",
    "Rusher",
    "Defensive",
    "Clearer",
    "Mimic",
    "Saboteur",
    "Survivor",
    "Statistician",
];

/// Room strategies rated after the others with [`add`].
pub const ADDED: [&str; 1] = ["Genetic"];

/// Measured separately at specific seat counts, outside the mixed FFA pool.
pub const TABLE_SPECIALISTS: [&str; 1] = ["Grandmaster"];

pub const SEEDS: [u64; 5] = [
    0x5eed_0001,
    0x5eed_0002,
    0x5eed_0003,
    0x5eed_0004,
    0x5eed_0005,
];
pub const HELD_OUT_SEED: u64 = 0x5eed_00f0;
pub const SCREEN_SEED: u64 = 0x5eed_00a0;
pub const PROBE_SEED: u64 = 0x5eed_00b0;
pub const RECOVERY_SEED: u64 = 0x5eed_00c0;
pub const GOLDEN_SEED: u64 = 0x5eed_00d0;
pub const GOLDEN_GAMES: usize = 500;
pub const PROBE_GAMES: usize = 400;
/// Seed spread limit, in display points (§7.6).
pub const MAX_SPREAD: f64 = 25.0;
pub const MIN_WIN_RATE: f64 = 0.01;

#[derive(Debug)]
pub enum CalibrateError {
    UnknownStrategy(String),
    Engine(skyjo_core::SkyjoError),
    Ratings(game_ratings::Error),
    Json(String),
    GoldenMismatch { expected: String, actual: String },
}

impl fmt::Display for CalibrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownStrategy(s) => write!(f, "unknown or uncalibratable strategy: {s}"),
            Self::Engine(e) => write!(f, "engine error: {e}"),
            Self::Ratings(e) => write!(f, "ratings error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::GoldenMismatch { expected, actual } => write!(
                f,
                "golden mismatch: this engine plays differently (expected {expected}, got {actual}); recalibrate"
            ),
        }
    }
}

impl std::error::Error for CalibrateError {}

impl From<skyjo_core::SkyjoError> for CalibrateError {
    fn from(e: skyjo_core::SkyjoError) -> Self {
        Self::Engine(e)
    }
}

impl From<game_ratings::Error> for CalibrateError {
    fn from(e: game_ratings::Error) -> Self {
        Self::Ratings(e)
    }
}

pub type Result<T> = std::result::Result<T, CalibrateError>;

pub fn make_strategy(name: &str) -> Result<Box<dyn Strategy>> {
    Ok(match name {
        "Random" => Box::new(RandomStrategy),
        "Greedy" => Box::new(GreedyStrategy),
        "Defensive" => Box::new(DefensiveStrategy),
        "Clearer" => Box::new(ClearerStrategy),
        "Statistician" => Box::new(StatisticianStrategy),
        "Rusher" => Box::new(RusherStrategy),
        "Gambler" => Box::new(GamblerStrategy),
        "Survivor" => Box::new(SurvivorStrategy),
        "Mimic" => Box::new(MimicStrategy),
        "Saboteur" => Box::new(SaboteurStrategy),
        "Genetic" => Box::new(GeneticStrategy::fixed()),
        "Grandmaster" => Box::new(skyjo_core::strategies::Grandmaster),
        other => return Err(CalibrateError::UnknownStrategy(other.into())),
    })
}

/// One finished game: strategy index per seat and its competition-ranked place
/// (lower cumulative score is better; equal scores share a place).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameResult {
    pub lineup: Vec<usize>,
    pub places: Vec<usize>,
}

pub fn places(scores: &[i32]) -> Vec<usize> {
    scores
        .iter()
        .map(|s| 1 + scores.iter().filter(|o| *o < s).count())
        .collect()
}

pub fn play(ids: &[&str], lineup: &[usize], seed: u64) -> Result<GameResult> {
    let strategies = lineup
        .iter()
        .map(|&i| make_strategy(ids[i]))
        .collect::<Result<Vec<_>>>()?;
    let history = Game::new(Box::new(StandardRules), strategies, seed)?.play()?;
    Ok(GameResult {
        lineup: lineup.to_vec(),
        places: places(&history.final_scores),
    })
}

/// Random 2–8 seat lineups with seat rotation; lineups and game seeds come
/// from one `SeededLineups` stream, games are played in parallel.
pub fn simulate(ids: &[&str], seed: u64, games: usize) -> Result<Vec<GameResult>> {
    let mut rng = SeededLineups::new(seed);
    let specs = (0..games)
        .map(|i| Ok((rng.skyjo_lineup(ids.len(), i)?, rng.next_u64())))
        .collect::<Result<Vec<_>>>()?;
    specs
        .par_iter()
        .map(|(lineup, game_seed)| play(ids, lineup, *game_seed))
        .collect()
}

/// Ordered-pair composite observations, aggregated into exact multiplicities.
/// Seats sharing a strategy contribute a constant and are skipped.
pub fn observations(results: &[GameResult]) -> Result<Vec<Observation>> {
    let mut counts: BTreeMap<(usize, usize, u8), f64> = BTreeMap::new();
    for game in results {
        let seats: Vec<_> = game
            .lineup
            .iter()
            .copied()
            .zip(game.places.iter().copied())
            .collect();
        for o in free_for_all(&seats)? {
            let (a, b) = (o.terms[0].0, o.terms[1].0);
            if a != b {
                *counts.entry((a, b, (o.score * 2.0) as u8)).or_default() += o.weight;
            }
        }
    }
    Ok(counts
        .into_iter()
        .map(|((a, b, half), weight)| Observation {
            weight,
            ..duel(a, b, f64::from(half) / 2.0)
        })
        .collect())
}

pub fn spec(ids: &[&str]) -> FitSpec {
    FitSpec {
        model: Model::WengLin,
        anchor: 0,
        parameters: ids
            .iter()
            .map(|id| Parameter {
                id: (*id).into(),
                kind: ParameterKind::Bot,
            })
            .collect(),
    }
}

pub fn display(latent: f64) -> f64 {
    1500.0 + (latent - Model::WengLin.prior()) * Model::WengLin.display_scale()
}

/// Per-seat win rates; shared first places split the win.
pub fn win_rates(ids: &[&str], results: &[GameResult]) -> Vec<StrategyWinRate> {
    let mut games = vec![0_u64; ids.len()];
    let mut wins = vec![0.0_f64; ids.len()];
    for game in results {
        let winners = game.places.iter().filter(|p| **p == 1).count() as f64;
        for (&s, &place) in game.lineup.iter().zip(&game.places) {
            games[s] += 1;
            if place == 1 {
                wins[s] += 1.0 / winners;
            }
        }
    }
    ids.iter()
        .enumerate()
        .map(|(i, id)| StrategyWinRate {
            parameter_id: (*id).into(),
            games: games[i],
            wins: wins[i],
        })
        .collect()
}

/// Each bot's mean pairwise score against other strategies in held-out games.
pub fn held_out_cells(ids: &[&str], fit: &Fit, results: &[GameResult]) -> Vec<HeldOutCell> {
    let mu: Vec<f64> = fit.estimates.iter().map(|e| e.latent).collect();
    (0..ids.len())
        .map(|b| {
            let (mut games, mut pairs, mut observed, mut predicted) = (0_u64, 0_u64, 0.0, 0.0);
            for game in results {
                let mut counted = false;
                for (i, &si) in game.lineup.iter().enumerate() {
                    if si != b {
                        continue;
                    }
                    for (j, &sj) in game.lineup.iter().enumerate() {
                        if sj == b {
                            continue;
                        }
                        let (pi, pj) = (game.places[i], game.places[j]);
                        observed += if pi < pj {
                            1.0
                        } else if pi == pj {
                            0.5
                        } else {
                            0.0
                        };
                        predicted += game_ratings::weng_lin_expectation(mu[b] - mu[sj]);
                        pairs += 1;
                        counted = true;
                    }
                }
                games += u64::from(counted);
            }
            let n = pairs.max(1) as f64;
            HeldOutCell {
                id: ids[b].into(),
                games,
                observed: observed / n,
                predicted: predicted / n,
            }
        })
        .filter(|c| c.games > 0)
        .collect()
}

fn uniform(rng: &mut SeededLineups) -> f64 {
    (rng.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
}

/// Acceptance test 5: outcomes drawn from known μ (one Bernoulli per unordered
/// cross-strategy pair, over the same lineup distribution) are fitted back.
pub fn synthetic_recovery(ids: &[&str], truth: &Fit, games: usize) -> Result<Vec<Recovery>> {
    let spec = spec(ids);
    let mu: Vec<f64> = truth.estimates.iter().map(|e| e.latent).collect();
    let mut rng = SeededLineups::new(RECOVERY_SEED);
    let mut counts: BTreeMap<(usize, usize, bool), f64> = BTreeMap::new();
    for i in 0..games {
        let lineup = rng.skyjo_lineup(ids.len(), i)?;
        for x in 0..lineup.len() {
            for y in (x + 1)..lineup.len() {
                let (a, b) = (lineup[x], lineup[y]);
                if a != b {
                    let win = uniform(&mut rng) < game_ratings::weng_lin_expectation(mu[a] - mu[b]);
                    *counts.entry((a, b, win)).or_default() += 1.0;
                }
            }
        }
    }
    let obs: Vec<_> = counts
        .into_iter()
        .map(|((a, b, win), weight)| Observation {
            weight,
            ..duel(a, b, if win { 1.0 } else { 0.0 })
        })
        .collect();
    let fitted = fit(&spec, &obs)?;
    Ok(fitted
        .estimates
        .iter()
        .zip(&truth.estimates)
        .map(|(f, t)| Recovery {
            parameter_id: f.id.clone(),
            truth: t.latent,
            fitted: f.latent,
            standard_error: f.standard_error,
        })
        .collect())
}

/// Acceptance test 4: the probe strategy plays as a new human from the prior
/// through the live `update_weng_lin`, against the other bots' fixed anchors.
pub fn probe(ids: &[&str], fit: &Fit, probe_id: &str, games: usize) -> Result<Probe> {
    let p = ids
        .iter()
        .position(|id| *id == probe_id)
        .ok_or_else(|| CalibrateError::UnknownStrategy(probe_id.into()))?;
    let others: Vec<usize> = (0..ids.len()).filter(|i| *i != p).collect();
    let mut rng = SeededLineups::new(PROBE_SEED);
    let specs = (0..games)
        .map(|i| {
            let mut lineup: Vec<usize> = rng.skyjo_lineup(others.len(), i)?[1..]
                .iter()
                .map(|o| others[*o])
                .collect();
            lineup.insert(i % (lineup.len() + 1), p);
            Ok((lineup, rng.next_u64()))
        })
        .collect::<Result<Vec<_>>>()?;
    let results = specs
        .par_iter()
        .map(|(lineup, seed)| play(ids, lineup, *seed))
        .collect::<Result<Vec<_>>>()?;
    let mut human = WengLinRating::default();
    for (ended, game) in results.iter().enumerate() {
        let players: Vec<_> = game
            .lineup
            .iter()
            .zip(&game.places)
            .map(|(&s, &place)| {
                let e = &fit.estimates[s];
                RankedPlayer {
                    rating: if s == p {
                        human
                    } else {
                        WengLinRating {
                            mu: e.latent,
                            sigma: e.fixed_uncertainty,
                            ..WengLinRating::default()
                        }
                    },
                    place,
                    fixed: s != p,
                }
            })
            .collect();
        let seat = game
            .lineup
            .iter()
            .position(|s| *s == p)
            .expect("probe seated");
        human = update_weng_lin(&players, ended as i64)?[seat];
    }
    Ok(Probe {
        parameter_id: probe_id.into(),
        games: games as u64,
        final_display: display(human.mu),
        fitted_display: display(fit.estimates[p].latent),
        final_rd: human.sigma * Model::WengLin.display_scale(),
    })
}

/// Acceptance test 6: SHA-256 of a fixed-seed 500-game run and its fit.
/// Game results are hashed exactly. The fit is rounded to 1e-9 because the
/// fitter's last bit varies with float codegen (debug vs. release builds),
/// which is not a change in how the engine plays.
pub fn golden(ids: &[&str]) -> Result<String> {
    let results = simulate(ids, GOLDEN_SEED, GOLDEN_GAMES)?;
    let fitted = fit(&spec(ids), &observations(&results)?)?;
    let rounded: Vec<_> = fitted
        .estimates
        .iter()
        .map(|e| {
            (
                &e.id,
                format!("{:.9}", e.latent),
                format!("{:.9}", e.standard_error),
            )
        })
        .collect();
    let bytes = serde_json::to_vec(&(&results, &rounded, fitted.iterations))
        .map_err(|e| CalibrateError::Json(e.to_string()))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[derive(Debug, Clone)]
pub struct Config {
    pub engine_build: String,
    /// Fitting games per seed in the first pass; doubled per extra pass.
    pub games_per_seed: usize,
    pub held_out_games: usize,
    pub max_passes: usize,
    /// Strategies considered; the first is the anchor.
    pub strategies: Vec<&'static str>,
    pub probe: &'static str,
}

impl Config {
    pub fn standard(engine_build: String) -> Self {
        Self {
            engine_build,
            games_per_seed: 10_000,
            held_out_games: 2_000,
            max_passes: 3,
            strategies: STRATEGIES.to_vec(),
            probe: PROBE,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub file: CalibrationFile,
    pub passes: usize,
    /// `validate_import` against the run's own build and the current rules.
    pub import_check: std::result::Result<(), String>,
}

/// Runs the full §7.6 pipeline. Progress goes to `log`.
pub fn run(config: &Config, log: &mut dyn FnMut(&str)) -> Result<Outcome> {
    let all = &config.strategies;
    log(&format!(
        "screening {} strategies over {} games",
        all.len(),
        config.games_per_seed
    ));
    let screened = win_rates(all, &simulate(all, SCREEN_SEED, config.games_per_seed)?);
    let excluded: Vec<String> = screened
        .iter()
        .filter(|r| r.wins / (r.games as f64) < MIN_WIN_RATE)
        .map(|r| r.parameter_id.clone())
        .collect();
    let ids: Vec<&str> = all
        .iter()
        .copied()
        .filter(|id| !excluded.iter().any(|e| e == id))
        .collect();
    log(&format!("excluded (<1% wins): {excluded:?}"));
    let spec = spec(&ids);

    let mut pass = 0;
    let (pooled, spreads, per_seed) = loop {
        pass += 1;
        let per_seed = config.games_per_seed << (pass - 1);
        log(&format!(
            "pass {pass}: {per_seed} games x {} seeds",
            SEEDS.len()
        ));
        let mut pooled = Vec::new();
        let mut fits = Vec::new();
        for seed in SEEDS {
            let obs = observations(&simulate(&ids, seed, per_seed)?)?;
            fits.push(fit(&spec, &obs)?);
            pooled.extend(obs);
        }
        let spreads: Vec<SeedSpread> = (0..ids.len())
            .map(|b| SeedSpread {
                parameter_id: ids[b].into(),
                estimates: fits.iter().map(|f| f.estimates[b].latent).collect(),
            })
            .collect();
        let worst = spreads.iter().map(spread_display).fold(0.0, f64::max);
        log(&format!(
            "pass {pass}: worst seed spread {worst:.1} display points"
        ));
        if worst <= MAX_SPREAD || pass >= config.max_passes {
            break (pooled, spreads, per_seed);
        }
    };
    let fitted = fit(&spec, &pooled)?;

    log("held-out games");
    let held = simulate(&ids, HELD_OUT_SEED, config.held_out_games)?;
    let (loss, baseline) = held_out_log_loss(&spec, &fitted, &observations(&held)?)?;
    log("live-path probe");
    let probe = probe(&ids, &fitted, config.probe, PROBE_GAMES)?;
    log("synthetic recovery");
    let recovery = synthetic_recovery(&ids, &fitted, per_seed)?;
    log("golden runs");
    let golden_sha256 = golden(&ids)?;
    let repeated_golden_sha256 = golden(&ids)?;

    let file = CalibrationFile {
        format_version: 1,
        algo_version: ALGORITHM_VERSION.into(),
        pool: POOL.into(),
        engine_build: config.engine_build.clone(),
        rules_version: RULES_REV.to_string(),
        fitting_games: (per_seed * SEEDS.len()) as u64,
        held_out_games: config.held_out_games as u64,
        seeds: SEEDS.to_vec(),
        held_out_seed: HELD_OUT_SEED,
        spec,
        fit: fitted.clone(),
        excluded_strategies: excluded,
        win_rates: screened,
        acceptance: Acceptance {
            held_out_cells: held_out_cells(&ids, &fitted, &held),
            held_out_log_loss: loss,
            equal_strength_log_loss: baseline,
            probe,
            synthetic_recovery: recovery,
            golden_games: GOLDEN_GAMES as u64,
            golden_sha256,
            repeated_golden_sha256,
            seed_spreads: spreads,
        },
    };
    let import_check = validate_import(&file, &config.engine_build, &RULES_REV.to_string())
        .map_err(|e| e.to_string());
    Ok(Outcome {
        file,
        passes: pass,
        import_check,
    })
}

/// Fits only the last bot of `spec`; the others keep their latents. The same
/// penalized likelihood as `game_ratings::calibrate::fit`, in one dimension.
fn fit_last(spec: &FitSpec, known: &[Estimate], observations: &[Observation]) -> Result<Estimate> {
    let last = known.len();
    let model = spec.model;
    let games: Vec<(f64, f64, f64)> = observations
        .iter()
        .filter_map(|o| match (o.terms[0].0, o.terms[1].0) {
            (a, b) if a == last => Some((known[b].latent, o.score, o.weight)),
            (a, b) if b == last => Some((known[a].latent, 1.0 - o.score, o.weight)),
            _ => None,
        })
        .collect();
    let precision = model.prior_width().powi(-2);
    let mut latent = model.prior();
    for _ in 0..100 {
        let mut gradient = (model.prior() - latent) * precision;
        let mut information = precision;
        for (other, score, weight) in &games {
            let p = game_ratings::weng_lin_expectation(latent - other);
            gradient += weight * (score - p) / model.scale();
            information += weight * p * (1.0 - p) / model.scale().powi(2);
        }
        let step = gradient / information;
        if step.abs() < 1e-9 {
            let standard_error = information.sqrt().recip();
            return Ok(Estimate {
                id: spec.parameters[last].id.clone(),
                kind: ParameterKind::Bot,
                latent,
                standard_error,
                interval_95: [
                    latent - 1.96 * standard_error,
                    latent + 1.96 * standard_error,
                ],
                fixed_uncertainty: standard_error.max(model.uncertainty_floor()),
            });
        }
        latent += step.clamp(-5.0, 5.0);
    }
    Err(game_ratings::Error::NonConvergence.into())
}

/// Rates one more bot without moving anyone: every estimate in `file` stays as
/// it is, and the new bot is fitted against them in games of the whole pool.
/// The acceptance tests are run again with the new bot in the pool.
pub fn add(
    file: &CalibrationFile,
    bot: &str,
    log: &mut dyn FnMut(&str),
) -> Result<CalibrationFile> {
    if TABLE_SPECIALISTS.contains(&bot) {
        return Err(CalibrateError::UnknownStrategy(format!(
            "{bot} is rated separately by table size"
        )));
    }
    log("checking that the engine still plays as it was calibrated");
    let mut ids: Vec<&str> = file.spec.parameters.iter().map(|p| p.id.as_str()).collect();
    check_golden(file, &ids)?;
    ids.push(bot);
    let last = ids.len() - 1;
    let spec = spec(&ids);
    let per_seed = file.fitting_games as usize / SEEDS.len();
    let (mut pooled, mut spread, mut rates) = (Vec::new(), Vec::new(), None);
    for seed in SEEDS {
        log(&format!("{per_seed} games, seed {seed}"));
        let results = simulate(&ids, seed, per_seed)?;
        let obs = observations(&results)?;
        spread.push(fit_last(&spec, &file.fit.estimates, &obs)?.latent);
        pooled.extend(obs);
        rates.get_or_insert_with(|| win_rates(&ids, &results));
    }

    let mut out = file.clone();
    out.fit
        .estimates
        .push(fit_last(&spec, &file.fit.estimates, &pooled)?);
    out.win_rates.extend(rates.and_then(|mut r| r.pop()));
    log("acceptance");
    let held = simulate(&ids, HELD_OUT_SEED, file.held_out_games as usize)?;
    let (loss, baseline) = held_out_log_loss(&spec, &out.fit, &observations(&held)?)?;
    let a = &mut out.acceptance;
    a.held_out_cells = held_out_cells(&ids, &out.fit, &held);
    a.held_out_log_loss = loss;
    a.equal_strength_log_loss = baseline;
    a.probe = probe(
        &ids,
        &out.fit,
        &file.acceptance.probe.parameter_id,
        PROBE_GAMES,
    )?;
    a.synthetic_recovery = synthetic_recovery(&ids, &out.fit, per_seed)?;
    a.golden_sha256 = golden(&ids)?;
    a.repeated_golden_sha256 = golden(&ids)?;
    a.seed_spreads.push(SeedSpread {
        parameter_id: ids[last].into(),
        estimates: spread,
    });
    out.spec = spec;
    Ok(out)
}

pub fn spread_display(s: &SeedSpread) -> f64 {
    let max = s
        .estimates
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let min = s.estimates.iter().copied().fold(f64::INFINITY, f64::min);
    (max - min) * Model::WengLin.display_scale()
}

fn check_golden(file: &CalibrationFile, ids: &[&str]) -> Result<()> {
    let actual = golden(ids)?;
    if actual != file.acceptance.golden_sha256 {
        return Err(CalibrateError::GoldenMismatch {
            expected: file.acceptance.golden_sha256.clone(),
            actual,
        });
    }
    Ok(())
}

/// Re-binds a calibration to a deployed engine build after proving, via the
/// fixed-seed golden, that the deployed engine plays byte-identically.
pub fn restamp(file: &CalibrationFile, engine_build: &str) -> Result<CalibrationFile> {
    let ids: Vec<&str> = file.spec.parameters.iter().map(|p| p.id.as_str()).collect();
    check_golden(file, &ids)?;
    let mut out = file.clone();
    out.engine_build = engine_build.into();
    validate_import(&out, engine_build, &RULES_REV.to_string())?;
    Ok(out)
}

/// Markdown summary of a calibration file.
pub fn report(file: &CalibrationFile, passes: Option<usize>) -> String {
    let mut s = String::new();
    let w = |s: &mut String, line: String| {
        s.push_str(&line);
        s.push('\n');
    };
    w(&mut s, format!("# `{}` bot calibration\n", file.pool));
    w(
        &mut s,
        format!(
            "Rules version {}, engine build `{}`, {} ({}). {} fitting games over seeds {:?}{}; {} held-out games (seed {}).\n",
            file.rules_version,
            file.engine_build,
            file.algo_version,
            "Weng-Lin BT-full, display = 1500 + 40(μ − 25)",
            file.fitting_games,
            file.seeds,
            passes
                .map(|p| format!(" after {p} pass(es)"))
                .unwrap_or_default(),
            file.held_out_games,
            file.held_out_seed,
        ),
    );
    w(
        &mut s,
        "| Strategy | μ | Display | SE (display) | 95 % interval (display) | Fixed σ | Seed spread (display) | Win rate |".into(),
    );
    w(&mut s, "|---|---:|---:|---:|---|---:|---:|---:|".into());
    let mut rows: Vec<_> = file.fit.estimates.iter().enumerate().collect();
    rows.sort_by(|a, b| b.1.latent.total_cmp(&a.1.latent));
    let rate = |id: &str| {
        file.win_rates
            .iter()
            .find(|r| r.parameter_id == id)
            .map(|r| format!("{:.1} %", 100.0 * r.wins / r.games as f64))
            .unwrap_or_default()
    };
    for (i, e) in rows {
        let spread = file
            .acceptance
            .seed_spreads
            .iter()
            .find(|sp| sp.parameter_id == e.id)
            .map(spread_display)
            .unwrap_or(0.0);
        w(
            &mut s,
            format!(
                "| {}{} | {:.3} | {:.0} | {:.1} | {:.0} – {:.0} | {:.3} | {:.1} | {} |",
                e.id,
                if i == file.spec.anchor {
                    " (anchor)"
                } else {
                    ""
                },
                e.latent,
                display(e.latent),
                e.standard_error * Model::WengLin.display_scale(),
                display(e.interval_95[0]),
                display(e.interval_95[1]),
                e.fixed_uncertainty,
                spread,
                rate(&e.id),
            ),
        );
    }
    for id in &file.excluded_strategies {
        w(
            &mut s,
            format!(
                "| {id} (excluded, < 1 % wins) | – | – | – | – | – | – | {} |",
                rate(id)
            ),
        );
    }
    let a = &file.acceptance;
    w(&mut s, "\n## Acceptance\n".into());
    w(
        &mut s,
        "| Held-out cell | Games | Observed | Predicted | Pass |".into(),
    );
    w(&mut s, "|---|---:|---:|---:|---|".into());
    for c in &a.held_out_cells {
        w(
            &mut s,
            format!(
                "| {} | {} | {:.4} | {:.4} | {} |",
                c.id,
                c.games,
                c.observed,
                c.predicted,
                if c.passes() { "yes" } else { "**no**" }
            ),
        );
    }
    w(
        &mut s,
        format!(
            "\n- Held-out log-loss {:.5} vs. all-equal {:.5}.",
            a.held_out_log_loss, a.equal_strength_log_loss
        ),
    );
    w(
        &mut s,
        format!(
            "- Live-path probe ({}, {} games): final {:.1} vs. fitted {:.1}, RD {:.1} (limit 2 × RD = {:.1}).",
            a.probe.parameter_id,
            a.probe.games,
            a.probe.final_display,
            a.probe.fitted_display,
            a.probe.final_rd,
            2.0 * a.probe.final_rd
        ),
    );
    let worst = a
        .synthetic_recovery
        .iter()
        .filter(|r| r.standard_error > 0.0)
        .map(|r| (r.fitted - r.truth).abs() / r.standard_error)
        .fold(0.0, f64::max);
    w(
        &mut s,
        format!("- Synthetic recovery: worst |fitted − truth| = {worst:.2} SE (limit 3)."),
    );
    w(
        &mut s,
        format!(
            "- Golden {}-game run: `{}` (repeat {}).",
            a.golden_games,
            a.golden_sha256,
            if a.golden_sha256 == a.repeated_golden_sha256 {
                "identical"
            } else {
                "**differs**"
            }
        ),
    );
    w(&mut s, "\n## Notes\n".into());
    w(
        &mut s,
        "- `Genetic` was added later (`skyjo-calibrate add`): fitted against the other bots' ratings, which stayed exactly as they were. The acceptance tests were run again with it in the pool. Its network: `calibration/genetic.md`.".into(),
    );
    w(
        &mut s,
        "- SE is the composite-likelihood standard error, which ignores the correlation between pairs in one game, so it is optimistic; the seed spread is the honest variability. Fixed σ is floored at 0.5 (20 display points).".into(),
    );
    w(
        &mut s,
        "- Regenerate with `cargo run --release -p skyjo-calibrate -- run --engine-build <sha>`, then `skyjo-calibrate add --bot Genetic`; re-bind to a deployed build with `skyjo-calibrate restamp`.".into(),
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_share_ties_and_rank_lowest_score_first() {
        assert_eq!(places(&[40, 12, 40, 101]), vec![2, 1, 2, 4]);
        assert_eq!(places(&[5, 5]), vec![1, 1]);
    }

    #[test]
    fn knows_every_bot_of_the_manifest_and_no_other() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../bots.json")).unwrap();
        let mut bots: Vec<_> = manifest["bots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["strategy"].as_str().unwrap())
            .collect();
        let mut known: Vec<_> = STRATEGIES
            .into_iter()
            .chain(ADDED)
            .chain(TABLE_SPECIALISTS)
            .collect();
        bots.sort_unstable();
        known.sort_unstable();
        assert_eq!(bots, known);
        for name in known {
            assert_eq!(make_strategy(name).unwrap().name(), name);
        }
        assert!(matches!(
            make_strategy("Genetic:Gen 50"),
            Err(CalibrateError::UnknownStrategy(_))
        ));
    }

    #[test]
    fn observations_aggregate_ordered_pairs_and_skip_mirror_seats() {
        let results = vec![GameResult {
            lineup: vec![0, 1, 1],
            places: vec![1, 2, 2],
        }];
        let obs = observations(&results).unwrap();
        // (0 ahead of 1) twice, (1 behind 0) twice; the 1-vs-1 tie is skipped.
        assert_eq!(obs.len(), 2);
        assert_eq!(obs.iter().map(|o| o.weight).sum::<f64>(), 4.0);
    }

    #[test]
    fn small_fixed_seed_run_is_deterministic_with_exact_anchor() {
        let config = Config {
            engine_build: "test".into(),
            games_per_seed: 60,
            held_out_games: 40,
            max_passes: 1,
            strategies: vec!["Greedy", "Random", "Statistician"],
            probe: "Statistician",
        };
        let run_json = || {
            let out = run(&config, &mut |_| {}).unwrap();
            assert_eq!(out.file.fit.estimates[0].latent, 25.0);
            assert_eq!(
                out.file.acceptance.golden_sha256,
                out.file.acceptance.repeated_golden_sha256
            );
            serde_json::to_string(&out.file).unwrap()
        };
        assert_eq!(run_json(), run_json());
    }

    #[test]
    fn genetic_plays_with_the_documented_network() {
        let bytes: Vec<u8> = skyjo_core::genetic_nn::network()
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let sum: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(include_str!("../../calibration/genetic.md").contains(&sum));
    }

    #[test]
    fn adding_a_bot_moves_no_other() {
        let config = Config {
            engine_build: "test".into(),
            games_per_seed: 100,
            held_out_games: 40,
            max_passes: 1,
            strategies: vec!["Greedy", "Gambler", "Statistician"],
            probe: "Statistician",
        };
        let before = run(&config, &mut |_| {}).unwrap();
        let after = add(&before.file, "Genetic", &mut |_| {}).unwrap();
        assert_eq!(after.fit.estimates[..3], before.file.fit.estimates[..]);
        assert_eq!(after.fit.estimates[3].id, "Genetic");
        assert!(after.fit.estimates[3].latent < 25.0);
        assert_eq!(
            after.fit.estimates.len(),
            after.acceptance.held_out_cells.len()
        );
    }

    #[test]
    fn the_last_bot_is_fitted_as_the_full_fit_would() {
        let ids = ["Greedy", "Genetic"];
        let obs = observations(&simulate(&ids, 1, 200).unwrap()).unwrap();
        let full = fit(&spec(&ids), &obs).unwrap();
        let last = fit_last(&spec(&ids), &full.estimates[..1], &obs).unwrap();
        assert!((last.latent - full.estimates[1].latent).abs() < 1e-5);
        assert!((last.standard_error - full.estimates[1].standard_error).abs() < 1e-5);
    }

    #[test]
    fn committed_calibration_is_importable_and_matches_the_engine() {
        let file: CalibrationFile =
            serde_json::from_str(include_str!("../../calibration/skyjo-ffa.json")).unwrap();
        validate_import(&file, &file.engine_build, &RULES_REV.to_string())
            .expect("committed calibration must pass import for the current RULES_REV");
        // Any engine or strategy change that alters play must be recalibrated.
        restamp(&file, "deployed").expect("golden must still match the engine");
    }
}
