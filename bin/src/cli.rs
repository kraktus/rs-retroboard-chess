use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug)]
pub(crate) struct Options {
    pub(crate) mode: Mode,
    pub(crate) limit_games: Option<u64>,
    pub(crate) db_path: PathBuf,
    pub(crate) reset: bool,
    pub(crate) threads: Option<usize>,
}

#[derive(Debug)]
pub(crate) enum Action {
    Run(Options),
    ShowFailures {
        db_path: PathBuf,
        month: Option<String>,
    },
    ResetAll {
        db_path: PathBuf,
    },
}

#[derive(Debug)]
pub(crate) enum Mode {
    Single { source: Source, month: String },
    Range { from: String, to: String },
}

#[derive(Debug, Clone)]
pub(crate) enum Source {
    Url(String),
    File(PathBuf),
    HuggingFace { year: String, month: String },
}

impl Source {
    pub(crate) fn hugging_face_month(month: &str) -> Self {
        Source::HuggingFace {
            year: month[..4].to_string(),
            month: month[5..].to_string(),
        }
    }
}

#[derive(Subcommand, Debug)]
pub(crate) enum Commands {
    /// Show stored failures from the SQLite database
    #[command(name = "failure")]
    Failure {
        /// Month to filter failures by (YYYY-MM)
        #[arg(value_name = "YYYY-MM", value_parser = parse_date)]
        month: Option<String>,
    },
    /// Remove all stored failures from the SQLite database
    #[command(name = "reset-all")]
    ResetAll,
}

#[derive(Parser, Debug)]
#[command(
    name = "lichess_pgn_check",
    about = "Stream a Lichess PGN database and check retroboard unmove generation"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    /// Construct the standard Lichess database URL for this month
    #[arg(
        value_name = "YYYY-MM",
        value_parser = parse_date,
        conflicts_with_all = ["date_option", "url", "file", "from", "to"]
    )]
    date: Option<String>,

    /// Construct the standard Lichess database URL for this month
    #[arg(
        long = "date",
        value_name = "YYYY-MM",
        value_parser = parse_date,
        conflicts_with_all = ["date", "url", "file", "from", "to"]
    )]
    date_option: Option<String>,

    /// Stream from an explicit URL
    #[arg(
        long,
        value_name = "URL",
        conflicts_with_all = ["date", "date_option", "file", "from", "to"]
    )]
    url: Option<String>,

    /// Read from a local PGN or .pgn.zst file ('-' for stdin)
    #[arg(
        short = 'f',
        long,
        value_name = "PATH",
        conflicts_with_all = ["date", "date_option", "url", "from", "to"]
    )]
    file: Option<PathBuf>,

    /// First month (YYYY-MM) of a range of Lichess database files to scan
    #[arg(
        long,
        value_name = "YYYY-MM",
        value_parser = parse_date,
        requires = "to",
        conflicts_with_all = ["date", "date_option", "url", "file", "limit_games"]
    )]
    from: Option<String>,

    /// Last month (YYYY-MM) of a range of Lichess database files to scan
    #[arg(
        long,
        value_name = "YYYY-MM",
        value_parser = parse_date,
        requires = "from",
        conflicts_with_all = ["date", "date_option", "url", "file", "limit_games"]
    )]
    to: Option<String>,

    /// SQLite database for failures and progress
    #[arg(
        long = "db",
        value_name = "PATH",
        default_value = "lichess_pgn_check.sqlite",
        global = true
    )]
    db_path: PathBuf,

    /// Reset saved progress and failures for this month
    #[arg(long)]
    reset: bool,

    /// Stop after checking N new games in this run
    #[arg(
        long = "limit-games",
        value_name = "N",
        conflicts_with_all = ["from", "to"]
    )]
    limit_games: Option<u64>,

    /// Number of game-processing worker threads (default: CPU cores - 1)
    #[arg(long, value_name = "N")]
    threads: Option<usize>,
}

impl Cli {
    pub(crate) fn into_action(self) -> Result<Action, String> {
        if self.threads == Some(0) {
            return Err("--threads must be at least 1".to_string());
        }
        if let Some(command) = self.command {
            return match command {
                Commands::Failure { month } => {
                    if self.url.is_some()
                        || self.file.is_some()
                        || self.from.is_some()
                        || self.to.is_some()
                        || self.limit_games.is_some()
                    {
                        Err(
                            "failure cannot be combined with --url, --file, --from, --to, or \
                             --limit-games"
                                .to_string(),
                        )
                    } else {
                        Ok(Action::ShowFailures {
                            db_path: self.db_path,
                            month: month.or(self.date).or(self.date_option),
                        })
                    }
                }
                Commands::ResetAll => {
                    if self.url.is_some()
                        || self.file.is_some()
                        || self.from.is_some()
                        || self.to.is_some()
                        || self.limit_games.is_some()
                        || self.date.is_some()
                        || self.date_option.is_some()
                    {
                        Err(
                            "reset-all cannot be combined with --url, --file, --from, --to, \
                             --limit-games, or a date"
                                .to_string(),
                        )
                    } else {
                        Ok(Action::ResetAll {
                            db_path: self.db_path,
                        })
                    }
                }
            };
        }
        let date = self.date.or(self.date_option);
        let mode = match (self.from, self.to, self.url, self.file, date) {
            (Some(from), Some(to), None, None, None) => {
                if from > to {
                    return Err(format!("--from {from} is after --to {to}"));
                }
                Mode::Range { from, to }
            }
            (Some(_), None, _, _, _) | (None, Some(_), _, _, _) => {
                return Err("--from and --to must be used together".to_string());
            }
            (None, None, Some(url), None, None) => {
                let month = extract_month_from_text(&url).unwrap_or_else(|| format!("url:{url}"));
                Mode::Single {
                    source: Source::Url(url),
                    month,
                }
            }
            (None, None, None, Some(file), None) => {
                let path_string = file.to_string_lossy().into_owned();
                let month = extract_month_from_text(&path_string).unwrap_or(path_string);
                Mode::Single {
                    source: Source::File(file),
                    month,
                }
            }
            (None, None, None, None, Some(date)) => Mode::Single {
                source: Source::hugging_face_month(&date),
                month: date,
            },
            _ => {
                return Err(
                    "missing date (YYYY-MM) or source; specify a date, --url, --file, or \
                     --from/--to"
                        .to_string(),
                );
            }
        };

        Ok(Action::Run(Options {
            mode,
            limit_games: self.limit_games,
            db_path: self.db_path,
            reset: self.reset,
            threads: self.threads,
        }))
    }
}

