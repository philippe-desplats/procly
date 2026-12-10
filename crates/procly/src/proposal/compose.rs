//! The Compose services proposed from the compose file of a Worktree.
//!
//! The file is read as written and not through `docker compose config`, which resolves the variables the file
//! interpolates, such as `${DB_PORT:-5432}`, and so hides the names Procly passes its Leases through. It also needs
//! no Docker engine to run.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

use super::{HealthEntry, Proposal, ProposalError, ResourceEntry, ServiceEntry, service_name};
use crate::guard::COMPOSE_FILES;
use crate::topology::SLUG_MAX_LEN;

/// The databases a Postgres server keeps for itself, which a Logical resource is never pointed at.
const MAINTENANCE_DATABASES: [&str; 3] = ["postgres", "template0", "template1"];

/// The longest database name Procly derives from a Repository, which leaves room for the `__<slug>` the Driver adds in
/// another Worktree within the 63 bytes of the `max_length` of the bundled `postgres` Driver.
const DERIVED_NAME_MAX_LEN: usize = 63 - 2 - SLUG_MAX_LEN;

/// The name a derived database has when the Repository has no usable name.
const FALLBACK_DATABASE: &str = "app";

/// How a technology gives each Worktree resources of its own, through a Driver that ships with Procly.
#[derive(Debug)]
struct Logical {
    /// The Driver, a file name.
    driver: &'static str,
    /// The key of the resource proposed, how templates name it.
    resource: &'static str,
    /// Whether the Driver names its resources, in which case the proposal names the one of the Main worktree.
    named: bool,
}

/// What Procly knows about a technology: the images it runs from, the Driver that gives each Worktree its own Logical
/// resource in it when a bundled one exists, and the Port name of its well-known ports, the first one being probed.
#[derive(Debug)]
struct Technology {
    /// Image names, as `postgres` in `ghcr.io/acme/postgres:17`. A name matches whole, so that `postgres-exporter`
    /// is not taken for a Postgres.
    images: &'static [&'static str],
    logical: Option<Logical>,
    ports: &'static [(u16, &'static str)],
}

const TECHNOLOGIES: &[Technology] = &[
    Technology {
        images: &["postgres", "postgresql", "postgis", "pgvector", "timescaledb"],
        logical: Some(Logical {
            driver: "postgres",
            resource: "dev",
            named: true,
        }),
        ports: &[(5432, "db")],
    },
    Technology {
        images: &["redis", "redis-stack", "redis-stack-server"],
        logical: Some(Logical {
            driver: "redis",
            resource: "main",
            named: false,
        }),
        ports: &[(6379, "redis")],
    },
    Technology {
        images: &["valkey", "keydb"],
        logical: None,
        ports: &[(6379, "redis")],
    },
    Technology {
        images: &["mailpit", "mailhog"],
        logical: None,
        ports: &[(1025, "smtp"), (8025, "http")],
    },
    Technology {
        images: &["mysql", "mariadb"],
        logical: None,
        ports: &[(3306, "db")],
    },
    Technology {
        images: &["mongo"],
        logical: None,
        ports: &[(27017, "db")],
    },
    Technology {
        images: &["minio"],
        logical: None,
        ports: &[(9000, "api"), (9001, "console")],
    },
    Technology {
        images: &["rabbitmq"],
        logical: None,
        ports: &[(5672, "amqp"), (15672, "http")],
    },
];

impl Technology {
    /// The Port name of its well-known port `target`.
    fn port_name(&self, target: u16) -> Option<&'static str> {
        self.ports
            .iter()
            .find(|(known, _)| *known == target)
            .map(|(_, name)| *name)
    }

    /// The first of its well-known Port names that `named` holds, the one its health check probes.
    fn probed<'a>(&self, named: &'a [String]) -> Option<&'a String> {
        self.ports
            .iter()
            .find_map(|(_, name)| named.iter().find(|candidate| candidate == name))
    }
}

/// The technology an image reference runs, `ghcr.io/acme/postgres:17@sha256:…` being `postgres`.
fn technology(image: &str) -> Option<&'static Technology> {
    let name = image.split('@').next()?.rsplit('/').next()?.split(':').next()?;
    TECHNOLOGIES.iter().find(|technology| technology.images.contains(&name))
}

