//! The text of the Rules block, and how Procly knows one it wrote (ADR 0008).
//!
//! The block is committed, so it reaches Worktrees, clones and branches where nothing recorded its fingerprint. Its
//! text then tells it from one a person edited, which takes the text of every release that wrote another one.

/// Where the line naming the Services goes in the On block.
const SERVICES_AT: usize = 4;

/// The On block, without the line naming the Services. A release that changes it keeps the former one in
/// [`FORMER_ON`].
const ON: [&str; 8] = [
    "## Procly",
    "",
    "Dev servers, queue workers and containers of this repository run under Procly, so that parallel worktrees never start the same process twice or fight over a port.",
    "",
    "- Start a service with `procly up <service>`. It answers `started` or `reused`, with each of its ports and, when known, its URL.",
    "- Stop one with `procly down <service>`, or all of them with `procly down`. See what runs with `procly status`.",
    "- Run a one-off command with `procly run \"<command>\"`, then read its result with `procly wait <job>`.",
    "- Never start a dev server or `docker compose up` yourself. A hook blocks the known commands and names the Procly command to run instead.",
];

/// The block of a Repository that is Off.
const OFF: [&str; 5] = [
    "## Procly (off)",
    "",
    "Procly is off for this repository. Start dev servers and containers with their usual commands, and do not run `procly up`.",
    "",
    "The developer turns it back on with `procly on`.",
];

/// The On blocks of the releases before the one that wrote [`ON`] first, 0.2.
const FORMER_ON: [&[&str]; 1] = [
    // 0.1
    &[
        "## Procly",
        "",
        "Dev servers, queue workers and containers of this repository run under Procly, so that parallel worktrees never start the same process twice or fight over a port.",
        "",
        "- Start a service with `procly up <service>`. It answers `started` or `reused`, with its URL and port.",
        "- Stop one with `procly down <service>`, or all of them with `procly down`. See what runs with `procly status`.",
        "- Run a one-off command with `procly run \"<command>\"`, then read its result with `procly wait <job>`.",
        "- Never start a dev server or `docker compose up` yourself. A hook blocks the known commands and names the Procly command to run instead.",
    ],
];

/// The Rules block, one line per element. When the Repository is Off it says so, and tells agents to leave Procly be.
/// Otherwise it names the declared Services with `services`, the line [`naming`] gives, when there is one.
///
/// A blank line opens and closes it, as Markdown formatters lay out the lines next to its markers, so that formatting
/// the file neither fails a check nor changes the block Procly recognizes as its own.
pub(super) fn lines(off: bool, services: Option<&str>) -> Vec<&str> {
    let mut lines = vec![""];
    if off {
        lines.extend(OFF);
    } else {
        let (head, tail) = ON.split_at(SERVICES_AT);
        lines.extend(head);
        lines.extend(services);
        lines.extend(tail);
    }
    lines.push("");
    lines
}

/// Whether `content`, what sits between the markers of a Rules block, is one a release wrote, whatever Services it
/// names and whatever blank lines sit next to each marker, which 0.5.6 and earlier releases did not write.
pub(super) fn written_by_a_release(content: &str) -> bool {
    let mut lines: Vec<&str> = content.trim_matches('\n').split('\n').collect();
    if lines == OFF {
        return true;
    }
    if lines.get(SERVICES_AT).is_some_and(|line| names_services(line)) {
        lines.remove(SERVICES_AT);
    }
    lines == ON || FORMER_ON.contains(&lines.as_slice())
}

/// What opens and closes the line naming the Services.
const SERVICES_OPEN: &str = "- The services of this repository: ";
const SERVICES_CLOSE: &str = ".";
/// What comes before the name of a Group in that line.
const GROUP: &str = "the Group ";

/// The line naming the `declared` Services, in their order, each with the Services it covers when it is a Group.
/// `None` when there is none.
pub(super) fn naming(declared: &[(&str, Option<&[String]>)]) -> Option<String> {
    let mut items: Vec<String> = declared
        .iter()
        .filter(|(_, covers)| covers.is_none())
        .map(|(name, _)| quoted(name))
        .collect();
    items.extend(declared.iter().filter_map(|(name, covers)| {
        let covered: Vec<String> = (*covers)?.iter().map(|name| quoted(name)).collect();
        Some(format!("{GROUP}{} covering {}", quoted(name), listed(&covered, false)))
    }));
    (!items.is_empty()).then(|| format!("{SERVICES_OPEN}{}{SERVICES_CLOSE}", listed(&items, true)))
}

/// Whether `line` is one [`naming`] writes, for some Services: the names it holds, written again, give it back.
fn names_services(line: &str) -> bool {
    let Some(items) = line
        .strip_prefix(SERVICES_OPEN)
        .and_then(|rest| rest.strip_suffix(SERVICES_CLOSE))
    else {
        return false;
    };
    // The text between the names tells where a Group starts, so that a name may hold any word of the sentence.
    let mut alone: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut pieces = items.split('`');
    while let (Some(before), Some(name)) = (pieces.next(), pieces.next()) {
        if before.ends_with(GROUP) {
            groups.push((name.to_owned(), Vec::new()));
        } else if let Some((_, covered)) = groups.last_mut() {
            covered.push(name.to_owned());
        } else {
            alone.push(name.to_owned());
        }
    }
    let declared: Vec<(&str, Option<&[String]>)> = alone
        .iter()
        .map(|name| (name.as_str(), None))
        .chain(
            groups
                .iter()
                .map(|(group, covered)| (group.as_str(), Some(covered.as_slice()))),
        )
        .collect();
    naming(&declared).as_deref() == Some(line)
}

