//! The environment Procly gives a Service, and the files it generates for the tools it does not launch (ADR 0007).
//!
//! The environment of a Service is the one of its caller, then the Leases, the Derived variables, and `PROCLY=1`
//! with the name of the Service. The repository's `.env` is never read nor written, the processes win over it by
//! having the variables already set.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::Registry;
use super::atomic_file::{self, Mode};
use super::foreign;
use super::health::HealthCheck;
use super::index::{IndexError, IndexRequest};
use super::lease::{
    Claimed, Hold, LeaseError, LeaseRequest, MayMove, OutdatedLease, PinnedBranch, ReadHold, Running, WaitBudget,
};
use super::managed::{ManagedBlocks, ManagedError, Outcome};
use super::mismatch::PortPlan;
use super::resource::{LogicalResource, ResourceKey};
use super::store::StoreError;
use crate::config::{self, Config, ConfigError, IsolationMode, PortConfig, ServiceConfig, ServiceKind};
use crate::derived::{Derived, DerivedError, Facts, Resource};
use crate::driver;
use crate::driver::{Driver, DriverError};
use crate::envfile;
use crate::ports::{self, PortsError};
use crate::printable;
use crate::topology::{self, Topology, TopologyError};

#[derive(Debug, thiserror::Error)]
pub(super) enum EnvironmentError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Ports(#[from] PortsError),
    #[error(transparent)]
    Derived(#[from] DerivedError),
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Managed(#[from] ManagedError),
    #[error(transparent)]
    Topology(#[from] TopologyError),
    #[error("cannot write {path}")]
    WriteEnvFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The file in the root of a Worktree mirroring the Derived variables, for tools Procly does not launch.
pub(super) const ENV_FILE: &str = ".env.procly";
/// The name the fingerprint of an Env file is recorded under, which tells it from one the developer edited.
pub(super) const ENV_BLOCK: &str = "env-file";
/// The name of the Managed block excluding the generated files from git.
pub(super) const EXCLUSIONS: &str = "exclusions";
/// The shared git exclude file, relative to the common git directory of the Repository.
pub(super) const EXCLUDE_FILE: &str = "info/exclude";
/// The file `up --gitignore` writes to instead, relative to the root of the Worktree.
pub(super) const GITIGNORE_FILE: &str = ".gitignore";
/// The name of the Managed block excluding the files of a local install from git, in the shared exclude file only.
pub(super) const LOCAL_EXCLUSIONS: &str = "local-exclusions";

/// A Service declared in a Worktree, with what working out its environment takes.
#[derive(Debug, Clone, Copy)]
pub(super) struct DeclaredService<'a> {
    pub(super) registry: &'a Registry,
    pub(super) topology: &'a Topology,
    pub(super) config: &'a Config,
    pub(super) name: &'a str,
    pub(super) declared: &'a ServiceConfig,
    /// What is left to wait of the request, for the ports its grants prefer.
    pub(super) budget: &'a WaitBudget,
}

/// Whether the Leases of a Service may move when its environment is worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leasing {
    /// The Service is about to start, which lets the Main worktree take its declared port back.
    Starting,
    /// A Lease already granted stays as it is, the Service may run on it.
    AsGranted,
}

/// What a Service receives on top of the environment of its caller.
#[derive(Debug)]
pub(super) struct Injected {
    /// In the order they are set: the Leases, the Derived variables, then `PROCLY` and `PROCLY_SERVICE`.
    pub(super) variables: Vec<(String, String)>,
    /// The Lease of each Port name of the Service.
    pub(super) leases: BTreeMap<String, u16>,
    /// The Lease its health check probes, if it has a Port name.
    pub(super) health_port: Option<u16>,
}

impl Injected {
    /// The ports the Service `name`, declared as `declared`, is expected on, `None` when it has no Lease to probe.
    pub(super) fn plan(&self, name: &str, declared: &ServiceConfig) -> Option<PortPlan> {
        // Checked when the Leases were granted, so it reads the same Port name again.
        let health_port_name = declared.health_port_name(name).ok().flatten();
        port_plan(name, declared, health_port_name, &self.leases)
    }
}

/// The ports the Service `name` is expected on once granted `granted`, `None` when its health check probes no Lease,
/// `health_port_name` being the Port name it probes.
fn port_plan(
    name: &str,
    declared: &ServiceConfig,
    health_port_name: Option<&str>,
    granted: &BTreeMap<String, u16>,
) -> Option<PortPlan> {
    let health_port_name = health_port_name?;
    Some(PortPlan {
        service: name.to_owned(),
        leased: *granted.get(health_port_name)?,
        health_declared: declared.ports.get(health_port_name)?.port,
        leases: granted.values().copied().collect(),
        declared: declared.ports.values().map(|port| port.port).collect(),
    })
}

/// Checks the ports of the Service `name` against its health check and its command, and returns the Port name its
/// health check probes. Run before any Lease is granted, so that a request bound to fail stores none.
pub(super) fn check<'a>(name: &str, declared: &'a ServiceConfig) -> Result<Option<&'a str>, EnvironmentError> {
    let health_port_name = declared.health_port_name(name)?;
    // A Compose service has no command, so no placeholder either.
    let command = match declared.kind(name)? {
        ServiceKind::Process { run } | ServiceKind::Group { run, .. } => run,
        ServiceKind::Compose { .. } => "",
    };
    ports::check(name, command, declared.ports.keys())?;
    Ok(health_port_name)
}

