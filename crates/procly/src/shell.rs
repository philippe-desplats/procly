//! Reading a shell command line, which the Guard and init both do: the splitting of a line into simple commands and
//! words, the words that only launch a command, and the one normalisation of the paths a command is given.
//!
//! The reading is lexical. Nothing here runs a shell or looks at the filesystem, and quotes, escapes, the separators of
//! a list, command substitutions and heredocs are the whole grammar.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// A simple command of a command line: its text as typed, where that text sits in the command line, and its words with
/// quotes and escapes resolved, each with where it sits too.
#[derive(Debug)]
pub(crate) struct Segment {
    pub(crate) text: String,
    pub(crate) span: Range<usize>,
    pub(crate) words: Vec<String>,
    pub(crate) word_spans: Vec<Range<usize>>,
    /// The command lines the shell runs inside the double quotes of the command, before it runs the command: the
    /// `npm run dev` of ``git commit -m "keep `npm run dev` working"``. They sit inside the text of the command, so
    /// they are not segments of the command line, whose segments follow each other without overlapping.
    pub(crate) substitutions: Vec<String>,
}

/// What [`segments`] holds while it reads a command line.
#[derive(Default)]
struct Reading {
    segments: Vec<Segment>,
    words: Vec<String>,
    word_spans: Vec<Range<usize>>,
    word: Option<String>,
    word_start: usize,
    start: usize,
    /// The command lines of the substitutions inside the double quotes of the command being read.
    substitutions: Vec<String>,
    /// The heredocs of the line being read, whose bodies start on the next line, in order.
    heredocs: Vec<Heredoc>,
    /// Where the segments of the line being read start among the segments.
    line_segments_start: usize,
    /// Whether the rest of the line is a comment, in which `<<` opens no heredoc.
    comment: bool,
}
impl Reading {
    /// The word being read, started at `at` if there is none.
    fn current(&mut self, at: usize) -> &mut String {
        self.word.get_or_insert_with(|| {
            self.word_start = at;
            String::new()
        })
    }
    /// Ends the word being read, which stops at `end`.
    fn end_word(&mut self, end: usize) {
        if let Some(word) = self.word.take() {
            self.words.push(word);
            self.word_spans.push(self.word_start..end);
        }
    }
    fn end_segment(&mut self, end: usize, text: &str) {
        self.end_word(end);
        if !self.words.is_empty() {
            let raw = &text[self.start..end];
            let start = self.start + (raw.len() - raw.trim_start().len());
            let trimmed = raw.trim();
            self.segments.push(Segment {
                text: trimmed.to_owned(),
                span: start..start + trimmed.len(),
                words: std::mem::take(&mut self.words),
                word_spans: std::mem::take(&mut self.word_spans),
                substitutions: std::mem::take(&mut self.substitutions),
            });
        }
    }
    /// Reads the bodies of the heredocs of the line that ended at `from`, and returns where the reading goes on,
    /// after the last delimiter. `None`, the heredocs forgotten, when a delimiter never comes.
    fn heredoc_bodies(&mut self, text: &str, from: usize) -> Option<usize> {
        let heredocs = std::mem::take(&mut self.heredocs);
        let mut bodies = Vec::with_capacity(heredocs.len());
        let mut next = from;
        for heredoc in &heredocs {
            let (body, after) = heredoc.body(text, next)?;
            bodies.push(body);
            next = after;
        }
        // A pipeline the line leaves open goes on after the bodies: `cat <<'EOF' |`, the body, then `sh`.
        let line = text[..from - 1].trim_end();
        let piped_on = line.ends_with('|') && !line.ends_with("||");
        let after = text[next..].split('\n').next().unwrap_or_default();
        let fed_to_a_shell = self.segments[self.line_segments_start..]
            .iter()
            .chain(segments(after).first().filter(|_| piped_on))
            .any(|segment| reads_commands_on_standard_input(&segment.words));
        for (heredoc, body) in heredocs.iter().zip(bodies) {
            if fed_to_a_shell {
                self.segments.extend(within(text, body));
            } else if !heredoc.quoted {
                for inner in substitutions(&text[body.clone()]) {
                    self.segments
                        .extend(within(text, body.start + inner.start..body.start + inner.end));
                }
            }
        }
        Some(next)
    }
}

