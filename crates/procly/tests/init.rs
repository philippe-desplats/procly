//! `procly init`: a Repository gets a `procly.toml` proposed from its package scripts and its compose file.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use common::{Procly, assert_success, git_repository, stderr, stdout};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("the path has a parent")).expect("create the parent");
    fs::write(path, text).expect("write the file");
}

/// A Repository whose Main worktree holds the given files.
fn repository(procly: &Procly, files: &[(&str, &str)]) -> PathBuf {
    let main = git_repository(procly.scratch(), "app");
    for (path, text) in files {
        write(&main.join(path), text);
    }
    main
}

/// Runs `procly init` in `dir` and asserts it succeeded.
fn init(procly: &Procly, dir: &Path) -> Output {
    let output = procly.procly_in(dir, &["init"]);
    assert_success(&output);
    output
}

/// Asserts the proposal loads: `procly env` reads the configuration the way `up` does, and fails when it is invalid.
fn assert_loads(procly: &Procly, dir: &Path, service: &str) {
    let output = procly.procly_in(dir, &["env", service]);
    assert!(
        output.status.success(),
        "procly env {service} failed: {}\n{}",
        stderr(&output),
        fs::read_to_string(dir.join("procly.toml")).unwrap_or_default()
    );
}

#[test]
fn a_package_with_a_dev_script_becomes_a_process_service() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "package.json",
            r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
        )],
    );

    let output = init(&procly, &main);

    let written = fs::read_to_string(main.join("procly.toml")).expect("procly.toml was written");
    assert_eq!(stdout(&output), written, "stdout holds the proposal");
    assert!(written.contains("[services.shop]"), "{written}");
    assert!(written.contains(r#"run = "npm run dev""#), "{written}");
    assert!(stderr(&output).contains("wrote"), "{}", stderr(&output));
    assert_loads(&procly, &main, "shop");
}

#[test]
fn an_existing_procly_toml_is_never_overwritten() {
    let procly = Procly::new();
    let existing = "[services.mine]\nrun = 'sleep 1000'\n";
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
            ),
            ("procly.toml", existing),
        ],
    );

    let output = init(&procly, &main);

    assert_eq!(fs::read_to_string(main.join("procly.toml")).unwrap(), existing);
    assert!(
        stdout(&output).contains("[services.shop]"),
        "the proposal is still printed"
    );
    assert!(stderr(&output).contains("exists already"), "{}", stderr(&output));
}

#[test]
fn a_worktree_with_no_dev_script_and_no_compose_file_gets_nothing_written() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[("package.json", r#"{"name": "lib", "scripts": {"build": "tsc"}}"#)],
    );

    let output = procly.procly_in(&main, &["init"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("nothing to propose"), "{}", stderr(&output));
    assert!(!main.join("procly.toml").exists());
}

#[test]
fn a_directory_outside_any_repository_is_refused() {
    let procly = Procly::new();
    let outside = procly.scratch().join("not-a-repository");
    fs::create_dir(&outside).unwrap();

    let output = procly.procly_in(&outside, &["init"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(
        stderr(&output).contains("not in a git repository"),
        "{}",
        stderr(&output)
    );
}

/// A Bun and Turborepo style monorepo: 2 apps with a dev script, a library without one, and a root dev command.
const MONOREPO: [(&str, &str); 5] = [
    (
        "package.json",
        r#"{"name": "acme", "workspaces": ["apps/*", "packages/*"], "scripts": {"dev": "turbo dev"}}"#,
    ),
    ("bun.lock", ""),
    (
        "apps/web/package.json",
        r#"{"name": "@acme/web", "scripts": {"dev": "next dev"}}"#,
    ),
    (
        "apps/api/package.json",
        r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
    ),
    (
        "packages/ui/package.json",
        r#"{"name": "@acme/ui", "scripts": {"build": "tsc"}}"#,
    ),
];

#[test]
fn a_monorepo_gets_a_service_per_app_dev_script_and_a_group_for_the_root_dev_command() {
    let procly = Procly::new();
    let main = repository(&procly, &MONOREPO);

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert_eq!(
        proposal,
        "\
# Proposed by `procly init`. Review it before you commit it, `procly up` starts what it declares.

[services.api]
run = \"cd apps/api && bun run dev\"

# The Group dev isolates a secondary Worktree only when each Service it covers reads its port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one.
[services.dev]
run = \"bun run dev\"
covers = [\"api\", \"web\"]

[services.web]
run = \"cd apps/web && bun run dev\"
"
    );
    for service in ["web", "api", "dev"] {
        assert_loads(&procly, &main, service);
    }
}

#[test]
fn the_workspaces_of_a_pnpm_monorepo_are_read_from_pnpm_workspace_yaml() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "acme", "scripts": {"dev": "pnpm -r --parallel dev"}}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - 'apps/*'\n  - '!apps/legacy'\n"),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "vite"}}"#,
            ),
            (
                "apps/legacy/package.json",
                r#"{"name": "legacy", "scripts": {"dev": "vite"}}"#,
            ),
        ],
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert!(proposal.contains("run = \"cd apps/web && npm run dev\""), "{proposal}");
    assert!(proposal.contains("covers = [\"web\"]"), "{proposal}");
    assert!(
        !proposal.contains("legacy"),
        "an excluded package is left out\n{proposal}"
    );
}

#[test]
fn a_monorepo_without_a_root_dev_command_gets_its_apps_and_no_group() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "vite"}}"#,
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(proposal.contains("[services.web]"), "{proposal}");
    assert!(!proposal.contains("covers"), "{proposal}");
}

#[test]
fn an_app_called_dev_does_not_clash_with_the_group() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "acme", "workspaces": ["apps/*"], "scripts": {"dev": "turbo dev"}}"#,
            ),
            (
                "apps/dev/package.json",
                r#"{"name": "dev", "scripts": {"dev": "vite"}}"#,
            ),
        ],
    );

    init(&procly, &main);

    assert_loads(&procly, &main, "dev");
    assert_loads(&procly, &main, "dev-2");
}

/// The `run` and the declared `http` port of a Service in a proposal.
fn run_and_port(proposal: &str, service: &str) -> (String, Option<i64>) {
    let table: toml::Table = proposal.parse().expect("the proposal is TOML");
    let service = &table["services"][service];
    (
        service["run"].as_str().expect("the Service has a run").to_owned(),
        service.get("ports").and_then(|ports| ports["http"].as_integer()),
    )
}

#[test]
fn a_port_hardcoded_in_a_dev_script_is_declared_and_replaced_by_its_placeholder() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "next dev --port 3001"}}"#,
            ),
            (
                "apps/site/package.json",
                r#"{"name": "site", "scripts": {"dev": "vite --port=5173 --host"}}"#,
            ),
            (
                "apps/docs/package.json",
                r#"{"name": "docs", "scripts": {"dev": "serve -p 4000 ."}}"#,
            ),
            (
                "apps/api/package.json",
                r#"{"name": "api", "scripts": {"dev": "PORT=3333 node server.js"}}"#,
            ),
            (
                "apps/mail/package.json",
                r#"{"name": "mail", "scripts": {"dev": "cross-env PORT=\"1080\" mailer"}}"#,
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    let bins = |up: &str| format!("export PATH=\"$PWD/node_modules/.bin:$PWD/{up}node_modules/.bin:$PATH\"");
    let cases = [
        (
            "web",
            format!("cd apps/web && {} && next dev --port {{ports.http}}", bins("../../")),
            3001,
        ),
        (
            "site",
            format!(
                "cd apps/site && {} && vite --port={{ports.http}} --host",
                bins("../../")
            ),
            5173,
        ),
        (
            "docs",
            format!("cd apps/docs && {} && serve -p {{ports.http}} .", bins("../../")),
            4000,
        ),
        (
            "api",
            format!(
                "cd apps/api && {} && PORT={{ports.http}} node server.js",
                bins("../../")
            ),
            3333,
        ),
        (
            "mail",
            format!(
                "cd apps/mail && {} && cross-env PORT=\"{{ports.http}}\" mailer",
                bins("../../")
            ),
            1080,
        ),
    ];
    for (service, run, port) in cases {
        assert_eq!(
            run_and_port(&proposal, service),
            (run, Some(port)),
            "{service}\n{proposal}"
        );
        assert_loads(&procly, &main, service);
    }
}

#[test]
fn a_dev_script_serving_https_gets_a_port_named_https_and_its_group_reads_port_service_https() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "acme", "workspaces": ["apps/*"], "scripts": {"dev": "turbo dev"}}"#,
            ),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "next dev --experimental-https --port 3001"}}"#,
            ),
            (
                "apps/site/package.json",
                r#"{"name": "site", "scripts": {"dev": "vite --https --port=5173"}}"#,
            ),
            (
                "apps/api/package.json",
                r#"{"name": "api", "scripts": {"dev": "next dev --port 3333"}}"#,
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    let table: toml::Table = proposal.parse().expect("the proposal is TOML");
    let service = |name: &str| table["services"][name].clone();
    let bins = "export PATH=\"$PWD/node_modules/.bin:$PWD/../../node_modules/.bin:$PATH\"";
    assert_eq!(
        service("web")["run"].as_str(),
        Some(format!("cd apps/web && {bins} && next dev --experimental-https --port {{ports.https}}").as_str()),
        "{proposal}"
    );
    assert_eq!(
        service("web")["ports"],
        toml::Value::Table(toml::toml! { https = 3001 }),
        "{proposal}"
    );
    assert_eq!(
        service("site")["run"].as_str(),
        Some(format!("cd apps/site && {bins} && vite --https --port={{ports.https}}").as_str()),
        "{proposal}"
    );
    assert_eq!(
        service("site")["ports"],
        toml::Value::Table(toml::toml! { https = 5173 }),
        "{proposal}"
    );
    // Without the flag, the port stays `http`.
    assert_eq!(
        service("api")["ports"],
        toml::Value::Table(toml::toml! { http = 3333 }),
        "{proposal}"
    );
    let env = procly.procly_in(&main, &["env", "dev"]);
    assert_success(&env);
    let env = stdout(&env);
    for variable in ["PORT_WEB_HTTPS=", "PORT_SITE_HTTPS=", "PORT_API_HTTP="] {
        assert!(env.contains(variable), "{variable} in\n{env}");
    }
    for service in ["web", "site", "api"] {
        assert_loads(&procly, &main, service);
    }
}

#[test]
fn a_dev_script_naming_several_ports_or_none_keeps_running_through_the_package_manager() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
            (
                "apps/two/package.json",
                r#"{"name": "two", "scripts": {"dev": "a --port 3000 & b --port 3001"}}"#,
            ),
            (
                "apps/none/package.json",
                r#"{"name": "none", "scripts": {"dev": "node server.js"}}"#,
            ),
            (
                "apps/low/package.json",
                r#"{"name": "low", "scripts": {"dev": "jest -p 2"}}"#,
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    for (service, dir) in [("two", "two"), ("none", "none"), ("low", "low")] {
        assert_eq!(
            run_and_port(&proposal, service),
            (format!("cd apps/{dir} && npm run dev"), None),
            "{proposal}"
        );
    }
}

#[test]
fn a_hardcoded_port_in_the_dev_script_of_the_root_package_is_replaced_too() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "package.json",
            r#"{"name": "shop", "scripts": {"dev": "vite --port 5173"}}"#,
        )],
    );

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(
        run_and_port(&proposal, "shop"),
        (
            "export PATH=\"$PWD/node_modules/.bin:$PATH\" && vite --port {ports.http}".to_owned(),
            Some(5173)
        )
    );
    assert_loads(&procly, &main, "shop");
}

