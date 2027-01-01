CREATE TABLE failures (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    month TEXT NOT NULL,
    game_id TEXT NOT NULL,
    fen TEXT NOT NULL,
    details TEXT NOT NULL
);

CREATE INDEX failures_month_idx ON failures (month);

CREATE TABLE progress (
    month TEXT PRIMARY KEY NOT NULL,
    games_done BIGINT NOT NULL DEFAULT 0,
    positions BIGINT NOT NULL DEFAULT 0,
    unmoves BIGINT NOT NULL DEFAULT 0,
    castling_skipped BIGINT NOT NULL DEFAULT 0,
    failures BIGINT NOT NULL DEFAULT 0,
    completed BOOLEAN NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