/// Splits a command line into simple commands at semicolons, `&`, `|`, parentheses, backticks and line breaks, and each
/// command into words, the way a shell would outside of quotes. A separator inside quotes splits nothing, so
/// `echo "a && npm run dev"` is one command that starts nothing.
///
/// What the shell runs inside text is read as well. A `$(...)` or a backtick substitution inside double quotes is kept
/// in the [`Segment::substitutions`] of the command holding it. One in the body of a heredoc whose delimiter is unquoted
/// gives segments of its own, after the segments of the line of the heredoc. The body of a heredoc a shell may read its
/// commands from, as in `bash <<'EOF'` or `cat <<'EOF' | sh`, is read as a command line. The body of any other heredoc
/// is text, and so is everything inside single quotes. A heredoc whose delimiter never comes is not one: its lines are
/// read as commands, as the shell would after complaining. Neither is a `<<` in a comment.
pub(crate) fn segments(command_line: &str) -> Vec<Segment> {
    let mut reading = Reading::default();
    let mut quote: Option<char> = None;
    let mut chars = command_line.char_indices();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('"'), '\\') => {
                if let Some((_, escaped)) = chars.next() {
                    reading.current(at).push(escaped);
                }
            }
            // The shell runs a substitution inside double quotes. Its text stays in the word.
            (Some('"'), '`' | '$') if starts_substitution(command_line, at) => {
                let (inner, end) = substitution(command_line, at);
                reading.current(at).push_str(&command_line[at..end]);
                reading.substitutions.push(command_line[inner].to_owned());
                skip_to(&mut chars, end);
            }
            // A here-string, whose word is read as any other.
            (None, '<') if command_line[at..].starts_with("<<<") => {
                reading.current(at).push_str("<<<");
                skip_to(&mut chars, at + 3);
            }
            (None, '<') if command_line[at..].starts_with("<<") && !reading.comment => {
                match Heredoc::at(command_line, at) {
                    Some((heredoc, end)) => {
                        reading.end_word(at);
                        reading.heredocs.push(heredoc);
                        skip_to(&mut chars, end);
                    }
                    None => reading.current(at).push(c),
                }
            }
            (None, '#') if reading.word.is_none() => {
                reading.comment = true;
                reading.current(at).push(c);
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                reading.current(at);
            }
            (None, '\\') => match chars.next() {
                Some((_, '\n')) | None => {}
                Some((_, escaped)) => reading.current(at).push(escaped),
            },
            (None, ' ' | '\t') => reading.end_word(at),
            (None, '\n' | ';' | '&' | '|' | '(' | ')' | '`') => {
                reading.end_segment(at, command_line);
                reading.start = at + c.len_utf8();
                if c == '\n' {
                    reading.comment = false;
                    if !reading.heredocs.is_empty()
                        && let Some(next) = reading.heredoc_bodies(command_line, at + 1)
                    {
                        skip_to(&mut chars, next);
                        reading.start = next;
                    }
                    reading.line_segments_start = reading.segments.len();
                }
            }
            (_, c) => reading.current(at).push(c),
        }
    }
    reading.end_segment(command_line.len(), command_line);
    reading.segments
}

/// A heredoc: the delimiter that ends its body, whether its body is text the shell expands nothing in, and whether the
/// tabs before the delimiter are dropped, as `<<-` does.
struct Heredoc {
    delimiter: String,
    quoted: bool,
    strip_tabs: bool,
}

impl Heredoc {
    /// The heredoc whose operator, `<<` or `<<-`, is at `at` in `text`, and where its delimiter ends. `None` when no
    /// delimiter follows the operator. A delimiter with a quote or a backslash anywhere is quoted, and its value is
    /// read without them.
    fn at(text: &str, at: usize) -> Option<(Self, usize)> {
        let mut from = at + 2;
        let strip_tabs = text[from..].starts_with('-');
        if strip_tabs {
            from += 1;
        }
        from = text.len() - text[from..].trim_start_matches([' ', '\t']).len();
        let mut delimiter = String::new();
        let mut quoted = false;
        let mut quote: Option<char> = None;
        let mut end = text.len();
        let mut chars = text[from..].char_indices();
        while let Some((offset, c)) = chars.next() {
            match (quote, c) {
                (Some(open), c) if c == open => quote = None,
                (None, '\'' | '"') => {
                    quote = Some(c);
                    quoted = true;
                }
                (None, '\\') => {
                    quoted = true;
                    if let Some((_, escaped)) = chars.next() {
                        delimiter.push(escaped);
                    }
                }
                (None, c) if c.is_whitespace() || ";&|()<>`".contains(c) => {
                    end = from + offset;
                    break;
                }
                // Quoted or not, any other character is part of the delimiter.
                (_, c) => delimiter.push(c),
            }
        }
        (!delimiter.is_empty()).then_some((
            Self {
                delimiter,
                quoted,
                strip_tabs,
            },
            end,
        ))
    }

    /// The body of the heredoc in `text`, from `from` to the line holding only its delimiter, and where the line after
    /// that delimiter starts. `None` when no line holds it.
    fn body(&self, text: &str, from: usize) -> Option<(Range<usize>, usize)> {
        let mut line_start = from;
        loop {
            let line_end = text[line_start..]
                .find('\n')
                .map_or(text.len(), |offset| line_start + offset);
            let line = &text[line_start..line_end];
            let line = if self.strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if line == self.delimiter {
                return Some((from..line_start, (line_end + 1).min(text.len())));
            }
            if line_end == text.len() {
                return None;
            }
            line_start = line_end + 1;
        }
    }
}

