//! Stream a Lichess PGN database and check retroboard unmove generation
//! against every position in every game.

mod checker;
mod cli;
mod db;
mod parquet_source;
mod pgn;
mod schema;

use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use clap::Parser;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

use crate::{
    checker::{Checker, Stats},
    cli::{Action, Cli, Mode, Source, months_in_range},
    db::{Database, Failure},
    parquet_source::{GameRow, GamesSource},
    pgn::parse_movetext,
};

fn format_count(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }

    let units = [
        (1_000u128, "k"),
        (1_000_000, "M"),
        (1_000_000_000, "B"),
        (1_000_000_000_000, "T"),
    ];
    let mut unit_index = units
        .iter()
        .rposition(|(unit, _)| u128::from(value) >= *unit)
        .unwrap_or(0);
    let mut tenths = (u128::from(value) * 10).div_ceil(units[unit_index].0);
    if tenths >= 10_000 && unit_index + 1 < units.len() {
        unit_index += 1;
        tenths = (u128::from(value) * 10).div_ceil(units[unit_index].0);
    }
    let suffix = units[unit_index].1;
    if tenths.is_multiple_of(10) {
        format!("{}{suffix}", tenths / 10)
    } else {
        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
    }
}

fn progress_message(month: &str, stats: &Stats, total_games: Option<u64>) -> String {
    let games = total_games.map_or_else(
        || format_count(stats.games),
        |total| format!("{}/{}", format_count(stats.games), format_count(total)),
    );
    format!(
        "year/month={month} | games={games} | failures={}",
        format_count(stats.failures),
    )
}

fn make_progress_bar(total_games: Option<u64>) -> ProgressBar {
    match total_games {
        Some(total) => {
            let progress_bar = ProgressBar::new(total);
            progress_bar.set_style(
                ProgressStyle::with_template(
                    "{wide_bar:.cyan/blue}\n{spinner:.green} {percent}% | {msg} | \
                     eta {eta}",
                )
                .expect("valid progress bar template"),
            );
            progress_bar
        }
        None => {
            let progress_bar = ProgressBar::new_spinner();
            progress_bar.set_style(
                ProgressStyle::with_template("{spinner:.green} {msg}")
                    .expect("valid progress bar template"),
            );
            progress_bar.enable_steady_tick(Duration::from_millis(100));
            progress_bar
        }
    }
}

struct RunContext<'a> {
    multi_progress: &'a MultiProgress,
    runtime: &'a tokio::runtime::Runtime,
    threads: usize,
}

fn default_worker_threads() -> usize {
    thread::available_parallelism()
        .map(|cores| cores.get().saturating_sub(1).max(1))
        .unwrap_or(1)
}

struct WorkInner {
    games: GamesSource,
    row_index: u64,
    remaining: Option<u64>,
    eof: bool,
    stopped: bool,
    limit_stopped: bool,
}

struct WorkSource {
    inner: Mutex<WorkInner>,
}

impl WorkSource {
    fn new(games: GamesSource, start_index: u64, limit: Option<u64>) -> Self {
        Self {
            inner: Mutex::new(WorkInner {
                games,
                row_index: start_index,
                remaining: limit,
                eof: false,
                stopped: false,
                limit_stopped: false,
            }),
        }
    }

    fn next_task(&self) -> Result<Option<(u64, GameRow)>, String> {
        let mut inner = self.inner.lock().expect("work queue mutex poisoned");
        if inner.stopped || inner.eof {
            return Ok(None);
        }
        if inner.remaining == Some(0) {
            inner.limit_stopped = true;
            return Ok(None);
        }
        match inner.games.next_game()? {
            Some(game) => {
                inner.row_index += 1;
                let row_index = inner.row_index;
                if let Some(remaining) = inner.remaining.as_mut() {
                    *remaining -= 1;
                }
                Ok(Some((row_index, game)))
            }
            None => {
                inner.eof = true;
                Ok(None)
            }
        }
    }

    fn stop(&self) {
        self.inner
            .lock()
            .expect("work queue mutex poisoned")
            .stopped = true;
    }

