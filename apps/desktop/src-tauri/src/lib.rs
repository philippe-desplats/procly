//! The Procly desktop app: one window, a client of the Daemon like the CLI (ADR 0009).
//!
//! Every command sends one `Request` through `procly-client` and returns the `Response` unchanged, the frontend
//! draws it. Nothing here supervises anything. The window is kept current by one poller (`docs/rules/tauri.md`).

mod apps;
mod atomic;
mod clipboard;
mod context_menu;
mod daemon;
mod dock;
mod doctor;
mod failure;
mod follow;
mod glyph;
mod lifecycle;
mod login_item;
mod menu;
mod needs_you;
mod notifications;
mod opening;
mod orphans;
mod poller;
mod release;
mod services;
mod settings;
mod tray;
mod tray_menu;
mod window;

use std::sync::{Arc, Mutex};

use context_menu::{ContextMenus, Picked};
use daemon::DaemonClient;
use dock::DockIcon;
use follow::{Follower, WINDOW_VISIBLE};
use menu::{Choice, MenuBar};
use needs_you::{Attention, FailureKey, Presented, SeenError};
use notifications::Notifier;
use poller::{Poller, WindowState};
use settings::{OPEN_SETTINGS, SETTINGS_FILE, SettingsStore};
use tauri::menu::MenuEvent;
use tauri::{AppHandle, Emitter as _, Manager as _, Runtime, State, Window, WindowEvent};
use tauri_plugin_window_state::StateFlags;
use tray::Tray;
use window::{Host as _, MainWindow};

/// The event that carries each answer of the poller to the window.
const DAEMON_UPDATE: &str = "daemon-update";

/// The event that tells the window the menu refreshed, so that it runs doctor again as it does on its own Refresh.
const REFRESH_REQUESTED: &str = "refresh-requested";

/// The event that carries a choice of the menu bar the window carries out, as the id of its item.
const MENU_CHOICE: &str = "menu-choice";

/// The file the Seen failures survive a restart in, inside the data directory of the app.
const SEEN_FILE: &str = "seen.json";

/// The last answer of the poller, so that a window that opens or reloads does not wait for the next tick.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri hands managed state to a command as a `State`"
)]
fn last_update(poller: State<'_, Poller>, attention: State<'_, Attention>) -> Option<Presented> {
    poller.last().map(|update| attention.present_update(update))
}

/// Marks an ended failure as Seen: it leaves "Needs you" and the count, and the window is told at once rather than
/// at the next tick. A key the last answer holds no failure for is ignored. It changes nothing in the Daemon.
///
/// # Errors
///
/// When the Seen set cannot be written. The mark holds until the app quits, and the window is told of it anyway.
#[tauri::command]
async fn mark_seen(
    key: FailureKey,
    app: AppHandle,
    poller: State<'_, Poller>,
    attention: State<'_, Attention>,
    publishing: State<'_, Publishing>,
) -> Result<(), SeenError> {
    // The task that publishes the answers waits for this mark, so that neither publishes an older answer last.
    let _turn = publishing.0.lock().await;
    let Some(last) = poller.last() else {
        return Ok(());
    };
    let attention = attention.inner().clone();
    let updates = poller.subscribe();
    // Writing the file blocks, so it leaves the task that serves the window. An answer that comes meanwhile is the one
    // presented.
    let (presented, saved) =
        tauri::async_runtime::spawn_blocking(move || attention.mark(key, last, || updates.borrow().clone()))
            .await
            .map_err(|error| SeenError::task(&error))?;
    publish(&app, &presented);
    saved
}

/// Marks a Seen failure as Unseen: it comes back in "Needs you" and in the count, and the window is told at once. A key
/// that is not Seen changes nothing. It changes nothing in the Daemon.
///
/// # Errors
///
/// When the Seen set cannot be written. The failure needs the developer again until the app quits, and the window is
/// told of it anyway.
#[tauri::command]
async fn mark_unseen(
    key: FailureKey,
    app: AppHandle,
    poller: State<'_, Poller>,
    attention: State<'_, Attention>,
    publishing: State<'_, Publishing>,
) -> Result<(), SeenError> {
    // As for a mark as Seen, the answers of the poller wait for this one.
    let _turn = publishing.0.lock().await;
    let Some(last) = poller.last() else {
        return Ok(());
    };
    let attention = attention.inner().clone();
    let updates = poller.subscribe();
    let (presented, saved) =
        tauri::async_runtime::spawn_blocking(move || attention.unmark(&key, last, || updates.borrow().clone()))
            .await
            .map_err(|error| SeenError::task(&error))?;
    publish(&app, &presented);
    saved
}