/// The variables Procly injects into the Service, granting the Leases it and its templates need.
pub(super) fn injected(service: &DeclaredService<'_>, leasing: Leasing) -> Result<Injected, EnvironmentError> {
    let DeclaredService {
        registry,
        topology,
        config,
        name,
        declared,
        budget,
    } = *service;
    let health_port_name = check(name, declared)?;
    let derived = Derived::from_config(&config.services)?;
    let branch = pinned_branch(topology, config)?;

    let mut table = grant_referenced(registry, topology, config, branch, &derived, budget)?;
    let leases = grant(
        registry,
        topology,
        config,
        branch,
        name,
        &declared.ports,
        leasing,
        budget,
    )?;
    table.insert(name.to_owned(), leases.clone());
    let health_port = health_port_name.map(|port_name| {
        *leases
            .get(port_name)
            .expect("a Lease is granted for every Port name, the health one included")
    });

    let resources = referenced_resources(registry, topology, config, &derived, &table, budget)?;
    let facts = facts(topology, &table, &resources);
    let mut variables = ports::environment(&leases, health_port);
    variables.extend(derived.render(name, &facts)?);
    variables.push(("PROCLY".to_owned(), "1".to_owned()));
    variables.push(("PROCLY_SERVICE".to_owned(), name.to_owned()));
    Ok(Injected {
        variables,
        leases,
        health_port,
    })
}

/// What a Group receives on top of the environment of its caller.
#[derive(Debug)]
pub(super) struct InjectedGroup {
    /// In the order they are set: the Leases of each covered Service, their Derived variables, then `PROCLY` and
    /// `PROCLY_SERVICE`.
    pub(super) variables: Vec<(String, String)>,
    /// The port of every Lease of the covered Services.
    pub(super) lease_ports: Vec<u16>,
    /// The health check of each covered Service, which the Group passes once all of them do.
    pub(super) checks: Vec<HealthCheck>,
    /// The ports each covered Service with a Lease to probe is expected on, in the order of `covers`.
    pub(super) plans: Vec<PortPlan>,
}

/// The variables Procly injects into the Group `group`, granting the Leases of the Services it covers.
///
/// Each covered Service has `PORT` and `PORT_<NAME>` of its own, which would collide in one environment, so the
/// Group gets `PORT_<SERVICE>_<NAME>` instead, such as `PORT_WEB_HTTP`. Their Derived variables are injected as they
/// are, they are named apart already.
pub(super) fn injected_group(
    group: &DeclaredService<'_>,
    covers: &[String],
    leasing: Leasing,
) -> Result<InjectedGroup, EnvironmentError> {
    let DeclaredService {
        registry,
        topology,
        config,
        name,
        budget,
        ..
    } = *group;
    let derived = Derived::from_config(&config.services)?;
    let branch = pinned_branch(topology, config)?;
    let mut table = grant_referenced(registry, topology, config, branch, &derived, budget)?;
    let mut variables = Vec::new();
    let mut lease_ports = Vec::new();
    let mut checks = Vec::new();
    let mut plans = Vec::new();
    for service in covers {
        let declared = config
            .services
            .get(service)
            .expect("the configuration was validated, so a covered Service is declared");
        let health_port_name = check(service, declared)?;
        let leases = grant(
            registry,
            topology,
            config,
            branch,
            service,
            &declared.ports,
            leasing,
            budget,
        )?;
        for (port_name, port) in &leases {
            variables.push((ports::covered_variable(service, port_name), port.to_string()));
            lease_ports.push(*port);
        }
        let health_port = health_port_name.and_then(|port_name| leases.get(port_name).copied());
        checks.push(HealthCheck::declared(health_port, &declared.health));
        plans.extend(port_plan(service, declared, health_port_name, &leases));
        table.insert(service.clone(), leases);
    }
    let resources = referenced_resources(registry, topology, config, &derived, &table, budget)?;
    let facts = facts(topology, &table, &resources);
    for service in covers {
        for variable in derived.render(service, &facts)? {
            // Two covered Services may share a variable, they were checked to give it one template.
            if !variables.contains(&variable) {
                variables.push(variable);
            }
        }
    }
    variables.push(("PROCLY".to_owned(), "1".to_owned()));
    variables.push(("PROCLY_SERVICE".to_owned(), name.to_owned()));
    Ok(InjectedGroup {
        variables,
        lease_ports,
        checks,
        plans,
    })
}