fn quoted(name: &str) -> String {
    format!("`{name}`")
}

/// `items` as a list in a sentence, the last one after `and`, with a comma before it in a list of 3 or more when
/// `serial`.
fn listed(items: &[String], serial: bool) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => {
            let comma = if serial { "," } else { "" };
            format!("{}{comma} and {last}", rest.join(", "))
        }
    }
}

#[cfg(test)]
#[path = "../../tests/common/released.rs"]
#[expect(unreachable_pub, reason = "the integration tests read it as a part of their harness")]
mod released;

#[cfg(test)]
mod tests {
    use super::released::RELEASED_RULES;
    use super::*;

    fn owned(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn one_service_is_named_alone() {
        assert_eq!(
            naming(&[("web", None)]).as_deref(),
            Some("- The services of this repository: `web`.")
        );
    }

    #[test]
    fn two_services_are_joined_by_and() {
        assert_eq!(
            naming(&[("web", None), ("api", None)]).as_deref(),
            Some("- The services of this repository: `web` and `api`.")
        );
    }

    #[test]
    fn the_groups_come_last_with_the_services_they_cover() {
        let (front, all) = (owned(&["web", "api"]), owned(&["web", "api", "worker"]));
        assert_eq!(
            naming(&[
                ("full", Some(&all)),
                ("web", None),
                ("api", None),
                ("worker", None),
                ("dev", Some(&front)),
            ])
            .as_deref(),
            Some(
                "- The services of this repository: `web`, `api`, `worker`, the Group `full` covering `web`, `api` \
                 and `worker`, and the Group `dev` covering `web` and `api`."
            )
        );
    }

    #[test]
    fn no_declared_service_gives_no_line() {
        assert_eq!(naming(&[]), None);
    }

    /// What sits between the markers of `file`, the block a release wrote.
    fn content(file: &str) -> String {
        let lines: Vec<&str> = file.lines().collect();
        lines[1..lines.len() - 1]
            .iter()
            .flat_map(|line| [*line, "\n"])
            .collect()
    }

    #[test]
    fn the_block_of_every_release_is_procly_s() {
        for (release, file) in RELEASED_RULES {
            let content = content(file);
            assert!(written_by_a_release(&content), "{release}");
            assert!(written_by_a_release(&format!("\n{content}\n")), "{release}, formatted");
            assert!(
                written_by_a_release(&format!("\n\n{content}\n\n")),
                "{release}, set further apart"
            );
            for line in content.lines().filter(|line| line.len() > 20) {
                let edited = content.replace(line, &line.replacen(' ', "  ", 1));
                assert!(!written_by_a_release(&edited), "{release}: {line}");
            }
            assert!(!written_by_a_release(&format!("{content}- Mine.\n")), "{release}");
        }
    }

    #[test]
    fn the_block_written_today_is_the_one_of_the_last_release_that_changed_it() {
        let services = "- The services of this repository: `worker`, `web`, `api`, and the Group `dev` covering `web` \
                        and `api`.";
        let written: String = lines(false, Some(services))
            .iter()
            .flat_map(|line| [*line, "\n"])
            .collect();

        assert_eq!(
            written,
            content(RELEASED_RULES[RELEASED_RULES.len() - 1].1),
            "the text of the Rules block changed: move the former one to FORMER_ON, and add the new one to \
             tests/common/released.rs under the name of the release that will ship it"
        );
    }

    #[test]
    fn the_off_block_is_procly_s_with_and_without_the_blank_lines() {
        let off: String = OFF.iter().flat_map(|line| [*line, "\n"]).collect();

        assert!(written_by_a_release(&off));
        assert!(written_by_a_release(&format!("\n{off}\n")));
        assert!(!written_by_a_release(&off.replace("turns", "switches")));
    }

    #[test]
    fn the_line_of_the_services_is_known_by_its_form_whatever_it_names() {
        let (one, two) = (owned(&["web"]), owned(&["web", "api"]));
        for declared in [
            vec![("web", None)],
            vec![("web", None), ("api", None)],
            vec![("web", None), ("api", None), ("mail", None)],
            vec![("dev", Some(one.as_slice()))],
            vec![("web", None), ("dev", Some(one.as_slice()))],
            vec![("a", None), ("b", None), ("dev", Some(&two)), ("full", Some(&two))],
            vec![("the Group web", None), ("a covering b", Some(one.as_slice()))],
        ] {
            let line = naming(&declared).expect("a line");
            assert!(names_services(&line), "{line}");
        }
        for edited in [
            "- The services of this repository: `web`, `api`.",
            "- The services of this repository: `web` and `api`. Ask before starting `api`.",
            "- The services of this repository: `web` (slow).",
            "- The services of this repository: the web.",
            "- The services of this repository: .",
            "- Start `web` first.",
        ] {
            assert!(!names_services(edited), "{edited}");
        }
    }
}