/// Whether `words` run a shell that may read its commands on its standard input, behind their launchers: `sh`, `bash`,
/// `zsh` or `dash` given no command line with `-c`. A shell given a script reads it instead, but its words cannot always
/// tell a script from the value of an option, as in `bash -o pipefail`, so such a shell is taken as reading its standard
/// input too: a heredoc of text fed to it is denied rather than a command let through.
fn reads_commands_on_standard_input(words: &[String]) -> bool {
    match strip_launchers(words).split_first() {
        Some((shell, rest)) => {
            matches!(basename(shell), "sh" | "bash" | "zsh" | "dash")
                && !rest
                    .iter()
                    .any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('c'))
        }
        None => false,
    }
}

/// Whether a substitution, `$(` or a backtick, starts at `at` in `text`.
fn starts_substitution(text: &str, at: usize) -> bool {
    text[at..].starts_with('`') || text[at..].starts_with("$(")
}

/// The command lines of the substitutions the shell runs in `text`, which it expands as the body of a heredoc: each
/// `$(...)` and each backtick substitution, an escaped one left out.
fn substitutions(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '`' | '$' if starts_substitution(text, at) => {
                let (inner, end) = substitution(text, at);
                found.push(inner);
                skip_to(&mut chars, end);
            }
            _ => {}
        }
    }
    found
}

/// The command line of the substitution at `at` in `text`, `$(...)` or a backtick one, and where the substitution
/// ends. A `$(...)` ends at its matching parenthesis, counting the ones inside and skipping quoted text. An unclosed
/// substitution runs to the end of `text`.
fn substitution(text: &str, at: usize) -> (Range<usize>, usize) {
    if text[at..].starts_with('`') {
        let open = at + 1;
        let mut chars = text[open..].char_indices();
        while let Some((offset, c)) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '`' => return (open..open + offset, open + offset + 1),
                _ => {}
            }
        }
        return (open..text.len(), text.len());
    }
    let open = at + 2;
    let mut depth = 1_usize;
    let mut quote: Option<char> = None;
    let mut chars = text[open..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match (quote, c) {
            (Some(close), c) if c == close => quote = None,
            (Some('"') | None, '\\') => {
                chars.next();
            }
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return (open..open + offset, open + offset + 1);
                }
            }
            // Text, quoted or not.
            _ => {}
        }
    }
    (open..text.len(), text.len())
}

/// The simple commands of the command line at `inner` in `text`, placed in `text`.
fn within(text: &str, inner: Range<usize>) -> Vec<Segment> {
    let shift = |span: Range<usize>| span.start + inner.start..span.end + inner.start;
    segments(&text[inner.clone()])
        .into_iter()
        .map(|segment| Segment {
            span: shift(segment.span),
            word_spans: segment.word_spans.into_iter().map(shift).collect(),
            ..segment
        })
        .collect()
}

/// Moves `chars` on to the character at `end`.
fn skip_to(chars: &mut std::str::CharIndices<'_>, end: usize) {
    while chars.clone().next().is_some_and(|(at, _)| at < end) {
        chars.next();
    }
}