/// Writes the Env file of the Worktree and makes git ignore it, and `procly.local.toml`, with a Managed block.
///
/// The Env file holds the Derived variables of every Service. A Service-specific variable such as `PORT` has no
/// single value for the Worktree, and `PROCLY` would tell a tool that Procly did not launch that it is supervised.
pub(super) fn mirror(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    gitignore: bool,
    budget: &WaitBudget,
) -> Result<(), EnvironmentError> {
    // One writer at a time, from the rendering to the writing, so that the last one to write also rendered last.
    let _mirroring = registry
        .mirroring
        .lock()
        .expect("the mirroring mutex is never poisoned, no code panics while holding it");
    let derived = Derived::from_config(&config.services)?;
    let table = grant_referenced(
        registry,
        topology,
        config,
        pinned_branch(topology, config)?,
        &derived,
        budget,
    )?;
    let resources = referenced_resources(registry, topology, config, &derived, &table, budget)?;
    let variables = derived.render_all(&facts(topology, &table, &resources))?;
    // Excluded first, so that the Env file is never visible to git, not even for a moment.
    exclude(registry, topology, gitignore)?;
    let text = envfile::env_file(&variables);
    write_env_file(&topology.worktree.path, &text)?;
    registry
        .managed
        .record(&topology.worktree.path.join(ENV_FILE), ENV_BLOCK, &text, None)?;
    Ok(())
}

fn facts<'a>(
    topology: &'a Topology,
    leases: &'a BTreeMap<String, BTreeMap<String, u16>>,
    resources: &'a BTreeMap<String, BTreeMap<String, Resource>>,
) -> Facts<'a> {
    Facts {
        slug: &topology.worktree.slug,
        is_main: topology.worktree.main,
        leases,
        resources,
    }
}

/// The Logical resources of the Worktree for every Compose service some template reads one of. Only names and URLs are
/// worked out here, creating the resources is for `up` of the Compose service. A Driver that numbers its resources has
/// its indexes handed out and stored here, since the URL holds one.
fn referenced_resources(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    derived: &Derived,
    leases: &BTreeMap<String, BTreeMap<String, u16>>,
    budget: &WaitBudget,
) -> Result<BTreeMap<String, BTreeMap<String, Resource>>, EnvironmentError> {
    let mut table = BTreeMap::new();
    for service in derived.resource_services() {
        let declared = config
            .services
            .get(service)
            .expect("Derived::from_config checked that every referenced Service is declared");
        let service_leases = leases
            .get(service)
            .expect("the Leases of every Service a template refers to are granted before its resources");
        let referenced = DeclaredService {
            registry,
            topology,
            config,
            name: service,
            declared,
            budget,
        };
        if let Some((_, resources)) = logical_resources(&referenced, service_leases)? {
            table.insert(service.to_owned(), resources);
        }
    }
    Ok(table)
}

/// A Driver and the Logical resources it creates for a Worktree, by key.
pub(super) type DriverResources = (Driver, BTreeMap<String, Resource>);

/// The Driver of the Compose service and its Logical resources in the Worktree, `None` when it has no Driver.
///
/// A Service that is Shared gives every Worktree the resources of the Main worktree, and one that is Isolated gives
/// each Worktree's own container the names and indexes the Main worktree has. A Driver that numbers its resources has
/// its indexes handed out here, and stored, since the URL of a resource holds one.
pub(super) fn logical_resources(
    service: &DeclaredService<'_>,
    leases: &BTreeMap<String, u16>,
) -> Result<Option<DriverResources>, EnvironmentError> {
    let DeclaredService {
        registry,
        topology,
        config,
        name,
        declared,
        ..
    } = *service;
    let Some(driver) = &declared.driver else {
        return Ok(None);
    };
    let worktree = &topology.worktree;
    let driver = Driver::load(driver, &worktree.path, driver::user_dir().as_deref())?;
    let health_port = declared
        .health_port_name(name)?
        .and_then(|port_name| leases.get(port_name).copied());
    // Whose names the Worktree reads: its own in a Logical container, or the ones of the Main worktree in a container
    // every Worktree shares or in a container of its own.
    let shared = config.isolation(declared) != IsolationMode::Logical;
    let numbered = match driver.index_capacity() {
        Some(capacity) => {
            // Before any index is handed out, so that a configuration bound to fail never takes one.
            if let Some(key) = declared
                .resources
                .iter()
                .find(|(_, resource)| resource.name.is_some())
                .map(|(key, _)| key)
            {
                return Err(not_used(&driver, name, key).into());
            }
            let main = topology.main()?.worktree.path;
            let resources: Vec<String> = declared.resources.keys().cloned().collect();
            let indexes = registry.indexes.allocate(&IndexRequest {
                repository: &topology.git_common_dir,
                main: &main,
                worktree: if shared { &main } else { &worktree.path },
                service: name,
                driver: &driver.name,
                capacity,
                resources: &resources,
            })?;
            Some(indexes)
        }
        None => None,
    };
    let mut resources = BTreeMap::new();
    for (key, resource) in &declared.resources {
        let resource_name = match (&numbered, &resource.name) {
            (Some(indexes), _) => indexes
                .get(key)
                .expect("an index is handed out for every resource asked for")
                .to_string(),
            (None, Some(declared_name)) => {
                driver.resource_name(declared_name, &worktree.slug, worktree.main || shared)?
            }
            (None, None) => return Err(required(&driver, name, key).into()),
        };
        let url = driver.url(&resource_name, leases, health_port)?;
        resources.insert(
            key.clone(),
            Resource {
                name: resource_name,
                url,
            },
        );
    }
    // Only a Logical container holds resources of the Worktree's own, which outlive it until `gc` drops them.
    if !shared && !worktree.main {
        let branch = pinned_branch(topology, config)?.map(str::to_owned);
        registry
            .resources
            .record(resources.iter().map(|(key, resource)| LogicalResource {
                key: ResourceKey {
                    repository: topology.git_common_dir.clone(),
                    worktree: worktree.path.clone(),
                    service: name.to_owned(),
                    resource: key.clone(),
                },
                name: resource.name.clone(),
                driver: driver.name.clone(),
                indexed: numbered.is_some(),
                branch: branch.clone(),
            }))?;
    }
    Ok(Some((driver, resources)))
}