const COMPOSE: &str = r#"
services:
  postgres:
    image: postgres:17
    environment:
      POSTGRES_DB: shop
    ports:
      - "${DB_PORT:-5432}:5432"
  redis:
    image: redis:7
    ports:
      - "6379:6379"
  mailpit:
    image: axllent/mailpit
    ports:
      - "1025:1025"
      - "8025:8025"
"#;

#[test]
fn compose_services_are_proposed_shared_or_logical_with_their_ports() {
    let procly = Procly::new();
    let main = repository(&procly, &[("compose.yaml", COMPOSE)]);

    let output = init(&procly, &main);

    assert_eq!(
        stdout(&output),
        "\
# Proposed by `procly init`. Review it before you commit it, `procly up` starts what it declares.

[services.mailpit]
compose = \"mailpit\"

[services.mailpit.health]
port = \"smtp\"

[services.mailpit.ports]
http = 8025
smtp = 1025

[services.postgres]
compose = \"postgres\"
driver = \"postgres\"

[services.postgres.env]
DB_PORT = \"{services.postgres.ports.db}\"

[services.postgres.ports]
db = 5432

[services.postgres.resources.dev]
name = \"shop\"

[services.redis]
compose = \"redis\"
driver = \"redis\"

[services.redis.ports]
redis = 6379

[services.redis.resources.main]
"
    );
    for service in ["postgres", "redis", "mailpit"] {
        assert_loads(&procly, &main, service);
    }
}

#[test]
fn a_port_the_compose_file_reads_from_a_variable_procly_sets_needs_no_env_and_names_the_port() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "docker-compose.yml",
            "services:\n  db:\n    image: pgvector/pgvector:pg16\n    ports:\n      - '127.0.0.1:${PORT_DB:-5432}:5432'\n",
        )],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(proposal.contains("[services.db.ports]\ndb = 5432\n"), "{proposal}");
    assert!(!proposal.contains("env"), "{proposal}");
    assert_loads(&procly, &main, "db");
}

#[test]
fn long_mappings_merge_keys_and_mappings_without_a_host_port_are_read() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yml",
            "\
x-defaults: &defaults
  restart: unless-stopped
services:
  mq:
    <<: *defaults
    image: rabbitmq:3-management
    ports:
      - target: 5672
        published: '${AMQP_PORT:-5672}'
      - target: 15672
        published: 15672
      - 4369
      - '9999/udp'
      - '127.0.0.1:8000-8010:8000'
  worker:
    <<: *defaults
    build: .
",
        )],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(
        proposal.contains("[services.mq.ports]\namqp = 5672\nhttp = 15672\n"),
        "{proposal}"
    );
    assert!(
        proposal.contains("[services.mq.env]\nAMQP_PORT = \"{services.mq.ports.amqp}\"\n"),
        "{proposal}"
    );
    assert!(
        proposal.contains("[services.mq.health]\nport = \"amqp\"\n"),
        "{proposal}"
    );
    assert!(
        proposal.contains("[services.worker]\ncompose = \"worker\"\n"),
        "{proposal}"
    );
    assert_loads(&procly, &main, "mq");
    assert_loads(&procly, &main, "worker");
}

#[test]
fn a_postgres_that_publishes_no_port_stays_shared_and_a_variable_two_services_read_is_derived_once() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yaml",
            "\
services:
  internal:
    image: postgres:17
  one:
    image: nginx
    ports: ['${HTTP_PORT:-8080}:80']
  two:
    image: nginx
    ports: ['${HTTP_PORT:-8081}:80']
",
        )],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(!proposal.contains("driver"), "{proposal}");
    assert_eq!(proposal.matches("HTTP_PORT").count(), 1, "{proposal}");
    for service in ["internal", "one", "two"] {
        assert_loads(&procly, &main, service);
    }
}

const BARE_POSTGRES: &str = "\
services:
  db:
    image: postgres:17
    ports: ['5432:5432']
";

/// The `name` of the `dev` resource of the Postgres service `db` in a proposal.
fn database_name(proposal: &str) -> String {
    let document: toml::Table = proposal.parse().expect("the proposal is TOML");
    document["services"]["db"]["resources"]["dev"]["name"]
        .as_str()
        .expect("the resource is named")
        .to_owned()
}

#[test]
fn a_postgres_that_sets_no_database_is_named_after_the_repository_and_stderr_says_so() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "Acme-Shop");
    write(&main.join("compose.yaml"), BARE_POSTGRES);

    let output = init(&procly, &main);

    assert_eq!(database_name(&stdout(&output)), "acme_shop");
    let note = stderr(&output);
    assert!(note.contains("`acme_shop`") && note.contains("POSTGRES_DB"), "{note}");
    assert_loads(&procly, &main, "db");
}

#[test]
fn a_postgres_that_sets_no_database_in_a_secondary_worktree_is_named_after_the_main_worktree() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "acme-shop");
    write(&main.join("compose.yaml"), BARE_POSTGRES);
    common::git(&main, &["add", "compose.yaml"]);
    common::git(&main, &["commit", "--quiet", "--message", "add the compose file"]);
    let feature = common::git_worktree_add(&main, "feature");

    let output = init(&procly, &feature);

    assert_eq!(database_name(&stdout(&output)), "acme_shop");
}

#[test]
fn a_database_is_never_a_maintenance_database_whatever_the_repository_is_called() {
    for (repository, name) in [
        ("postgres", "postgres_dev"),
        ("Template1", "template1_dev"),
        ("_", "app"),
        (
            "a-repository-name-that-is-far-too-long-for-a-database",
            "a_repository_name_that_is_far",
        ),
    ] {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), repository);
        write(&main.join("compose.yaml"), BARE_POSTGRES);

        let output = init(&procly, &main);

        assert_eq!(database_name(&stdout(&output)), name, "{repository}");
        assert_loads(&procly, &main, "db");
    }
}

#[test]
fn a_postgres_that_names_a_maintenance_database_is_named_after_the_repository_instead() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "acme-shop");
    write(
        &main.join("compose.yaml"),
        "\
services:
  db:
    image: postgres:17
    environment:
      POSTGRES_DB: template1
    ports: ['5432:5432']
",
    );

    let output = init(&procly, &main);

    assert_eq!(database_name(&stdout(&output)), "acme_shop");
    assert!(stderr(&output).contains("template1"), "{}", stderr(&output));
}

#[test]
fn a_postgres_that_sets_its_database_keeps_that_name_and_stderr_has_no_note() {
    let procly = Procly::new();
    let main = repository(&procly, &[("compose.yaml", COMPOSE)]);

    let output = init(&procly, &main);

    assert!(stdout(&output).contains("name = \"shop\""), "{}", stdout(&output));
    assert_eq!(stderr(&output).lines().count(), 1, "{}", stderr(&output));
}

#[test]
fn a_compose_service_named_like_an_app_gets_a_name_of_its_own_and_keeps_its_compose_name() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "api", "scripts": {"dev": "node server.js"}}"#,
            ),
            (
                "compose.yaml",
                "services:\n  api:\n    image: nginx\n    ports: ['8080:80']\n",
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(
        proposal.contains("[services.api]\nrun = \"npm run dev\"\n"),
        "{proposal}"
    );
    assert!(proposal.contains("[services.api-2]\ncompose = \"api\"\n"), "{proposal}");
    assert_loads(&procly, &main, "api");
    assert_loads(&procly, &main, "api-2");
}

#[test]
fn a_compose_file_that_is_not_yaml_is_refused_naming_the_file_and_nothing_is_written() {
    let procly = Procly::new();
    let main = repository(&procly, &[("compose.yaml", "services: [unclosed\n")]);

    let output = procly.procly_in(&main, &["init"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("invalid YAML in"), "{}", stderr(&output));
    assert!(stderr(&output).contains("compose.yaml"), "{}", stderr(&output));
    assert!(!main.join("procly.toml").exists());
}

#[test]
fn a_package_json_that_is_not_json_is_refused_naming_the_file() {
    let procly = Procly::new();
    let main = repository(&procly, &[("package.json", "{ not json")]);

    let output = procly.procly_in(&main, &["init"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("invalid JSON in"), "{}", stderr(&output));
}

#[test]
fn init_run_from_a_subdirectory_or_a_secondary_worktree_writes_at_the_root_of_that_worktree() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "package.json",
            r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
        )],
    );
    common::git(&main, &["add", "package.json"]);
    common::git(&main, &["commit", "--quiet", "--message", "add the package"]);
    let feature = common::git_worktree_add(&main, "feature");
    fs::create_dir(feature.join("deep")).unwrap();

    init(&procly, &feature.join("deep"));

    assert!(feature.join("procly.toml").is_file());
    assert!(!main.join("procly.toml").exists());
}

