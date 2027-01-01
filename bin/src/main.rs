//! Stream a Lichess PGN database and check retroboard unmove generation
//! against every position in every game.

mod checker;
mod cli;
mod db;
mod parquet_source;
mod pgn;
mod schema;

use std::time::Duration;

use clap::Parser;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};

use crate::{
    checker::{Checker, Stats},
    cli::{Action, Cli, Mode, Source, months_in_range},
    db::Database,
    parquet_source::GamesSource,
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
                     eta {eta} | elapsed {elapsed}",
                )
                .expect("valid progress bar template"),
            );
            progress_bar
        }
        None => {
            let progress_bar = ProgressBar::new_spinner();
            progress_bar.set_style(
                ProgressStyle::with_template("{spinner:.green} {msg} | elapsed {elapsed}")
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
}

struct MonthOutcome {
    stats: Stats,
    completed: bool,
    already_completed: bool,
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

    let resume_games = progress.games_done;
    let mut checker = Checker::new(Stats::from_progress(progress));
    let mut games = GamesSource::new(source, context.runtime, context.multi_progress)?;
    let total_games = games.total_games();
    let progress_bar = context
        .multi_progress
        .add(make_progress_bar(Some(total_games)));

    let result: Result<MonthOutcome, String> = (|| {
        progress_bar.set_position(checker.stats.games);
        progress_bar.set_message(progress_message(month, &checker.stats, Some(total_games)));

        let mut game_index = resume_games;
        let mut games_this_run = 0;
        let mut reached_limit = false;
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
        progress_bar.set_position(checker.stats.games);
        progress_bar.set_message(progress_message(month, &checker.stats, Some(total_games)));

        if !reached_eof {
            while let Some(game) = games.next_game()? {
                game_index += 1;
                let game_id = game.game_id.unwrap_or_else(|| game_index.to_string());
                let moves = parse_movetext(&game.movetext)?;
                checker.check_game(&game_id, &moves);
                let failures = checker.take_failures();
                db.record_game(month, &failures, &checker.stats)?;

                games_this_run += 1;
                progress_bar.set_position(checker.stats.games);
                progress_bar.set_message(progress_message(
                    month,
                    &checker.stats,
                    Some(total_games),
                ));

                if limit_games.is_some_and(|limit| games_this_run >= limit) {
                    reached_limit = true;
                    break;
                }
            }
        }

        if !reached_limit {
            db.mark_completed(month, &checker.stats)?;
        }

        Ok(MonthOutcome {
            stats: checker.stats,
            completed: !reached_limit,
            already_completed: false,
        })
    })();

    drop(games);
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

    let multi_progress = MultiProgress::new();
    let context = RunContext {
        multi_progress: &multi_progress,
        runtime: &runtime,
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