fn parse_date(value: &str) -> Result<String, String> {
    validate_date(value)?;
    Ok(value.to_string())
}

pub(crate) fn extract_month_from_text(text: &str) -> Option<String> {
    text.as_bytes().windows(7).find_map(|window| {
        if window[..4].iter().all(u8::is_ascii_digit)
            && window[4] == b'-'
            && window[5..].iter().all(u8::is_ascii_digit)
        {
            let month = (window[5] - b'0') * 10 + (window[6] - b'0');
            if (1..=12).contains(&month) {
                return Some(String::from_utf8_lossy(window).into_owned());
            }
        }
        None
    })
}

fn validate_date(date: &str) -> Result<(), String> {
    let bytes = date.as_bytes();
    if bytes.len() != 7
        || bytes[4] != b'-'
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..].iter().all(u8::is_ascii_digit)
    {
        return Err(format!("invalid date {date:?}, expected YYYY-MM"));
    }
    let month: u8 = date[5..].parse().map_err(|_| "invalid month".to_string())?;
    if !(1..=12).contains(&month) {
        return Err(format!("invalid month in date {date:?}, expected 01..12"));
    }
    Ok(())
}

pub(crate) fn months_in_range(from: &str, to: &str) -> Result<Vec<String>, String> {
    validate_date(from)?;
    validate_date(to)?;
    if from > to {
        return Err(format!("--from {from} is after --to {to}"));
    }

    let from_year: u32 = from[..4].parse().map_err(|_| "invalid year".to_string())?;
    let from_month: u8 = from[5..].parse().map_err(|_| "invalid month".to_string())?;
    let to_year: u32 = to[..4].parse().map_err(|_| "invalid year".to_string())?;
    let to_month: u8 = to[5..].parse().map_err(|_| "invalid month".to_string())?;

    let mut months = Vec::new();
    let (mut year, mut month) = (from_year, from_month);
    loop {
        months.push(format!("{year:04}-{month:02}"));
        if year == to_year && month == to_month {
            break;
        }
        if month == 12 {
            year += 1;
            month = 1;
        } else {
            month += 1;
        }
    }
    Ok(months)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_extraction() {
        assert_eq!(
            extract_month_from_text(
                "https://database.lichess.org/standard/lichess_db_standard_rated_2026-11.pgn.zst"
            )
            .as_deref(),
            Some("2026-11")
        );
        assert_eq!(extract_month_from_text("games.pgn"), None);
    }

    #[test]
    fn month_ranges_are_inclusive() {
        assert_eq!(
            months_in_range("2026-11", "2027-02").unwrap(),
            ["2026-11", "2026-12", "2027-01", "2027-02"]
        );
        assert_eq!(months_in_range("2026-11", "2026-11").unwrap(), ["2026-11"]);
        assert!(months_in_range("2027-01", "2026-12").is_err());
    }

    #[test]
    fn failure_subcommands_parse() {
        let cli = Cli::try_parse_from([
            "lichess_pgn_check",
            "failure",
            "--db",
            "test.sqlite",
            "2026-11",
        ])
        .unwrap();
        match cli.into_action().unwrap() {
            Action::ShowFailures { db_path, month } => {
                assert_eq!(db_path, PathBuf::from("test.sqlite"));
                assert_eq!(month.as_deref(), Some("2026-11"));
            }
            _ => panic!("expected ShowFailures action"),
        }

        let cli =
            Cli::try_parse_from(["lichess_pgn_check", "reset-all", "--db", "test.sqlite"]).unwrap();
        match cli.into_action().unwrap() {
            Action::ResetAll { db_path } => {
                assert_eq!(db_path, PathBuf::from("test.sqlite"));
            }
            _ => panic!("expected ResetAll action"),
        }
    }

    #[test]
    fn date_validation() {
        assert!(validate_date("2024-01").is_ok());
        assert!(validate_date("2024-12").is_ok());
        assert!(validate_date("2024-00").is_err());
        assert!(validate_date("2024-13").is_err());
        assert!(validate_date("24-01").is_err());
    }
}