#[test]
fn a_double_star_workspace_pattern_reaches_packages_at_any_depth() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/**"]}"#),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "vite"}}"#,
            ),
            (
                "apps/group/api/package.json",
                r#"{"name": "api", "scripts": {"dev": "node api.js"}}"#,
            ),
            (
                "apps/group/api/node_modules/dep/package.json",
                r#"{"name": "dep", "scripts": {"dev": "x"}}"#,
            ),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(proposal.contains("cd apps/web && npm run dev"), "{proposal}");
    assert!(proposal.contains("cd apps/group/api && npm run dev"), "{proposal}");
    assert!(!proposal.contains("dep"), "{proposal}");
}

#[test]
fn a_postgres_with_credentials_the_bundled_driver_does_not_know_stays_shared() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yaml",
            "\
services:
  db:
    image: postgres:17
    environment:
      POSTGRES_USER: shop
      POSTGRES_PASSWORD: secret
    ports: ['5432:5432']
  plain:
    image: postgres:17
    environment:
      POSTGRES_USER: postgres
      POSTGRES_PASSWORD: postgres
    ports: ['5433:5432']
",
        )],
    );

    let proposal = stdout(&init(&procly, &main));

    assert!(!proposal.contains("[services.db.resources"), "{proposal}");
    assert!(proposal.contains("[services.plain.resources.dev]"), "{proposal}");
    assert_eq!(proposal.matches("driver").count(), 1, "{proposal}");
}

#[test]
fn init_in_a_fresh_state_directory_leaves_no_daemon_running() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "package.json",
            r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
        )],
    );
    let outside = procly.scratch().join("not-a-repository");
    fs::create_dir(&outside).unwrap();

    init(&procly, &main);
    assert_success(&procly.procly_in(&main, &["init", "--json"]));
    assert_eq!(procly.procly_in(&outside, &["init"]).status.code(), Some(125));

    let left: Vec<_> = fs::read_dir(procly.state_dir())
        .expect("read the state directory")
        .map(|entry| entry.expect("read an entry of the state directory").file_name())
        .collect();
    assert!(
        left.is_empty(),
        "init needs no Daemon, yet the state directory holds {left:?}"
    );
}

/// A monorepo of 2 apps whose root `dev` script is `script`.
fn monorepo_with_root_script(procly: &Procly, script: &str) -> PathBuf {
    let root = serde_json::json!({
        "name": "acme",
        "workspaces": ["apps/*"],
        "scripts": { "dev": script },
    });
    repository(
        procly,
        &[
            ("package.json", &root.to_string()),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "next dev"}}"#,
            ),
            (
                "apps/api/package.json",
                r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
            ),
        ],
    )
}

#[test]
fn a_root_dev_script_that_starts_commands_init_did_not_map_yields_a_group_without_them() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(
        &procly,
        "turbo dev & stripe listen --forward-to localhost:3000/api/webhooks & node worker.js",
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    let (run, _) = run_and_port(&proposal, "dev");
    assert_eq!(run, "turbo dev", "{proposal}");
    assert!(proposal.contains(r#"covers = ["api", "web"]"#), "{proposal}");
    let notes = stderr(&output);
    for left_out in [
        "stripe listen --forward-to localhost:3000/api/webhooks",
        "node worker.js",
    ] {
        let note = notes
            .lines()
            .find(|line| line.contains(left_out))
            .unwrap_or_else(|| panic!("stderr names {left_out}\n{notes}"));
        assert!(note.contains("not recognised as a dev server"), "{note}");
    }
    assert_loads(&procly, &main, "dev");
}

/// What `procly init` proposes for the Group `dev` of a monorepo whose root `dev` script is `script`: its run and what
/// it covers, `None` without a Group, and the notes it prints.
fn group_proposal(script: &str) -> (Option<String>, Option<String>, Vec<String>) {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, script);
    let output = init(&procly, &main);
    let table: toml::Table = stdout(&output).parse().expect("the proposal is TOML");
    let group = table["services"].get("dev");
    let notes = stderr(&output)
        .lines()
        .filter(|line| !line.starts_with("procly: wrote"))
        .map(str::to_owned)
        .collect();
    (
        group.and_then(|group| group["run"].as_str()).map(str::to_owned),
        group.and_then(|group| group.get("covers")).map(ToString::to_string),
        notes,
    )
}

#[test]
fn a_root_dev_script_behind_a_wrapper_gets_the_proposal_of_its_unwrapped_form() {
    // A `--` of the command behind the wrapper, and the command line `cross-env-shell` hands to a shell.
    for (wrapped, unwrapped, kept) in [
        (
            "env-cmd -f .env turbo dev -- --concurrency 20 & stripe listen",
            "turbo dev -- --concurrency 20 & stripe listen",
            "env-cmd -f .env turbo dev -- --concurrency 20",
        ),
        (
            r#"cross-env-shell NODE_ENV=dev "cd apps/web && next dev" & stripe listen"#,
            "cd apps/web && next dev & stripe listen",
            r#"cross-env-shell NODE_ENV=dev "cd apps/web && next dev""#,
        ),
        // The line runs from where `cross-env-shell` runs, here `apps`.
        (
            r#"cd apps && cross-env-shell X=1 "cd web && next dev" & stripe listen"#,
            "cd apps && cd web && next dev & stripe listen",
            r#"cd apps && cross-env-shell X=1 "cd web && next dev""#,
        ),
    ] {
        let (run, covers, notes) = group_proposal(unwrapped);
        assert!(covers.is_some(), "{unwrapped}: {run:?} {notes:?}");
        let (wrapped_run, wrapped_covers, wrapped_notes) = group_proposal(wrapped);
        assert_eq!(
            (&wrapped_covers, &wrapped_notes),
            (&covers, &notes),
            "{wrapped}: {wrapped_run:?}, unwrapped {run:?}"
        );
        assert_eq!(wrapped_run.as_deref(), Some(kept), "{wrapped}");
    }
}

#[test]
fn a_root_dev_script_with_no_recognised_command_gets_no_group_and_stderr_says_so() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "stripe listen && node worker.js");

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert!(!proposal.contains("covers"), "{proposal}");
    assert!(
        proposal.contains("[services.web]") && proposal.contains("[services.api]"),
        "{proposal}"
    );
    let notes = stderr(&output);
    assert!(
        notes.contains("`stripe listen`") && notes.contains("`node worker.js`"),
        "{notes}"
    );
    assert!(notes.contains("No Group is proposed"), "{notes}");
    assert_loads(&procly, &main, "web");
}

#[test]
fn the_commands_concurrently_runs_are_left_out_one_by_one_with_their_names() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(
        &procly,
        r#"concurrently -n web,hooks,api "pnpm --filter web dev" "stripe listen" "pnpm --filter api dev""#,
    );

    let output = init(&procly, &main);

    let (run, _) = run_and_port(&stdout(&output), "dev");
    assert_eq!(
        run,
        r#"concurrently -n web,api "pnpm --filter web dev" "pnpm --filter api dev""#
    );
    assert!(stderr(&output).contains("`stripe listen`"), "{}", stderr(&output));
    assert_loads(&procly, &main, "dev");
}

#[test]
fn a_prep_step_left_out_says_the_server_after_it_no_longer_waits() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "pnpm build && turbo dev");

    let output = init(&procly, &main);

    let (run, _) = run_and_port(&stdout(&output), "dev");
    assert_eq!(run, "turbo dev");
    let notes = stderr(&output);
    assert!(
        notes.contains("`pnpm build`") && notes.contains("`turbo dev` used to run after it"),
        "{notes}"
    );
}

#[test]
fn a_root_dev_script_of_recognised_commands_only_keeps_the_package_manager_and_prints_no_note() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "next dev & vite");

    let output = init(&procly, &main);

    let (run, _) = run_and_port(&stdout(&output), "dev");
    assert_eq!(run, "npm run dev");
    assert!(!stderr(&output).contains("left out"), "{}", stderr(&output));
}

/// The `covers` of the Group `dev` of `proposal`, as the lines of TOML it is written with.
fn covers(proposal: &str) -> String {
    proposal
        .lines()
        .find(|line| line.starts_with("covers"))
        .unwrap_or_else(|| panic!("no Group covers anything\n{proposal}"))
        .to_owned()
}

#[test]
fn a_group_narrowed_to_one_package_covers_only_its_service() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(
        &procly,
        r#"concurrently "pnpm --filter web dev" "stripe listen --forward-to localhost:3000/api/webhooks" "node worker.js""#,
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    let (run, _) = run_and_port(&proposal, "dev");
    assert_eq!(run, r#"concurrently "pnpm --filter web dev""#, "{proposal}");
    assert_eq!(covers(&proposal), r#"covers = ["web"]"#, "{proposal}");
    assert!(
        proposal.contains("[services.api]"),
        "the Service the Group does not start stays declared\n{proposal}"
    );
    assert!(stderr(&output).contains("`stripe listen"), "{}", stderr(&output));
    assert_loads(&procly, &main, "dev");
    assert_loads(&procly, &main, "api");
}

#[test]
fn a_prep_step_left_out_does_not_widen_what_the_narrowed_group_covers() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "pnpm build && pnpm --filter web dev");

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    let (run, _) = run_and_port(&proposal, "dev");
    assert_eq!(run, "pnpm --filter web dev", "{proposal}");
    assert_eq!(covers(&proposal), r#"covers = ["web"]"#, "{proposal}");
    assert_loads(&procly, &main, "dev");
}

#[test]
fn a_command_run_from_the_directory_of_a_package_covers_that_service() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "cd apps/api && node ace serve & stripe listen");

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    let (run, _) = run_and_port(&proposal, "dev");
    assert_eq!(run, "cd apps/api && node ace serve", "{proposal}");
    assert_eq!(covers(&proposal), r#"covers = ["api"]"#, "{proposal}");
}

#[test]
fn a_kept_command_that_names_no_package_gets_no_group_and_stderr_says_so() {
    let procly = Procly::new();
    let main = monorepo_with_root_script(&procly, "next dev & stripe listen");

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert!(!proposal.contains("covers"), "{proposal}");
    assert!(
        proposal.contains("[services.web]") && proposal.contains("[services.api]"),
        "{proposal}"
    );
    let notes = stderr(&output);
    assert!(
        notes.contains("`next dev` cannot be tied to one Service") && notes.contains("No Group is proposed"),
        "{notes}"
    );
    assert_loads(&procly, &main, "web");
}

#[test]
fn an_escape_in_a_command_that_is_not_tied_is_a_space_in_the_note_with_and_without_json() {
    let procly = Procly::new();
    // The package name is in the command and in the reason it is not tied, so the escape is in the note twice.
    let main = monorepo_with_root_script(&procly, "pnpm --filter a\u{1b}b dev & stripe listen");

    for args in [&["init"][..], &["init", "--json"]] {
        let output = procly.procly_in(&main, args);

        assert_success(&output);
        let notes = stderr(&output);
        let note = "procly: `pnpm --filter a b dev` cannot be tied to one Service: `a b` is not a package with a `dev` \
                    script.";
        assert!(notes.lines().any(|line| line == note), "{args:?}: {notes:?}");
    }
}

#[test]
fn a_right_to_left_override_written_as_a_json_escape_in_a_command_that_is_not_tied_is_a_space_in_the_note() {
    let procly = Procly::new();
    // The test rewrites the `package.json` with U+202E as the JSON escape, the form a hand-written file may hold,
    // where `serde_json` writes the raw character.
    let main = monorepo_with_root_script(&procly, "pnpm --filter a\u{202e}b dev & stripe listen");
    let package = main.join("package.json");
    let raw = fs::read_to_string(&package).expect("read the root package.json");
    assert!(
        raw.contains('\u{202e}'),
        "the root package.json holds the raw character: {raw}"
    );
    write(&package, &raw.replace('\u{202e}', "\\u202e"));

    let output = init(&procly, &main);

    let notes = stderr(&output);
    let note = "procly: `pnpm --filter a b dev` cannot be tied to one Service: `a b` is not a package with a `dev` \
                script.";
    assert!(notes.lines().any(|line| line == note), "{notes:?}");
}

#[test]
fn a_line_break_an_escape_or_an_override_in_the_name_of_the_worktree_is_a_space_in_the_line_naming_the_proposal_file() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "a\nb\u{1b}c\u{202e}d");
    write(
        &main.join("package.json"),
        r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
    );
    let file = main.with_file_name("a b c d").join("procly.toml");
    let file = file.display();

    let first = init(&procly, &main);

    let wrote = format!("procly: wrote {file}");
    let notes = stderr(&first);
    assert!(
        notes.lines().any(|printed| printed == wrote),
        "the `wrote` line of the first init: {wrote:?}\n{notes:?}"
    );

    let second = init(&procly, &main);

    let exists = format!("procly: {file} exists already, left as it is, the proposal above is not written");
    let notes = stderr(&second);
    assert!(
        notes.lines().any(|printed| printed == exists),
        "the `exists already` line of the second init: {exists:?}\n{notes:?}"
    );
}

#[test]
fn a_command_run_after_a_cd_home_is_said_to_run_outside_the_worktree() {
    for script in [
        "cd && next dev & stripe listen",
        "cd ~/tools && next dev & stripe listen",
    ] {
        let procly = Procly::new();
        let main = monorepo_with_root_script(&procly, script);

        let output = init(&procly, &main);

        let proposal = stdout(&output);
        assert!(!proposal.contains("covers"), "{script}: {proposal}");
        let notes = stderr(&output);
        assert!(
            notes.contains("it runs from a directory outside the Worktree") && !notes.contains("holds no Service"),
            "{script}: {notes}"
        );
    }
}

#[test]
fn init_suggests_worktree_hooks_when_the_worktree_has_a_worktrunk_config() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
            ),
            (".config/wt.toml", "post-create = \"npm ci\"\n"),
        ],
    );

    let output = init(&procly, &main);

    let notes = stderr(&output);
    assert!(
        notes.contains(".config/wt.toml") && notes.contains("`procly worktree hooks`"),
        "{notes}"
    );
    assert_eq!(
        fs::read_to_string(main.join(".config/wt.toml")).expect("read the Worktrunk config"),
        "post-create = \"npm ci\"\n",
        "init only suggests, it writes nothing into the Worktrunk config"
    );
}

#[test]
fn init_says_nothing_of_worktree_hooks_without_a_worktrunk_config_or_once_the_block_is_there() {
    let procly = Procly::new();
    let scripts = (
        "package.json",
        r#"{"name": "shop", "scripts": {"dev": "node server.js"}}"#,
    );
    let without = repository(&procly, &[scripts]);

    assert!(!stderr(&init(&procly, &without)).contains("worktree hooks"));

    let procly = Procly::new();
    let with_block = repository(&procly, &[scripts]);
    assert_success(&procly.procly_in(&with_block, &["worktree", "hooks"]));

    assert!(!stderr(&init(&procly, &with_block)).contains("worktree hooks"));
}

/// What stderr and the comment above a proposed Group say about secondary Worktrees, before any fixed port is named.
const GROUP_WARNING: &str = "the Group dev isolates a secondary Worktree only when each Service it covers reads its \
                             port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one";

/// The line of stderr that warns about the Group, which there is exactly one of.
fn group_warning(output: &Output) -> String {
    let notes = stderr(output);
    let warnings: Vec<&str> = notes
        .lines()
        .filter(|line| line.contains("isolates a secondary"))
        .collect();
    assert_eq!(warnings.len(), 1, "one line warns about the Group\n{notes}");
    warnings[0].to_owned()
}

#[test]
fn a_proposed_group_is_said_to_isolate_secondary_worktrees_only_through_the_port_variables() {
    let procly = Procly::new();
    let main = repository(&procly, &MONOREPO);

    let output = init(&procly, &main);

    assert_eq!(group_warning(&output), format!("procly: {GROUP_WARNING}."));
    let proposal = stdout(&output);
    let mut lines = proposal.lines().skip_while(|line| !line.starts_with("# The Group dev"));
    assert!(
        lines
            .next()
            .is_some_and(|comment| comment.contains("PORT_<SERVICE>_<NAME>")),
        "{proposal}"
    );
    assert_eq!(
        lines.next(),
        Some("[services.dev]"),
        "the comment sits right above the Group\n{proposal}"
    );
    assert_loads(&procly, &main, "dev");
}

/// A monorepo whose root `dev` script is `script`, with 2 apps whose `.env.example` gives each a port, so that the Group
/// gets `PORT_API_HTTP` and `PORT_WEB_HTTP`, and the `extra` files.
fn turbo_monorepo(procly: &Procly, script: &str, extra: &[(&str, &str)]) -> PathBuf {
    let root = format!(r#"{{"name": "acme", "workspaces": ["apps/*"], "scripts": {{"dev": "{script}"}}}}"#);
    let mut files = vec![
        ("package.json", root.as_str()),
        (
            "apps/web/package.json",
            r#"{"name": "web", "scripts": {"dev": "next dev"}}"#,
        ),
        ("apps/web/.env.example", "PORT=3001\n"),
        (
            "apps/api/package.json",
            r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
        ),
        ("apps/api/.env.example", "PORT=3333\n"),
    ];
    files.extend_from_slice(extra);
    repository(procly, &files)
}

/// What stderr and the comment above the Group say when the file `file` drops the port variables, after `the ` or
/// `The `.
fn turbo_warning(file: &str) -> String {
    format!(
        "Group dev runs turbo, and {file} does not pass PORT_* through to its tasks, add \"PORT_*\" to \
         globalPassThroughEnv in {file}."
    )
}

#[test]
fn a_turbo_json_that_drops_the_port_variables_is_said_on_stderr_and_above_the_group() {
    let procly = Procly::new();
    let main = turbo_monorepo(
        &procly,
        "turbo run dev",
        &[(
            "turbo.json",
            r#"{"globalPassThroughEnv": ["CI"], "tasks": {"dev": {}}}"#,
        )],
    );

    let output = init(&procly, &main);

    let warning = turbo_warning("turbo.json");
    let notes = stderr(&output);
    assert!(notes.contains(&format!("procly: the {warning}\n")), "{notes}");
    let proposal = stdout(&output);
    let sentence = GROUP_WARNING.replacen("the ", "The ", 1);
    let comment = format!("# {sentence}.\n# The {warning}\n[services.dev]\n");
    assert!(proposal.contains(&comment), "{proposal}");
    assert_loads(&procly, &main, "dev");
}

/// How every line about the file of turbo starts, whatever drops the port variables.
const TURBO_LINE: &str = "Group dev runs turbo, and ";

/// Runs init on a turbo monorepo whose root `dev` script is `script`, with the `extra` files, asserts it proposed the
/// Group, and tells whether it says the port variables are dropped, on stderr and in the proposal alike.
fn says_dropped(script: &str, extra: &[(&str, &str)]) -> bool {
    let procly = Procly::new();
    let main = turbo_monorepo(&procly, script, extra);

    let output = init(&procly, &main);

    let (notes, proposal) = (stderr(&output), stdout(&output));
    assert!(proposal.contains("[services.dev]"), "{script}: {proposal}");
    let on_stderr = notes.contains(TURBO_LINE);
    assert_eq!(
        proposal.contains(TURBO_LINE),
        on_stderr,
        "{script} {extra:?}: {notes}\n{proposal}"
    );
    on_stderr
}

#[test]
fn a_turbo_json_that_passes_the_port_variables_through_by_any_key_gets_no_line() {
    for config in [
        r#"{"globalPassThroughEnv": ["PORT_*", "CI"]}"#,
        r#"{"globalEnv": ["PORT_*"]}"#,
        r#"{"tasks": {"dev": {"passThroughEnv": ["PORT_*"]}}}"#,
        r#"{"tasks": {"dev": {"env": ["PORT_*"]}}}"#,
        r#"{"pipeline": {"dev": {"passThroughEnv": ["PORT_*"]}}}"#,
        r#"{"pipeline": {"dev": {"env": ["PORT_*"]}}}"#,
    ] {
        assert!(!says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
}

#[test]
fn the_port_variables_of_another_task_do_not_count() {
    for config in [
        r#"{"tasks": {"build": {"env": ["PORT_*"], "passThroughEnv": ["PORT_*"]}}}"#,
        r#"{"pipeline": {"build": {"env": ["PORT_*"]}}}"#,
    ] {
        assert!(says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
}

#[test]
fn every_task_the_group_runs_has_to_pass_the_port_variables() {
    let lint_only = r#"{"tasks": {"lint": {"passThroughEnv": ["PORT_*"]}}}"#;
    assert!(says_dropped("turbo run dev lint", &[("turbo.json", lint_only)]));
    // Nothing behind an option is read as a task, so `20` and `stream` ask nothing of the configuration.
    let dev_only = r#"{"tasks": {"dev": {"passThroughEnv": ["PORT_*"]}}}"#;
    assert!(!says_dropped(
        "turbo run dev --concurrency 20 --ui stream",
        &[("turbo.json", dev_only)]
    ));
    let both =
        r#"{"globalEnv": ["CI"], "tasks": {"dev": {"env": ["PORT_*"]}, "lint": {"passThroughEnv": ["PORT_*"]}}}"#;
    assert!(!says_dropped("turbo run dev lint", &[("turbo.json", both)]));
}

#[test]
fn the_tasks_of_a_turbo_command_are_read_up_to_its_first_option() {
    let dev_only = r#"{"tasks": {"dev": {"passThroughEnv": ["PORT_*"]}}}"#;
    assert!(!says_dropped(
        "turbo run dev --profile out.json",
        &[("turbo.json", dev_only)]
    ));
    let lint_only = r#"{"tasks": {"lint": {"passThroughEnv": ["PORT_*"]}}}"#;
    assert!(says_dropped(
        "turbo run dev lint --filter web",
        &[("turbo.json", lint_only)]
    ));
    // No task comes before the first option, so there is none to check.
    assert!(!says_dropped(
        "turbo run --cache-dir .turbo --log-order grouped dev",
        &[DROPPING]
    ));
}

/// A `turbo.json` that passes no port variable through.
const DROPPING: (&str, &str) = ("turbo.json", r#"{"globalPassThroughEnv": ["CI"]}"#);

#[test]
fn a_group_that_does_not_run_turbo_gets_no_line_about_turbo_json() {
    for script in [
        "pnpm -r --parallel dev",
        "turbo-ignore && pnpm -r dev",
        // The only turbo command is left out of the Group, which runs the other one.
        "turbo run build && pnpm -r dev",
    ] {
        assert!(!says_dropped(script, &[DROPPING]), "{script}");
    }
}

#[test]
fn a_group_over_turbo_with_no_turbo_json_gets_no_line() {
    assert!(!says_dropped("turbo run dev", &[]));
}

#[test]
fn every_way_a_root_script_runs_turbo_is_read() {
    for script in [
        "turbo dev",
        "turbo run dev --filter=web --filter=api",
        "turbo --filter web --filter api run dev",
        "cross-env FORCE_COLOR=1 turbo watch dev",
        "npx turbo run dev",
        "pnpm turbo run dev",
        "yarn turbo dev",
        "bun run turbo dev",
        // What is left once the command that starts no dev server is out.
        "stripe listen & turbo run dev",
        "concurrently \\\"turbo run dev\\\"",
        "bash -c 'turbo run dev'",
    ] {
        assert!(says_dropped(script, &[DROPPING]), "{script}");
    }
}

/// A `turbo.json` as Turborepo documents it, with comments, whose URL holds the 2 slashes of a comment.
const COMMENTED: &str = r#"{
  // See https://turborepo.dev/docs/reference/configuration
  "$schema": "https://turborepo.dev/schema.json",
  /* The ports of the Group go to the apps. */
  "globalPassThroughEnv": ["PORT_*"] // no cache hash
}
// end"#;