/// The error of a resource of a Driver that names its resources and was given no name.
fn required(driver: &Driver, service: &str, resource: &str) -> DriverError {
    DriverError::NameRequired {
        driver: driver.name.clone(),
        service: service.to_owned(),
        resource: resource.to_owned(),
    }
}

/// The error of a resource given a name by a Driver that numbers its resources.
fn not_used(driver: &Driver, service: &str, resource: &str) -> DriverError {
    DriverError::NameNotUsed {
        driver: driver.name.clone(),
        service: service.to_owned(),
        resource: resource.to_owned(),
    }
}

/// The Pinned branch the Worktree is on, as the configuration names it, `None` when its branch is not pinned.
///
/// Only a Repository declaring Pinned branches needs to know the branch. The Main worktree keeps Leases of its own
/// whatever its branch, its declared ports are already fixed, and a Lease of the branch would keep them from it once
/// it checks out another one.
pub(super) fn pinned_branch<'a>(topology: &Topology, config: &'a Config) -> Result<Option<&'a str>, EnvironmentError> {
    if config.pinned.is_empty() || topology.worktree.main {
        return Ok(None);
    }
    let branch = topology::branch(&topology.worktree.path)?;
    Ok(branch
        .and_then(|branch| config.pinned.get_key_value(&branch))
        .map(|(name, _)| name.as_str()))
}

/// The Leases of every Service a template reads one of, which are bound whether that Service runs or not.
fn grant_referenced(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    branch: Option<&str>,
    derived: &Derived,
    budget: &WaitBudget,
) -> Result<BTreeMap<String, BTreeMap<String, u16>>, EnvironmentError> {
    let mut table = BTreeMap::new();
    for service in derived.referenced() {
        let declared = config
            .services
            .get(service)
            .expect("Derived::from_config checked that every referenced Service is declared");
        table.insert(
            service.to_owned(),
            grant(
                registry,
                topology,
                config,
                branch,
                service,
                &declared.ports,
                Leasing::AsGranted,
                budget,
            )?,
        );
    }
    Ok(table)
}

/// Grants the Leases of the Service `service`. The container of a Compose service is shared by every Worktree unless
/// it is Isolated, so it holds the Leases of the Main worktree, whichever Worktree asks. An Isolated container belongs
/// to its Worktree, and holds the Leases of that Worktree as a Process service would.
#[expect(
    clippy::too_many_arguments,
    reason = "the facts of one Lease request, each one read where it is made"
)]
fn grant(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    branch: Option<&str>,
    service: &str,
    ports: &BTreeMap<String, PortConfig>,
    leasing: Leasing,
    budget: &WaitBudget,
) -> Result<BTreeMap<String, u16>, EnvironmentError> {
    let granted = with_lease_request(
        registry,
        topology,
        config,
        branch,
        service,
        ports,
        leasing,
        &[],
        budget,
        |request| registry.leases.grant(request),
    )??;
    // The grant drops the Leases that expired, and their Portless aliases go with them, unless a call of `portless`
    // is under way: the grant never waits for it, and the next removal takes what is left.
    registry.portless.prune_if_idle(&registry.leases);
    Ok(granted)
}

/// Drops the Leases of the Repository of `topology` that expired, and their Portless aliases with them as [`grant`]
/// does, for an `up` whose Services all run already: it grants nothing, and would leave them. Blocking.
pub(super) fn sweep(registry: &Registry, topology: &Topology, config: &Config) -> Result<(), StoreError> {
    registry.leases.sweep(
        &topology.git_common_dir,
        config.settings.lease_expiry,
        Running(&|| registry.running()),
    )?;
    registry.portless.prune_if_idle(&registry.leases);
    Ok(())
}

