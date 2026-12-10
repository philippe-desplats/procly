//! The terminal escape sequences in the output `procly logs` prints: kept for a terminal, left out for a program.

use std::borrow::Cow;

use anstyle_parse::{Parser, Perform};

/// What happens to the escape sequences of an output printed in 1 or several pieces. Stripping removes every whole
/// sequence (CSI, OSC, and the 2-character ones such as `ESC c`), also one cut between 2 pieces, and keeps every other
/// character, the control characters included.
pub(crate) struct Sequences {
    /// Where the pieces already stripped left the sequences, `None` when they are kept.
    strip: Option<Parser>,
}

impl Sequences {
    /// Keeps the sequences with `color`, and in text written on a `terminal`. Strips them otherwise, so in every
    /// `json` document without `color`.
    pub(crate) fn new(color: bool, json: bool, terminal: bool) -> Self {
        let keep = color || (terminal && !json);
        Self {
            strip: (!keep).then(Parser::default),
        }
    }

    /// The next piece of the output as it is to be printed.
    pub(crate) fn filter<'a>(&mut self, piece: &'a str) -> Cow<'a, str> {
        let Some(parser) = &mut self.strip else {
            return Cow::Borrowed(piece);
        };
        let mut text = Text(String::with_capacity(piece.len()));
        for byte in piece.bytes() {
            parser.advance(&mut text, byte);
        }
        Cow::Owned(text.0)
    }

    /// Forgets a sequence left open, whose end was lost with a part of the output.
    pub(crate) fn reset(&mut self) {
        if let Some(parser) = &mut self.strip {
            *parser = Parser::default();
        }
    }
}

/// What is left of an output once its sequences are taken out.
struct Text(String);

impl Perform for Text {
    fn print(&mut self, character: char) {
        self.0.push(character);
    }

    /// A control character on its own, such as a newline or a tab, which is ASCII.
    fn execute(&mut self, byte: u8) {
        self.0.push(char::from(byte));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A colour, a cursor move, a title ended by `BEL`, a link ended by `ESC \`, a clear screen, a charset choice, a
    /// device control string, around text of more than 1 byte a character.
    const SEQUENCES: &str = "\x1b[1;32mété\x1b[0m\t\x1b[2K\x1b]0;title\x07\x1b]8;;http://localhost\x1b\\link\x1b]8;;\x1b\\\r\n\x1bc\x1b(B\x1bPq#0\x1b\\→ done\x07\n";
    const TEXT: &str = "été\tlink\r\n→ done\x07\n";

    fn stripping() -> Sequences {
        Sequences::new(false, false, false)
    }

    #[test]
    fn every_whole_sequence_is_removed_and_every_other_character_kept() {
        assert_eq!(stripping().filter(SEQUENCES), TEXT);
    }

    #[test]
    fn a_sequence_cut_between_2_pieces_is_removed_whole_wherever_the_cut_falls() {
        for (cut, _) in SEQUENCES.char_indices() {
            let (first, second) = SEQUENCES.split_at(cut);
            let mut sequences = stripping();
            let mut stripped = sequences.filter(first).into_owned();
            stripped.push_str(&sequences.filter(second));
            assert_eq!(stripped, TEXT, "cut at byte {cut}");
        }
    }

    #[test]
    fn the_sequences_are_kept_with_color_and_in_text_on_a_terminal() {
        for (color, json, terminal, kept) in [
            (false, false, false, false),
            (false, false, true, true),
            (false, true, false, false),
            (false, true, true, false),
            (true, false, false, true),
            (true, false, true, true),
            (true, true, false, true),
            (true, true, true, true),
        ] {
            let printed = Sequences::new(color, json, terminal).filter("\x1b[32mok").into_owned();
            let expected = if kept { "\x1b[32mok" } else { "ok" };
            assert_eq!(printed, expected, "color {color}, json {json}, terminal {terminal}");
        }
    }

    #[test]
    fn a_sequence_left_open_by_lost_output_does_not_swallow_what_follows() {
        let mut sequences = stripping();
        assert_eq!(sequences.filter("a\x1b]0;tit"), "a");

        sequences.reset();

        assert_eq!(sequences.filter("later\n"), "later\n");
    }
}