#[test]
fn the_comments_of_turbo_json_and_turbo_jsonc_are_tolerated() {
    let dropping = COMMENTED.replace("PORT_*", "CI");
    for file in ["turbo.json", "turbo.jsonc"] {
        assert!(!says_dropped("turbo run dev", &[(file, COMMENTED)]), "{file}");
        assert!(says_dropped("turbo run dev", &[(file, &dropping)]), "{file}");
    }
}

#[test]
fn a_turbo_jsonc_is_named_in_the_line_and_read_only_without_a_turbo_json() {
    let procly = Procly::new();
    let main = turbo_monorepo(&procly, "turbo run dev", &[("turbo.jsonc", DROPPING.1)]);

    let output = init(&procly, &main);

    let warning = turbo_warning("turbo.jsonc");
    assert!(stderr(&output).contains(&warning), "{}", stderr(&output));

    let passing = r#"{"globalPassThroughEnv": ["PORT_*"]}"#;
    assert!(!says_dropped(
        "turbo run dev",
        &[("turbo.json", passing), ("turbo.jsonc", DROPPING.1)]
    ));
    assert!(says_dropped("turbo run dev", &[DROPPING, ("turbo.jsonc", passing)]));
}

#[test]
fn a_turbo_json_that_does_not_read_gets_no_line_and_init_succeeds() {
    for files in [
        // Not JSON, and the `turbo.jsonc` beside it is not read in its place.
        &[
            ("turbo.json", "{\"globalPassThroughEnv\": [\"CI\""),
            ("turbo.jsonc", DROPPING.1),
        ][..],
        &[("turbo.json", "{\"globalPassThroughEnv\": [\"CI\"]} /* never closed")][..],
        &[("turbo.json", "[]")][..],
        // A directory in its place cannot be read.
        &[("turbo.json/keep", ""), ("turbo.jsonc", DROPPING.1)][..],
    ] {
        assert!(!says_dropped("turbo run dev", files), "{files:?}");
    }
}

