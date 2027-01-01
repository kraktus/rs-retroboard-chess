# Changelog for retroboard

## To be added

- *breaking change*: `RetroBoard::new` now takes `RetroPockets` directly; rename previous `new` to `new_with_pockets_str`
- Update shakmaty to `v0.30`
- Cache possible uncaptures and optimize unmove generation
- Enable LTO and single codegen unit in release profile
- Fix legal unmove generation for en passant discovered check (eg: `rnbq1bnr/2pkpppp/pP1p4/8/B1P5/1P6/3PPPPP/RNB1K1NR b KQ - 0 5`, `7k/8/6P1/8/8/8/6PR/6KN b - - 0 1`), thanks to MoistvonLipwig for the reports.
- Fix generation of legal unpromotions so a king on the promotion rank is not unpromoted (eg: `1K6/8/2k5/P7/8/2B5/1P6/2r5 b - - 2 55`).
- Fix double check gen bug when the closest checker is a promoted piece not resulting from uncapture (eg: `r1b2Q2/pp2k1Q1/2p1p3/6p1/8/2N5/PPP2PPP/2KR4 b - - 0 22`).
- Fix double check gen when the closest checker also blocks another slider, allowing uncaptures that restore the blocker (eg: `r7/pp5p/3N4/2p4k/P1P1Np1R/1P1P1Q2/7R/4K3 b - - 0 34`).
- Fix en passant blocker preservation when the restored captured pawn still blocks the line between the king and slider (example: `6rk/8/8/8/8/6p1/8/6K1 w - - 0 37`).
- Fix en passant unmove generation in double check so it only resolves the closest checker (example: `1r2bk2/p7/2p1P1Np/6p1/2P3nB/1B3R2/P7/2K5 b - - 1 34`).
- Raise `UnMoveList` capacity to 1024 to avoid overflow during pseudo-legal unmove generation (example: `1Q6/6Q1/8/7k/Q7/5K1P/3Qp3/8 b - - 1 64`).
- Fix en passant unmove generation in discovered double check when the en passant pawn resolves both checks with its destination and restored captured pawn (example: `rnb1k2r/ppp2pp1/8/3p4/3bq3/6pK/PP2Q2P/RNB2BNR w kq - 0 15`).

## v0.2.10

- Update shakmaty to `v0.24`

## v0.2.9

- Fix generation of legal unmoves with two checkers when the closest check is also a blocker, for example in: `8/8/8/8/R7/2Q5/1B6/k1K5 b - -`, Ba3 is not legal because the bishop is a blocker of the queen.

## v0.2.8

- Fix generation of legal unmoves with two checkers (one stepper, one slider) when they are at the same distance from the king, example: `8/8/8/8/8/5k2/8/K3N2B b - - 0 1`

## v0.2.7

- Update shakmaty to `v0.23`

## v0.2.6

- Implement `From<Chess> for RetroBoard`

## v0.2.5

- Implement `fmt::Display` for `RetroBoard`
- Update shakmaty to `v0.22`

## v0.2.4

- Optimise `From<RetroBoard> for Chess` (-91% runtime)
- Update shakmaty to `v0.21.3`
- Re-export `shakmaty` to avoid version collision clash

## v0.2.3

- Update shakmaty to `v0.21.1`
- Use `shakmaty::relative_shift`

## v0.2.2

- Update shakmaty to `v0.21.0`
- Implement `Copy`, `fmt::Display` and `std::error::Error` for `ParseRetroPocketError`.

## v0.2.1

- Update shakmaty to `v0.20.3`
- Add `RetroBoard::flip_vertical`, `RetroBoard::flip_horizontal`, `RetroBoard::flip_diagonal`, `RetroBoard::flip_anti_diagonal`, `RetroBoard::rotate_90`, `RetroBoard::rotate_180`, `RetroBoard::rotate_270`, following their addition to `shakmaty::Board`.

## v0.2.0

- Add `RetroBoard::epd` to `Debug` output of `RetroBoard`
- `RetroBoard::new` and `RetroBoard::new_no_pockets` now return `Result<Self, ParseFenError>`
- Implement `From<ParseRetroPocketError>` for `ParseFenError`
- `RetroPocket::IntoIterator` now uses `ArrayVec` internally. \~60% speed up for the **whole** unmove generation

## v0.1.3

- Add `RetroBoard::retro_turn` method.

## v0.1.2

- Make `RetroBoard::king_of` method public.

## v0.1.1

- Implement `shakmaty::FromSetup` to `RetroBoard`.