/// The Driver that ships with Procly for the technology the service `compose` of the compose file in `dir` runs, as
/// `postgres` for a `postgres:17` image. The file is read as written, and `None` stands for a file, a service or an
/// image Procly cannot read or knows no such Driver for.
pub(crate) fn bundled_driver(dir: &Path, compose: &str) -> Option<&'static str> {
    let text = fs::read_to_string(find(dir)?).ok()?;
    let mut file: Value = serde_yaml_ng::from_str(&text).ok()?;
    file.apply_merge().ok()?;
    let image = file.get("services")?.get(compose)?.get("image")?.as_str()?;
    Some(technology(image)?.logical.as_ref()?.driver)
}

/// A port a compose service publishes on the host.
#[derive(Debug, PartialEq, Eq)]
struct PortMapping {
    /// The variable the compose file reads the port from, as `DB_PORT` in `${DB_PORT:-5432}`.
    variable: Option<String>,
    /// The host port the file writes, or the default of its variable.
    port: u16,
    /// The port in the container.
    target: u16,
}

/// The variable and the default of `NAME:-default` or `NAME-default`, the inside of a `${…}`.
fn split_default(inner: &str) -> Option<(&str, &str)> {
    inner.split_once(":-").or_else(|| inner.split_once('-'))
}

/// Whether `name` is a name a compose file can interpolate.
fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The host side of a published port: a number, or a variable with a numeric default.
fn host_port(text: &str) -> Option<(Option<String>, u16)> {
    let text = text.trim();
    if let Ok(port) = text.parse() {
        return Some((None, port));
    }
    let inner = text.strip_prefix("${")?.strip_suffix('}')?;
    let (variable, default) = split_default(inner)?;
    is_variable_name(variable).then_some(())?;
    Some((Some(variable.to_owned()), default.trim().parse().ok()?))
}

/// The variable of a side written with no default: `$NAME`, `${NAME}`, or `${NAME?error}` and `${NAME:?error}`, which
/// make Compose stop when the variable is missing.
fn variable_without_default(text: &str) -> Option<&str> {
    let text = text.trim();
    let Some(braced) = text.strip_prefix("${") else {
        return text.strip_prefix('$').filter(|name| is_variable_name(name));
    };
    let inner = braced.strip_suffix('}')?;
    // The brace that ends the side closes the one that opens it, which `${A:?x}-${B}` does not do.
    inner.chars().try_fold(0_u32, |depth, c| match c {
        '{' => Some(depth + 1),
        '}' => depth.checked_sub(1),
        _ => Some(depth),
    })?;
    let end = inner
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(inner.len());
    let (name, operator) = inner.split_at(end);
    let no_default = operator.is_empty() || operator.starts_with('?') || operator.starts_with(":?");
    (no_default && is_variable_name(name)).then_some(name)
}

/// The parts of a short port mapping, split on the colons outside `${…}` and `[…]`.
fn colon_parts(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut from) = (Vec::new(), 0_u32, 0);
    for (offset, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                parts.push(&text[from..offset]);
                from = offset + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    parts
}

/// The host and container sides of a short mapping, as written, `None` for a mapping that has no host side or is not
/// TCP.
fn short_sides(text: &str) -> Option<(&str, &str)> {
    // A protocol is a word: a `/` followed by anything else belongs to the message of a `${NAME:?message}`.
    let text = match text.rsplit_once('/') {
        Some((mapping, "tcp")) => mapping,
        Some((_, protocol)) if protocol.chars().all(|c| c.is_ascii_alphabetic()) => return None,
        _ => text,
    };
    let parts = colon_parts(text);
    let ([host, target] | [_, host, target]) = parts.as_slice() else {
        return None;
    };
    Some((host, target))
}

/// A short mapping such as `"5432:5432"`, `"127.0.0.1:${DB_PORT:-5432}:5432"` or `"6379:6379/tcp"`. A mapping that
/// publishes no host port, a range or a UDP port is not one Procly leases.
fn short_mapping(text: &str) -> Option<PortMapping> {
    let (host, target) = short_sides(text)?;
    let (variable, port) = host_port(host)?;
    Some(PortMapping {
        variable,
        port,
        target: target.trim().parse().ok()?,
    })
}

/// The host and container sides of a long mapping, as written, `None` for a mapping that has no host side or is not
/// TCP.
fn long_sides(mapping: &Value) -> Option<(String, String)> {
    if mapping
        .get("protocol")
        .and_then(Value::as_str)
        .is_some_and(|protocol| protocol != "tcp")
    {
        return None;
    }
    let text = |key: &str| match mapping.get(key)? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    };
    Some((text("published")?, text("target")?))
}

