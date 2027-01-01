use std::path::Path;

use diesel::{
    Connection, OptionalExtension, SqliteConnection, delete, insert_into, prelude::*,
    sql_types::Text, update, upsert::excluded,
};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};

use crate::{
    checker::Stats,
    schema::{failures, progress},
};

const MIGRATIONS: EmbeddedMigrations = embed_migrations!();

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Progress {
    pub(crate) games_done: u64,
    pub(crate) positions: u64,
    pub(crate) unmoves: u64,
    pub(crate) castling_skipped: u64,
    pub(crate) failures: u64,
    pub(crate) completed: bool,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = progress)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
struct StoredProgress {
    #[allow(dead_code)]
    month: String,
    games_done: i64,
    positions: i64,
    unmoves: i64,
    castling_skipped: i64,
    failures: i64,
    completed: bool,
    #[allow(dead_code)]
    updated_at: String,
}

pub(crate) struct Failure {
    pub(crate) game_id: String,
    pub(crate) fen: String,
    pub(crate) details: String,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = failures)]
struct StoredFailure {
    #[allow(dead_code)]
    id: i32,
    month: String,
    game_id: String,
    fen: String,
    details: String,
}

pub(crate) struct FailureEntry {
    pub(crate) month: String,
    pub(crate) game_id: String,
    pub(crate) fen: String,
    pub(crate) details: String,
}

#[derive(Insertable)]
#[diesel(table_name = failures)]
struct NewFailure<'a> {
    month: &'a str,
    game_id: &'a str,
    fen: &'a str,
    details: &'a str,
}

#[derive(Insertable)]
#[diesel(table_name = progress)]
struct NewProgress<'a> {
    month: &'a str,
    games_done: i64,
    positions: i64,
    unmoves: i64,
    castling_skipped: i64,
    failures: i64,
    completed: bool,
}

pub(crate) struct Database {
    conn: SqliteConnection,
}

impl Database {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let path_string = path
            .to_str()
            .ok_or_else(|| format!("database path is not valid UTF-8: {}", path.display()))?;
        let mut conn = SqliteConnection::establish(path_string).map_err(|error| {
            format!("failed to open SQLite database {}: {error}", path.display())
        })?;
        conn.run_pending_migrations(MIGRATIONS)
            .map_err(|error| format!("failed to run SQLite migrations: {error}"))?;
        Ok(Self { conn })
    }

    pub(crate) fn load_progress(&mut self, month: &str) -> Result<Progress, String> {
        let row = progress::table
            .find(month)
            .select(StoredProgress::as_select())
            .first::<StoredProgress>(&mut self.conn)
            .optional()
            .map_err(|error| format!("failed to load progress for {month}: {error}"))?;
        Ok(row.map_or_else(Progress::default, |row| Progress {
            games_done: row.games_done as u64,
            positions: row.positions as u64,
            unmoves: row.unmoves as u64,
            castling_skipped: row.castling_skipped as u64,
            failures: row.failures as u64,
            completed: row.completed,
        }))
    }

    pub(crate) fn load_failures(
        &mut self,
        month: Option<&str>,
    ) -> Result<Vec<FailureEntry>, String> {
        let mut query = failures::table
            .select(StoredFailure::as_select())
            .order((failures::month.asc(), failures::id.asc()))
            .into_boxed();
        if let Some(month) = month {
            query = query.filter(failures::month.eq(month));
        }
        let rows = query
            .load::<StoredFailure>(&mut self.conn)
            .map_err(|error| match month {
                Some(month) => format!("failed to load failures for {month}: {error}"),
                None => format!("failed to load failures: {error}"),
            })?;
        Ok(rows
            .into_iter()
            .map(|row| FailureEntry {
                month: row.month,
                game_id: row.game_id,
                fen: row.fen,
                details: row.details,
            })
            .collect())
    }

    pub(crate) fn reset_all_failures(&mut self) -> Result<usize, String> {
        self.conn
            .transaction::<_, diesel::result::Error, _>(|conn| {
                let deleted = delete(failures::table).execute(conn)?;
                update(progress::table)
                    .set(progress::failures.eq(0))
                    .execute(conn)?;
                Ok(deleted)
            })
            .map_err(|error| format!("failed to reset all failures: {error}"))
    }

    pub(crate) fn reset_month(&mut self, month: &str) -> Result<(), String> {
        self.conn
            .transaction::<_, diesel::result::Error, _>(|conn| {
                delete(failures::table.filter(failures::month.eq(month))).execute(conn)?;
                delete(progress::table.find(month)).execute(conn)?;
                Ok(())
            })
            .map_err(|error| format!("failed to reset progress for {month}: {error}"))
    }

    pub(crate) fn record_game(
        &mut self,
        month: &str,
        failures_to_insert: &[Failure],
        stats: &Stats,
    ) -> Result<(), String> {
        self.conn
            .transaction::<_, diesel::result::Error, _>(|conn| {
                let new_failures: Vec<_> = failures_to_insert
                    .iter()
                    .map(|failure| NewFailure {
                        month,
                        game_id: &failure.game_id,
                        fen: &failure.fen,
                        details: &failure.details,
                    })
                    .collect();
                if !new_failures.is_empty() {
                    insert_into(failures::table)
                        .values(&new_failures)
                        .execute(conn)?;
                }
                upsert_progress(conn, month, stats, false)?;
                Ok(())
            })
            .map_err(|error| format!("failed to record game progress for {month}: {error}"))
    }

    pub(crate) fn mark_completed(&mut self, month: &str, stats: &Stats) -> Result<(), String> {
        self.conn
            .transaction::<_, diesel::result::Error, _>(|conn| {
                upsert_progress(conn, month, stats, true)
            })
            .map_err(|error| format!("failed to mark {month} as completed: {error}"))
    }
}