    fn limit_stopped(&self) -> bool {
        self.inner
            .lock()
            .expect("work queue mutex poisoned")
            .limit_stopped
    }
}

enum WorkerMessage {
    Game {
        game_id: String,
        stats: Stats,
        failures: Vec<Failure>,
    },
    Error(String),
}

fn process_game(row_index: u64, game: GameRow) -> Result<(String, Stats, Vec<Failure>), String> {
    let game_id = game.game_id.unwrap_or_else(|| row_index.to_string());
    let moves = parse_movetext(&game.movetext)?;
    let mut checker = Checker::new(Stats::default());
    checker.check_game(&game_id, &moves);
    let failures = checker.take_failures();
    Ok((game_id, checker.stats, failures))
}

struct MonthOutcome {
    stats: Stats,
    completed: bool,
    already_completed: bool,
}

#[allow(clippy::too_many_arguments)]
fn process_month_games(
    db: &mut Database,
    games: GamesSource,
    month: &str,
    resume_games: u64,
    limit_games: Option<u64>,
    total_games: u64,
    progress_bar: &ProgressBar,
    threads: usize,
    mut stats: Stats,
) -> Result<MonthOutcome, String> {
    progress_bar.set_position(stats.games);
    progress_bar.set_message(progress_message(month, &stats, Some(total_games)));

    let mut games = games;
    let mut reached_eof = false;
    if resume_games > 0 {
        let mut skipped = 0;
        while skipped < resume_games {
            match games.next_game()? {
                Some(_) => {
                    skipped += 1;
                    if skipped % 100 == 0 || skipped == resume_games {
                        progress_bar.set_message(format!(
                            "year/month={month} | resuming {}/{}",
                            format_count(skipped),
                            format_count(resume_games),
                        ));
                    }
                }
                None => {
                    reached_eof = true;
                    break;
                }
            }
        }
    }
    progress_bar.set_position(stats.games);
    progress_bar.set_message(progress_message(month, &stats, Some(total_games)));

    if reached_eof {
        db.mark_completed(month, &stats)?;
        return Ok(MonthOutcome {
            stats,
            completed: true,
            already_completed: false,
        });
    }

    let work_source = Arc::new(WorkSource::new(games, resume_games, limit_games));
    let (result_sender, result_receiver) =
        mpsc::sync_channel::<WorkerMessage>((threads.saturating_mul(2)).max(2));
    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let work = Arc::clone(&work_source);
        let sender = result_sender.clone();
        let handle = thread::Builder::new()
            .name("game-worker".to_string())
            .spawn(move || {
                loop {
                    let task = match work.next_task() {
                        Ok(Some(task)) => task,
                        Ok(None) => break,
                        Err(error) => {
                            let _ = sender.send(WorkerMessage::Error(error));
                            work.stop();
                            break;
                        }
                    };
                    let (row_index, game) = task;
                    match process_game(row_index, game) {
                        Ok((game_id, game_stats, failures)) => {
                            if sender
                                .send(WorkerMessage::Game {
                                    game_id,
                                    stats: game_stats,
                                    failures,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(WorkerMessage::Error(error));
                            work.stop();
                            break;
                        }
                    }
                }
            })
            .map_err(|error| format!("failed to spawn game worker thread: {error}"))?;
        handles.push(handle);
    }
    drop(result_sender);

    let mut first_error: Option<String> = None;
    for message in result_receiver {
        match message {
            WorkerMessage::Game {
                game_id,
                stats: game_stats,
                failures,
            } => {
                if first_error.is_some() {
                    continue;
                }
                stats.games += game_stats.games;
                stats.castling_skipped += game_stats.castling_skipped;
                stats.failures += failures.len() as u64;
                if let Err(error) = db.record_game(month, &failures, &stats) {
                    first_error = Some(error);
                    work_source.stop();
                    continue;
                }
                let _ = game_id;
                progress_bar.set_position(stats.games);
                progress_bar.set_message(progress_message(month, &stats, Some(total_games)));
            }
            WorkerMessage::Error(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                work_source.stop();
            }
        }
    }

    for handle in handles {
        if handle.join().is_err() && first_error.is_none() {
            first_error = Some("game worker thread panicked".to_string());
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }

    let reached_limit = work_source.limit_stopped();
    if !reached_limit {
        db.mark_completed(month, &stats)?;
    }
    Ok(MonthOutcome {
        stats,
        completed: !reached_limit,
        already_completed: false,
    })
}

fn run_month(
    db: &mut Database,
    source: &Source,
    month: &str,
    reset: bool,
    limit_games: Option<u64>,
    context: &RunContext,
) -> Result<MonthOutcome, String> {
    if reset {
        db.reset_month(month)?;
    }

    let progress = db.load_progress(month)?;
    if progress.completed {
        return Ok(MonthOutcome {
            stats: Stats::from_progress(progress),
            completed: true,
            already_completed: true,
        });
    }

    let stats = Stats::from_progress(progress);
    let resume_games = progress.games_done;
    let games = GamesSource::new(source, context.runtime, context.multi_progress)?;
    let total_games = games.total_games();
    let progress_bar = context
        .multi_progress
        .add(make_progress_bar(Some(total_games)));
    let result = process_month_games(
        db,
        games,
        month,
        resume_games,
        limit_games,
        total_games,
        &progress_bar,
        context.threads,
        stats,
    );
    progress_bar.finish_and_clear();
    result
}
fn print_month_outcome(month: &str, outcome: &MonthOutcome) {
    if outcome.already_completed {
        println!(
            "month={month} already completed: games={}, skipped_castling={}, failures={}",
            outcome.stats.games, outcome.stats.castling_skipped, outcome.stats.failures
        );
    } else {
        println!(
            "month={month} checked games={}, skipped_castling={}, failures={}, completed={}",
            outcome.stats.games,
            outcome.stats.castling_skipped,
            outcome.stats.failures,
            outcome.completed
        );
    }
}

fn main() {
    let cli = Cli::parse();
    let action = match cli.into_action() {
        Ok(action) => action,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
    };
    let options = match action {
        Action::ShowFailures { db_path, month } => {
            let mut db = match Database::open(&db_path) {
                Ok(db) => db,
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(1);
                }
            };
            let failures = match db.load_failures(month.as_deref()) {
                Ok(failures) => failures,
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(1);
                }
            };
            println!("month\tgame_id\tfen\tdetails");
            for failure in failures {
                println!(
                    "{}\t{}\t{}\t{}",
                    failure.month, failure.game_id, failure.fen, failure.details
                );
            }
            return;
        }
        Action::ResetAll { db_path } => {
            let mut db = match Database::open(&db_path) {
                Ok(db) => db,
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(1);
                }
            };
            match db.reset_all_failures() {
                Ok(deleted) => println!("removed {deleted} failures"),
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Action::Run(options) => options,
    };

    let mut db = match Database::open(&options.db_path) {
        Ok(db) => db,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    };

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: failed to create Tokio runtime: {error}");
            std::process::exit(1);
        }
    };

    let threads = options.threads.unwrap_or_else(default_worker_threads);
    let multi_progress = MultiProgress::new();
    let context = RunContext {
        multi_progress: &multi_progress,
        runtime: &runtime,
        threads,
    };
    let result: Result<(), String> = (|| match &options.mode {
        Mode::Single { source, month } => {
            let outcome = run_month(
                &mut db,
                source,
                month,
                options.reset,
                options.limit_games,
                &context,
            )?;
            print_month_outcome(month, &outcome);
            Ok(())
        }
        Mode::Range { from, to } => {
            for month in months_in_range(from, to)? {
                let source = Source::hugging_face_month(&month);
                let outcome = run_month(&mut db, &source, &month, options.reset, None, &context)?;
                print_month_outcome(&month, &outcome);
            }
            Ok(())
        }
    })();

    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_counts_round_up() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1k");
        assert_eq!(format_count(1_201), "1.3k");
        assert_eq!(format_count(95_146_393), "95.2M");
    }
}