/// A long mapping, `{ target: 5432, published: "${DB_PORT:-5432}" }`.
fn long_mapping(mapping: &Value) -> Option<PortMapping> {
    let (host, target) = long_sides(mapping)?;
    let (variable, port) = host_port(&host)?;
    Some(PortMapping {
        variable,
        port,
        target: target.parse().ok()?,
    })
}

/// The entries of the `ports` of a compose service.
fn port_entries(service: &Value) -> impl Iterator<Item = &Value> {
    service.get("ports").and_then(Value::as_sequence).into_iter().flatten()
}

/// The variable of a mapping whose host port cannot be read because the variable has no default, when the container
/// side is a single port, so that the mapping is one Procly would lease with a number there.
fn unread_variable(mapping: &Value) -> Option<String> {
    let (host, target) = match mapping {
        Value::String(text) => short_sides(text).map(|(host, target)| (host.to_owned(), target.to_owned()))?,
        Value::Mapping(_) => long_sides(mapping)?,
        _ => return None,
    };
    let variable = variable_without_default(&host)?;
    (host_port(&target).is_some() || variable_without_default(&target).is_some()).then(|| variable.to_owned())
}

/// What the proposal says of each port of the compose service `name` that it leaves out because its variable has no
/// default, one sentence per variable.
fn unread_ports(name: &str, service: &Value) -> Vec<String> {
    // The sentence is written in a TOML comment, which a line break in the name would end.
    let name = name.replace(char::is_control, " ");
    let mut sentences = Vec::new();
    for variable in port_entries(service).filter_map(unread_variable) {
        let sentence =
            format!("{name} publishes ${{{variable}}}, which has no default, declare its port in procly.toml");
        // A port bound on 2 host addresses is declared once.
        if !sentences.contains(&sentence) {
            sentences.push(sentence);
        }
    }
    sentences
}

/// The ports a compose service publishes.
fn published(service: &Value) -> Vec<PortMapping> {
    port_entries(service)
        .filter_map(|mapping| match mapping {
            Value::String(text) => short_mapping(text),
            Value::Mapping(_) => long_mapping(mapping),
            _ => None,
        })
        .collect()
}

/// The value the compose file writes for the environment variable `name` of a service, whether it writes
/// `environment` as a table or as a list.
fn declared_environment(service: &Value, name: &str) -> Option<String> {
    match service.get("environment")? {
        Value::Mapping(table) => match table.get(name)? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        },
        Value::Sequence(list) => list
            .iter()
            .filter_map(Value::as_str)
            .find_map(|entry| entry.strip_prefix(name)?.strip_prefix('=').map(str::to_owned)),
        _ => None,
    }
}

/// The value of the environment variable `name` of a compose service, the default of a `${NAME:-default}` value
/// when that is what the file writes.
fn environment(service: &Value, name: &str) -> Option<String> {
    let value = declared_environment(service, name)?;
    match value.strip_prefix("${").and_then(|rest| rest.strip_suffix('}')) {
        Some(inner) => split_default(inner).map(|(_, default)| default.to_owned()),
        None => Some(value),
    }
}

/// Whether a Postgres service has the credentials of the bundled Driver, which builds its URLs for the user and the
/// password `postgres`. A value the file reads from a variable is not known to be them.
fn has_bundled_credentials(service: &Value) -> bool {
    ["POSTGRES_USER", "POSTGRES_PASSWORD"]
        .iter()
        .all(|name| declared_environment(service, name).is_none_or(|value| value == "postgres"))
}

/// A name for a Logical resource in the Main worktree: lowercase letters, digits and single underscores, starting
/// with a letter and not ending in an underscore, which is what a Driver accepts. `None` when nothing is left.
fn resource_name(raw: &str) -> Option<String> {
    let mut name = String::new();
    for c in raw.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '_'
        };
        if c != '_' || !name.is_empty() && !name.ends_with('_') {
            name.push(c);
        }
    }
    let name = name.trim_end_matches('_');
    match name.chars().next() {
        None => None,
        Some(first) if first.is_ascii_digit() => Some(format!("db_{name}")),
        Some(_) => Some(name.to_owned()),
    }
}