#[test]
fn every_port_variable_of_the_group_matched_by_some_entry_passes() {
    for config in [
        r#"{"globalPassThroughEnv": ["*"]}"#,
        r#"{"globalPassThroughEnv": ["PORT*"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_API_*", "PORT_WEB_*"]}"#,
        r#"{"globalPassThroughEnv": ["*_HTTP"]}"#,
        r#"{"globalPassThroughEnv": ["P*_*_HTTP"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_API_HTTP", "PORT_WEB_HTTP"]}"#,
        r#"{"globalEnv": ["PORT_API_HTTP"], "tasks": {"dev": {"passThroughEnv": ["PORT_W*"]}}}"#,
    ] {
        assert!(!says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
    for config in [
        r#"{"globalPassThroughEnv": ["PORT_API_*"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_API_HTTP", "PORT"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_WEB_HTTP", "NEXT_*"]}"#,
        // A pattern matches a whole name.
        r#"{"globalPassThroughEnv": ["*_HTT", "ORT_*"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_*_HTTPS"]}"#,
    ] {
        assert!(says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
    // Only the Services the Group covers count.
    assert!(!says_dropped(
        "turbo run dev --filter=web & stripe listen",
        &[("turbo.json", r#"{"globalPassThroughEnv": ["PORT_WEB_HTTP"]}"#)]
    ));
}

#[test]
fn an_entry_that_starts_with_a_bang_takes_out_what_it_matches() {
    for config in [
        r#"{"globalPassThroughEnv": ["PORT_*", "!PORT_WEB_*"]}"#,
        // Wherever it is listed, before what it takes out or under another key.
        r#"{"globalPassThroughEnv": ["!PORT_API_HTTP", "*"]}"#,
        r#"{"globalPassThroughEnv": ["*"], "tasks": {"dev": {"passThroughEnv": ["!PORT_*"]}}}"#,
    ] {
        assert!(says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
    let others = r#"{"globalPassThroughEnv": ["PORT_*", "!PORT_ADMIN_*", "!CI"]}"#;
    assert!(!says_dropped("turbo run dev", &[("turbo.json", others)]), "{others}");

    // Without a port to name, a negation counts when it takes out every port variable.
    for config in [
        r#"{"globalPassThroughEnv": ["*", "!PORT_*"]}"#,
        r#"{"globalPassThroughEnv": ["PORT_API_*", "!*"]}"#,
    ] {
        assert!(says_dropped_without_ports(config), "{config}");
    }
    let others = r#"{"globalPassThroughEnv": ["*", "!NEXT_*"]}"#;
    assert!(!says_dropped_without_ports(others), "{others}");
}

/// What stderr and the comment above the Group say when the `!` entry `entry`, listed under `key`, takes `excluded`
/// out, after `the ` or `The `.
fn turbo_exclusion(excluded: &str, entry: &str, key: &str) -> String {
    format!("{TURBO_LINE}turbo.json excludes {excluded} with \"{entry}\" in {key}, remove that entry.")
}

/// Runs init on the Worktree `main` and asserts that `line` is the one thing it says about turbo, on stderr and in the
/// comment right above the Group, and that the proposal loads.
fn assert_says_about_turbo(procly: &Procly, main: &Path, line: &str) {
    let output = init(procly, main);

    let (notes, proposal) = (stderr(&output), stdout(&output));
    assert!(notes.contains(&format!("procly: the {line}\n")), "{line}\n{notes}");
    assert_eq!(notes.matches(TURBO_LINE).count(), 1, "{notes}");
    assert_eq!(proposal.matches(TURBO_LINE).count(), 1, "{proposal}");
    assert!(
        proposal.contains(&format!("\n# The {line}\n[services.dev]\n")),
        "{line}\n{proposal}"
    );
    assert_loads(procly, main, "dev");
}

#[test]
fn a_bang_entry_that_takes_out_a_port_variable_is_named_with_its_key() {
    for (script, config, excluded, entry, key) in [
        (
            "turbo run dev",
            r#"{"globalPassThroughEnv": ["PORT_*", "!PORT_WEB_HTTP"]}"#,
            "PORT_WEB_HTTP",
            "!PORT_WEB_HTTP",
            "globalPassThroughEnv",
        ),
        (
            "turbo run dev",
            r#"{"globalEnv": ["*", "!PORT_WEB_*"]}"#,
            "PORT_WEB_HTTP",
            "!PORT_WEB_*",
            "globalEnv",
        ),
        (
            "turbo run dev",
            r#"{"globalPassThroughEnv": ["*"], "tasks": {"dev": {"passThroughEnv": ["!PORT_API_HTTP"]}}}"#,
            "PORT_API_HTTP",
            "!PORT_API_HTTP",
            "tasks.dev.passThroughEnv",
        ),
        // The entry takes out the 2 variables, and the first one is named.
        (
            "turbo run dev",
            r#"{"pipeline": {"dev": {"env": ["PORT_*", "!PORT_*"]}}}"#,
            "PORT_API_HTTP",
            "!PORT_*",
            "pipeline.dev.env",
        ),
        // Behind a task that gets them all.
        (
            "turbo run dev lint",
            r#"{"globalPassThroughEnv": ["PORT_*"], "tasks": {"lint": {"env": ["!PORT_WEB_HTTP"]}}}"#,
            "PORT_WEB_HTTP",
            "!PORT_WEB_HTTP",
            "tasks.lint.env",
        ),
    ] {
        let procly = Procly::new();
        let main = turbo_monorepo(&procly, script, &[("turbo.json", config)]);
        assert_says_about_turbo(&procly, &main, &turbo_exclusion(excluded, entry, key));
    }
}

#[test]
fn a_bang_entry_over_a_variable_that_no_entry_lists_leaves_the_advice() {
    // Without the `!` entry the variable would still not pass.
    for config in [
        r#"{"globalPassThroughEnv": ["CI", "!PORT_WEB_HTTP"]}"#,
        r#"{"globalPassThroughEnv": ["CI", "!PORT_*"]}"#,
        // Listed for a task the command does not run.
        r#"{"globalEnv": ["!PORT_*"], "tasks": {"build": {"env": ["PORT_*"]}}}"#,
    ] {
        let procly = Procly::new();
        let main = turbo_monorepo(&procly, "turbo run dev", &[("turbo.json", config)]);
        assert_says_about_turbo(&procly, &main, &turbo_warning("turbo.json"));
    }
}

#[test]
fn one_line_says_both_when_a_bang_entry_takes_a_variable_out_and_another_is_listed_by_no_entry() {
    for (script, config, key) in [
        (
            "turbo run dev",
            r#"{"globalPassThroughEnv": ["PORT_WEB_*", "!PORT_WEB_HTTP"]}"#,
            "globalPassThroughEnv",
        ),
        // The variable no entry lists is that of another task.
        (
            "turbo run dev lint",
            r#"{"tasks": {"dev": {"env": ["PORT_*", "!PORT_WEB_HTTP"]}}}"#,
            "tasks.dev.env",
        ),
    ] {
        let procly = Procly::new();
        let main = turbo_monorepo(&procly, script, &[("turbo.json", config)]);
        let line = format!(
            "{TURBO_LINE}turbo.json excludes PORT_WEB_HTTP with \"!PORT_WEB_HTTP\" in {key} and does not pass PORT_* \
             through to its tasks, remove that entry and add \"PORT_*\" to globalPassThroughEnv in turbo.json."
        );
        assert_says_about_turbo(&procly, &main, &line);
    }
}

#[test]
fn a_bang_entry_that_takes_out_no_variable_of_the_tasks_run_leaves_the_advice() {
    for config in [
        r#"{"globalPassThroughEnv": ["CI", "!PORT_ADMIN_*"]}"#,
        r#"{"globalPassThroughEnv": ["CI"], "tasks": {"build": {"env": ["!PORT_*"]}}}"#,
    ] {
        let procly = Procly::new();
        let main = turbo_monorepo(&procly, "turbo run dev", &[("turbo.json", config)]);
        assert_says_about_turbo(&procly, &main, &turbo_warning("turbo.json"));
    }
}

#[test]
fn a_group_whose_services_got_no_port_names_the_bang_entry_that_takes_every_port_variable_out() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("turbo.json", r#"{"globalPassThroughEnv": ["*", "!PORT_*"]}"#));
    let main = repository(&procly, &files);

    let line = turbo_exclusion("the PORT_ variables", "!PORT_*", "globalPassThroughEnv");

    assert_says_about_turbo(&procly, &main, &line);
}

#[test]
fn a_group_whose_services_got_no_port_keeps_the_advice_when_no_wildcard_lists_their_variables() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("turbo.json", r#"{"globalPassThroughEnv": ["CI", "!PORT_*"]}"#));
    let main = repository(&procly, &files);

    assert_says_about_turbo(&procly, &main, &turbo_warning("turbo.json"));
}

#[test]
fn a_line_break_in_a_task_does_not_break_the_line_that_names_its_key() {
    let procly = Procly::new();
    // A carriage return alone does not end a line of the comment, and TOML refuses it there.
    let main = turbo_monorepo(
        &procly,
        "turbo run 'de\\rv'",
        &[(
            "turbo.json",
            r#"{"globalEnv": ["*"], "tasks": {"de\rv": {"env": ["!PORT_WEB_HTTP"]}}}"#,
        )],
    );

    let line = turbo_exclusion("PORT_WEB_HTTP", "!PORT_WEB_HTTP", "tasks.de v.env");

    assert_says_about_turbo(&procly, &main, &line);
}

#[test]
fn a_turbo_json_in_loose_mode_gets_no_line() {
    let loose = r#"{"envMode": "loose", "globalPassThroughEnv": ["CI"]}"#;
    assert!(!says_dropped("turbo run dev", &[("turbo.json", loose)]));
    for config in [
        r#"{"envMode": "strict"}"#,
        // Only the top level sets the mode.
        r#"{"tasks": {"dev": {"envMode": "loose"}}}"#,
    ] {
        assert!(says_dropped("turbo run dev", &[("turbo.json", config)]), "{config}");
    }
}

#[test]
fn a_turbo_command_run_in_loose_mode_gets_no_line() {
    for script in [
        "turbo run dev --env-mode=loose",
        "turbo run dev --env-mode loose",
        "turbo --env-mode loose run dev",
        "concurrently \\\"turbo run dev --env-mode=loose\\\"",
    ] {
        assert!(!says_dropped(script, &[DROPPING]), "{script}");
    }
    for script in [
        "turbo run dev --env-mode=strict",
        "turbo run dev --env-mode strict",
        // What follows `--` goes to the tasks.
        "turbo run dev -- --env-mode=loose",
        // The other turbo command of the Group still runs in strict mode.
        "turbo run dev --env-mode=loose & turbo run dev",
    ] {
        assert!(says_dropped(script, &[DROPPING]), "{script}");
    }
}

#[test]
fn the_port_variables_listed_by_name_are_those_procly_env_prints_for_the_group() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            (
                "package.json",
                r#"{"name": "acme", "workspaces": ["apps/*"], "scripts": {"dev": "turbo run dev"}}"#,
            ),
            (
                "apps/my-app/package.json",
                r#"{"name": "my-app", "scripts": {"dev": "next dev --experimental-https --port 3001"}}"#,
            ),
            ("turbo.json", r#"{"globalPassThroughEnv": ["PORT_MY_APP_HTTPS"]}"#),
        ],
    );

    let output = init(&procly, &main);

    assert!(!stderr(&output).contains(TURBO_LINE), "{}", stderr(&output));
    let environment = procly.procly_in(&main, &["env", "dev"]);
    assert_success(&environment);
    assert!(
        stdout(&environment).contains("PORT_MY_APP_HTTPS="),
        "{}",
        stdout(&environment)
    );
}

/// Whether init says the port variables are dropped for a monorepo whose Services got no port, with `config` as its
/// `turbo.json`.
fn says_dropped_without_ports(config: &str) -> bool {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("turbo.json", config));
    let main = repository(&procly, &files);

    stderr(&init(&procly, &main)).contains(TURBO_LINE)
}

#[test]
fn a_group_whose_apps_got_no_port_passes_by_a_wildcard_that_can_match_a_port_variable() {
    for pattern in ["*", "PORT*", "PORT_*", "PORT_API_*"] {
        let config = format!(r#"{{"globalPassThroughEnv": ["{pattern}"]}}"#);
        assert!(!says_dropped_without_ports(&config), "{config}");
    }
    for pattern in ["NEXT_*", "PORT_", "PORT_API_HTTP"] {
        let config = format!(r#"{{"globalPassThroughEnv": ["{pattern}"]}}"#);
        assert!(says_dropped_without_ports(&config), "{config}");
    }
}

#[test]
fn a_group_whose_apps_got_no_port_still_needs_the_wildcard() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(DROPPING);
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert!(
        stderr(&output).contains(&turbo_warning("turbo.json")),
        "{}",
        stderr(&output)
    );
}

#[test]
fn no_group_proposed_means_no_warning_about_it() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "next dev"}}"#,
            ),
        ],
    );

    let output = init(&procly, &main);

    assert!(!stderr(&output).contains("isolates a secondary"), "{}", stderr(&output));
    assert!(!stdout(&output).contains("isolates a secondary"), "{}", stdout(&output));
}

