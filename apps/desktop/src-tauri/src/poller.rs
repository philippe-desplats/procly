//! The one poller of the app: a single task that keeps the window current by asking the Daemon for `Status { all:
//! true }`, and forwards each answer unchanged (`docs/rules/tauri.md`). It owns the cadence, the last answer and its
//! time, and it only ever sends a `Status` or connects, it stops nothing.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use procly_client::ClientError;
use procly_client::protocol::Response;
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep_until};

use crate::daemon::CommandError;

/// Where the window stands, which sets how often the Daemon is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowState {
    /// Shown and in front of the other windows.
    Front,
    /// Shown, but another window is in front of it.
    Visible,
    /// Closed, hidden or minimized, so nobody looks at it.
    Closed,
}

/// How many times what the last 2 answered `Status` both took the poller waits before the next one at least.
const PERFORMANCE_FACTOR: u32 = 4;

/// The longest wait the duration of a `Status` stretches to, however slow the Daemon is.
const LONGEST_STRETCHED_WAIT: Duration = Duration::from_secs(60);

/// The longest wait before the poller looks again for the answer of a `Status` that passed its deadline: well under
/// the 30 s after which the window leaves its last state, so that a single late answer only shows the banner.
const LONGEST_UNANSWERED_WAIT: Duration = Duration::from_secs(10);

impl WindowState {
    /// The wait between two `Status` while the Daemon answers.
    pub(crate) fn status_interval(self) -> Duration {
        match self {
            Self::Front => Duration::from_secs(2),
            Self::Visible => Duration::from_secs(10),
            Self::Closed => Duration::from_secs(30),
        }
    }

    /// The state of a window from what Tauri reports about it.
    pub(crate) fn from_flags(visible: bool, minimized: bool, focused: bool) -> Self {
        match (visible && !minimized, focused) {
            (false, _) => Self::Closed,
            (true, true) => Self::Front,
            (true, false) => Self::Visible,
        }
    }

    /// The wait between two attempts to connect while the Daemon does not answer.
    pub(crate) fn connect_interval(self) -> Duration {
        match self {
            Self::Front | Self::Visible => Duration::from_secs(5),
            Self::Closed => Duration::from_secs(30),
        }
    }
}

/// How slow the Daemon is, from how long each of the last 2 answered `Status` took since it was sent. The one
/// definition of it: the wait before the next `Status` and the read of a new one both come from it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Slowness([Duration; 2]);

impl Slowness {
    /// Takes in a `Status` that ended after `took`, on `failure` when it did not end on a `Response`. It counts when
    /// the Daemon answered it, with a `Response` or with something the app cannot read.
    pub(crate) fn observe(&mut self, failure: Option<&ClientError>, took: Duration) {
        if matches!(failure, None | Some(ClientError::Decode(_))) {
            self.0 = [self.0[1], took];
        }
    }

    /// What the last 2 both took. Only that stretches a wait: a freeze inflates the 1 `Status` it caught, which says
    /// nothing of what a `Status` costs.
    pub(crate) fn both(self) -> Duration {
        self.0[0].min(self.0[1])
    }
}

/// The wait before the next tick, from the end of the last one, unless that one passed its deadline.
///
/// While the Daemon answers, the interval of the window state, stretched to 4 times `slowness`, 60 s at most, when
/// that is longer. Without a Daemon, the interval to connect.
pub(crate) fn next_delay(window: WindowState, connected: bool, slowness: Option<Duration>) -> Duration {
    if !connected {
        return window.connect_interval();
    }
    let interval = window.status_interval();
    slowness.map_or(interval, |slowness| {
        interval.max((slowness * PERFORMANCE_FACTOR).min(LONGEST_STRETCHED_WAIT))
    })
}

/// What reaches the poller from the rest of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Message {
    /// ⌘R or the Refresh button: ask for a tick now.
    Refresh,
    /// The window moved to another state.
    Window(WindowState),
    /// The Mac goes to sleep.
    Sleep,
    /// The Mac woke up.
    Wake,
}