/// Whether `name` is a database a Postgres server keeps for itself.
fn is_maintenance_database(name: &str) -> bool {
    MAINTENANCE_DATABASES.contains(&name)
}

/// A database name derived from the name of the Repository, which no maintenance database can be.
fn derived_database(repository: &str) -> String {
    let mut name = resource_name(repository).unwrap_or_else(|| FALLBACK_DATABASE.to_owned());
    name.truncate(DERIVED_NAME_MAX_LEN);
    let mut name = name.trim_end_matches('_').to_owned();
    if is_maintenance_database(&name) {
        name.push_str("_dev");
    }
    name
}

/// The name of the database of the Main worktree for the Postgres `service` called `name`, and the note that tells
/// where the name comes from when Procly chose it: the one `POSTGRES_DB` sets, unless that is none or a maintenance
/// database, then one derived from the name of the Repository.
fn database_name(name: &str, service: &Value, repository: &str) -> (String, Option<String>) {
    let declared = environment(service, "POSTGRES_DB");
    let usable = declared
        .as_deref()
        .and_then(resource_name)
        .filter(|name| !is_maintenance_database(name));
    if let Some(usable) = usable {
        return (usable, None);
    }
    let derived = derived_database(repository);
    let why = match (
        declared.filter(|declared| !declared.is_empty()),
        declared_environment(service, "POSTGRES_DB"),
    ) {
        (Some(declared), _) => format!("sets POSTGRES_DB to `{declared}`, which is no database to work in"),
        (None, Some(_)) => "reads POSTGRES_DB from a variable with no default".to_owned(),
        (None, None) => "sets no POSTGRES_DB".to_owned(),
    };
    let source = if resource_name(repository).is_some() {
        format!("after the Repository `{repository}`")
    } else {
        format!("by default, the Repository name `{repository}` holds nothing a database name can carry")
    };
    let note =
        format!("the compose service `{name}` {why}, so its Logical resource is named `{derived}` {source}, review it");
    (derived, Some(note))
}

/// The Port name of a published port: the one a variable Procly sets spells out (`PORT_DB` is `db`), the well-known
/// name of the port of its technology, or `port` for the only port and `port_<target>` among several.
fn port_name(mapping: &PortMapping, technology: Option<&Technology>, alone: bool) -> String {
    let from_variable = mapping
        .variable
        .as_deref()
        .and_then(|variable| variable.strip_prefix("PORT_"))
        .map(|rest| service_name(&rest.to_lowercase(), "").replace('-', "_"))
        .filter(|name| !name.is_empty());
    let well_known = technology.and_then(|technology| technology.port_name(mapping.target).map(str::to_owned));
    from_variable.or(well_known).unwrap_or_else(|| {
        if alone {
            "port".to_owned()
        } else {
            format!("port_{}", mapping.target)
        }
    })
}

/// The compose file of the Worktree, `None` when it has none.
fn find(worktree: &Path) -> Option<PathBuf> {
    COMPOSE_FILES
        .iter()
        .map(|name| worktree.join(name))
        .find(|path| path.is_file())
}

/// Adds a Compose service for each service of the compose file of the Worktree rooted at `worktree`.
pub(super) fn propose(worktree: &Path, repository: &str, proposal: &mut Proposal) -> Result<(), ProposalError> {
    let Some(path) = find(worktree) else {
        return Ok(());
    };
    let text = fs::read_to_string(&path).map_err(|source| ProposalError::Read {
        path: path.clone(),
        source,
    })?;
    let mut file: Value = serde_yaml_ng::from_str(&text).map_err(|source| ProposalError::Yaml {
        path: path.clone(),
        source,
    })?;
    file.apply_merge().map_err(|source| ProposalError::Yaml {
        path: path.clone(),
        source,
    })?;
    let Some(services) = file.get("services").and_then(Value::as_mapping) else {
        return Err(ProposalError::NoComposeServices { path });
    };
    // A variable can carry the Lease of one Service only: the Env file holds one template for it.
    let mut variables = BTreeSet::new();
    let mut notes = Vec::new();
    for (name, service) in services {
        let Some(name) = name.as_str() else { continue };
        let own = proposal.add_with(&service_name(name, "compose"), |own| {
            compose_service(name, own, service, repository, &mut variables, &mut notes)
        });
        let unread = unread_ports(name, service);
        if !unread.is_empty() {
            proposal.comments.insert(own, unread.join("\n"));
            notes.extend(unread);
        }
    }
    proposal.notes.extend(notes);
    Ok(())
}