#[test]
fn a_port_in_the_env_example_of_a_covered_app_is_named_with_its_file() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push((
        "apps/web/.env.example",
        "# copy to .env\nDATABASE_URL=postgres://localhost/web\nPORT=3001\n",
    ));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(
        group_warning(&output),
        format!("procly: {GROUP_WARNING}, and web has port 3001 written in apps/web/.env.example.")
    );
    // The declared port of the Service is the one the Group sentence names, from the same file.
    assert_comment_above(&stdout(&output), "web", "# port 3001 read from apps/web/.env.example");
    assert_eq!(run_and_port(&stdout(&output), "web").1, Some(3001));
}

#[test]
fn a_port_in_the_dev_script_of_a_covered_app_is_named_with_its_package_json() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files[2] = (
        "apps/web/package.json",
        r#"{"name": "@acme/web", "scripts": {"dev": "next dev --port 3001"}}"#,
    );
    files.push(("apps/api/.env.example", "export PORT='3000'\n"));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(
        group_warning(&output),
        format!(
            "procly: {GROUP_WARNING}, and api has port 3000 written in apps/api/.env.example, web has port 3001 \
             written in the dev script of apps/web/package.json."
        )
    );
}

/// Renames the package directory `apps/api` of `main` to `apps/a\nb`, a name that holds a line break.
fn put_a_line_break_in_the_api_directory(main: &Path) {
    fs::rename(main.join("apps/api"), main.join("apps/a\nb")).expect("rename the package directory");
}

#[test]
fn a_directory_name_with_a_line_break_does_not_break_the_group_line_naming_a_fixed_port() {
    let mut env_example = MONOREPO.to_vec();
    env_example.push(("apps/api/.env.example", "PORT=3333\n"));

    let mut dev_script = MONOREPO.to_vec();
    let (_, api_package) = dev_script
        .iter_mut()
        .find(|(path, _)| *path == "apps/api/package.json")
        .expect("MONOREPO holds apps/api/package.json");
    *api_package = r#"{"name": "api", "scripts": {"dev": "node server.js --port 3000"}}"#;

    let cases = [
        (env_example, "api has port 3333 written in apps/a b/.env.example"),
        (
            dev_script,
            "api has port 3000 written in the dev script of apps/a b/package.json",
        ),
    ];
    for (files, fixed_port) in cases {
        let procly = Procly::new();
        let main = repository(&procly, &files);
        put_a_line_break_in_the_api_directory(&main);

        let output = init(&procly, &main);

        assert_eq!(
            group_warning(&output),
            format!("procly: {GROUP_WARNING}, and {fixed_port}.")
        );
    }
}

#[test]
fn a_dot_env_file_is_never_read() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("apps/web/.env", "PORT=3001\n"));
    files.push(("apps/api/.env.local", "PORT=3000\n"));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(group_warning(&output), format!("procly: {GROUP_WARNING}."));
}

/// A Repository with no root `package.json`, such as a Rust workspace, and a JavaScript app with its own lockfile in a
/// subdirectory, every file of it tracked by git.
const NESTED_APP: [(&str, &str); 3] = [
    ("Cargo.toml", "[workspace]\n"),
    (
        "apps/desktop/package.json",
        r#"{"name": "procly-desktop", "scripts": {"dev": "vite", "build": "vite build"}}"#,
    ),
    ("apps/desktop/bun.lock", ""),
];

/// A Repository whose Main worktree holds the given files, all of them added to git.
fn tracked_repository(procly: &Procly, files: &[(&str, &str)]) -> PathBuf {
    let main = repository(procly, files);
    common::git(&main, &["add", "--all"]);
    main
}

/// The names of the Services of a proposal.
fn service_names(proposal: &str) -> Vec<String> {
    let table: toml::Table = proposal.parse().expect("the proposal is TOML");
    table["services"]
        .as_table()
        .expect("the proposal has a services table")
        .keys()
        .cloned()
        .collect()
}

#[test]
fn without_a_root_package_json_init_from_the_root_proposes_the_tracked_package_with_a_dev_script() {
    let procly = Procly::new();
    let main = tracked_repository(&procly, &NESTED_APP);

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert_eq!(service_names(&proposal), ["procly-desktop"], "{proposal}");
    assert_eq!(
        run_and_port(&proposal, "procly-desktop"),
        ("cd apps/desktop && bun run dev".to_owned(), None)
    );
    assert_loads(&procly, &main, "procly-desktop");
}

#[test]
fn without_a_root_package_json_init_from_a_package_directory_proposes_that_package_only() {
    let procly = Procly::new();
    let mut files = NESTED_APP.to_vec();
    files.push((
        "site/package.json",
        r#"{"name": "site", "scripts": {"dev": "astro dev"}}"#,
    ));
    let main = tracked_repository(&procly, &files);

    let output = init(&procly, &main.join("apps/desktop"));

    let proposal = stdout(&output);
    assert_eq!(service_names(&proposal), ["procly-desktop"], "{proposal}");
    assert_eq!(
        run_and_port(&proposal, "procly-desktop"),
        ("cd apps/desktop && bun run dev".to_owned(), None)
    );
    assert_eq!(fs::read_to_string(main.join("procly.toml")).unwrap(), proposal);
}