/// What the Daemon answered at `at_ms`, or why it did not, as the frontend receives it. The `Response` is the one
/// the Daemon wrote.
#[derive(Debug, Serialize)]
pub(crate) struct Update {
    /// When the answer came, in milliseconds since the Unix epoch.
    pub(crate) at_ms: u64,
    #[serde(flatten)]
    pub(crate) answer: Answer,
}

/// The two ways a tick ends.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Response(Response),
    Failure(CommandError),
}

/// The two things the poller does with the Daemon. It cannot start it, stop it or change anything in it.
pub(crate) trait Source: Send + Sync + 'static {
    /// A bare connect, which tells whether a Daemon accepts connections.
    fn reachable(&self) -> impl Future<Output = bool> + Send;
    /// One `Status { all: true }`, or the wait for the answer of the one still unanswered. With the answer comes how
    /// long the `Status` it answers has taken since it was sent.
    fn status(&self) -> impl Future<Output = (Result<Response, CommandError>, Duration)> + Send;
    /// Asks a `Status` still unanswered again, the read of it that runs included, so that a new one is sent beside it.
    fn stop_waiting(&self);
}

/// What a message changes in the schedule.
#[derive(Debug, PartialEq, Eq)]
enum Effect {
    /// Nothing.
    None,
    /// The wait before the next tick is worked out again.
    Retime,
    /// A tick is due now.
    Tick,
}

/// What the poller knows between two ticks.
struct Schedule {
    window: WindowState,
    asleep: bool,
    /// Whether the last tick found a Daemon. A poller starts by assuming one runs, so that its first tick is a
    /// `Status` and the window learns at once that none does.
    connected: bool,
    slowness: Slowness,
    /// Whether the `Status` of the last tick passed its deadline, so that the next tick waits for its answer.
    unanswered: bool,
}

impl Schedule {
    fn delay(&self) -> Duration {
        if self.unanswered {
            return self.window.status_interval().min(LONGEST_UNANSWERED_WAIT);
        }
        next_delay(self.window, self.connected, Some(self.slowness.both()))
    }

    fn receive(&mut self, message: Message) -> Effect {
        match message {
            // The Mac cannot be asked anything while it sleeps, and the wake ticks anyway.
            Message::Refresh if self.asleep => Effect::None,
            Message::Refresh => Effect::Tick,
            Message::Window(window) => {
                self.window = window;
                Effect::Retime
            }
            Message::Sleep => {
                self.asleep = true;
                Effect::None
            }
            Message::Wake => {
                self.asleep = false;
                Effect::Tick
            }
        }
    }

    /// One tick: a connect first when the Daemon did not answer last time, then the `Status`. What it returns is
    /// what the window has to be told, nothing when a connect found no Daemon since the window already knows.
    async fn tick<S: Source>(&mut self, source: &S) -> Option<Update> {
        if !self.connected && !source.reachable().await {
            return None;
        }
        let (answer, took) = source.status().await;
        self.unanswered = false;
        match &answer {
            Err(error) if error.is_unreachable() => self.connected = false,
            Err(error) if error.is_unanswered() => {
                self.connected = true;
                self.unanswered = true;
            }
            Ok(_) | Err(_) => self.connected = true,
        }
        match &answer {
            Ok(_) => self.slowness.observe(None, took),
            Err(CommandError::Client(error)) => self.slowness.observe(Some(error), took),
            // No other failure comes from the Daemon.
            Err(_) => {}
        }
        Some(Update::now(match answer {
            Ok(response) => Answer::Response(response),
            Err(error) => Answer::Failure(error),
        }))
    }
}

impl Update {
    fn now(answer: Answer) -> Self {
        let at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX));
        Self { at_ms, answer }
    }
}

/// How often the wall clock is read to notice that the Mac slept.
const SLEEP_WATCH_PERIOD: Duration = Duration::from_secs(1);

/// How far past its period a read of the wall clock has to land to count as a sleep, which a busy machine does not
/// reach.
const SLEEP_GAP: Duration = Duration::from_secs(5);

