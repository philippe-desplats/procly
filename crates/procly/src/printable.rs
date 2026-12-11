//! Text read from a Worktree, made fit to print on one line of a terminal or of a TOML comment. A name in a Worktree may
//! hold a line break, an escape or a right-to-left override, so each is taken out before the text is printed.

use std::path::Path;

/// `text` on a single line a terminal shows in the order it is written, each control character and each bidirectional
/// formatting character a space. A name read from the Worktree may hold a line break, which ends the TOML comment or
/// the line of stderr it is written in, an escape, which a terminal obeys, or a right-to-left override, which reorders
/// the line a terminal shows.
pub(crate) fn line(text: &str) -> String {
    text.replace(|c: char| c.is_control() || is_bidirectional_formatting(c), " ")
}

/// `path` as [`line()`] prints it, for a path a Worktree names.
pub(crate) fn path_line(path: &Path) -> String {
    line(&path.display().to_string())
}

/// Whether `c` is a bidirectional formatting character, which is every character of the Unicode `Bidi_Control`
/// property: the Arabic letter mark, the left-to-right and right-to-left marks, the embeddings and overrides, and the
/// isolates. None of them is a control character.
fn is_bidirectional_formatting(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_break_escape_and_bidirectional_character_is_a_space() {
        assert_eq!(line("a\nb\u{1b}c\u{202e}d\u{2066}e"), "a b c d e");
        // The 3 marks, then each embedding, override and isolate character.
        for character in [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
            '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            assert_eq!(line(&format!("a{character}b")), "a b", "{character:?}");
        }
    }

    #[test]
    fn a_text_without_those_characters_is_unchanged() {
        // Holds the characters right before and after the bidirectional ones, such as the zero width joiner of an emoji.
        let text = "`été` → 👩\u{200d}💻 done, a\u{2010}b\u{2029}c\u{202f}d\u{2065}e\u{206a}f\u{061b}g\u{061d}h";

        assert_eq!(line(text), text);
    }

    #[test]
    fn a_path_with_a_line_break_and_a_right_to_left_override_is_one_line() {
        assert_eq!(
            path_line(Path::new("work/a\nb\u{202e}c/package.json")),
            "work/a b c/package.json"
        );
    }

    #[test]
    fn a_path_without_those_characters_is_unchanged() {
        assert_eq!(path_line(Path::new("apps/été/package.json")), "apps/été/package.json");
    }
}
