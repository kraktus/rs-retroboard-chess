use std::panic::{self, AssertUnwindSafe};

use pgn_reader::SanPlus;
use retroboard::{
    MoveKind, RetroBoard, RetroPockets, UnMove,
    shakmaty::{
        CastlingMode, Chess, Color, EnPassantMode, FromSetup, Position, PositionError, Role, Setup,
        fen::Fen, uci::UciMove,
    },
};

use crate::db::{Failure, Progress};

fn record_capture(pockets: &mut RetroPockets, mover: Color, captured: Role) -> Result<(), String> {
    let pocket = pockets.color_mut(!mover);
    match captured {
        Role::Pawn => pocket.pawn += 1,
        Role::Knight => pocket.knight += 1,
        Role::Bishop => pocket.bishop += 1,
        Role::Rook => pocket.rook += 1,
        Role::Queen => pocket.queen += 1,
        Role::King => return Err("a king cannot be captured".to_string()),
    }
    Ok(())
}

fn record_promotion(pockets: &mut RetroPockets, mover: Color) -> Result<(), String> {
    let unpromotion = &mut pockets.color_mut(mover).unpromotion;
    *unpromotion = unpromotion
        .checked_add(1)
        .filter(|n| *n <= 9)
        .ok_or_else(|| "too many promotions for pocket encoding".to_string())?;
    Ok(())
}

#[derive(Default, Debug)]
pub(crate) struct Stats {
    pub(crate) games: u64,
    pub(crate) positions: u64,
    pub(crate) unmoves: u64,
    pub(crate) castling_skipped: u64,
    pub(crate) failures: u64,
}

impl Stats {
    pub(crate) fn from_progress(progress: Progress) -> Self {
        Self {
            games: progress.games_done,
            positions: progress.positions,
            unmoves: progress.unmoves,
            castling_skipped: progress.castling_skipped,
            failures: progress.failures,
        }
    }
}

pub(crate) struct Checker {
    pub(crate) stats: Stats,
    failures: Vec<Failure>,
}

impl Checker {
    pub(crate) fn new(stats: Stats) -> Self {
        Self {
            stats,
            failures: Vec::new(),
        }
    }

    fn fail(&mut self, game_id: &str, fen: &str, details: String) {
        self.stats.failures += 1;
        self.failures.push(Failure {
            game_id: game_id.to_string(),
            fen: fen.to_string(),
            details,
        });
    }

    pub(crate) fn take_failures(&mut self) -> Vec<Failure> {
        std::mem::take(&mut self.failures)
    }

    pub(crate) fn check_game(&mut self, game_id: &str, moves: &[SanPlus]) {
        self.stats.games += 1;
        let mut chess = Chess::default();
        let mut pockets = RetroPockets::default();

        for (ply_index, san_plus) in moves.iter().enumerate() {
            let ply = ply_index + 1;
            let san_plus = *san_plus;
            let san_token = san_plus.to_string();
            let current_fen = Fen::from_position(&chess, EnPassantMode::Always).to_string();

            let mv = match san_plus.san.to_move(&chess) {
                Ok(mv) => mv,
                Err(error) => {
                    self.fail(
                        game_id,
                        &current_fen,
                        format!("ply {ply}: illegal SAN {san_token:?}: {error:?}"),
                    );
                    break;
                }
            };
            let mover = chess.turn();

            if let Some(captured) = mv.capture()
                && let Err(error) = record_capture(&mut pockets, mover, captured)
            {
                self.fail(
                    game_id,
                    &current_fen,
                    format!("ply {ply}: cannot record capture of {captured:?}: {error}"),
                );
                break;
            }
            if mv.promotion().is_some()
                && let Err(error) = record_promotion(&mut pockets, mover)
            {
                self.fail(
                    game_id,
                    &current_fen,
                    format!("ply {ply}: cannot record promotion: {error}"),
                );
                break;
            }

            chess = match chess.play(mv) {
                Ok(next) => next,
                Err(error) => {
                    self.fail(
                        game_id,
                        &current_fen,
                        format!("ply {ply}: failed to play {san_token:?}: {error:?}"),
                    );
                    break;
                }
            };

            let fen = Fen::from_position(&chess, EnPassantMode::Always).to_string();
            let retroboard = match RetroBoard::new(&fen, pockets.clone()) {
                Ok(retroboard) => retroboard,
                Err(error) => {
                    self.fail(
                        game_id,
                        &fen,
                        format!(
                            "ply {ply}: cannot build RetroBoard (pockets {pockets:?}): {error:?}"
                        ),
                    );
                    continue;
                }
            };
            self.stats.positions += 1;

            let legal_unmoves = match catch_panic(|| retroboard.legal_unmoves()) {
                Ok(unmoves) => unmoves,
                Err(error) => {
                    self.fail(
                        game_id,
                        &fen,
                        format!("ply {ply}: legal_unmoves failed: {error}"),
                    );
                    continue;
                }
            };

            // Check 1: every generated legal unmove must lead to a legal
            // forward move in the resulting position.
            for unmove in &legal_unmoves {
                self.stats.unmoves += 1;
                let after = match catch_panic(|| {
                    let mut after = retroboard.clone();
                    after.push(unmove);
                    after
                }) {
                    Ok(after) => after,
                    Err(error) => {
                        self.fail(
                            game_id,
                            &fen,
                            format!("ply {ply}: pushing unmove {unmove:?} failed: {error}"),
                        );
                        continue;
                    }
                };
                match chess_from_retroboard(after) {
                    Err(error) => self.fail(
                        game_id,
                        &fen,
                        format!("ply {ply}: unmove {unmove:?} yields illegal position: {error}"),
                    ),
                    Ok(after_chess) => {
                        match forward_move_is_legal(&retroboard, &after_chess, unmove) {
                            Ok(true) => {}
                            Ok(false) => self.fail(
                                game_id,
                                &fen,
                                format!(
                                    "ply {ply}: unmove {unmove:?} does not correspond to a \
                                     legal forward move"
                                ),
                            ),
                            Err(error) => self.fail(
                                game_id,
                                &fen,
                                format!(
                                    "ply {ply}: unmove {unmove:?} forward move check failed: \
                                     {error}"
                                ),
                            ),
                        }
                    }
                }
            }

            // Check 2: the move that led to this position must be among the
            // generated legal unmoves. Castling is not supported by RetroBoard.
            if mv.is_castle() {
                self.stats.castling_skipped += 1;
            } else if let Some(expected) = move_to_unmove(mv) {
                if !legal_unmoves.contains(&expected) {
                    self.fail(
                        game_id,
                        &fen,
                        format!(
                            "ply {ply}: preceding move {expected:?} ({san_token}) not found \
                             in generated unmoves (pockets {pockets:?})"
                        ),
                    );
                }
            } else {
                self.fail(
                    game_id,
                    &fen,
                    format!("ply {ply}: unsupported preceding move {mv:?} ({san_token})"),
                );
            }
        }
    }
}