/// The Leases of the Service, by Port name, granted as [`injected`] grants them.
pub(super) fn leases(
    service: &DeclaredService<'_>,
    leasing: Leasing,
) -> Result<BTreeMap<String, u16>, EnvironmentError> {
    grant(
        service.registry,
        service.topology,
        service.config,
        pinned_branch(service.topology, service.config)?,
        service.name,
        &service.declared.ports,
        leasing,
        service.budget,
    )
}

/// The configuration of the Main worktree, as a request of another Worktree reads it for the Leases of a container both
/// share. They are bound to the Main worktree, so its declaration is the only one that moves them.
#[derive(Debug)]
struct MainConfig {
    /// Declares nothing when it cannot be read.
    config: Config,
    /// Whether nothing tells what the Main worktree declares.
    unknown: Option<Unknown>,
    /// The `procly.toml` of the Main worktree.
    file: PathBuf,
}

/// Why nothing tells what the Main worktree declares.
#[derive(Debug)]
enum Unknown {
    /// Its configuration cannot be read, for this reason.
    Unreadable(String),
    /// It has no `procly.toml`.
    Absent,
}

impl MainConfig {
    /// The configuration of the Main worktree `main`. Blocking.
    fn read(main: &Path) -> Self {
        let file = main.join(config::VERSIONED_FILE);
        let (config, unknown) = match super::read_config(main) {
            Ok(config) => (config, (!file.exists()).then_some(Unknown::Absent)),
            // The reason alone, the error of the parser holds several lines.
            Err(error) => (Config::default(), Some(Unknown::Unreadable(error.to_string()))),
        };
        Self { config, unknown, file }
    }

    /// Whether a request of a Worktree configured as `asking` may move the Lease of the Port name `port_name` of the
    /// Service `service`: when the Main worktree declares it, or when it is known not to and this is no container
    /// `asking` shares, as for a Service the Main worktree renamed.
    fn may_move(&self, asking: &Config, service: &str, port_name: &str) -> bool {
        let declares = |config: &Config| {
            config
                .services
                .get(service)
                .is_some_and(|declared| declared.ports.contains_key(port_name))
        };
        let shared = || {
            asking.services.get(service).is_some_and(|declared| {
                declared.compose.is_some() && asking.isolation(declared) != IsolationMode::Isolated
            })
        };
        declares(&self.config) || (self.unknown.is_none() && !(declares(asking) && shared()))
    }

    /// Why this configuration does not declare the Service `service` and what makes it do so, `None` when it does.
    fn undeclared(&self, service: &str) -> Option<(String, String)> {
        if self.config.services.contains_key(service) {
            return None;
        }
        let file = printable::path_line(&self.file);
        let declare = format!("declare service {service} there");
        Some(match &self.unknown {
            Some(Unknown::Unreadable(reason)) => (
                format!("its configuration cannot be read: {}", printable::line(reason)),
                "fix it".to_owned(),
            ),
            Some(Unknown::Absent) => (format!("{file} does not exist"), declare),
            None => (format!("{file} does not declare service {service}"), declare),
        })
    }
}

/// What `env` and `up` say of the Compose service `service` in the Worktree of `topology` when its Leases stay on other
/// ports than `config` declares because the Main worktree does not declare the Service. `None` when nothing is to be said.
/// Blocking: it runs git, and reads the configuration of the Main worktree and the Leases.
pub(super) fn undeclared_warning(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    service: &str,
) -> Result<Option<String>, EnvironmentError> {
    let shared = config.services.get(service).filter(|declared| {
        !topology.worktree.main && declared.compose.is_some() && config.isolation(declared) != IsolationMode::Isolated
    });
    let Some(declared) = shared else {
        return Ok(None);
    };
    let main = topology.main()?.worktree.path;
    let Some((reason, fix)) = MainConfig::read(&main).undeclared(service) else {
        return Ok(None);
    };
    let kept: Vec<String> = granted(registry, topology, config, service)?
        .into_iter()
        .filter_map(|(port_name, port)| {
            let here = declared.ports.get(&port_name)?.port;
            (here != port).then(|| {
                format!("Lease {service}.{port_name} stays on port {port} although this Worktree declares port {here}")
            })
        })
        .collect();
    Ok((!kept.is_empty()).then(|| {
        format!(
            "{}: only the Main worktree moves the Leases of a container every Worktree shares, and {reason}, {fix} to \
             have them follow it",
            kept.join(" and ")
        )
    }))
}

/// What the Main worktree declares for a Compose service whose container holds its Leases, which is the declaration
/// those Leases follow.
#[derive(Debug)]
pub(super) struct MainDeclaration {
    /// The root of the Main worktree.
    pub(super) main: PathBuf,
    pub(super) ports: BTreeMap<String, PortConfig>,
    /// What `up` says in the Worktree asking when it declares other ports, as before it merges a change of the Main
    /// worktree. `None` when both declare the same.
    pub(super) disagreement: Option<String>,
}