/// The last component of a program path: `./node_modules/.bin/next` is `next`.
pub(crate) fn basename(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// Whether a word is a `NAME=value` assignment, which a shell applies to the command that follows it.
pub(crate) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The words of a command without what only launches it: variables set for it, `nohup`, `exec`, `time`, `npx`,
/// `pnpm exec`, `bundle exec`, the wrappers that load variables for it such as `cross-env` and `dotenv`, and the like.
pub(crate) fn strip_launchers(mut words: &[String]) -> &[String] {
    while let Some(rest) = after_launcher(words) {
        words = rest;
    }
    words
}

/// `words` after the launcher they start with and its options, `None` when they start with none.
fn after_launcher(words: &[String]) -> Option<&[String]> {
    let first = words.first()?;
    let second = words.get(1).map(String::as_str);
    let skip = match (basename(first), second) {
        _ if is_assignment(first) => 1,
        // `command -v vite` asks where a program is and starts nothing.
        ("command", Some("-v" | "-V")) => return None,
        // Also the keywords that open a command in a shell script: `if ready; then npm run dev; fi`. The variables of
        // `cross-env` are assignments, stripped as such.
        (
            "env" | "nohup" | "exec" | "time" | "command" | "setsid" | "npx" | "bunx" | "pnpx" | "cross-env"
            | "cross-env-shell" | "then" | "do" | "else" | "!" | "{",
            _,
        ) => 1,
        ("pnpm" | "yarn", Some("exec" | "dlx"))
        | ("bun", Some("x"))
        | ("npm" | "bundle", Some("exec"))
        | ("poetry" | "uv", Some("run")) => 2,
        ("dotenv", _) => return Some(after_env_file_options(&words[1..], &DOTENV_OPTIONS_WITH_VALUE)),
        ("dotenvx", Some("run")) => return Some(after_env_file_options(&words[2..], &DOTENVX_RUN_OPTIONS_WITH_VALUE)),
        ("env-cmd", _) => return Some(after_env_file_options(&words[1..], &ENV_CMD_OPTIONS_WITH_VALUE)),
        _ => return None,
    };
    let mut words = &words[skip..];
    // The options of the wrapper, such as `npx -y`.
    while words.first().is_some_and(|word| word.starts_with('-')) {
        words = &words[1..];
    }
    Some(words)
}

// The options of the wrappers that load env files for a command which take a value, read from the help and the
// argument parser of each tool, with how they take it. Any other option, such as `--debug`, takes none, and one written
// `--opt=value` is a single word.
//
// dotenv-cli 11.1.0, `dotenv --help`. Take none: `--help`, `--debug`, `--quiet`, `-q`, `--no-expand`, `-o`,
// `--override`.
const DOTENV_OPTIONS_WITH_VALUE: [(&str, Value); 4] = [
    ("-e", Value::Required),
    ("-c", Value::Optional),
    ("-v", Value::Required),
    ("-p", Value::Required),
];
// @dotenvx/dotenvx 2.38.2, `dotenvx run --help`, and `-l` and `--log-level`, which its README documents for `run`.
// Take none: `-o`, `--overload`, `--strict`, `--redact`, `--no-armor`, `--no-native`, `--no-1password`,
// `--no-bitwarden`, `--help`. The options of `dotenvx` before `run` are not read.
const DOTENVX_RUN_OPTIONS_WITH_VALUE: [(&str, Value); 13] = [
    ("-l", Value::Required),
    ("--log-level", Value::Required),
    ("-e", Value::Required),
    ("--env", Value::Required),
    ("-f", Value::Required),
    ("--env-file", Value::Required),
    ("-fk", Value::Required),
    ("--env-keys-file", Value::Required),
    ("--profile", Value::Required),
    ("--convention", Value::Required),
    ("--ignore", Value::Required),
    ("--token", Value::Required),
    ("--mask", Value::Optional),
];
// env-cmd 11.0.0, `env-cmd --help`. Take none: `-x`, `--expand-envs`, `--recursive`, `--fallback`, `--no-override`,
// `--silent`, `--use-shell`, `--verbose`, `--help`.
const ENV_CMD_OPTIONS_WITH_VALUE: [(&str, Value); 6] = [
    ("-f", Value::Optional),
    ("--file", Value::Optional),
    ("-e", Value::Optional),
    ("--environments", Value::Optional),
    ("-r", Value::Optional),
    ("--rc-file", Value::Optional),
];

/// How an option of a wrapper takes the word after it as its value.
#[derive(Clone, Copy)]
enum Value {
    /// Whatever the word, as `-e <path>` of `dotenv`.
    Required,
    /// Only a word that does not start with `-`, as `-c [environment]` of `dotenv`: the parsers of these tools,
    /// minimist and commander, read such a word as the next option.
    Optional,
}

/// The words of the command a wrapper that loads env files runs, its own words being `words`: what follows its
/// options, the value of those of `with_value` included, and one `--` right after them. A `--` further on belongs to
/// the command.
fn after_env_file_options<'a>(mut words: &'a [String], with_value: &[(&str, Value)]) -> &'a [String] {
    while let Some(option) = words.first().filter(|word| word.starts_with('-') && *word != "--") {
        let value = with_value
            .iter()
            .find(|(name, _)| name == option)
            .map(|&(_, value)| value);
        // An option given no value before the `--` of the wrapper, as `dotenv -c -- next dev`, leaves the `--` alone.
        let takes_value = match (value, words.get(1)) {
            (Some(Value::Required), Some(next)) => next != "--",
            (Some(Value::Optional), Some(next)) => !next.starts_with('-'),
            _ => false,
        };
        words = words.get(if takes_value { 2 } else { 1 }..).unwrap_or_default();
    }
    match words.split_first() {
        Some((dashes, command)) if dashes == "--" => command,
        _ => words,
    }
}

/// The command line `words` hand to a shell to run, behind their launchers: the `npm run dev` of
/// `bash -c 'npm run dev'` and of `cross-env-shell NODE_ENV=dev "npm run dev"`. `None` when they hand none.
pub(crate) fn inner_command_line(words: &[String]) -> Option<String> {
    if let Some(line) = cross_env_shell_line(words) {
        return Some(line);
    }
    match strip_launchers(words) {
        [shell, flag, line, ..]
            if matches!(basename(shell), "sh" | "bash" | "zsh" | "dash")
                && flag.starts_with('-')
                && !flag.starts_with("--")
                && flag.contains('c') =>
        {
            Some(line.clone())
        }
        _ => None,
    }
}

