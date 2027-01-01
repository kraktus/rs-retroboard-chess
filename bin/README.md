```bash
cargo run --release -p lichess_pgn_check -- 2026-11

cargo run --release -p lichess_pgn_check -- --date 2026-11

cargo run --release -p lichess_pgn_check -- 2026-11 --limit-games 100

cargo run --release -p lichess_pgn_check -- 2026-11 --threads 8

cargo run --release -p lichess_pgn_check -- 2026-11 --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- 2026-11 --db lichess_pgn_check.sqlite --reset

cargo run --release -p lichess_pgn_check -- --from 2025-01 --to 2026-11 --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- --url https://huggingface.co/datasets/Lichess/standard-chess-games/resolve/main/data/year=2016/month=11/train-00000-of-00013.parquet

cargo run --release -p lichess_pgn_check -- --file games.parquet

cargo run --release -p lichess_pgn_check -- failure --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- failure --db lichess_pgn_check.sqlite 2026-11

cargo run --release -p lichess_pgn_check -- reset-all --db lichess_pgn_check.sqlite

cargo run --release -p lichess_pgn_check -- --help
```