impl MainDeclaration {
    /// The declaration of the Compose service `service` in the Main worktree `main`, for a request of the Worktree of
    /// `topology`, whose configuration is `config`. `None` for a container Isolated in another Worktree, which holds the
    /// Leases of that one, and when the Main worktree does not declare the Service or its configuration cannot be read.
    /// Blocking: it reads that configuration.
    pub(super) fn read(topology: &Topology, main: &Path, config: &Config, service: &str) -> Option<Self> {
        let declared = config.services.get(service)?;
        if topology.worktree.main {
            return Some(Self {
                main: main.to_owned(),
                ports: declared.ports.clone(),
                disagreement: None,
            });
        }
        if config.isolation(declared) == IsolationMode::Isolated {
            return None;
        }
        let ports = MainConfig::read(main).config.services.remove(service)?.ports;
        let (here, there) = (ports_text(&declared.ports), ports_text(&ports));
        let disagreement = (here != there).then(|| {
            format!(
                "this Worktree declares {here} for the ports of service {service} and the Main worktree declares \
                 {there}: the container every Worktree shares runs on the ports of the Main worktree, declare the same \
                 ones here, as by merging its change"
            )
        });
        Some(Self {
            main: main.to_owned(),
            ports,
            disagreement,
        })
    }

    /// The Leases of the Service `service` of the Repository `repository` that did not follow this declaration yet.
    /// Blocking: it reads the Leases.
    pub(super) fn outdated(
        &self,
        registry: &Registry,
        repository: &Path,
        service: &str,
    ) -> Result<Vec<OutdatedLease>, StoreError> {
        registry.leases.outdated(repository, &self.main, service, &self.ports)
    }
}

/// Each Port name of `ports` with its declared port, such as `http = 8025, smtp = 1025`.
fn ports_text(ports: &BTreeMap<String, PortConfig>) -> String {
    if ports.is_empty() {
        return "none".to_owned();
    }
    let ports: Vec<String> = ports
        .iter()
        .map(|(port_name, declared)| format!("{port_name} = {}", declared.port))
        .collect();
    ports.join(", ")
}

/// The Leases the Service `service` holds now, by Port name, found where [`grant`] would grant them from the Worktree
/// of `topology`, the Main worktree for a Shared or Logical Compose service. Nothing is granted, dated nor stored, so
/// that reading them leaves their expiry as it was. Blocking: it reads the branch of a Repository with Pinned branches.
pub(super) fn granted(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    service: &str,
) -> Result<BTreeMap<String, u16>, EnvironmentError> {
    let Some(declared) = config.services.get(service) else {
        return Ok(BTreeMap::new());
    };
    let branch = pinned_branch(topology, config)?;
    Ok(with_lease_request(
        registry,
        topology,
        config,
        branch,
        service,
        &declared.ports,
        Leasing::AsGranted,
        &[],
        // Nothing is granted, so nothing waits.
        &WaitBudget::default(),
        |request| registry.leases.granted(request),
    )??)
}

/// Checks that starting `services` in turn, in the Worktree of `topology`, would not be refused for a declared port,
/// once the Services of `stopping` are stopped, which they still run. Nothing is granted nor stored. A Group stands
/// for the Services it covers. `then` is asked about each Service of `services` once its ports passed, so that the
/// first refusal in their order is the one returned, whether it comes from the ports or from `then`. Blocking.
pub(super) fn rehearse_start(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    services: &[String],
    stopping: &[String],
    budget: &WaitBudget,
    then: impl Fn(&str, &ServiceConfig) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let branch = pinned_branch(topology, config)?;
    let mut rehearsal = registry.leases.rehearsal(&topology.worktree.path, stopping)?;
    for service in services {
        let Some(declared) = config.services.get(service) else {
            continue;
        };
        let covered = declared.covers.clone().unwrap_or_else(|| vec![service.clone()]);
        for name in &covered {
            let Some(covered) = config.services.get(name) else {
                continue;
            };
            with_lease_request(
                registry,
                topology,
                config,
                branch,
                name,
                &covered.ports,
                Leasing::Starting,
                stopping,
                budget,
                |request| rehearsal.grant(request),
            )??;
        }
        then(service, declared)?;
    }
    Ok(())
}

