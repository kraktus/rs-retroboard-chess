use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use retroboard::{RetroBoard, perft, shakmaty::Chess};
use std::hint::black_box;

pub fn criterion_benchmark(c: &mut Criterion) {
    let fen = "q4N2/1p5k/8/8/6P1/4Q3/1K1PB3/7r b - - 0 1";
    let white_p = "2PNBRQ";
    let black_p = "3NBRQP";
    let rboard = RetroBoard::new(fen, white_p, black_p).unwrap();
    let chess: Chess = rboard.clone().into();

    c.bench_function("rboard clone", |b| b.iter(|| black_box(rboard.clone())));
    c.bench_function("perft", |b| {
        b.iter(|| assert_eq!(perft(black_box(&rboard), 2), 3951))
    });
    c.bench_function("chess from rboard", move |b| {
        b.iter_batched(|| rboard.clone(), Chess::from, BatchSize::SmallInput)
    });
    c.bench_function("rboard from chess", move |b| {
        b.iter_batched(|| chess.clone(), RetroBoard::from, BatchSize::SmallInput)
    });
}

fn bench_legal_unmoves(c: &mut Criterion) {
    // Positions from the README and the move generation tests in retroboard.rs.
    // Each case gives a name, FEN, white and black pockets, and legal unmove count.
    let mut group = c.benchmark_group("legal_unmoves");
    for (name, fen, white, black, expected) in [
        (
            "initial",
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
            "",
            "",
            4,
        ),
        (
            "pinned_knight",
            "3k1N1R/8/7p/8/8/8/8/K7 b - - 0 1",
            "",
            "",
            5,
        ),
        ("pawn_check", "3k4/8/8/4p3/3K4/8/8/1q6 w - - 0 1", "", "", 2),
        (
            "pawn_uncaptures",
            "8/8/8/8/5k2/6P1/8/1K6 b - - 0 1",
            "",
            "PNBRQ",
            11,
        ),
        (
            "en_passant",
            "1k6/8/4P3/8/8/8/nn6/Kn6 b - - 0 1",
            "",
            "P",
            5,
        ),
        (
            "forced_double_push",
            "1k6/8/8/8/4P3/8/8/K7 b - e3 0 1",
            "",
            "P",
            1,
        ),
        (
            "unpromotion_uncapture",
            "3kR3/8/8/8/8/8/8/3K4 b - - 0 1",
            "1",
            "N",
            19,
        ),
        (
            "double_check_with_uncaptures",
            "3k4/8/8/3R4/7B/8/8/4K3 b - - 0 1",
            "",
            "PNBRQ",
            6,
        ),
        (
            "double_knight_check",
            "4k3/2N5/5N2/8/8/8/8/3K4 b - - 0 1",
            "",
            "",
            0,
        ),
    ] {
        let board = RetroBoard::new(fen, white, black).unwrap();
        assert_eq!(board.legal_unmoves().len(), expected, "{name}");

        group.bench_function(name, |b| {
            b.iter(|| {
                let moves = black_box(&board).legal_unmoves();
                black_box(moves.as_slice());
            });
        });
    }
    group.finish();
}

criterion_group!(benches, criterion_benchmark, bench_legal_unmoves);
criterion_main!(benches);