/// The command line `cross-env-shell` hands to a shell in `words`, behind their launchers: the `cd apps/web && next dev`
/// of `cross-env-shell NODE_ENV=dev "cd apps/web && next dev"`. `None` when `words` do not run `cross-env-shell` or
/// give it no command. It hands the words after its variables to a shell joined by spaces, as one command line.
pub(crate) fn cross_env_shell_line(mut words: &[String]) -> Option<String> {
    while let Some(rest) = after_launcher(words) {
        if basename(&words[0]) == "cross-env-shell" {
            let command: Vec<&str> = rest
                .iter()
                .map(String::as_str)
                .skip_while(|word| is_assignment(word))
                .collect();
            return (!command.is_empty()).then(|| command.join(" "));
        }
        words = rest;
    }
    None
}

/// The words after the program that are not options, skipping the value of an option that takes one.
pub(crate) fn positional<'a>(words: &'a [String], with_value: &[&str]) -> Vec<&'a str> {
    let mut positional = Vec::new();
    let mut words = words.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if with_value.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            positional.push(word);
        }
    }
    positional
}

/// A path with its `.` and `..` resolved, and where it ends up against the base it was read from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resolved {
    /// A path that stays inside its base, relative to it.
    Inside(PathBuf),
    /// A path that climbs above its base, relative to it, so it keeps its leading `..`.
    Above(PathBuf),
    /// A path that starts at `/`, which says nothing about where the base is. A `..` at the root stays at the root.
    Absolute(PathBuf),
}

