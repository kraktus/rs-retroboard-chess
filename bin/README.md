```bash
cargo run --release -p lichess_pgn_check -- 2026-11

cargo run --release -p lichess_pgn_check -- --date 2026-11

cargo run --release -p lichess_pgn_check -- 2026-11 --limit-games 100

cargo run --release -p lichess_pgn_check -- 2026-11 --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- 2026-11 --db lichess_pgn_check.sqlite --reset

cargo run --release -p lichess_pgn_check -- --from 2025-01 --to 2026-11 --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- --url https://database.lichess.org/standard/lichess_db_standard_rated_2026-11.pgn.zst

cargo run --release -p lichess_pgn_check -- --file games.pgn

cargo run --release -p lichess_pgn_check -- --file games.pgn.zst

cargo run --release -p lichess_pgn_check -- --file - < games.pgn

cargo run --release -p lichess_pgn_check -- failure --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- failure --db lichess_pgn_check.sqlite 2026-11

cargo run --release -p lichess_pgn_check -- reset-all --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- --help
```