fn catch_panic<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    panic::set_hook(previous_hook);
    result.map_err(|payload| {
        if let Some(message) = payload.downcast_ref::<&str>() {
            (*message).to_string()
        } else if let Some(message) = payload.downcast_ref::<String>() {
            message.clone()
        } else {
            "unknown panic".to_string()
        }
    })
}

fn chess_from_retroboard(retroboard: RetroBoard) -> Result<Chess, String> {
    Chess::from_setup(Setup::from(retroboard), CastlingMode::Standard)
        .or_else(PositionError::ignore_impossible_check)
        .or_else(PositionError::ignore_too_much_material)
        .map_err(|error| format!("{error:?}"))
}

fn forward_move_is_legal(
    retroboard: &RetroBoard,
    after: &Chess,
    unmove: &UnMove,
) -> Result<bool, String> {
    let promotion = if unmove.is_unpromotion() {
        retroboard
            .board()
            .piece_at(unmove.from)
            .ok_or_else(|| format!("no piece on promotion square {}", unmove.from))?
            .role
            .char()
            .to_string()
    } else {
        String::new()
    };
    let uci = format!("{}{}{}", unmove.to, unmove.from, promotion);
    let uci_move = UciMove::from_ascii(uci.as_bytes())
        .map_err(|error| format!("invalid UCI {uci:?}: {error:?}"))?;
    let mv = uci_move.to_move(after).map_err(|error| {
        format!("UCI move {uci:?} is not legal in resulting position: {error:?}")
    })?;
    Ok(after.is_legal(mv))
}

fn move_to_unmove(mv: retroboard::shakmaty::Move) -> Option<UnMove> {
    match mv {
        retroboard::shakmaty::Move::Castle { .. } | retroboard::shakmaty::Move::Put { .. } => None,
        retroboard::shakmaty::Move::EnPassant { from, to } => {
            Some(UnMove::new(to, from, MoveKind::EnPassant))
        }
        retroboard::shakmaty::Move::Normal {
            from,
            capture,
            to,
            promotion,
            ..
        } => {
            let kind = if promotion.is_some() {
                MoveKind::UnPromotion(capture)
            } else if let Some(captured) = capture {
                MoveKind::Uncapture(captured)
            } else {
                MoveKind::Normal
            };
            Some(UnMove::new(to, from, kind))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_to_unmove_conversion() {
        let san = SanPlus::from_ascii(b"e4").unwrap();
        let chess = Chess::default();
        let mv = san.san.to_move(&chess).unwrap();
        assert_eq!(
            move_to_unmove(mv),
            Some(UnMove::from_retro_uci("e4e2").unwrap())
        );
    }
}
