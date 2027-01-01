//! Stream a Lichess PGN database and check retroboard unmove generation
//! against every position in every game.

mod checker;
mod cli;
mod counts;
mod db;
mod pgn;
mod schema;
mod stream;

use std::time::Duration;

use clap::Parser;
use indicatif::{ProgressBar, ProgressStyle};
use pgn_reader::Reader as PgnReader;

use crate::{
    checker::{Checker, Stats},
    cli::{Action, Cli, Mode, Source, extract_month_from_text, months_in_range, url_for_month},
    db::Database,
    pgn::{GameCollector, SkipCollector},
    stream::Stream,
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
        "year/month={month} | games={games} | failures={} | positions={} | unmoves={}",
        format_count(stats.failures),
        format_count(stats.positions),
        format_count(stats.unmoves),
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
    progress_bar: &ProgressBar,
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
    let mut stream = Stream::open(source)?;

    progress_bar.set_position(checker.stats.games);
    progress_bar.set_message(progress_message(
        month,
        &checker.stats,
        progress_bar.length(),
    ));

    let mut game_index = resume_games;
    let mut games_this_run = 0;
    let mut reached_limit = false;
    let mut reached_eof = false;

    {
        let mut pgn_reader = PgnReader::new(stream.reader.as_mut());
        if resume_games > 0 {
            let mut skip_collector = SkipCollector;
            let mut skipped = 0;
            for _ in 0..resume_games {
                match pgn_reader.read_game(&mut skip_collector) {
                    Ok(Some(())) => {
                        skipped += 1;
                        if skipped % 100 == 0 || skipped == resume_games {
                            progress_bar.set_message(format!(
                                "year/month={month} | resuming {}/{}",
                                format_count(skipped),
                                format_count(resume_games),
                            ));
                        }
                    }
                    Ok(None) => {
                        reached_eof = true;
                        break;
                    }
                    Err(error) => {
                        return Err(format!("error reading PGN stream while resuming: {error}"));
                    }
                }
            }
        }
        progress_bar.set_position(checker.stats.games);
        progress_bar.set_message(progress_message(
            month,
            &checker.stats,
            progress_bar.length(),
        ));

        if !reached_eof {
            let mut collector = GameCollector;
            loop {
                let game = match pgn_reader.read_game(&mut collector) {
                    Ok(Some(game)) => game,
                    Ok(None) => break,
                    Err(error) => return Err(format!("error reading PGN stream: {error}")),
                };
                game_index += 1;
                let game_id = game
                    .game_id
                    .clone()
                    .unwrap_or_else(|| game_index.to_string());
                checker.check_game(&game_id, &game.moves);
                let failures = checker.take_failures();
                db.record_game(month, &failures, &checker.stats)?;

                games_this_run += 1;
                progress_bar.set_position(checker.stats.games);
                progress_bar.set_message(progress_message(
                    month,
                    &checker.stats,
                    progress_bar.length(),
                ));

                if limit_games.is_some_and(|limit| games_this_run >= limit) {
                    reached_limit = true;
                    break;
                }
            }
        }
    }

    if !reached_limit {
        stream.wait_children()?;
        db.mark_completed(month, &checker.stats)?;
    }

    Ok(MonthOutcome {
        stats: checker.stats,
        completed: !reached_limit,
        already_completed: false,
    })
}

fn print_month_outcome(month: &str, outcome: &MonthOutcome) {
    if outcome.already_completed {
        println!(
            "month={month} already completed: games={}, positions={}, unmoves={}, \
             skipped_castling={}, failures={}",
            outcome.stats.games,
            outcome.stats.positions,
            outcome.stats.unmoves,
            outcome.stats.castling_skipped,
            outcome.stats.failures
        );
    } else {
        println!(
            "month={month} checked games={}, positions={}, unmoves={}, skipped_castling={}, \
             failures={}, completed={}",
            outcome.stats.games,
            outcome.stats.positions,
            outcome.stats.unmoves,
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

    let needs_game_counts = match &options.mode {
        Mode::Single { month, .. } => extract_month_from_text(month).is_some(),
        Mode::Range { .. } => true,
    };
    let game_counts = if needs_game_counts {
        match counts::fetch_game_counts() {
            Ok(counts) => counts,
            Err(error) => {
                eprintln!("warning: {error}; progress bar will not show a total");
                std::collections::HashMap::new()
            }
        }
    } else {
        std::collections::HashMap::new()
    };

    let result: Result<(), String> = (|| match &options.mode {
        Mode::Single { source, month } => {
            let progress_bar = make_progress_bar(game_counts.get(month).copied());
            let result = run_month(
                &mut db,
                source,
                month,
                options.reset,
                options.limit_games,
                &progress_bar,
            );
            progress_bar.finish_and_clear();
            let outcome = result?;
            print_month_outcome(month, &outcome);
            Ok(())
        }
        Mode::Range { from, to } => {
            for month in months_in_range(from, to)? {
                let source = Source::Url(url_for_month(&month));
                let progress_bar = make_progress_bar(game_counts.get(&month).copied());
                let result =
                    run_month(&mut db, &source, &month, options.reset, None, &progress_bar);
                progress_bar.finish_and_clear();
                let outcome = result?;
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
