use std::ops::ControlFlow;

use arrayvec::ArrayVec;
use pgn_reader::{RawTag, SanPlus, Visitor};

const MAX_GAME_PLIES: usize = 4096;

#[derive(Clone)]
pub(crate) struct GameRecord {
    pub(crate) game_id: Option<String>,
    pub(crate) moves: ArrayVec<SanPlus, MAX_GAME_PLIES>,
}

pub(crate) struct GameCollector;

impl Visitor for GameCollector {
    type Tags = Option<String>;
    type Movetext = GameRecord;
    type Output = GameRecord;

    fn begin_tags(&mut self) -> ControlFlow<Self::Output, Self::Tags> {
        ControlFlow::Continue(None)
    }

    fn tag(
        &mut self,
        tags: &mut Self::Tags,
        name: &[u8],
        value: RawTag<'_>,
    ) -> ControlFlow<Self::Output> {
        match name {
            b"GameId" => {
                let id = value.decode_utf8_lossy().trim().to_string();
                if !id.is_empty() {
                    *tags = Some(id);
                }
            }
            b"Site" if tags.is_none() => {
                if let Some(id) = extract_lichess_game_id(&value.decode_utf8_lossy()) {
                    *tags = Some(id);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn begin_movetext(&mut self, tags: Self::Tags) -> ControlFlow<Self::Output, Self::Movetext> {
        ControlFlow::Continue(GameRecord {
            game_id: tags,
            moves: ArrayVec::new(),
        })
    }

    fn san(
        &mut self,
        movetext: &mut Self::Movetext,
        san_plus: SanPlus,
    ) -> ControlFlow<Self::Output> {
        if movetext.moves.try_push(san_plus).is_err() {
            return ControlFlow::Break(movetext.clone());
        }
        ControlFlow::Continue(())
    }

    fn end_game(&mut self, movetext: Self::Movetext) -> Self::Output {
        movetext
    }
}

pub(crate) struct SkipCollector;

impl Visitor for SkipCollector {
    type Tags = ();
    type Movetext = ();
    type Output = ();

    fn begin_tags(&mut self) -> ControlFlow<Self::Output, Self::Tags> {
        ControlFlow::Continue(())
    }

    fn begin_movetext(&mut self, _tags: Self::Tags) -> ControlFlow<Self::Output, Self::Movetext> {
        ControlFlow::Break(())
    }

    fn end_game(&mut self, movetext: Self::Movetext) -> Self::Output {
        movetext
    }
}

fn extract_lichess_game_id(site: &str) -> Option<String> {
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
    use std::io;

    use pgn_reader::Reader as PgnReader;

    use super::*;

    #[test]
    fn pgn_reader_collects_mainline() {
        let input = "[Event \"a\"]\n[Site \"https://lichess.org/game/abc123\"]\n\
                     [Result \"1-0\"]\n\n\
                     1. e4 { [%clk 0:03:00] } e5 2. Nf3 (2. Bc4) Nc6 1-0\n\n\
                     [Event \"b\"]\n[Site \"https://lichess.org/def456\"]\n\
                     [Result \"0-1\"]\n\n1. d4 d5 0-1\n";
        let mut reader = PgnReader::new(io::Cursor::new(input));
        let mut collector = GameCollector;
        let first = reader.read_game(&mut collector).unwrap().unwrap();
        assert_eq!(first.game_id.as_deref(), Some("abc123"));
        let first_moves: Vec<String> = first.moves.iter().map(ToString::to_string).collect();
        assert_eq!(first_moves, ["e4", "e5", "Nf3", "Nc6"]);
        let second = reader.read_game(&mut collector).unwrap().unwrap();
        assert_eq!(second.game_id.as_deref(), Some("def456"));
        let second_moves: Vec<String> = second.moves.iter().map(ToString::to_string).collect();
        assert_eq!(second_moves, ["d4", "d5"]);
        assert!(reader.read_game(&mut collector).unwrap().is_none());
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