#[test]
fn without_a_root_package_json_init_from_the_root_proposes_every_tracked_package_in_the_order_of_their_directories() {
    let procly = Procly::new();
    let mut files = NESTED_APP.to_vec();
    files.push((
        "site/package.json",
        r#"{"name": "site", "scripts": {"dev": "astro dev"}}"#,
    ));
    files.push(("apps/web/package.json", r#"{"scripts": {"dev": "next dev"}}"#));
    files.push((
        "apps/lib/package.json",
        r#"{"name": "lib", "scripts": {"build": "tsc"}}"#,
    ));
    files.push(("pnpm-lock.yaml", ""));
    let main = tracked_repository(&procly, &files);
    fs::create_dir(main.join("docs")).unwrap();

    let output = init(&procly, &main.join("docs"));

    let proposal = stdout(&output);
    let table: toml::Table = proposal.parse().unwrap();
    let runs: Vec<&str> = ["procly-desktop", "web", "site"]
        .iter()
        .map(|service| table["services"][*service]["run"].as_str().unwrap())
        .collect();
    assert_eq!(
        runs,
        [
            "cd apps/desktop && bun run dev",
            "cd apps/web && pnpm run dev",
            "cd site && pnpm run dev"
        ],
        "a lockfile of the package wins over the one at the root: {proposal}"
    );
    assert_eq!(service_names(&proposal).len(), 3, "{proposal}");
}

#[test]
fn an_untracked_or_ignored_package_json_is_never_proposed() {
    let procly = Procly::new();
    let mut files = NESTED_APP.to_vec();
    files.push((".gitignore", "vendor/\n"));
    let main = tracked_repository(&procly, &files);
    let dev = r#"{"name": "stray", "scripts": {"dev": "vite"}}"#;
    write(&main.join("apps/new/package.json"), dev);
    write(&main.join("vendor/tool/package.json"), dev);
    write(&main.join("apps/desktop/node_modules/vite/package.json"), dev);

    for from in [main.clone(), main.join("apps/new"), main.join("vendor/tool")] {
        let output = init(&procly, &from);
        assert_eq!(
            service_names(&stdout(&output)),
            ["procly-desktop"],
            "from {}",
            from.display()
        );
        fs::remove_file(main.join("procly.toml")).unwrap();
    }
}

#[test]
fn a_tracked_package_in_a_directory_with_its_own_procly_toml_is_a_separate_project_skipped_with_a_note() {
    let procly = Procly::new();
    let mut files = NESTED_APP.to_vec();
    files.push((
        "sample/project/package.json",
        r#"{"name": "acme-shop", "scripts": {"dev": "python3 -m http.server 24080"}}"#,
    ));
    files.push(("sample/project/procly.toml", "[services.web]\nrun = 'sleep 1000'\n"));
    let main = tracked_repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(
        service_names(&stdout(&output)),
        ["procly-desktop"],
        "{}",
        stdout(&output)
    );
    assert!(
        stderr(&output).contains(
            "procly: sample/project/package.json has a dev script, but sample/project holds its own procly.toml, so it \
             is a separate project and is not proposed."
        ),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_directory_name_with_a_line_break_does_not_break_the_note_about_a_separate_project() {
    let procly = Procly::new();
    let mut files = NESTED_APP.to_vec();
    files.push((
        "sample/a\nb/package.json",
        r#"{"name": "acme-shop", "scripts": {"dev": "vite"}}"#,
    ));
    files.push(("sample/a\nb/procly.toml", "[services.web]\nrun = 'sleep 1000'\n"));
    let main = tracked_repository(&procly, &files);

    let output = init(&procly, &main);

    let said = stderr(&output);
    let note = "procly: sample/a b/package.json has a dev script, but sample/a b holds its own procly.toml, so it is a \
                separate project and is not proposed.";
    assert!(said.lines().any(|line| line == note), "{said}");
}

#[test]
fn without_a_root_package_json_nor_a_tracked_one_with_a_dev_script_init_says_where_it_looked() {
    let procly = Procly::new();
    let main = tracked_repository(
        &procly,
        &[
            ("Cargo.toml", "[workspace]\n"),
            (
                "tools/package.json",
                r#"{"name": "tools", "scripts": {"build": "tsc"}}"#,
            ),
        ],
    );
    write(&main.join("untracked/package.json"), r#"{"scripts": {"dev": "vite"}}"#);

    let output = procly.procly_in(&main, &["init"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(
        stderr(&output).contains(
            "has no package.json with a dev script at its root nor among the files git tracks, and no compose file, \
             so there is nothing to propose"
        ),
        "{}",
        stderr(&output)
    );
    assert!(!main.join("procly.toml").exists());
}

/// Merges `branch` into the branch checked out in `dir`, which leaves the conflicts of the merge in the index, and
/// asserts that git stopped on one.
fn merge_with_a_conflict(dir: &Path, branch: &str) {
    let mut command = std::process::Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Procly Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "merge", "--no-edit", branch])
        .output()
        .expect("git runs");
    assert_eq!(
        output.status.code(),
        Some(1),
        "the merge stops on a conflict: {}",
        stdout(&output)
    );
}

#[test]
fn a_package_json_in_a_merge_conflict_is_proposed_once() {
    let procly = Procly::new();
    let package = |script: &str| format!(r#"{{"name": "a", "scripts": {{"dev": "{script}"}}}}"#);
    let main = tracked_repository(&procly, &[("a/package.json", &package("vite"))]);
    common::git(&main, &["commit", "--quiet", "--message", "add the package"]);
    common::git(&main, &["checkout", "--quiet", "-b", "other"]);
    write(&main.join("a/package.json"), &package("vite --host"));
    common::git(&main, &["commit", "--quiet", "--all", "--message", "on other"]);
    common::git(&main, &["checkout", "--quiet", "main"]);
    write(&main.join("a/package.json"), &package("vite --open"));
    common::git(&main, &["commit", "--quiet", "--all", "--message", "on main"]);
    merge_with_a_conflict(&main, "other");
    // The conflict markers are resolved in the file, which is not added: the index still holds its 3 stages.
    write(&main.join("a/package.json"), &package("vite"));

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(service_names(&proposal), ["a"], "{proposal}");
}

#[test]
fn packages_found_below_the_root_are_named_in_the_order_of_their_directories() {
    let procly = Procly::new();
    // git lists `x-y/package.json` before `x/y/package.json`, a directory comes before the ones next to it.
    let main = tracked_repository(
        &procly,
        &[
            ("x-y/package.json", r#"{"name": "app", "scripts": {"dev": "vite"}}"#),
            ("x/y/package.json", r#"{"name": "app", "scripts": {"dev": "vite"}}"#),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(
        [run_and_port(&proposal, "app").0, run_and_port(&proposal, "app-2").0],
        ["cd x/y && npm run dev", "cd x-y && npm run dev"],
        "{proposal}"
    );
}

/// A workspace without a Group whose packages are `apps`, each a name, a `dev` script and the text of its
/// `.env.example`.
fn apps_with_env_examples(procly: &Procly, apps: &[(&str, &str, &str)]) -> PathBuf {
    let main = repository(
        procly,
        &[("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#)],
    );
    for (name, script, example) in apps {
        let package = serde_json::json!({ "name": name, "scripts": { "dev": script } });
        write(&main.join(format!("apps/{name}/package.json")), &package.to_string());
        write(&main.join(format!("apps/{name}/.env.example")), example);
    }
    main
}

#[test]
fn a_port_written_in_the_dev_script_wins_over_the_env_example() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("web", "next dev --port 4000", "PORT=3333\n"),
            // Names ports, though not one init can take, so the example does not stand for them.
            ("two", "a --port 3000 & b --port 3001", "PORT=3333\n"),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(run_and_port(&proposal, "web").1, Some(4000), "{proposal}");
    assert_eq!(run_and_port(&proposal, "two").1, None, "{proposal}");
    assert!(!proposal.contains("read from"), "{proposal}");
}

/// The lines of stderr that say a Service is proposed with no port.
fn portless_warnings(output: &Output) -> Vec<String> {
    stderr(output)
        .lines()
        .filter(|line| line.contains("has no port"))
        .map(str::to_owned)
        .collect()
}

/// What stderr says of `service`, whose package in `apps/<service>` states no port.
fn no_port_found(service: &str) -> String {
    format!(
        "procly: the Service {service} has no port: none was found in its dev script nor in \
         apps/{service}/.env.example, declare one if the Service listens."
    )
}

#[test]
fn a_service_proposed_with_no_port_is_warned_about_and_nothing_else_of_the_env_files_is_printed() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("apps/api/.env", "PORT=4455\nAPP_KEY=secret-of-dot-env\n"));
    files.push((
        "apps/api/.env.example",
        "APP_KEY=secret-of-the-example\nSMTP_PORT=5566\n",
    ));
    // A Compose service with no port, which is not a package Service.
    files.push(("compose.yaml", "services:\n  queue:\n    image: acme/queue\n"));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    // Each covered Service has its line, the Group and the Compose service have none.
    assert_eq!(
        portless_warnings(&output),
        [no_port_found("api"), no_port_found("web")],
        "{}",
        stderr(&output)
    );
    let everything = format!("{}{}", stdout(&output), stderr(&output));
    for value in ["4455", "secret-of-dot-env", "secret-of-the-example", "5566"] {
        assert!(!everything.contains(value), "{value} in\n{everything}");
    }
    assert_eq!(run_and_port(&stdout(&output), "api").1, None);
}

#[test]
fn a_service_proposed_with_a_port_gets_no_warning() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("web", "next dev --port 4000", ""),
            ("api", "node ace serve", "PORT=3333\n"),
        ],
    );

    let output = init(&procly, &main);

    assert_eq!(portless_warnings(&output), Vec::<String>::new(), "{}", stderr(&output));
}

#[test]
fn a_service_whose_script_writes_several_ports_is_warned_about_as_such() {
    let procly = Procly::new();
    let main = apps_with_env_examples(&procly, &[("two", "a --port 3000 & b --port 3001", "PORT=3333\n")]);

    let output = init(&procly, &main);

    assert_eq!(
        portless_warnings(&output),
        [
            "procly: the Service two has no port: its dev script writes several different ones, so none is taken, \
          declare one if the Service listens."
        ],
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_comment_and_the_warning_name_the_service_by_the_name_it_was_given() {
    let procly = Procly::new();
    let main = tracked_repository(
        &procly,
        &[
            ("a/package.json", r#"{"name": "app", "scripts": {"dev": "vite"}}"#),
            ("b/package.json", r#"{"name": "app", "scripts": {"dev": "vite"}}"#),
            ("b/.env.example", "PORT=3333\n"),
            ("c/package.json", r#"{"name": "app", "scripts": {"dev": "vite"}}"#),
        ],
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert_comment_above(&proposal, "app-2", "# port 3333 read from b/.env.example");
    assert_eq!(
        portless_warnings(&output),
        [
            "procly: the Service app has no port: none was found in its dev script nor in a/.env.example, declare one \
             if the Service listens.",
            "procly: the Service app-3 has no port: none was found in its dev script nor in c/.env.example, declare one \
             if the Service listens.",
        ],
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_env_example_that_is_not_utf_8_still_gives_its_port() {
    let procly = Procly::new();
    let main = apps_with_env_examples(&procly, &[("api", "node ace serve", "")]);
    // A comment saved in Latin-1.
    fs::write(main.join("apps/api/.env.example"), b"# cl\xe9\nPORT=3333\n").expect("write the example");

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(run_and_port(&proposal, "api").1, Some(3333), "{proposal}");
}

#[test]
fn a_directory_name_with_a_line_break_does_not_break_out_of_the_comment() {
    let procly = Procly::new();
    let main = apps_with_env_examples(&procly, &[("api", "node ace serve", "PORT=3333\n")]);
    put_a_line_break_in_the_api_directory(&main);

    let proposal = stdout(&init(&procly, &main));

    assert_comment_above(&proposal, "api", "# port 3333 read from apps/a b/.env.example");
    assert_eq!(run_and_port(&proposal, "api").1, Some(3333), "{proposal}");
}

#[test]
fn the_port_of_an_env_example_is_named_http_even_for_a_script_that_serves_https() {
    let procly = Procly::new();
    let main = apps_with_env_examples(&procly, &[("web", "next dev --experimental-https", "PORT=3443\n")]);

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(run_and_port(&proposal, "web").1, Some(3443), "{proposal}");
}

#[test]
fn a_covered_app_writing_several_ports_has_its_example_named_by_the_group_and_not_declared() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files[2] = (
        "apps/web/package.json",
        r#"{"name": "@acme/web", "scripts": {"dev": "a --port 3000 & b --port 3001"}}"#,
    );
    files.push(("apps/web/.env.example", "PORT=3333\n"));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(
        group_warning(&output),
        format!("procly: {GROUP_WARNING}, and web has port 3333 written in apps/web/.env.example.")
    );
    assert_eq!(run_and_port(&stdout(&output), "web").1, None);
    assert!(
        portless_warnings(&output)
            .iter()
            .any(|line| line.contains("Service web has no port: its dev script writes several")),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_env_example_that_cannot_be_read_stops_init_naming_it_and_nothing_is_written() {
    let procly = Procly::new();
    // No Group covers the app, and a directory stands where its `.env.example` would be.
    let main = repository(
        &procly,
        &[
            ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
            (
                "apps/web/package.json",
                r#"{"name": "web", "scripts": {"dev": "vite"}}"#,
            ),
        ],
    );
    fs::create_dir(main.join("apps/web/.env.example")).expect("create the directory");

    let output = procly.procly_in(&main, &["init"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    let example = main
        .canonicalize()
        .expect("the Worktree exists")
        .join("apps/web/.env.example");
    assert!(
        stderr(&output).contains(&format!("cannot read {}", example.display())),
        "{}",
        stderr(&output)
    );
    assert!(!main.join("procly.toml").exists());
}

/// Asserts that `comment` is the line right above the table of `service` in `proposal`.
fn assert_comment_above(proposal: &str, service: &str, comment: &str) {
    let table = format!("\n{comment}\n[services.{service}]\n");
    assert!(
        proposal.contains(&table),
        "`{comment}` sits right above {service}\n{proposal}"
    );
}

#[test]
fn a_port_in_the_env_example_is_declared_for_its_service_with_a_comment_naming_the_file() {
    // One case per way init finds a package: covered by a Group, a workspace without one, below a root without a
    // `package.json`, and the root package itself.
    let grouped: Vec<(&str, &str)> = [&MONOREPO[..], &[("apps/api/.env.example", "PORT=3333\n")]].concat();
    let ungrouped: Vec<(&str, &str)> = vec![
        ("package.json", r#"{"name": "acme", "workspaces": ["apps/*"]}"#),
        (
            "apps/api/package.json",
            r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
        ),
        ("apps/api/.env.example", "PORT=3333\n"),
    ];
    let nested: Vec<(&str, &str)> = vec![
        (
            "apps/api/package.json",
            r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
        ),
        ("apps/api/.env.example", "PORT=3333\n"),
    ];
    let root: Vec<(&str, &str)> = vec![
        (
            "package.json",
            r#"{"name": "api", "scripts": {"dev": "node ace serve"}}"#,
        ),
        (".env.example", "PORT=3333\n"),
    ];
    for (files, run, file) in [
        (grouped, "cd apps/api && bun run dev", "apps/api/.env.example"),
        (ungrouped, "cd apps/api && npm run dev", "apps/api/.env.example"),
        (nested, "cd apps/api && npm run dev", "apps/api/.env.example"),
        (root, "npm run dev", ".env.example"),
    ] {
        let procly = Procly::new();
        let main = tracked_repository(&procly, &files);

        let proposal = stdout(&init(&procly, &main));

        assert_eq!(
            run_and_port(&proposal, "api"),
            (run.to_owned(), Some(3333)),
            "{proposal}"
        );
        assert_comment_above(&proposal, "api", &format!("# port 3333 read from {file}"));
        assert_loads(&procly, &main, "api");
    }
}

/// The lines of stderr that name a port left out because its variable has no default.
fn left_out_ports(output: &Output) -> Vec<String> {
    stderr(output)
        .lines()
        .filter(|line| line.contains("which has no default"))
        .map(str::to_owned)
        .collect()
}

/// The sentence `init` writes for the port of the compose service `service` read from `variable`.
fn left_out(service: &str, variable: &str) -> String {
    format!("{service} publishes ${{{variable}}}, which has no default, declare its port in procly.toml")
}

#[test]
fn a_compose_port_read_from_a_variable_with_no_default_is_named_on_stderr_and_above_its_service() {
    for ports in [
        "      - '${DB_PORT}:5432'\n",
        "      - '${DB_PORT:?set it}:5432'\n",
        "      - target: 5432\n        published: ${DB_PORT}\n",
    ] {
        let procly = Procly::new();
        let compose = format!("services:\n  postgres:\n    image: postgres:17\n    ports:\n{ports}");
        // The `.env` of the Repository would resolve the variable, and is never read.
        let main = repository(&procly, &[("compose.yml", &compose), (".env", "DB_PORT=5499\n")]);

        let output = init(&procly, &main);

        let proposal = stdout(&output);
        let sentence = left_out("postgres", "DB_PORT");
        assert_eq!(left_out_ports(&output), [format!("procly: {sentence}")], "{ports}");
        assert_comment_above(&proposal, "postgres", &format!("# {sentence}"));
        assert!(!proposal.contains("[services.postgres.ports]"), "{proposal}");
        assert!(!proposal.contains("5499"), "{proposal}");
        assert_loads(&procly, &main, "postgres");
    }
}

#[test]
fn each_port_left_out_of_a_compose_service_gets_its_own_line_above_it() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yml",
            "\
services:
  mail:
    image: axllent/mailpit
    ports:
      - '127.0.0.1:${SMTP_PORT}:1025'
      - '[::1]:${SMTP_PORT}:1025'
      - '$UI_PORT:8025'
      - '9000:9000'
",
        )],
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    let smtp = left_out("mail", "SMTP_PORT");
    let ui = left_out("mail", "UI_PORT");
    assert_eq!(
        left_out_ports(&output),
        [format!("procly: {smtp}"), format!("procly: {ui}")]
    );
    assert_comment_above(&proposal, "mail", &format!("# {smtp}\n# {ui}"));
    // The literal port is proposed as it would be without the others.
    assert!(proposal.contains("[services.mail.ports]\nport = 9000\n"), "{proposal}");
    assert_loads(&procly, &main, "mail");
}

#[test]
fn a_compose_port_that_is_read_or_published_nowhere_is_not_named_as_left_out() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yml",
            "\
services:
  postgres:
    image: postgres:17
    ports:
      - '${DB_PORT:-5432}:5432'
  worker:
    image: busybox
",
        )],
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert_eq!(left_out_ports(&output), Vec::<String>::new());
    assert!(
        proposal.contains("[services.postgres.ports]\ndb = 5432\n"),
        "{proposal}"
    );
    assert!(!proposal.contains("which has no default"), "{proposal}");
}

#[test]
fn a_compose_port_left_out_is_named_on_stderr_with_json_too() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yml",
            "services:\n  db:\n    ports:\n      - '${DB_PORT}:5432'\n",
        )],
    );

    let output = procly.procly_in(&main, &["init", "--json"]);

    assert_success(&output);
    assert_eq!(
        left_out_ports(&output),
        [format!("procly: {}", left_out("db", "DB_PORT"))]
    );
}

#[test]
fn a_line_break_in_the_name_of_a_compose_service_does_not_end_its_comment() {
    let procly = Procly::new();
    let main = repository(
        &procly,
        &[(
            "compose.yml",
            "services:\n  \"db\\n[services.injected]\\rrun\":\n    ports:\n      - '${DB_PORT}:5432'\n",
        )],
    );

    let output = init(&procly, &main);

    let proposal = stdout(&output);
    assert_comment_above(
        &proposal,
        "db--services-injected--run",
        &format!("# {}", left_out("db [services.injected] run", "DB_PORT")),
    );
    assert_loads(&procly, &main, "db--services-injected--run");
}

#[test]
fn the_last_port_of_an_env_example_is_taken_as_a_dotenv_loader_would() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("api", "node ace serve", "PORT=3000\nPORT=3001\n"),
            // A later assignment that is no port number does not hide the one before it.
            ("web", "vite", "PORT=4000\nPORT=4001\nPORT=${WEB_PORT}\n"),
        ],
    );

    let proposal = stdout(&init(&procly, &main));

    assert_eq!(run_and_port(&proposal, "api").1, Some(3001), "{proposal}");
    assert_comment_above(&proposal, "api", "# port 3001 read from apps/api/.env.example");
    assert_eq!(run_and_port(&proposal, "web").1, Some(4001), "{proposal}");
}

/// The lines of stderr that name the Services declaring the same port.
fn shared_port_lines(output: &Output) -> Vec<String> {
    stderr(output)
        .lines()
        .filter(|line| line.contains("declare port"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn two_packages_with_the_same_port_in_their_env_example_are_named_with_both_files() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[("web", "vite", "PORT=3000\n"), ("api", "node ace serve", "PORT=3000\n")],
    );

    let output = init(&procly, &main);

    let line = "api and web both declare port 3000 (apps/api/.env.example, apps/web/.env.example), the Main worktree can \
                bind it only once";
    assert_eq!(
        shared_port_lines(&output),
        [format!("procly: {line}")],
        "{}",
        stderr(&output)
    );
    let proposal = stdout(&output);
    // Under the comment the Service already has, and above no other Service.
    assert_comment_above(
        &proposal,
        "api",
        &format!("# port 3000 read from apps/api/.env.example\n# {line}"),
    );
    assert_eq!(proposal.matches(line).count(), 1, "{proposal}");
    // The proposed ports stay as the files state them.
    assert_eq!(run_and_port(&proposal, "api").1, Some(3000), "{proposal}");
    assert_eq!(run_and_port(&proposal, "web").1, Some(3000), "{proposal}");

    let json = procly.procly_in(&main, &["init", "--json"]);

    assert_success(&json);
    assert_eq!(
        shared_port_lines(&json),
        [format!("procly: {line}")],
        "{}",
        stderr(&json)
    );
}

#[test]
fn a_covered_service_that_declares_no_port_shares_none_whatever_its_env_example_says() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    // Writes 2 ports, so its Service declares none and gets its port from its Lease.
    files[2] = (
        "apps/web/package.json",
        r#"{"name": "@acme/web", "scripts": {"dev": "a --port 4000 & b --port 4001"}}"#,
    );
    files.push(("apps/web/.env.example", "PORT=3000\n"));
    files.push(("apps/api/.env.example", "PORT=3000\n"));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    // The Group still names both files, since each package reads 3000 from its own.
    assert_eq!(
        group_warning(&output),
        format!(
            "procly: {GROUP_WARNING}, and api has port 3000 written in apps/api/.env.example, web has port 3000 \
             written in apps/web/.env.example."
        )
    );
    assert_eq!(run_and_port(&stdout(&output), "web").1, None);
    assert_eq!(shared_port_lines(&output), Vec::<String>::new(), "{}", stderr(&output));
}

#[test]
fn a_port_of_a_dev_script_equal_to_one_of_an_env_example_is_named_with_its_package_json() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("api", "node ace serve", "PORT=3000\n"),
            // The script wins over the example, so the file named is the one the port was read from.
            ("web", "next dev --port 3000", "PORT=4000\n"),
        ],
    );

    let output = init(&procly, &main);

    assert_eq!(
        shared_port_lines(&output),
        [
            "procly: api and web both declare port 3000 (apps/api/.env.example, apps/web/package.json), the Main \
             worktree can bind it only once"
        ],
        "{}",
        stderr(&output)
    );
}

#[test]
fn each_port_declared_several_times_gets_one_line_naming_all_its_services() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("a", "vite --port 5000", ""),
            ("b", "vite", "PORT=3000\n"),
            ("c", "vite", "PORT=5000\n"),
            ("d", "vite --port=3000", ""),
            ("e", "vite", "PORT=5000\n"),
            ("f", "vite", "PORT=6000\n"),
        ],
    );

    let output = init(&procly, &main);

    let low = "b and d both declare port 3000 (apps/b/.env.example, apps/d/package.json), the Main worktree can bind \
               it only once";
    let high = "a, c and e all declare port 5000 (apps/a/package.json, apps/c/.env.example, apps/e/.env.example), the \
                Main worktree can bind it only once";
    assert_eq!(
        shared_port_lines(&output),
        [format!("procly: {low}"), format!("procly: {high}")],
        "{}",
        stderr(&output)
    );
    let proposal = stdout(&output);
    assert_comment_above(&proposal, "a", &format!("# {high}"));
    assert_comment_above(
        &proposal,
        "b",
        &format!("# port 3000 read from apps/b/.env.example\n# {low}"),
    );
}