/// Hands `use_request` the Lease request of the Service `service`, as [`grant`] makes it, with the Services of
/// `stopping` counted as not running.
///
/// The Leases of a Shared or Logical container follow the configuration of the Main worktree, whichever Worktree asks,
/// since they are bound to it: a Port name both declare gets the port the Main worktree declares, and one it alone
/// declares is granted too. A Lease it does not declare stays as it is, see [`MainConfig::may_move`], and one that was
/// never granted is granted as the Worktree asking declares it.
#[expect(
    clippy::too_many_arguments,
    reason = "the facts of one Lease request, each one read where it is made"
)]
fn with_lease_request<T>(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    branch: Option<&str>,
    service: &str,
    ports: &BTreeMap<String, PortConfig>,
    leasing: Leasing,
    stopping: &[String],
    budget: &WaitBudget,
    use_request: impl FnOnce(&LeaseRequest<'_>) -> T,
) -> Result<T, EnvironmentError> {
    let shared;
    let asking = topology;
    let declared = config.services.get(service);
    let compose = declared.and_then(|declared| declared.compose.as_deref());
    let isolated = declared.is_some_and(|declared| config.isolation(declared) == IsolationMode::Isolated);
    // The container of a Compose service is shared by every Worktree, so it holds the Leases of the Main worktree
    // and never those of a Pinned branch.
    let (topology, pinned) = if compose.is_some() && !isolated {
        shared = topology.main()?;
        (&shared, None)
    } else {
        let pinned = branch.map(|name| PinnedBranch {
            name,
            ports: config.pinned.get(name).and_then(|pinned| pinned.ports.get(service)),
        });
        (topology, pinned)
    };
    let main =
        (compose.is_some() && !isolated && !asking.worktree.main).then(|| MainConfig::read(&topology.worktree.path));
    let followed = main.as_ref().map_or(config, |main| &main.config);
    let mut merged = ports.clone();
    if let Some(declared) = followed.services.get(service).filter(|_| main.is_some()) {
        merged.extend(declared.ports.clone());
    }
    let may_move = |service: &str, port_name: &str| {
        main.as_ref()
            .is_none_or(|main| main.may_move(config, service, port_name))
    };
    // Where the container runs from: the Main worktree, or the Worktree itself when it is Isolated.
    // Compose labels the container with the directory of its compose file, the one `settings.compose_file` declares.
    let project_dir = match config.settings.compose_file.as_deref().and_then(Path::parent) {
        Some(parent) => {
            let joined = topology.worktree.path.join(parent);
            std::fs::canonicalize(&joined).unwrap_or(joined)
        }
        None => topology.worktree.path.clone(),
    };
    let held_by_container =
        |port: u16| compose.is_some_and(|compose| foreign::published_by_service(port, &project_dir, compose));
    let running = || {
        let mut running = match leasing {
            Leasing::Starting => registry.running_besides(&topology.worktree.path, service),
            Leasing::AsGranted => registry.running(),
        };
        for name in stopping {
            running.remove(&(topology.worktree.path.clone(), name.clone()));
        }
        running
    };
    let key = (
        topology.git_common_dir.clone(),
        service.to_owned(),
        isolated.then(|| topology.worktree.path.clone()),
    );
    let hold = || {
        // The start of the container itself, under the lock of its commands, is the only one to move its Leases then.
        let being_started = leasing == Leasing::AsGranted
            && registry
                .being_started
                .keys()
                .contains(&(topology.worktree.path.clone(), service.to_owned()));
        if being_started {
            Hold::Needed
        } else {
            registry.composes.hold(&key, &asking.worktree.path)
        }
    };
    let mut declared_ports = config.declared_ports();
    declared_ports.extend(followed.declared_ports());
    Ok(use_request(&LeaseRequest {
        topology,
        service,
        ports: &merged,
        range: config.settings.port_range,
        declared: &declared_ports,
        declarations: &declarations(followed),
        pinned,
        expiry: config.settings.lease_expiry,
        running: Running(&running),
        hold: compose.map(|_| ReadHold(&hold)),
        may_move: MayMove(&may_move),
        keep: leasing == Leasing::AsGranted,
        claimed: compose.map(|_| Claimed(&held_by_container)),
        budget,
    }))
}

/// The declared port of each Service and Port name of `config`.
pub(super) fn declarations(config: &Config) -> BTreeMap<(String, String), u16> {
    config
        .services
        .iter()
        .flat_map(|(service, declared)| {
            declared
                .ports
                .iter()
                .map(move |(port_name, port)| ((service.clone(), port_name.clone()), port.port))
        })
        .collect()
}

/// Replaces the Env file in one step, readable by the user only since a Derived variable may carry a credential,
/// and leaves it alone when it already holds `text`.
fn write_env_file(worktree: &Path, text: &str) -> Result<(), EnvironmentError> {
    let path = worktree.join(ENV_FILE);
    if fs::read_to_string(&path).is_ok_and(|current| current == text) {
        return Ok(());
    }
    atomic_file::replace(&path, text.as_bytes(), Mode::Private)
        .map_err(|source| EnvironmentError::WriteEnvFile { path, source })
}

/// The lines of the Managed block excluding the generated files from git.
pub(super) fn exclusion_lines() -> [String; 2] {
    [format!("/{ENV_FILE}"), format!("/{}", config::LOCAL_FILE)]
}

/// The line excluding the personal Claude Code settings, which every local install writes the Guard into.
pub(super) fn local_settings_line() -> String {
    format!("/{}", super::agent::SETTINGS_LOCAL)
}

/// The pattern of a git exclude file that matches the file `relative`, a path from the root of a Worktree, and only
/// it: the wildcards, the backslash and the trailing spaces are escaped. `None` for a name with a line break, which no
/// pattern can hold.
pub(super) fn exclusion_pattern(relative: &str) -> Option<String> {
    if relative.contains(['\n', '\r']) {
        return None;
    }
    let mut pattern = String::from("/");
    for character in relative.chars() {
        if matches!(character, '\\' | '*' | '?' | '[') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    // Trailing spaces are dropped by git unless escaped.
    let spaces = pattern.len() - pattern.trim_end_matches(' ').len();
    if spaces > 0 {
        pattern.truncate(pattern.len() - spaces);
        pattern.push_str(&"\\ ".repeat(spaces));
    }
    Some(pattern)
}

/// The lines of the Managed block excluding the files of a local install: the ones it already holds, `content` as
/// read between its markers, and `added`, each relative to the root of the Worktree, in order and without
/// duplicates. A line is kept once written, so that a later install naming no instruction file does not bring back
/// into git one that an earlier install excluded.
pub(super) fn local_exclusion_lines(content: Option<&str>, added: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = content
        .into_iter()
        .flat_map(str::lines)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    for line in added {
        if !lines.contains(line) {
            lines.push(line.clone());
        }
    }
    lines
}

/// Excludes the generated files from git, in the shared exclude file of the Repository, or in the `.gitignore` of the
/// Worktree on request. A `.gitignore` that already holds the block keeps it, so that a later `up` without the flag
/// does not add the block to the exclude file as well. The reverse is not undone, an earlier block stays in the
/// exclude file.
pub(super) fn exclude(registry: &Registry, topology: &Topology, gitignore: bool) -> Result<(), EnvironmentError> {
    let gitignore_file = topology.worktree.path.join(GITIGNORE_FILE);
    let file = if gitignore || ManagedBlocks::holds(&gitignore_file, EXCLUSIONS)? {
        gitignore_file
    } else {
        topology.git_common_dir.join(EXCLUDE_FILE)
    };
    if registry.managed.write(&file, EXCLUSIONS, &exclusion_lines())? == Outcome::Edited {
        eprintln!(
            "the exclusion block in {} was edited, left as it is, check that it still excludes {ENV_FILE}",
            file.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    fn configured(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_worktree_moves_a_lease_of_the_main_worktree_it_declares_or_is_known_to_have_dropped() {
        let asking = configured(
            "[services.db]\ncompose = 'db'\nports = { db = 1, http = 2 }\n\
             [services.cache]\ncompose = 'cache'\nports = { cache = 3 }\n\
             [services.own]\ncompose = 'own'\nisolation = 'isolated'\nports = { own = 4 }\n\
             [services.web]\nrun = 'x'\nports = { http = 5 }\n",
        );
        let main = |unknown| MainConfig {
            config: configured("[services.db]\ncompose = 'db'\nports = { db = 1 }\n"),
            unknown,
            file: PathBuf::from("/src/app/procly.toml"),
        };
        // The Service, the Port name, whether a request moves its Lease, and whether it does when the file is absent.
        for (service, port_name, known, absent) in [
            ("db", "db", true, true),
            // Containers the Worktree asking shares and the Main worktree does not declare.
            ("db", "http", false, false),
            ("cache", "cache", false, false),
            // Services the Main worktree no longer has, whatever the one of that name is in the Worktree asking.
            ("own", "own", true, false),
            ("web", "http", true, false),
            ("renamed", "http", true, false),
            ("db", "renamed", true, false),
        ] {
            let case = format!("{service}.{port_name}");
            assert_eq!(main(None).may_move(&asking, service, port_name), known, "{case}");
            let main = main(Some(Unknown::Absent));
            assert_eq!(main.may_move(&asking, service, port_name), absent, "{case}, absent");
        }
    }

    #[test]
    fn an_exclusion_pattern_matches_the_file_and_nothing_else() {
        assert_eq!(
            exclusion_pattern("CLAUDE.local.md").as_deref(),
            Some("/CLAUDE.local.md")
        );
        assert_eq!(exclusion_pattern("#notes.md").as_deref(), Some("/#notes.md"));
        assert_eq!(exclusion_pattern("a*b?[c]\\d").as_deref(), Some("/a\\*b\\?\\[c]\\\\d"));
        assert_eq!(exclusion_pattern("notes  ").as_deref(), Some("/notes\\ \\ "));
        assert_eq!(exclusion_pattern("two\nlines"), None);
    }

    #[test]
    fn a_first_local_install_excludes_what_it_adds() {
        assert_eq!(
            local_exclusion_lines(None, &lines(&["/.claude/settings.local.json"])),
            lines(&["/.claude/settings.local.json"])
        );
    }

    #[test]
    fn a_later_local_install_keeps_the_lines_already_written() {
        let written = "/.claude/settings.local.json\n/CLAUDE.local.md\n";

        assert_eq!(
            local_exclusion_lines(Some(written), &lines(&["/.claude/settings.local.json", "/NOTES.md"])),
            lines(&["/.claude/settings.local.json", "/CLAUDE.local.md", "/NOTES.md"])
        );
    }
}