/// Whether the wall clock advanced much more between two reads than the period between them, which only a sleep
/// does: the timers of a sleeping Mac stand still while its clock does not.
fn slept_through(before: SystemTime, after: SystemTime) -> bool {
    after
        .duration_since(before)
        .is_ok_and(|elapsed| elapsed > SLEEP_WATCH_PERIOD + SLEEP_GAP)
}

/// Tells the poller when the Mac slept and woke, until the poller is gone.
///
/// The system notifications of a sleep need native code the app does not carry, so the sleep is noticed when it
/// ends: the first read of the clock after a wake has jumped. The poller is told of both, so it ticks at once.
pub(crate) async fn watch_power(messages: mpsc::UnboundedSender<Message>) {
    let mut before = SystemTime::now();
    loop {
        tokio::time::sleep(SLEEP_WATCH_PERIOD).await;
        let after = SystemTime::now();
        if slept_through(before, after) {
            if messages.send(Message::Sleep).is_err() || messages.send(Message::Wake).is_err() {
                return;
            }
        } else if messages.is_closed() {
            return;
        }
        before = after;
    }
}

/// The poller as the rest of the app holds it: a way to talk to it and to read its last answer.
pub(crate) struct Poller {
    messages: mpsc::UnboundedSender<Message>,
    updates: watch::Receiver<Option<Arc<Update>>>,
    /// [`Source::stop_waiting`], which has to reach the source while the task reads from it.
    stop_waiting: Box<dyn Fn() + Send + Sync>,
}

impl Poller {
    /// Spawns the one poller task of the app, and the watch that tells it when the Mac wakes.
    pub(crate) fn start<S: Source + Clone>(source: S, window: WindowState) -> Self {
        let (messages, receiver) = mpsc::unbounded_channel();
        let (sender, updates) = watch::channel(None);
        let asked = source.clone();
        tauri::async_runtime::spawn(run(source, window, receiver, sender));
        tauri::async_runtime::spawn(watch_power(messages.clone()));
        Self {
            messages,
            updates,
            stop_waiting: Box::new(move || asked.stop_waiting()),
        }
    }

    /// Asks for a tick now, and for a new `Status` beside one that is still unanswered. It never starts, stops or
    /// restarts anything.
    pub(crate) fn refresh(&self) {
        (self.stop_waiting)();
        self.tell(Message::Refresh);
    }

    /// Tells the poller where the window stands.
    pub(crate) fn window(&self, window: WindowState) {
        self.tell(Message::Window(window));
    }

    /// The last answer and its time, nothing before the first tick ended.
    pub(crate) fn last(&self) -> Option<Arc<Update>> {
        self.updates.borrow().clone()
    }

    /// A receiver that wakes on each new answer, for the task that hands them to the window.
    pub(crate) fn subscribe(&self) -> watch::Receiver<Option<Arc<Update>>> {
        self.updates.clone()
    }

    fn tell(&self, message: Message) {
        // The poller ends with the app, a message sent after that has nobody to reach.
        let _ = self.messages.send(message);
    }
}