/// The Compose service `own` for the service `name` of the compose file, whose definition is `service`. `variables`
/// holds the ones an earlier service already derives, and `notes` collects what the proposal tells the user on the way,
/// such as a name it chose after `repository`.
fn compose_service(
    name: &str,
    own: &str,
    service: &Value,
    repository: &str,
    variables: &mut BTreeSet<String>,
    notes: &mut Vec<String>,
) -> ServiceEntry {
    let ports = published(service);
    let technology = service.get("image").and_then(Value::as_str).and_then(technology);
    let mut entry = ServiceEntry {
        compose: Some(name.to_owned()),
        ..ServiceEntry::default()
    };
    let mut named = Vec::new();
    for mapping in &ports {
        let mut port_name = port_name(mapping, technology, ports.len() == 1);
        while entry.ports.contains_key(&port_name) {
            port_name.push('_');
        }
        entry.ports.insert(port_name.clone(), mapping.port);
        // Procly sets `PORT` and `PORT_<NAME>` itself, so a compose file reading one needs no Derived variable.
        if let Some(variable) = mapping.variable.as_deref()
            && variable != "PORT"
            && !variable.starts_with("PORT_")
            && variables.insert(variable.to_owned())
        {
            entry
                .env
                .insert(variable.to_owned(), format!("{{services.{own}.ports.{port_name}}}"));
        }
        named.push(port_name);
    }
    if let [first, _, ..] = named.as_slice() {
        // Among several Port names, the health check needs the one to probe, the best known one first.
        let probed = technology
            .and_then(|technology| technology.probed(&named))
            .unwrap_or(first);
        entry.health = Some(HealthEntry { port: probed.clone() });
    }
    // A Logical resource is reached through the Lease and the credentials of its Driver, so a container with no port,
    // or a Postgres with credentials the bundled Driver does not know, stays Shared.
    if let Some(logical) = technology
        .and_then(|technology| technology.logical.as_ref())
        .filter(|logical| !named.is_empty() && (logical.driver != "postgres" || has_bundled_credentials(service)))
    {
        entry.driver = Some(logical.driver.to_owned());
        let database = logical.named.then(|| database_name(name, service, repository));
        let (database, note) = database.unzip();
        notes.extend(note.flatten());
        entry
            .resources
            .insert(logical.resource.to_owned(), ResourceEntry { name: database });
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Driver;

    fn mapping(variable: Option<&str>, port: u16, target: u16) -> PortMapping {
        PortMapping {
            variable: variable.map(str::to_owned),
            port,
            target,
        }
    }

    #[test]
    fn a_short_mapping_publishes_a_fixed_port_or_the_default_of_a_variable() {
        assert_eq!(short_mapping("5432:5432"), Some(mapping(None, 5432, 5432)));
        assert_eq!(short_mapping("127.0.0.1:5433:5432"), Some(mapping(None, 5433, 5432)));
        assert_eq!(
            short_mapping("${DB_PORT:-5432}:5432"),
            Some(mapping(Some("DB_PORT"), 5432, 5432))
        );
        assert_eq!(
            short_mapping("[::1]:${DB_PORT-5432}:5432/tcp"),
            Some(mapping(Some("DB_PORT"), 5432, 5432))
        );
    }

    #[test]
    fn a_short_mapping_that_publishes_no_single_tcp_host_port_is_not_leased() {
        for text in [
            "5432",
            "${DB_PORT}:5432",
            "${DB_PORT:?set it}:5432",
            "8000-8010:8000",
            "53:53/udp",
            "1:2:3:4",
        ] {
            assert_eq!(short_mapping(text), None, "{text}");
        }
    }

    #[test]
    fn a_side_written_with_no_default_names_its_variable() {
        for text in [
            "$DB_PORT",
            "${DB_PORT}",
            " ${DB_PORT} ",
            "${DB_PORT?set it}",
            "${DB_PORT:?set it}",
            "${DB_PORT:?set-it, see ${DOCS}}",
        ] {
            assert_eq!(variable_without_default(text), Some("DB_PORT"), "{text}");
        }
        for text in [
            "5432",
            "${DB_PORT:-5432}",
            "${DB_PORT-5432}",
            "${DB_PORT:-}",
            "${DB_PORT:+5432}",
            "${DB_PORT:?x}-${OTHER}",
            "$$DB_PORT",
            "$DB_PORT-1",
            "${7}",
            "${}",
            "${DB_PORT",
        ] {
            assert_eq!(variable_without_default(text), None, "{text}");
        }
    }

    #[test]
    fn only_a_mapping_procly_would_lease_with_a_number_has_a_variable_left_unread() {
        let unread = |text: &str| unread_variable(&serde_yaml_ng::from_str(text).unwrap());
        for text in [
            "'${P}:80'",
            "'127.0.0.1:${P}:80/tcp'",
            "'${P}:${P}'",
            "'${P}:${TARGET:-80}'",
            "'${P:?see apps/api/README}:80'",
            "{ target: 80, published: '${P}' }",
            "{ target: 80, published: '${P}', protocol: tcp }",
        ] {
            assert_eq!(unread(text).as_deref(), Some("P"), "{text}");
        }
        for text in [
            "'${P}'",
            "'${P}:53/udp'",
            "'${P}:8000-8010'",
            "'${IP}:80:80'",
            "{ published: '${P}' }",
            "{ target: 80 }",
            "{ target: 80, published: '${P}', protocol: udp }",
            "80",
        ] {
            assert_eq!(unread(text), None, "{text}");
        }
    }

    #[test]
    fn the_environment_of_a_service_is_read_from_a_table_or_a_list_with_the_default_of_a_variable() {
        let table: Value = serde_yaml_ng::from_str("environment:\n  POSTGRES_DB: shop\n  OTHER: 1\n").unwrap();
        let list: Value =
            serde_yaml_ng::from_str("environment:\n  - OTHER=1\n  - POSTGRES_DB=${POSTGRES_DB:-shop}\n").unwrap();
        assert_eq!(environment(&table, "POSTGRES_DB").as_deref(), Some("shop"));
        assert_eq!(environment(&list, "POSTGRES_DB").as_deref(), Some("shop"));
        assert_eq!(environment(&table, "MISSING"), None);
    }

    #[test]
    fn a_resource_name_is_one_a_driver_accepts() {
        for (raw, name) in [
            ("shop", Some("shop")),
            ("My-App", Some("my_app")),
            ("a--b", Some("a_b")),
            ("shop_", Some("shop")),
            ("2fast", Some("db_2fast")),
            ("", None),
            ("---", None),
        ] {
            assert_eq!(resource_name(raw).as_deref(), name, "{raw}");
        }
    }

    #[test]
    fn a_database_derived_from_a_repository_is_never_a_maintenance_database() {
        for (repository, name) in [
            ("acme-shop", "acme_shop"),
            ("postgres", "postgres_dev"),
            ("Template0", "template0_dev"),
            ("---", "app"),
            ("2fast", "db_2fast"),
            (
                "a-repository-name-that-is-far-too-long-for-a-database",
                "a_repository_name_that_is_far",
            ),
            ("a-repository-name-that-is-fa-r", "a_repository_name_that_is_fa"),
        ] {
            assert_eq!(derived_database(repository), name, "{repository}");
        }
    }

    #[test]
    fn an_image_reference_is_matched_by_its_name_only() {
        let driver = |image| {
            technology(image)
                .and_then(|technology| technology.logical.as_ref())
                .map(|logical| logical.driver)
        };
        assert_eq!(driver("postgres:17"), Some("postgres"));
        assert_eq!(driver("ghcr.io/acme/postgis:16@sha256:abc"), Some("postgres"));
        assert_eq!(driver("bitnami/postgresql"), Some("postgres"));
        assert_eq!(driver("redis:7"), Some("redis"));
        assert_eq!(driver("valkey/valkey"), None);
        assert!(technology("redis/redis-stack:latest").is_some());
        assert!(technology("redisinsight").is_none());
        assert!(technology("prometheuscommunity/postgres-exporter").is_none());
    }

    #[test]
    fn every_driver_the_technologies_name_ships_with_procly() {
        let worktree = tempfile::tempdir().unwrap();
        for driver in TECHNOLOGIES
            .iter()
            .filter_map(|technology| technology.logical.as_ref())
            .map(|logical| logical.driver)
        {
            assert!(Driver::load(driver, worktree.path(), None).is_ok(), "{driver}");
        }
    }
}