/// One publish at a time: the answers of the poller and a mark as Seen are presented and published in turn, so that
/// the last one the window and the menu receive holds the newest answer with the newest Seen set.
#[derive(Debug, Clone, Default)]
struct Publishing(Arc<tokio::sync::Mutex<()>>);

/// Tells the window and the menu bar icon about an answer.
fn publish(app: &AppHandle, presented: &Presented) {
    // A window that is gone has nothing to be told, the next one asks `last_update`.
    let _ = app.emit(DAEMON_UPDATE, presented);
    if let Some(tray) = app.try_state::<Tray>() {
        tray.show(app, presented);
    }
}

/// Shows the banners an answer calls for. Every answer is followed, but a banner shows only while "Notify on failure"
/// is on.
fn notify(app: &AppHandle, notifier: &mut Notifier, presented: &Presented) {
    for banner in banners_to_show(app.try_state::<SettingsStore>().as_deref(), notifier, presented) {
        notifications::show(app, &banner);
    }
}

/// The banners an answer calls for while "Notify on failure" is on in `settings`, none while it is off or when the
/// settings are not there yet. The answer is followed either way.
fn banners_to_show(
    settings: Option<&SettingsStore>,
    notifier: &mut Notifier,
    presented: &Presented,
) -> Vec<notifications::Banner> {
    let enabled = settings.is_some_and(|settings| settings.get().notify_on_failure);
    notifier.banners(presented, enabled)
}

/// Asks the poller for a tick now. It never starts, stops or restarts anything.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri hands managed state to a command as a `State`"
)]
fn refresh(poller: State<'_, Poller>) {
    poller.refresh();
}

/// Where the window stands, from what Tauri reports about it.
fn window_state<R: Runtime>(window: &Window<R>) -> WindowState {
    // A window that is being destroyed answers nothing: nobody looks at it.
    let flag = |read: tauri::Result<bool>| read.unwrap_or(false);
    WindowState::from_flags(
        flag(window.is_visible()),
        flag(window.is_minimized()),
        flag(window.is_focused()),
    )
}

/// Puts `text` on the clipboard, which a copy item of a menu asked for.
fn copy_text(text: &str) {
    if let Err(error) = clipboard::copy(text) {
        eprintln!("procly: cannot copy {text}: {error}");
    }
}

/// Handles a choice in the native menu bar. Refresh asks the poller for an answer at once, the copy items copy what the
/// window last said the selection holds, and every other item is carried out by the window.
fn on_menu_event(app: &AppHandle, event: &MenuEvent) {
    if let Some(menus) = app.try_state::<ContextMenus>() {
        // The entries are let go of before copying, which waits for the clipboard tool.
        let picked = context_menu::picked(&menus.shown(), event.id().as_ref());
        match picked {
            Some(Picked::Copy(text)) => return copy_text(&text),
            Some(Picked::Act(index)) => {
                // A window that is gone has nothing to carry out.
                let _ = app.emit(context_menu::CONTEXT_CHOICE, index);
                return;
            }
            None => {}
        }
    }
    let Some(choice) = Choice::of(event) else {
        return;
    };
    match choice {
        Choice::Refresh => {
            if let Some(poller) = app.try_state::<Poller>() {
                poller.refresh();
            }
            // The window runs doctor again on a Refresh, and this one did not go through it.
            let _ = app.emit(REFRESH_REQUESTED, ());
        }
        Choice::Settings => {
            // A window that is gone has nothing to be told, and Settings opens from the sidebar anyway.
            let _ = app.emit(OPEN_SETTINGS, ());
        }
        Choice::CopyLogsCommand | Choice::CopyPath | Choice::CopySlug | Choice::CopyMainValue => {
            let copied = app.try_state::<MenuBar>().and_then(|bar| bar.context().copied(choice));
            if let Some(text) = copied {
                copy_text(&text);
            }
        }
        Choice::Help => {
            // Opening the browser waits for `open`, which the thread of the menu should not.
            tauri::async_runtime::spawn_blocking(|| {
                if let Err(error) = opening::Launcher::open_url(&opening::Opener, menu::HELP_URL) {
                    eprintln!("procly: cannot open {}: {error}", menu::HELP_URL);
                }
            });
        }
        Choice::Overview
        | Choice::Doctor
        | Choice::Orphans
        | Choice::Actions
        | Choice::ShowOutput
        | Choice::Restart
        | Choice::Stop
        | Choice::MarkSeen
        | Choice::OpenInEditor
        | Choice::OpenInTerminal
        | Choice::RevealInFinder
        | Choice::FindInOutput
        | Choice::Release => {
            // A window that is gone has nothing selected to act on.
            let _ = app.emit(MENU_CHOICE, choice);
        }
    }
}