#[test]
fn distinct_ports_get_no_line_about_a_shared_port() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[
            ("api", "node ace serve", "PORT=3000\n"),
            ("web", "next dev --port 3001", "PORT=3000\n"),
            // Writes 2 ports, so it declares none, whatever its example says.
            ("two", "a --port 4000 & b --port 4001", "PORT=3000\n"),
            // No port at all.
            ("worker", "node worker.js", ""),
            ("queue", "node queue.js", ""),
        ],
    );

    let output = init(&procly, &main);

    assert_eq!(shared_port_lines(&output), Vec::<String>::new(), "{}", stderr(&output));
    assert!(!stdout(&output).contains("declare port"), "{}", stdout(&output));
}

#[test]
fn two_services_a_group_covers_with_the_same_port_are_named_too() {
    let procly = Procly::new();
    let mut files = MONOREPO.to_vec();
    files.push(("apps/api/.env.example", "PORT=3000\n"));
    // The last assignment is the one both the Service and the Group read.
    files.push(("apps/web/.env.example", "PORT=3001\nPORT=3000\n"));
    // A Compose service on the same port is not a package Service.
    files.push((
        "compose.yaml",
        "services:\n  queue:\n    image: acme/queue\n    ports:\n      - '3000:3000'\n",
    ));
    let main = repository(&procly, &files);

    let output = init(&procly, &main);

    assert_eq!(
        shared_port_lines(&output),
        [
            "procly: api and web both declare port 3000 (apps/api/.env.example, apps/web/.env.example), the Main \
             worktree can bind it only once"
        ],
        "{}",
        stderr(&output)
    );
    assert_eq!(
        group_warning(&output),
        format!(
            "procly: {GROUP_WARNING}, and api has port 3000 written in apps/api/.env.example, web has port 3000 \
             written in apps/web/.env.example."
        )
    );
    assert_loads(&procly, &main, "api");
}

#[test]
fn packages_below_a_root_without_a_package_json_that_share_a_port_are_named() {
    let procly = Procly::new();
    let main = tracked_repository(
        &procly,
        &[
            (
                "api/package.json",
                r#"{"name": "api", "scripts": {"dev": "vite --port 3000"}}"#,
            ),
            ("web/package.json", r#"{"name": "web", "scripts": {"dev": "vite"}}"#),
            ("web/.env.example", "PORT=3000\n"),
        ],
    );

    let output = init(&procly, &main);

    assert_eq!(
        shared_port_lines(&output),
        [
            "procly: api and web both declare port 3000 (api/package.json, web/.env.example), the Main worktree can \
             bind it only once"
        ],
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_directory_name_with_a_line_break_does_not_break_the_line_about_a_shared_port() {
    let procly = Procly::new();
    let main = apps_with_env_examples(
        &procly,
        &[("api", "vite --port 3000", ""), ("web", "vite --port 3000", "")],
    );
    put_a_line_break_in_the_api_directory(&main);

    let output = init(&procly, &main);

    let line = "api and web both declare port 3000 (apps/a b/package.json, apps/web/package.json), the Main worktree \
                can bind it only once";
    assert_eq!(
        shared_port_lines(&output),
        [format!("procly: {line}")],
        "{}",
        stderr(&output)
    );
    assert_comment_above(&stdout(&output), "api", &format!("# {line}"));
    assert_loads(&procly, &main, "api");
}