/// `path` as written from `base`, with its `.` and `..` resolved without looking at the filesystem. `base` is a
/// relative path, and `path` replaces it when it starts at `/`.
pub(crate) fn resolve(base: &Path, path: &str) -> Resolved {
    let mut resolved = PathBuf::new();
    let mut above = false;
    for component in base.join(path).components() {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::CurDir => {}
            Component::ParentDir if resolved.file_name().is_some() => {
                resolved.pop();
            }
            Component::ParentDir if resolved.has_root() => {}
            Component::ParentDir => {
                resolved.push("..");
                above = true;
            }
            root @ (Component::RootDir | Component::Prefix(_)) => resolved.push(root),
        }
    }
    match (resolved.has_root(), above) {
        (true, _) => Resolved::Absolute(resolved),
        (false, true) => Resolved::Above(resolved),
        (false, false) => Resolved::Inside(resolved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &str) -> Vec<String> {
        command.split(' ').map(str::to_owned).collect()
    }

    fn texts(command_line: &str) -> Vec<String> {
        segments(command_line).into_iter().map(|segment| segment.text).collect()
    }

    #[test]
    fn a_command_line_is_split_at_every_separator_outside_of_quotes() {
        assert_eq!(texts("cd web && npm run dev"), ["cd web", "npm run dev"]);
        assert_eq!(texts("a; b | c\nd (e) `f`"), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(texts("echo \"a && npm run dev\""), ["echo \"a && npm run dev\""]);
        assert_eq!(texts("echo 'a; b'"), ["echo 'a; b'"]);
        assert!(segments("").is_empty());
        assert!(segments("  ; & ").is_empty());
    }

    #[test]
    fn a_segment_holds_its_words_with_quotes_and_escapes_resolved_and_where_they_sit() {
        let command_line = "  FOO=1 sh -c \"a b\" c\\ d";
        let [segment] = segments(command_line).try_into().expect("one segment");
        assert_eq!(segment.words, ["FOO=1", "sh", "-c", "a b", "c d"]);
        assert_eq!(segment.text, "FOO=1 sh -c \"a b\" c\\ d");
        assert_eq!(&command_line[segment.span.clone()], segment.text);
        assert_eq!(&command_line[segment.word_spans[3].clone()], "\"a b\"");
        assert_eq!(&command_line[segment.word_spans[4].clone()], "c\\ d");
    }

    #[test]
    fn a_line_continuation_joins_the_lines_and_a_line_break_splits_them() {
        assert_eq!(segments("npm \\\nrun dev")[0].words, ["npm", "run", "dev"]);
        assert_eq!(texts("npm run build\nnpm run dev"), ["npm run build", "npm run dev"]);
    }

    #[test]
    fn the_body_of_a_heredoc_is_text_and_the_line_after_its_delimiter_is_read_again() {
        assert_eq!(
            texts("cat > f <<'EOF'\na; b\nEOF\nnext dev"),
            ["cat > f <<'EOF'", "next dev"]
        );
        assert_eq!(texts("cat > f << \"EOF\"\na\nEOF"), ["cat > f << \"EOF\""]);
        assert_eq!(segments("cat <<'EOF' > f\na\nEOF")[0].words, ["cat", ">", "f"]);
        // `<<-` drops the tabs before the delimiter, `<<` does not.
        assert_eq!(texts("cat <<-EOF\n\ta\n\tEOF\nb"), ["cat <<-EOF", "b"]);
        assert_eq!(texts("cat <<EOF\n\tEOF\nEOF\nb"), ["cat <<EOF", "b"]);
        // The bodies of 2 heredocs of a line follow each other.
        assert_eq!(texts("cat <<A; cat <<B\na\nA\nb\nB\nc"), ["cat <<A", "cat <<B", "c"]);
    }

    #[test]
    fn the_substitutions_of_the_body_of_a_heredoc_with_an_unquoted_delimiter_are_read() {
        let command_line = "cat <<EOF\nkeep $(npm run dev) and `next dev` \\`vite\\`\nEOF";
        let read = segments(command_line);
        let commands: Vec<&str> = read.iter().map(|segment| segment.text.as_str()).collect();
        assert_eq!(commands, ["cat <<EOF", "npm run dev", "next dev"]);
        assert_eq!(&command_line[read[1].span.clone()], "npm run dev");
        assert_eq!(&command_line[read[2].word_spans[1].clone()], "dev");
        assert_eq!(texts("cat <<'EOF'\n$(npm run dev)\nEOF"), ["cat <<'EOF'"]);
    }

    #[test]
    fn the_body_of_a_heredoc_a_shell_reads_its_commands_from_is_a_command_line() {
        assert_eq!(texts("bash <<'EOF'\nnpm run dev\nEOF"), ["bash <<'EOF'", "npm run dev"]);
        assert_eq!(
            texts("cat <<'EOF' | sh -s\nnpm run dev\nEOF"),
            ["cat <<'EOF'", "sh -s", "npm run dev"]
        );
        assert_eq!(
            texts("cat <<'EOF' |\nnpm run dev\nEOF\nbash"),
            ["cat <<'EOF'", "npm run dev", "bash"]
        );
        // Its words cannot always tell a script from the value of an option, so a shell may read it.
        assert_eq!(
            texts("bash -o pipefail <<'EOF'\nnpm run dev\nEOF"),
            ["bash -o pipefail <<'EOF'", "npm run dev"]
        );
        // A shell given a command line reads its commands there, not on its standard input.
        assert_eq!(
            texts("bash -c 'cat' <<'EOF'\nnpm run dev\nEOF"),
            ["bash -c 'cat' <<'EOF'"]
        );
    }

    #[test]
    fn a_heredoc_whose_delimiter_never_comes_is_read_as_lines_of_commands() {
        assert_eq!(texts("cat <<'EOF'\nnpm run dev"), ["cat <<'EOF'", "npm run dev"]);
        // A here-string is a word, and `<<` with no delimiter is one too.
        assert_eq!(segments("cat <<< 'a; b'")[0].words, ["cat", "<<<", "a; b"]);
        assert_eq!(texts("cat <<\nnpm run dev"), ["cat <<", "npm run dev"]);
        // Nor is a `<<` in a comment.
        assert_eq!(
            texts("ls # see <<EOF\nnpm run dev\nEOF"),
            ["ls # see <<EOF", "npm run dev", "EOF"]
        );
    }

    #[test]
    fn a_substitution_inside_double_quotes_is_kept_with_the_command_holding_it() {
        let command_line = "git commit -m \"keep `npm run dev` and $(echo \"a)\" && next dev) \\`vite\\`\"; ls";
        let read = segments(command_line);
        let commands: Vec<&str> = read.iter().map(|segment| segment.text.as_str()).collect();
        assert_eq!(commands, [&command_line[..command_line.len() - 4], "ls"]);
        assert_eq!(read[0].substitutions, ["npm run dev", "echo \"a)\" && next dev"]);
        assert_eq!(
            read[0].words,
            [
                "git",
                "commit",
                "-m",
                "keep `npm run dev` and $(echo \"a)\" && next dev) `vite`"
            ]
        );
        assert_eq!(read[1].substitutions, Vec::<String>::new());
        assert_eq!(
            segments("echo 'keep `npm run dev`'")[0].substitutions,
            Vec::<String>::new()
        );
        assert_eq!(segments("echo \"$(npm run dev\"")[0].substitutions, ["npm run dev\""]);
    }

    #[test]
    fn a_redirection_to_a_stream_is_split_at_its_ampersand() {
        // The Guard reads `2>&1` this way, and init glues it back where it needs it.
        assert_eq!(
            texts("nohup npm run dev > dev.log 2>&1 &"),
            ["nohup npm run dev > dev.log 2>", "1"]
        );
        assert_eq!(texts("next dev &>dev.log"), ["next dev", ">dev.log"]);
    }

    #[test]
    fn the_basename_of_a_program_is_its_last_component() {
        assert_eq!(basename("./node_modules/.bin/next"), "next");
        assert_eq!(basename("next"), "next");
        assert_eq!(basename("bin/"), "");
    }

    #[test]
    fn only_a_name_equals_a_value_is_an_assignment() {
        for word in ["PORT=3000", "_x=", "a1=b=c"] {
            assert!(is_assignment(word), "{word}");
        }
        for word in ["PORT", "=3000", "1A=b", "A-B=c", "--port=3000"] {
            assert!(!is_assignment(word), "{word}");
        }
    }

    #[test]
    fn what_only_launches_a_command_is_stripped_from_its_words() {
        for (command, expected) in [
            ("PORT=3000 npm run dev", "npm run dev"),
            ("FOO=1 BAR=2 env nohup next dev", "next dev"),
            ("npx -y vite", "vite"),
            ("pnpm exec next dev", "next dev"),
            ("bunx --bun astro dev", "astro dev"),
            ("bundle exec rails s", "rails s"),
            ("then npm run dev", "npm run dev"),
            ("command -v vite", "command -v vite"),
            ("npm run dev", "npm run dev"),
        ] {
            let all = words(command);
            assert_eq!(strip_launchers(&all), words(expected), "{command}");
        }
        assert_eq!(strip_launchers(&[]), Vec::<String>::new());
    }

    #[test]
    fn a_wrapper_that_loads_variables_is_stripped_with_its_variables_and_options() {
        for (command, expected) in [
            (
                "cross-env FORCE_COLOR=1 turbo run dev --parallel",
                "turbo run dev --parallel",
            ),
            ("npx cross-env PORT=3000 bun run dev", "bun run dev"),
            ("./node_modules/.bin/cross-env A=1 B=2 vite", "vite"),
            ("cross-env-shell NODE_ENV=dev next dev", "next dev"),
            ("dotenv -e .env -- next dev", "next dev"),
            ("dotenv -e .env next dev", "next dev"),
            ("dotenv -c development -v PORT=3000 -e .env next dev", "next dev"),
            (
                "NODE_EXTRA_CA_CERTS=./ca.pem dotenv -e .env -- next dev --experimental-https",
                "next dev --experimental-https",
            ),
            ("bunx dotenv -- next dev", "next dev"),
            ("dotenvx run -f .env -- next dev", "next dev"),
            ("dotenvx run --convention nextjs -- next dev", "next dev"),
            ("dotenvx run -f .env --log-level error -- next dev", "next dev"),
            ("dotenvx run -f .env -l debug -- next dev", "next dev"),
            ("dotenvx run -f .env --log-level=error -- next dev", "next dev"),
            // An option whose value is optional takes no word that starts with `-`.
            ("dotenv -c -e .env -- next dev", "next dev"),
            ("dotenv -c dev -- next dev", "next dev"),
            ("dotenvx run --mask -f .env -- next dev", "next dev"),
            ("env-cmd -f -e dev -- next dev", "next dev"),
            ("env-cmd -e -f .env -- next dev", "next dev"),
            // A `--` further on belongs to the command, not to the wrapper.
            (
                "dotenv -e .env npm run dev -- --port 3001",
                "npm run dev -- --port 3001",
            ),
            ("env-cmd -f .env pnpm dev -- --port 3001", "pnpm dev -- --port 3001"),
            ("dotenvx run -f .env next dev -- --turbo", "next dev -- --turbo"),
            ("dotenv -e .env npm run build -- next dev", "npm run build -- next dev"),
            // A valued option right before the `--` of the wrapper takes no value.
            ("dotenv -c -- next dev", "next dev"),
            ("dotenvx run --env-file .env next dev", "next dev"),
            ("dotenvx run --env-file=.env next dev", "next dev"),
            ("env-cmd -f .env next dev", "next dev"),
            ("env-cmd -- next dev", "next dev"),
            ("env-cmd --environments dev -r .env-cmdrc --silent next dev", "next dev"),
            ("cross-env NODE_ENV=production bun run build", "bun run build"),
            // `dotenvx` runs a command through `run` only.
            ("dotenvx get PORT", "dotenvx get PORT"),
        ] {
            let all = words(command);
            assert_eq!(strip_launchers(&all), words(expected), "{command}");
        }
    }

    #[test]
    fn every_option_of_a_wrapper_that_takes_a_value_is_skipped_with_it_and_one_written_with_an_equals_sign_alone() {
        // The options whose value is required, those whose value is optional, and one more option with its value.
        for (wrapper, required, optional, valued) in [
            ("dotenv", &["-e", "-v", "-p"][..], &["-c"][..], "-e .env"),
            (
                "dotenvx run",
                &[
                    "-e",
                    "--env",
                    "-f",
                    "--env-file",
                    "-fk",
                    "--env-keys-file",
                    "--profile",
                    "--convention",
                    "--ignore",
                    "--token",
                    "-l",
                    "--log-level",
                ][..],
                &["--mask"][..],
                "-f .env",
            ),
            (
                "env-cmd",
                &[][..],
                &["-f", "--file", "-e", "--environments", "-r", "--rc-file"][..],
                "-f .env",
            ),
        ] {
            for option in required.iter().chain(optional) {
                let all = words(&format!("{wrapper} {option} value next dev"));
                assert_eq!(strip_launchers(&all), words("next dev"), "{wrapper} {option} value");
                let all = words(&format!("{wrapper} {option}=value next dev"));
                assert_eq!(strip_launchers(&all), words("next dev"), "{wrapper} {option}=value");
            }
            // A required value is the next word whatever it is.
            for option in required {
                let all = words(&format!("{wrapper} {option} -value next dev"));
                assert_eq!(strip_launchers(&all), words("next dev"), "{wrapper} {option} -value");
            }
            // An optional value is never a word that starts with `-`.
            for option in optional {
                let all = words(&format!("{wrapper} {option} {valued} next dev"));
                assert_eq!(strip_launchers(&all), words("next dev"), "{wrapper} {option} {valued}");
            }
        }
        // And the options that take none.
        for command in [
            "dotenv --debug --quiet -q --no-expand -o --override next dev",
            "dotenvx run -o --overload --strict --redact --no-armor --no-native --no-1password --no-bitwarden next dev",
            "env-cmd -x --expand-envs --recursive --fallback --no-override --silent --use-shell --verbose next dev",
        ] {
            assert_eq!(strip_launchers(&words(command)), words("next dev"), "{command}");
        }
    }

    #[test]
    fn the_command_line_handed_to_a_shell_is_read_out_of_its_words() {
        for (command, expected) in [
            ("cross-env-shell NODE_ENV=dev \"next dev\"", Some("next dev")),
            (
                "npx cross-env-shell NODE_ENV=dev \"cd apps/web && next dev\"",
                Some("cd apps/web && next dev"),
            ),
            ("cross-env-shell NODE_ENV=dev next dev", Some("next dev")),
            (
                "./node_modules/.bin/cross-env-shell NODE_ENV=dev \"next dev\"",
                Some("next dev"),
            ),
            ("bash -c 'npm run dev'", Some("npm run dev")),
            ("PORT=3000 sh -lc \"cd web && pnpm dev\"", Some("cd web && pnpm dev")),
            ("cross-env NODE_ENV=dev next dev", None),
            ("cross-env-shell NODE_ENV=dev", None),
            ("bash --norc script.sh", None),
            ("npm run dev", None),
        ] {
            let [segment] = segments(command).try_into().expect("one segment");
            assert_eq!(inner_command_line(&segment.words).as_deref(), expected, "{command}");
        }
    }

    #[test]
    fn the_positional_words_skip_options_and_the_values_of_those_that_take_one() {
        let all = words("--filter web run dev --silent");
        assert_eq!(positional(&all, &["--filter"]), ["run", "dev"]);
        assert_eq!(positional(&all, &[]), ["web", "run", "dev"]);
    }

    #[test]
    fn a_path_is_resolved_against_its_base_and_stays_inside_it() {
        for (base, path, expected) in [
            ("", "", ""),
            ("", ".", ""),
            ("", "apps/web", "apps/web"),
            ("apps", "./web", "apps/web"),
            ("apps/web", "../api", "apps/api"),
            ("apps/web", "../..", ""),
            ("apps", "web/../api/./src", "apps/api/src"),
        ] {
            assert_eq!(
                resolve(Path::new(base), path),
                Resolved::Inside(PathBuf::from(expected)),
                "{base} + {path}"
            );
        }
    }

    #[test]
    fn a_path_that_climbs_above_its_base_keeps_its_leading_parent_directories() {
        for (base, path, expected) in [
            ("", "..", ".."),
            ("", "../x", "../x"),
            ("apps", "../../..", "../.."),
            ("apps/web", "../../../x/../y", "../y"),
        ] {
            assert_eq!(
                resolve(Path::new(base), path),
                Resolved::Above(PathBuf::from(expected)),
                "{base} + {path}"
            );
        }
    }

    #[test]
    fn an_absolute_path_replaces_the_base_and_cannot_climb_above_the_root() {
        for (base, path, expected) in [
            ("apps", "/", "/"),
            ("", "/p/work/acme/web", "/p/work/acme/web"),
            ("apps", "/p/./work/../acme", "/p/acme"),
            ("", "/..", "/"),
            ("", "/../../p", "/p"),
        ] {
            assert_eq!(
                resolve(Path::new(base), path),
                Resolved::Absolute(PathBuf::from(expected)),
                "{base} + {path}"
            );
        }
    }
}