/// Handles a window event of the app. Closing the window hides it instead of ending the app, which stays in the menu
/// bar until the developer quits it. Then every event that changes where the window stands is followed.
fn on_window_event(window: &Window, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == window::MAIN
    {
        api.prevent_close();
        window::close(&MainWindow(window.app_handle()));
    }
    follow_window(window, event);
}

/// Tells the poller and the follow about a window event that changes where the window stands. A window that is hidden,
/// minimized or closed cancels the follow, and the window starts it again from a fresh backlog once it comes back.
fn follow_window<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    let state = match event {
        WindowEvent::Focused(_) | WindowEvent::Resized(_) => window_state(window),
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => WindowState::Closed,
        _ => return,
    };
    if let Some(poller) = window.try_state::<Poller>() {
        poller.window(state);
    }
    // A hidden window cancels the follow, and the window starts it again from a fresh backlog once it comes back.
    if let Some(follower) = window.try_state::<Follower>()
        && let Some(visible) = follower.window(state)
    {
        // A window that is gone has nothing to be told.
        let _ = window.emit(WINDOW_VISIBLE, visible);
    }
}

#[cfg(all(feature = "e2e", not(debug_assertions)))]
compile_error!("the `e2e` feature opens a WebDriver server and must never be part of a release build (ADR 0016)");

/// The builder every run starts from. A build made for the end-to-end tests (ADR 0016) also carries the plugin that
/// serves `WebDriver` on the loopback port the test runner chose, which no other build has.
fn builder() -> tauri::Builder<tauri::Wry> {
    let builder = tauri::Builder::default();
    #[cfg(feature = "e2e")]
    let builder = builder.plugin(tauri_plugin_wdio_webdriver::init());
    builder
}

/// Every command the window may invoke.
fn commands() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        last_update,
        mark_seen,
        mark_unseen,
        refresh,
        menu::set_menu_context,
        context_menu::show_context_menu,
        follow::follow_logs,
        follow::stop_follow,
        follow::service_logs,
        lifecycle::start_daemon,
        lifecycle::restart_daemon,
        doctor::doctor,
        apps::detected_apps,
        opening::open_worktree,
        opening::reveal_worktree,
        opening::open_localhost,
        orphans::list_orphans,
        orphans::delete_orphans,
        release::preview_release,
        release::release_worktree,
        services::stop_service,
        services::restart_service,
        services::dismiss_ended,
        settings::get_settings,
        settings::save_settings,
        login_item::get_open_at_login,
        login_item::set_open_at_login,
        notifications::set_notify_on_failure,
        notifications::open_notification_settings,
    ]
}