fn upsert_progress(
    conn: &mut SqliteConnection,
    month: &str,
    stats: &Stats,
    completed: bool,
) -> Result<(), diesel::result::Error> {
    insert_into(progress::table)
        .values(&NewProgress {
            month,
            games_done: stats.games as i64,
            positions: stats.positions as i64,
            unmoves: stats.unmoves as i64,
            castling_skipped: stats.castling_skipped as i64,
            failures: stats.failures as i64,
            completed,
        })
        .on_conflict(progress::month)
        .do_update()
        .set((
            progress::games_done.eq(excluded(progress::games_done)),
            progress::positions.eq(excluded(progress::positions)),
            progress::unmoves.eq(excluded(progress::unmoves)),
            progress::castling_skipped.eq(excluded(progress::castling_skipped)),
            progress::failures.eq(excluded(progress::failures)),
            progress::completed.eq(excluded(progress::completed)),
            progress::updated_at.eq(diesel::dsl::sql::<Text>("CURRENT_TIMESTAMP")),
        ))
        .execute(conn)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_records_failures_and_progress() {
        let mut db = Database::open(Path::new(":memory:")).unwrap();
        let stats = Stats {
            games: 1,
            positions: 2,
            unmoves: 3,
            castling_skipped: 4,
            failures: 1,
        };
        let failures = [Failure {
            game_id: "IDngjaPw".to_string(),
            fen: "fen".to_string(),
            details: "details".to_string(),
        }];
        db.record_game("2026-11", &failures, &stats).unwrap();
        let loaded = db.load_failures(Some("2026-11")).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].game_id, "IDngjaPw");
        assert_eq!(loaded[0].fen, "fen");
        assert_eq!(loaded[0].details, "details");
        let progress = db.load_progress("2026-11").unwrap();
        assert_eq!(progress.games_done, 1);
        assert_eq!(progress.positions, 2);
        assert_eq!(progress.unmoves, 3);
        assert_eq!(progress.castling_skipped, 4);
        assert_eq!(progress.failures, 1);
        assert!(!progress.completed);
        db.mark_completed("2026-11", &stats).unwrap();
        assert!(db.load_progress("2026-11").unwrap().completed);
        db.reset_month("2026-11").unwrap();
        assert!(db.load_failures(None).unwrap().is_empty());
        let progress = db.load_progress("2026-11").unwrap();
        assert_eq!(progress.games_done, 0);

        db.record_game("2026-12", &failures, &stats).unwrap();
        assert_eq!(db.reset_all_failures().unwrap(), 1);
        assert!(db.load_failures(None).unwrap().is_empty());
        assert_eq!(db.load_progress("2026-12").unwrap().failures, 0);
    }
}
