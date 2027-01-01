use std::{io, ops::ControlFlow};

use arrayvec::ArrayVec;
use pgn_reader::{Reader as PgnReader, SanPlus, Visitor};

const MAX_GAME_PLIES: usize = 4096;

pub(crate) struct MovesCollector;

impl Visitor for MovesCollector {
    type Tags = ();
    type Movetext = ArrayVec<SanPlus, MAX_GAME_PLIES>;
    type Output = ArrayVec<SanPlus, MAX_GAME_PLIES>;

    fn begin_tags(&mut self) -> ControlFlow<Self::Output, Self::Tags> {
        ControlFlow::Continue(())
    }

    fn begin_movetext(&mut self, _tags: Self::Tags) -> ControlFlow<Self::Output, Self::Movetext> {
        ControlFlow::Continue(ArrayVec::new())
    }

    fn san(
        &mut self,
        movetext: &mut Self::Movetext,
        san_plus: SanPlus,
    ) -> ControlFlow<Self::Output> {
        if movetext.try_push(san_plus).is_err() {
            return ControlFlow::Break(movetext.clone());
        }
        ControlFlow::Continue(())
    }

    fn end_game(&mut self, movetext: Self::Movetext) -> Self::Output {
        movetext
    }
}

pub(crate) fn parse_movetext(movetext: &str) -> Result<ArrayVec<SanPlus, MAX_GAME_PLIES>, String> {
    let mut reader = PgnReader::new(io::Cursor::new(movetext.as_bytes()));
    let mut collector = MovesCollector;
    let moves = reader
        .read_game(&mut collector)
        .map_err(|error| format!("failed to parse movetext: {error}"))?
        .ok_or_else(|| "movetext is empty".to_string())?;
    Ok(moves)
}

pub(crate) fn extract_lichess_game_id(site: &str) -> Option<String> {
    let path = site
        .split(['?', '#'])
        .next()
        .unwrap_or(site)
        .trim_end_matches('/');
    let id = path.rsplit('/').next()?;
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pgn_reader_collects_mainline() {
        let first = parse_movetext("1. e4 { [%clk 0:03:00] } e5 2. Nf3 (2. Bc4) Nc6 1-0").unwrap();
        let first_moves: Vec<String> = first.iter().map(ToString::to_string).collect();
        assert_eq!(first_moves, ["e4", "e5", "Nf3", "Nc6"]);

        let second = parse_movetext("1. d4 d5 0-1").unwrap();
        let second_moves: Vec<String> = second.iter().map(ToString::to_string).collect();
        assert_eq!(second_moves, ["d4", "d5"]);
    }

    #[test]
    fn lichess_game_id_extraction() {
        assert_eq!(
            extract_lichess_game_id("https://lichess.org/game/IfpLcmIp").as_deref(),
            Some("IfpLcmIp")
        );
        assert_eq!(
            extract_lichess_game_id("https://lichess.org/IfpLcmIp/").as_deref(),
            Some("IfpLcmIp")
        );
        assert_eq!(
            extract_lichess_game_id("https://lichess.org/game/IfpLcmIp?foo=bar").as_deref(),
            Some("IfpLcmIp")
        );
    }
}