/// Runs the app until the developer quits it. Closing the window leaves it in the menu bar, and neither closing the
/// window nor quitting the app stops anything in the Daemon.
///
/// # Panics
///
/// When Tauri cannot start, which leaves nothing to show.
pub fn run() {
    builder()
        .setup(|app| {
            let client = DaemonClient::resolve()?;
            // Before the first change of the Dock icon, which tao may ignore when it follows a show too closely.
            app.manage(Mutex::new(DockIcon::default()));
            let shown = MainWindow(app.handle());
            // `LSUIElement` starts a bundled app with no Dock icon, and this does the same when it runs unbundled.
            shown.set_dock_visibility(false);
            app.manage(SettingsStore::open(app.path().app_config_dir()?.join(SETTINGS_FILE)));
            // Open at login starts the app hidden: no window, only the glyph, and no Daemon, which the app never starts
            // by itself. Any other launch opens the window.
            let hidden = window::launched_hidden(std::env::args().skip(1));
            if !hidden {
                shown.open();
            }
            // Told as soon as the window moves, but the first tick should already match how it opened.
            let opened = if hidden {
                WindowState::Closed
            } else {
                WindowState::Front
            };
            let attention = Attention::open(app.path().app_data_dir()?.join(SEEN_FILE));
            let poller = Poller::start(client.clone(), opened);
            app.manage(Tray::create(app.handle())?);
            let mut updates = poller.subscribe();
            let handle = app.handle().clone();
            let seen = attention.clone();
            let publishing = Publishing::default();
            let turns = publishing.clone();
            // A click on a banner is reported only for banners shown after this, and none shows before the first answer.
            notifications::open_on_click(app.handle());
            tauri::async_runtime::spawn(async move {
                let mut notifier = Notifier::default();
                while updates.changed().await.is_ok() {
                    let update = updates.borrow_and_update().clone();
                    if let Some(update) = update {
                        let _turn = turns.0.lock().await;
                        let seen = seen.clone();
                        // Pruning the Seen set may write its file, which blocks.
                        let Ok((presented, saved)) =
                            tauri::async_runtime::spawn_blocking(move || seen.on_answer(update)).await
                        else {
                            continue;
                        };
                        if let Err(error) = saved {
                            eprintln!("procly: {error}");
                        }
                        publish(&handle, &presented);
                        notify(&handle, &mut notifier, &presented);
                    }
                }
            });
            app.manage(client);
            app.manage(poller);
            app.manage(attention);
            app.manage(publishing);
            app.manage(Follower::new());
            app.manage(ContextMenus::default());
            app.manage(menu::install(app.handle())?);
            Ok(())
        })
        // The window reopens where it was left, with no visible setting. Whether it shows is not part of what is
        // restored: Open at login starts the app hidden, and the app decides at launch.
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::all() & !StateFlags::VISIBLE)
                .build(),
        )
        .plugin(login_item::plugin())
        // Banners are sent from Rust and the window is granted no permission of the plugin.
        .plugin(tauri_plugin_notification::init())
        .on_menu_event(|app, event| on_menu_event(app, &event))
        .on_window_event(on_window_event)
        .invoke_handler(commands())
        .build(tauri::generate_context!())
        .expect("the Tauri application builds")
        .run(|app, event| {
            // Clicking the Dock icon or opening the app again brings the window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                MainWindow(app).open();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}

#[cfg(test)]
mod stand_in;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use procly_client::protocol::{
        RepositoryStatus, Response, ServiceEnd, ServiceState, ServiceStatus, StatusReport, Worktree, WorktreeStatus,
    };

    use super::*;
    use crate::poller::{Answer, Update};

    /// An answer whose Worktree runs the Services `services`.
    fn answer(services: Vec<ServiceStatus>) -> Arc<Update> {
        Arc::new(Update {
            at_ms: 1,
            answer: Answer::Response(Response::Status(StatusReport {
                repositories: vec![RepositoryStatus {
                    git_common_dir: PathBuf::from("/p/work/acme/web/.git"),
                    pinned_leases: Vec::new(),
                    worktrees: vec![WorktreeStatus {
                        worktree: Worktree {
                            path: PathBuf::from("/p/work/acme/web"),
                            slug: "web".to_owned(),
                            main: true,
                        },
                        branch: Some("main".to_owned()),
                        listed: true,
                        git_unreadable: None,
                        services,
                        jobs: Vec::new(),
                        foreign: Vec::new(),
                        containers: Vec::new(),
                        stale_leases: Vec::new(),
                        moved_leases: Vec::new(),
                        leases: None,
                        ended_by_daemon_stop: None,
                    }],
                }],
                jobs_outside_repositories: Vec::new(),
                unlisted_leases: Vec::new(),
            })),
        })
    }

    fn crashed(name: &str) -> ServiceStatus {
        ServiceStatus {
            service: name.to_owned(),
            port: None,
            reattached: false,
            started_at: 1_000,
            restartable: true,
            stale_leases: Vec::new(),
            urls: BTreeMap::new(),
            covers: Vec::new(),
            state: ServiceState::Ended {
                end: ServiceEnd::Exited { code: 1 },
            },
        }
    }

    /// The banners of a failure that enters "Needs you" after a first answer, with the settings in `settings`.
    fn banners_with(settings: Option<&SettingsStore>) -> Vec<notifications::Banner> {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let attention = Attention::open(dir.path().join(SEEN_FILE));
        let mut notifier = Notifier::default();
        banners_to_show(settings, &mut notifier, &attention.present_update(answer(Vec::new())));
        banners_to_show(
            settings,
            &mut notifier,
            &attention.present_update(answer(vec![crashed("api")])),
        )
    }

    #[test]
    fn a_failure_makes_a_banner_only_while_notify_on_failure_is_on() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let settings = SettingsStore::open(dir.path().join(SETTINGS_FILE));
        assert!(!settings.get().notify_on_failure, "the setting starts off");

        assert_eq!(banners_with(Some(&settings)), []);
        assert_eq!(banners_with(None), [], "no banner before the settings are read");

        settings.set_notify_on_failure(true).expect("the setting is written");
        let shown = banners_with(Some(&settings));
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "api: exited 1");
    }

    /// The permissions the capability of the window lists, whether they are written as a name or with a scope.
    fn granted() -> Vec<String> {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/main-window.json")).expect("a capability file");
        capability["permissions"]
            .as_array()
            .expect("a list of permissions")
            .iter()
            .map(|permission| {
                permission
                    .as_str()
                    .or_else(|| permission["identifier"].as_str())
                    .expect("a permission is a name or has an identifier")
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn the_window_is_granted_no_opener_permission() {
        // Rust opens a Worktree, so the window cannot open a path or a URL of its own choosing.
        let opener: Vec<_> = granted()
            .into_iter()
            .filter(|name| name.starts_with("opener:"))
            .collect();

        assert!(opener.is_empty(), "{opener:?}");
    }

    #[test]
    fn the_window_is_granted_no_autostart_permission() {
        // Rust switches Open at login through 2 commands, so the window cannot write a LaunchAgent of its own making.
        let autostart: Vec<_> = granted()
            .into_iter()
            .filter(|name| name.starts_with("autostart:"))
            .collect();

        assert!(autostart.is_empty(), "{autostart:?}");
    }

    #[test]
    fn the_window_is_granted_no_notification_permission() {
        // Rust sends the banners and asks for the permission, so the window cannot notify of its own making.
        let notification: Vec<_> = granted()
            .into_iter()
            .filter(|name| name.starts_with("notification:"))
            .collect();

        assert!(notification.is_empty(), "{notification:?}");
    }

    #[test]
    fn launching_the_app_never_asks_for_the_permission_to_notify() {
        // The permission is asked when "Notify on failure" is turned on, which `notifications::switch` does.
        let source = include_str!("lib.rs");
        let launch = source
            .split("#[cfg(test)]")
            .next()
            .expect("the source before the tests");

        assert!(!launch.contains("request_permission"));
        assert!(!launch.contains("Permission"));
    }

    #[test]
    fn the_window_starts_hidden_so_that_the_app_decides_at_launch_whether_it_opens() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri configuration");

        assert_eq!(config["app"]["windows"][0]["visible"], false);
        assert_eq!(config["app"]["windows"][0]["label"], "main");
    }

    #[test]
    fn the_title_bar_is_an_overlay_so_that_the_sidebar_runs_under_the_traffic_lights() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri configuration");
        let window = &config["app"]["windows"][0];

        assert_eq!(window["titleBarStyle"], "Overlay");
        assert_eq!(window["hiddenTitle"], true, "no title is drawn above the sidebar");
        assert!(
            window.get("trafficLightPosition").is_none(),
            "the traffic lights keep their native position"
        );
    }

    #[test]
    fn the_window_is_granted_one_window_permission_to_drag_itself_by_the_top_of_the_sidebar() {
        // Without it a `data-tauri-drag-region` element does nothing, and the overlay leaves no title bar to drag.
        let window: Vec<_> = granted()
            .into_iter()
            .filter(|name| name.starts_with("core:window:"))
            .collect();

        assert_eq!(window, ["core:window:allow-start-dragging"]);
    }

    #[test]
    fn the_window_is_granted_nothing_to_move_or_restore_itself() {
        // The window reopens where it was left through the plugin, which needs no call from the window.
        let state: Vec<_> = granted()
            .into_iter()
            .filter(|name| name.starts_with("window-state:"))
            .collect();

        assert!(state.is_empty(), "{state:?}");
    }
}