/// Runs the poller until every sender of `messages` is gone, publishing each answer to `updates`.
///
/// One `Status` is in flight at a time, since the task awaits it. A refresh that arrives while it runs asks for a
/// tick that is already running, so it is dropped: [`Poller::refresh`] has already stopped the wait for an unanswered
/// one.
pub(crate) async fn run<S: Source>(
    source: S,
    window: WindowState,
    mut messages: mpsc::UnboundedReceiver<Message>,
    updates: watch::Sender<Option<Arc<Update>>>,
) {
    let mut schedule = Schedule {
        window,
        asleep: false,
        connected: true,
        slowness: Slowness::default(),
        unanswered: false,
    };
    let mut finished = Instant::now();
    let mut due = finished;
    loop {
        loop {
            tokio::select! {
                () = sleep_until(due), if !schedule.asleep => break,
                message = messages.recv() => {
                    let Some(message) = message else { return };
                    match schedule.receive(message) {
                        Effect::None => {}
                        Effect::Retime => due = finished + schedule.delay(),
                        Effect::Tick => break,
                    }
                }
            }
        }

        if let Some(update) = schedule.tick(&source).await {
            updates.send_replace(Some(Arc::new(update)));
        }
        finished = Instant::now();
        due = finished + schedule.delay();

        loop {
            match messages.try_recv() {
                Ok(Message::Refresh) => {}
                Ok(message) => match schedule.receive(message) {
                    Effect::None => {}
                    Effect::Retime => due = finished + schedule.delay(),
                    Effect::Tick => due = finished,
                },
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_in_front_asks_every_2_seconds_a_visible_one_every_10_and_a_closed_one_every_30() {
        assert_eq!(next_delay(WindowState::Front, true, None), Duration::from_secs(2));
        assert_eq!(next_delay(WindowState::Visible, true, None), Duration::from_secs(10));
        assert_eq!(next_delay(WindowState::Closed, true, None), Duration::from_secs(30));
    }

    #[test]
    fn without_a_daemon_it_connects_every_5_seconds_with_the_window_shown_and_every_30_otherwise() {
        assert_eq!(next_delay(WindowState::Front, false, None), Duration::from_secs(5));
        assert_eq!(next_delay(WindowState::Visible, false, None), Duration::from_secs(5));
        assert_eq!(next_delay(WindowState::Closed, false, None), Duration::from_secs(30));
    }

    #[test]
    fn a_slow_status_stretches_the_wait_to_4_times_its_duration() {
        let slow = Some(Duration::from_millis(900));

        assert_eq!(next_delay(WindowState::Front, true, slow), Duration::from_millis(3600));
        // Quick enough that the interval of the window state is the longer one.
        assert_eq!(
            next_delay(WindowState::Front, true, Some(Duration::from_millis(100))),
            Duration::from_secs(2)
        );
        // The guard is about Status: a connect that fails has no duration to stretch by.
        assert_eq!(next_delay(WindowState::Front, false, slow), Duration::from_secs(5));
    }

    #[test]
    fn a_window_is_in_front_when_shown_and_focused_visible_when_shown_and_closed_otherwise() {
        assert_eq!(WindowState::from_flags(true, false, true), WindowState::Front);
        assert_eq!(WindowState::from_flags(true, false, false), WindowState::Visible);
        // Hidden, as a window closed to the menu bar is, and minimized, nobody can look at it.
        assert_eq!(WindowState::from_flags(false, false, false), WindowState::Closed);
        assert_eq!(WindowState::from_flags(true, true, false), WindowState::Closed);
        assert_eq!(WindowState::from_flags(true, true, true), WindowState::Closed);
    }

    #[test]
    fn a_clock_that_jumped_far_ahead_of_its_ticks_means_the_mac_slept() {
        let before = UNIX_EPOCH + Duration::from_secs(1_000);

        assert!(!slept_through(before, before + SLEEP_WATCH_PERIOD));
        assert!(!slept_through(
            before,
            before + SLEEP_WATCH_PERIOD + Duration::from_secs(2)
        ));
        assert!(slept_through(before, before + Duration::from_secs(600)));
        // A clock set back is not a sleep.
        assert!(!slept_through(before, before - Duration::from_secs(600)));
    }

    use std::io;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use procly_client::protocol::StatusReport;
    use tokio::time::sleep;

    /// What the poller asked of the fake Daemon, and when, in whole milliseconds after the start of the test.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        Connect(u64),
        Status(u64),
    }

    /// A Daemon that answers `Status` after `takes`, or does not run.
    #[derive(Clone)]
    struct Fake {
        start: Instant,
        up: Arc<AtomicBool>,
        takes: Duration,
        /// How many of the next `Status` pass their read deadline after `takes` instead of being answered.
        misses: Arc<AtomicUsize>,
        /// When the missed `Status` that has no answer yet was sent.
        unanswered: Arc<Mutex<Option<Instant>>>,
        /// Whether the Daemon closes each connection after `takes` without answering.
        closes: bool,
        /// When the Daemon freezes and when it runs again, both from the start of the test.
        freeze: Option<(Duration, Duration)>,
        calls: Arc<Mutex<Vec<Call>>>,
    }

    impl Fake {
        fn new(up: bool, takes: Duration) -> Self {
            Self {
                start: Instant::now(),
                up: Arc::new(AtomicBool::new(up)),
                takes,
                misses: Arc::default(),
                unanswered: Arc::default(),
                closes: false,
                freeze: None,
                calls: Arc::default(),
            }
        }

        /// A running Daemon that says nothing from `from_ms` to `thaw_ms`, read as the app reads it: 16 s for a
        /// `Status` just sent, then 8 s at each call.
        fn frozen(takes: Duration, from_ms: u64, thaw_ms: u64) -> Self {
            Self {
                freeze: Some((Duration::from_millis(from_ms), Duration::from_millis(thaw_ms))),
                ..Self::new(true, takes)
            }
        }

        /// A running Daemon that lets the next `count` `Status` pass their deadline of 8 s.
        fn silent_for(count: usize) -> Self {
            let daemon = Self::new(true, Duration::from_secs(8));
            daemon.misses.store(count, Ordering::SeqCst);
            daemon
        }

        fn ms(&self) -> u64 {
            u64::try_from(self.start.elapsed().as_millis()).expect("a test lasts less than 584 million years")
        }

        fn calls(&self) -> Vec<Call> {
            self.calls
                .lock()
                .expect("no test panics while holding the lock")
                .clone()
        }

        fn statuses(&self) -> Vec<u64> {
            self.calls()
                .into_iter()
                .filter_map(|call| if let Call::Status(at) = call { Some(at) } else { None })
                .collect()
        }

        fn record(&self, call: Call) {
            self.calls
                .lock()
                .expect("no test panics while holding the lock")
                .push(call);
        }
    }

    impl Source for Fake {
        fn reachable(&self) -> impl Future<Output = bool> + Send {
            self.record(Call::Connect(self.ms()));
            std::future::ready(self.up.load(Ordering::SeqCst))
        }

        async fn status(&self) -> (Result<Response, CommandError>, Duration) {
            self.record(Call::Status(self.ms()));
            // A `Status` that was missed is still the one being answered.
            let held = self
                .unanswered
                .lock()
                .expect("no test panics while holding the lock")
                .take();
            let now = Instant::now();
            let sent = held.unwrap_or(now);
            let (ends, late) = match self.freeze {
                // A frozen Daemon answers what it was asked only once it runs again.
                Some((from, thaw)) if sent < self.start + thaw && sent + self.takes > self.start + from => {
                    let read_until = now + Duration::from_secs(if held.is_some() { 8 } else { 16 });
                    let ready = self.start + thaw + self.takes;
                    (ready.min(read_until), ready > read_until)
                }
                _ => (now + self.takes, false),
            };
            sleep_until(ends).await;
            let missed = late
                || self
                    .misses
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
                    .is_ok();
            let answer = if missed {
                *self.unanswered.lock().expect("no test panics while holding the lock") = Some(sent);
                Err(CommandError::Client(ClientError::Connection {
                    path: PathBuf::from("/p/state/procly.sock"),
                    source: io::Error::from(io::ErrorKind::WouldBlock),
                }))
            } else if self.closes {
                Err(CommandError::Client(ClientError::NoResponse))
            } else if self.up.load(Ordering::SeqCst) {
                Ok(Response::Status(StatusReport {
                    repositories: Vec::new(),
                    jobs_outside_repositories: Vec::new(),
                    unlisted_leases: Vec::new(),
                }))
            } else {
                Err(CommandError::Client(ClientError::Unreachable {
                    path: PathBuf::from("/p/state/procly.sock"),
                    source: io::Error::from(io::ErrorKind::NotFound),
                }))
            };
            (answer, sent.elapsed())
        }

        fn stop_waiting(&self) {}
    }

    /// A poller running on the paused clock of the test.
    struct Rig {
        messages: mpsc::UnboundedSender<Message>,
        updates: watch::Receiver<Option<Arc<Update>>>,
        daemon: Fake,
    }

    fn start(window: WindowState, daemon: Fake) -> Rig {
        let (messages, receiver) = mpsc::unbounded_channel();
        let (sender, updates) = watch::channel(None);
        tokio::spawn(run(daemon.clone(), window, receiver, sender));
        Rig {
            messages,
            updates,
            daemon,
        }
    }

    impl Rig {
        fn send(&self, message: Message) {
            self.messages.send(message).expect("the poller still runs");
        }
    }

    /// Lets the test clock run for `ms`, which runs whatever the poller has due in that time.
    async fn pass(ms: u64) {
        sleep(Duration::from_millis(ms)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_in_front_gets_a_status_at_once_then_every_2_seconds() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::ZERO));

        pass(6_500).await;

        assert_eq!(rig.daemon.statuses(), [0, 2_000, 4_000, 6_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_window_gets_a_status_every_30_seconds() {
        let rig = start(WindowState::Closed, Fake::new(true, Duration::ZERO));

        pass(31_000).await;

        assert_eq!(rig.daemon.statuses(), [0, 30_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_coming_to_the_front_is_not_left_waiting_for_the_slow_interval_it_had() {
        let rig = start(WindowState::Closed, Fake::new(true, Duration::ZERO));
        pass(3_000).await;

        rig.send(Message::Window(WindowState::Front));
        pass(100).await;

        assert_eq!(rig.daemon.statuses(), [0, 3_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn two_slow_status_in_a_row_make_the_next_one_wait_4_times_as_long_as_they_took() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::from_millis(1_500)));

        pass(12_000).await;

        // The first ends at 1.5 s and alone stretches nothing. The second ends at 5 s, the next waits 6 s from there.
        assert_eq!(rig.daemon.statuses(), [0, 3_500, 11_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_status_the_daemon_closed_without_answering_says_nothing_of_how_slow_it_is() {
        let daemon = Fake {
            closes: true,
            ..Fake::new(true, Duration::from_millis(1_500))
        };
        let rig = start(WindowState::Front, daemon);

        pass(12_000).await;

        assert_eq!(rig.daemon.statuses(), [0, 3_500, 7_000, 10_500]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_4_s_daemon_frozen_24_s_is_asked_again_at_its_usual_interval() {
        let rig = start(WindowState::Front, Fake::frozen(Duration::from_secs(4), 30_000, 54_000));

        pass(75_000).await;

        // The one sent at 46 s is answered at 58 s, before its 16 s: it is not late and took 12 s. The next one comes
        // 16 s later, 4 times what a Status of this Daemon takes, and not 48 s later.
        assert_eq!(rig.daemon.statuses(), [0, 6_000, 26_000, 46_000, 74_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_status_that_passed_its_deadline_does_not_stretch_the_wait_before_the_next_one() {
        let rig = start(WindowState::Front, Fake::silent_for(2));

        pass(25_000).await;

        // Each one ends at its 8 s deadline, the next comes 2 s later and not 32 s.
        assert_eq!(rig.daemon.statuses(), [0, 10_000, 20_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_window_looks_for_a_late_answer_10_seconds_later_and_not_30() {
        let rig = start(WindowState::Closed, Fake::silent_for(1));

        pass(25_000).await;

        assert_eq!(rig.daemon.statuses(), [0, 18_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_late_answer_of_a_frozen_daemon_does_not_put_off_the_next_one() {
        let rig = start(WindowState::Front, Fake::silent_for(1));

        pass(65_000).await;

        // Missed at 8 s, answered at 18 s: the next one comes after the interval, at 20 s. It takes 8 s and is waited
        // for 32 s.
        assert_eq!(rig.daemon.statuses(), [0, 10_000, 20_000, 60_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_late_answer_in_a_row_stretches_the_wait_like_any_answer_up_to_a_minute() {
        let rig = start(WindowState::Front, Fake::silent_for(1));
        pass(19_000).await;
        rig.daemon.misses.store(1, Ordering::SeqCst);

        pass(80_000).await;

        // The second is missed at 28 s and answered at 38 s, 18 s after it was sent: 4 times that is 72 s, and the
        // wait stops at 60 s.
        assert_eq!(rig.daemon.statuses(), [0, 10_000, 20_000, 30_000, 98_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fast_daemon_frozen_14_s_is_asked_again_at_the_interval_of_the_window() {
        let rig = start(
            WindowState::Front,
            Fake::frozen(Duration::from_millis(100), 5_000, 19_000),
        );

        pass(22_000).await;

        // The one sent at 6.3 s is answered at 19.1 s, before its 16 s: it is not late and took 12.8 s. The next one
        // comes 2 s later and not 51.2 s later.
        assert_eq!(rig.daemon.statuses(), [0, 2_100, 4_200, 6_300, 21_100]);
    }

    #[test]
    fn a_status_that_took_hours_does_not_put_the_next_one_hours_later() {
        // A frozen Daemon that runs again answers what it was asked an hour ago.
        let hour = Some(Duration::from_secs(3_600));

        assert_eq!(next_delay(WindowState::Front, true, hour), Duration::from_secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_asks_for_a_status_at_once() {
        let rig = start(WindowState::Visible, Fake::new(true, Duration::ZERO));
        pass(1_000).await;

        rig.send(Message::Refresh);
        pass(100).await;

        assert_eq!(rig.daemon.statuses(), [0, 1_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tick_asked_for_during_a_request_is_skipped() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::from_secs(3)));
        pass(1_000).await;

        rig.send(Message::Refresh);
        pass(15_000).await;

        // The refresh found a request in flight, so it asked for nothing more: the next one waits the interval.
        assert_eq!(rig.daemon.statuses(), [0, 5_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_daemon_it_only_connects_then_asks_for_the_status_once_one_answers() {
        let rig = start(WindowState::Front, Fake::new(false, Duration::ZERO));
        pass(12_000).await;
        rig.daemon.up.store(true, Ordering::SeqCst);
        pass(4_000).await;

        // One Status to learn there is no Daemon, then a bare connect every 5 s, and the Status at once on the answer.
        assert_eq!(
            rig.daemon.calls(),
            [
                Call::Status(0),
                Call::Connect(5_000),
                Call::Connect(10_000),
                Call::Connect(15_000),
                Call::Status(15_000),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_poller_pauses_while_the_mac_sleeps_and_asks_at_once_when_it_wakes() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::ZERO));
        pass(1_000).await;

        rig.send(Message::Sleep);
        pass(60_000).await;
        let asleep = rig.daemon.statuses();
        rig.send(Message::Wake);
        pass(100).await;

        assert_eq!(asleep, [0]);
        assert_eq!(rig.daemon.statuses(), [0, 61_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_sleep_and_a_wake_that_arrive_during_a_request_still_end_in_a_tick() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::from_secs(1)));
        pass(500).await;

        rig.send(Message::Sleep);
        rig.send(Message::Wake);
        pass(1_100).await;

        assert_eq!(rig.daemon.statuses(), [0, 1_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn each_answer_is_published_unchanged_with_its_time_and_a_missing_daemon_is_published_as_a_failure() {
        let mut rig = start(WindowState::Front, Fake::new(true, Duration::ZERO));
        pass(100).await;

        let update = rig
            .updates
            .borrow_and_update()
            .clone()
            .expect("the first answer is published");
        assert!(update.at_ms > 0);
        let Answer::Response(Response::Status(report)) = &update.answer else {
            panic!("the answer of the Daemon is published as it came: {update:?}");
        };
        assert!(report.repositories.is_empty());

        rig.daemon.up.store(false, Ordering::SeqCst);
        pass(2_000).await;

        let update = rig.updates.borrow_and_update().clone().expect("a failure is published");
        let json = serde_json::to_value(&*update).expect("the update serializes");
        assert_eq!(json["failure"]["kind"], "unreachable");
        assert!(json["at_ms"].as_u64().is_some_and(|at| at > 0), "{json}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_poller_ends_with_the_app_and_has_asked_for_nothing_but_a_status_or_a_connect() {
        let rig = start(WindowState::Front, Fake::new(true, Duration::ZERO));
        pass(100).await;
        let Rig { messages, daemon, .. } = rig;

        drop(messages);
        pass(10_000).await;

        // Quitting stops nothing: the only things the poller can ask of a Daemon are in `Source`.
        assert_eq!(daemon.calls(), [Call::Status(0)]);
    }
}
