//! Connects the hook server, the state machine, the video and the overlay window.

use crate::absence::{self, Absence, Summary, AWAY};
use crate::agy;
use crate::capture::Capture;
use crate::event::{Agent, Event, Kind};
use crate::hotkey::Hotkey;
use crate::install;
use crate::launch;
use crate::mascot::Draft;
use crate::media::{self, Media, Player, WindowsPlayer};
use crate::meeting::{self, Lack, Meeting};
use crate::panel;
use crate::relay;
use crate::screen::{self, Screen};
use crate::server::{self, Heard};
use crate::settings::{Settings, Store};
use crate::state::{Listed, Mood, Running, Stage, State, View, Worked};
use crate::surroundings;
use crate::tab::{self, Brought, Goal, Pane};
use crate::tool::Job;
use crate::update;
use crate::window::{self, Life};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, Wry};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowRect, IsWindow, SetWindowPos, HWND_TOPMOST,
    SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
};

const TICK: Duration = Duration::from_millis(250);
/// The longest a new alert waits to learn its screen and the microphone.
const PICK: Duration = Duration::from_millis(280);
/// How often the answer is looked for meanwhile.
const PICK_POLL: Duration = Duration::from_millis(10);
/// How long after the last alert, or after the creature was let go or crossed over, the overlay goes
/// back to its home screen. By then the page has saved a new home.
const RETURN: Duration = Duration::from_secs(3);
/// How often in a row a move that failed is made, before the overlay stays as it is.
const TRIES: u32 = 3;
/// How often the microphone is checked while an alert is up.
const LISTEN: Duration = Duration::from_secs(2);
/// How long an unanswered request may keep the video paused.
const PAUSED: Duration = Duration::from_secs(10 * 60);
/// How long after the last session ended the app does, so one that is started anew finds it.
const DESERTED: Duration = Duration::from_secs(3);
/// How long the way back to the window before the alert is remembered.
const WAY_BACK: Duration = Duration::from_secs(10 * 60);
/// A window still in front this long after the user was to be taken away from it has not been left,
/// and one in front this long after the window of a session is where the user has gone.
const LEAVE: Duration = Duration::from_secs(2);
/// How often it is asked whether a video plays, while an alert may linger. An answer that takes
/// longer is no answer.
const PLAYING: Duration = Duration::from_secs(2);
/// How often the session is checked for being locked.
const LOCK_POLL: Duration = Duration::from_secs(1);
const CURSOR_POLL: Duration = Duration::from_millis(33);
/// The longest anyone waits for what the engine knows.
const ANSWER_WAIT: Duration = Duration::from_secs(1);
/// The longest the engine takes to end: the player may hang.
const END_WAIT: Duration = Duration::from_secs(4);
/// The longest the exit of the app waits for whoever else is ending the engine. An update also has
/// to be answered and to start its installer.
const DOOR_WAIT: Duration = Duration::from_secs(10);
/// How long after it was let go the creature may still be on its way down. The page does not tell;
/// at the speed of the parachute this is enough for more than 4000 pixels, and to save its new home.
const LANDING: Duration = Duration::from_secs(20);
/// How long fullscreen must hold, either way, before it counts.
const STABLE: Duration = Duration::from_millis(500);
/// How long the page may be unable to say which tab to look for, before that is no news any more.
const LOOK_WITHIN: Duration = Duration::from_secs(5);
/// How long a new alert waits for the window lookup that may show the user is already there.
const HOLD: Duration = Duration::from_secs(1);
/// Pause between lookups for a session whose window was not found.
const RETRY: Duration = Duration::from_secs(5);
/// How often a paused video is checked for being restarted by the user.
const WATCH: Duration = Duration::from_millis(250);
/// The same, until the player reports the pause.
const WATCH_CLOSELY: Duration = Duration::from_millis(20);
/// How long the page may hold the creature while Windows does not report the button as down. It
/// never does so to us while a program with higher rights is in front.
const UNSEEN: Duration = Duration::from_secs(5);
/// The demo: when each stage starts, in milliseconds, and when it is over.
const DEMO: [(u64, Stage); 6] = [
    (0, Stage::Bubble),
    (1500, Stage::Center),
    (4500, Stage::Impatient),
    (6000, Stage::Flushed),
    (8000, Stage::Pause),
    (9500, Stage::Sulk),
];
const DEMO_END: u64 = 12_000;
/// Stands in for a session. Real ids never look like this.
const DEMO_SESSION: &str = "yaratik:dene";
/// Demo alerts are numbered from here: no real one gets this far, and JavaScript still counts exactly.
const DEMO_ALERTS: u64 = 1 << 52;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    PauseVideo,
    ResumeVideo,
    MarkSeen,
}

/// Whether the video is to be paused for this view. A finished turn never touches it.
fn pauses(view: &View) -> bool {
    view.mood == Mood::Wait && matches!(view.stage, Stage::Pause | Stage::Sulk)
}

/// `focused`: the window of the session in `next` is in the foreground.
fn actions(video: Option<Action>, next: &View, focused: bool) -> Vec<Action> {
    let seen = focused && next.stage != Stage::Calm;
    video.into_iter().chain(seen.then_some(Action::MarkSeen)).collect()
}

/// A request that paused the video.
struct Pause {
    session: String,
    /// Number of the wait it belongs to. The answer to that lets the video go on.
    wait: u64,
    alert: u64,
    since: Instant,
    /// It lasted too long and counts no more. Kept, so that the same alert does not pause again.
    over: bool,
    /// The user has been at the window of the session since.
    visited: bool,
}

/// Why the video is paused: by which requests that are not answered yet.
#[derive(Default)]
struct Pauses {
    list: Vec<Pause>,
    /// The video was told to pause, and not yet to go on.
    paused: bool,
}

impl Pauses {
    /// Notes the request in `view`, which has reached the stage that pauses. One that is noted
    /// already changes nothing.
    fn add(&mut self, view: &View, wait: u64, now: Instant) -> bool {
        let Some(session) = &view.session else { return false };
        if self.list.iter().any(|p| p.session == *session && p.alert == view.alert) {
            return false;
        }
        // The next prompt of a session takes the place of the one before.
        self.list.retain(|p| p.session != *session);
        let (session, alert) = (session.clone(), view.alert);
        self.list.push(Pause { session, wait, alert, since: now, over: false, visited: false });
        true
    }

    /// The user is back from those that were looked at and for which `from` holds: no answer was
    /// heard of, and none is to be expected.
    fn back(&mut self, state: &State, from: impl Fn(&Pause) -> bool) {
        self.list.retain(|p| state.alerting(&p.session) || !from(p));
    }

    fn expire(&mut self, now: Instant) {
        for pause in &mut self.list {
            pause.over |= now.saturating_duration_since(pause.since) >= PAUSED;
        }
    }

    /// What the video is to do. `new`: a request was added. It pauses also what the user has started
    /// again since the last one.
    fn action(&mut self, new: bool) -> Option<Action> {
        let before = std::mem::replace(&mut self.paused, self.list.iter().any(|p| !p.over));
        match (before, self.paused) {
            (_, true) if new => Some(Action::PauseVideo),
            (true, false) => Some(Action::ResumeVideo),
            _ => None,
        }
    }
}

/// The window the user was taken away from. Set anew each time an alert takes the user to a session,
/// and only kept when that is on from a session it led to before. Gone once the user is back, by the
/// shortcut or without us, and when it does not lead there any more.
struct WayBack {
    window: isize,
    /// Its process: Windows gives the handle of a closed window to a new one.
    pid: u32,
    /// When the user was last taken somewhere.
    since: Instant,
    /// Where the user was taken, one after the other.
    to: Vec<isize>,
    /// Another window has been in front since.
    left: bool,
}

impl WayBack {
    /// Whether it is the way back from this request too, and not only from earlier ones.
    fn covers(&self, pause: &Pause) -> bool {
        pause.since <= self.since
    }
}

/// `hidden`: by the user, or by a fullscreen window.
pub fn visible(view: &View, hidden: bool) -> bool {
    !hidden || view.stage != Stage::Calm
}

/// The demo after `age`, or `None` once it is over.
fn demo_view(age: Duration, alert: u64) -> Option<View> {
    let age = age.as_millis() as u64;
    let stage = DEMO.iter().rev().find(|(from, _)| age >= *from).map(|(_, stage)| *stage)?;
    (age < DEMO_END).then(|| View {
        agent: Agent::Claude,
        mood: Mood::Wait,
        stage,
        text: "Deneme: onay bekliyor".into(),
        question: false,
        session: Some(DEMO_SESSION.into()),
        alert,
        cause: alert,
    })
}

/// A row of the card, and whether clicking it can bring a window forward.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub listed: Listed,
    pub window: bool,
    /// The tool it has been using for a while.
    pub running: Option<Running>,
    /// Compared with that of the view, it tells which alerts were there before.
    pub cause: u64,
}

/// The desktop as the engine sees it. These calls must return at once.
pub trait Desktop {
    fn foreground(&self) -> isize;
    fn fullscreen(&self) -> bool;
    fn alive(&self, window: isize) -> bool;
    fn life(&self, pid: u32) -> Life;
    /// The monitors, the primary one first.
    fn screens(&self) -> Vec<Screen>;
    /// Whether the overlay has exactly the rectangle of the monitor.
    fn covers(&self, screen: &Screen) -> bool;
    /// Starts looking for the monitor of the playing video; the answer comes later, if at all.
    fn video_screen(&self) -> Receiver<Option<Screen>>;
    /// Starts asking whether the microphone is in use; the answer comes later, if at all.
    fn microphone(&self) -> Receiver<bool>;
    /// Whether the user can see the window, in front or not; `None` if that is not known.
    fn in_view(&self, window: isize) -> Option<bool>;
    /// How long ago the user last touched the keyboard or the mouse, if known.
    fn idle(&self) -> Option<Duration>;
    /// Starts asking whether a video plays; the answer, `None` if not known, comes later, if at all.
    fn playing(&self) -> Receiver<Option<bool>>;
    /// The process of a window the user can be taken back to: open, not ours and not the shell's.
    fn returnable(&self, window: isize) -> Option<u32>;
    /// Whether the user has the lock screen or another desktop before them, so that nothing can be
    /// told from the windows.
    fn away(&self) -> bool;
}

/// Runs a call that may be slow on a thread of its own.
fn aside<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> (JoinHandle<()>, Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(call());
    });
    (thread, rx)
}

/// The same for a call that may never return: until it does there is no answer to another one.
fn alone<T: Send + 'static>(
    running: &RefCell<Option<JoinHandle<()>>>,
    call: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let mut running = running.borrow_mut();
    if running.as_ref().is_some_and(|thread| !thread.is_finished()) {
        return mpsc::channel().1;
    }
    let (thread, answer) = aside(call);
    *running = Some(thread);
    answer
}

struct Windows {
    /// The handle of the overlay.
    overlay: isize,
    /// The last search for the video. A program that hangs can hold it up for good.
    finding: RefCell<Option<JoinHandle<()>>>,
    /// The same for the last question whether a video plays.
    asking: RefCell<Option<JoinHandle<()>>>,
}

impl Desktop for Windows {
    fn foreground(&self) -> isize {
        window::foreground()
    }
    fn fullscreen(&self) -> bool {
        window::fullscreen()
    }
    fn alive(&self, window: isize) -> bool {
        // SAFETY: any value is accepted.
        unsafe { IsWindow(Some(HWND(window as *mut _))).as_bool() }
    }
    fn life(&self, pid: u32) -> Life {
        window::life(pid)
    }
    fn screens(&self) -> Vec<Screen> {
        screen::screens()
    }
    fn covers(&self, screen: &Screen) -> bool {
        area(self.overlay) == Some(rect_of(screen))
    }
    fn video_screen(&self) -> Receiver<Option<Screen>> {
        alone(&self.finding, screen::video_screen)
    }
    fn microphone(&self) -> Receiver<bool> {
        aside(surroundings::microphone_in_use).1
    }
    fn in_view(&self, window: isize) -> Option<bool> {
        let monitors: Vec<RECT> = screen::screens().iter().map(rect_of).collect();
        window::in_view(window, self.overlay, &monitors)
    }
    fn idle(&self) -> Option<Duration> {
        surroundings::idle()
    }
    fn playing(&self) -> Receiver<Option<bool>> {
        alone(&self.asking, media::playing)
    }
    fn returnable(&self, window: isize) -> Option<u32> {
        window::returnable(window)
    }
    fn away(&self) -> bool {
        !surroundings::at_our_desktop() || window::lock_screen()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Payload {
    pub view: View,
    pub visible: bool,
    /// Running subagents. Not an alert, so muting does not hide them.
    pub helpers: u32,
    /// Make no sound: the microphone is in use, or the session is locked.
    pub quiet: bool,
    /// The user wants to hear nothing at all, so it does not chat either.
    pub muted: bool,
    /// That mute has no end, and hides the creature too. The demo still shows it.
    pub hidden: bool,
    /// What the session on screen is at, while the creature works. Not an alert: only its picture
    /// follows.
    pub job: Option<Job>,
    /// What the calm creature says in its balloon when nothing is linked yet.
    pub hint: Option<&'static str>,
    /// The turn behind the alert on screen, if it is done. Not while the session is locked, when
    /// nobody would see it celebrated.
    pub worked: Option<Worked>,
    /// What came up while the user was away. The balloon of the alert on screen says this instead,
    /// and everything else about that alert goes on.
    pub summary: Option<String>,
    /// Counts the returns after a long absence without news. The page says hello for each.
    pub returns: u32,
}

#[derive(Debug, Default)]
pub struct Tick {
    pub video: Vec<Action>,
    /// Set when the page needs to hear about it.
    pub payload: Option<Payload>,
    /// An alert started or moved to its next stage: put the overlay back on top.
    pub raise: bool,
    /// The overlay is to move here, before the page hears the payload.
    pub screen: Option<Screen>,
    /// The page asked for that move, so not even the hand stops it.
    pub carried: bool,
    /// The hint has been seen, so this version of the app is done with it.
    pub met: bool,
    /// Which tab to look for. The page can say it once it has heard the payload.
    pub look: Option<String>,
}

/// What the user asks for: a mute, which replaces the one there may be, or its end. The page sends
/// `{ "for": minutes }`, `"hide"` or `"end"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mute {
    For(#[serde(deserialize_with = "minutes")] Duration),
    /// Until the user ends it, and without the creature.
    Hide,
    End,
}

fn minutes<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Duration, D::Error> {
    u8::deserialize(from).map(|minutes| Duration::from_secs(u64::from(minutes) * 60))
}

/// The mute that is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Muted {
    Until(Instant),
    Hidden,
}

/// How a move of the overlay went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Done,
    /// The creature had been picked up meanwhile, so nothing was moved.
    Held,
    /// The overlay does not cover the screen exactly.
    Failed,
}

/// The agent process of a session and the window it runs in.
#[derive(Default)]
struct Terminal {
    pid: u32,
    /// Creation time of the process, or `NEVER`. `None` as long as Windows would not tell.
    created: Option<u64>,
    window: Option<isize>,
    /// Where Warp shows it, if it said so. Only in memory.
    pane: Option<Pane>,
    /// The user has been told to look for its tab, and knows by now that it is not opened.
    told: bool,
    /// The foreground window when the last prompt was submitted, or 0.
    front: isize,
    /// When the last lookup was asked for.
    asked: Option<Instant>,
    /// Numbers of the first and the newest lookup for this process.
    first: u64,
    newest: u64,
    /// The newest lookup is not answered yet, so `window` may be out of date.
    pending: bool,
    /// The process has ended, and what it finished is still to be told.
    gone: bool,
}

/// Stands for the creation time of a process that had ended by the time its event was handled.
/// Whatever runs under its id later was made at another time.
const NEVER: u64 = 0;

impl Terminal {
    /// Whether the process has ended.
    fn ended(&mut self, desktop: &impl Desktop) -> bool {
        match desktop.life(self.pid) {
            Life::Gone => true,
            // One that Windows would not tell of at first is known from here on.
            Life::Running(created) => *self.created.get_or_insert(created) != created,
            Life::Unknown => self.window.is_some_and(|w| !desktop.alive(w)),
        }
    }

    fn asked_within(&self, time: Duration, now: Instant) -> bool {
        self.asked.is_some_and(|asked| now.saturating_duration_since(asked) < time)
    }

    /// Whether an alert raised at `since` should wait for the lookup. Older alerts are already
    /// shown and must not blink.
    fn holds(&self, since: Instant, now: Instant) -> bool {
        self.pending && self.asked_within(HOLD, now) && self.asked.is_some_and(|a| since >= a)
    }
}

/// The monitor of that name, or the primary one.
fn home_screen<'a>(screens: &'a [Screen], name: Option<&str>) -> Option<&'a Screen> {
    screens.iter().find(|screen| Some(screen.name.as_str()) == name).or(screens.first())
}

/// The way to another monitor that the page asked for.
struct Crossing {
    /// Name of the monitor.
    to: String,
    /// The overlay has been told to go there.
    ordered: bool,
}

pub struct Engine<D: Desktop> {
    desktop: D,
    state: State,
    terminals: HashMap<String, Terminal>,
    /// Those of the sessions that the state has forgotten, only to notice the end of the process.
    forgotten: HashMap<String, Terminal>,
    /// Counts lookups.
    lookups: u64,
    view: View,
    pauses: Pauses,
    way_back: Option<WayBack>,
    /// The session the last click leads to, until `goal` is asked for it.
    goal: Option<Goal>,
    /// The window in front, and since when.
    front: (isize, Instant),
    /// Whether an unanswered request pauses the video.
    pause: bool,
    /// Whether an alert lingers at its bubble while the user is not absorbed.
    linger: bool,
    /// The running question whether a video plays, and when the last one was started.
    asking: Option<Receiver<Option<bool>>>,
    asked: Option<Instant>,
    /// The last answer, if it is still of use.
    playing: Option<bool>,
    /// While it is on, no alert is shown.
    muted: Option<Muted>,
    /// When the running demo started, and its alert number.
    demo: Option<(Instant, u64)>,
    demos: u64,
    /// The stage and alert on screen, which may be the demo's.
    raised: (Stage, u64),
    sent: Option<Payload>,
    /// The page is still to say which tab to look for, until then.
    looking: Option<(Goal, Instant)>,
    ready: bool,
    fullscreen: Option<bool>,
    changing_since: Option<Instant>,
    /// Where the overlay is.
    placed: Option<Screen>,
    /// Where it was told to go, until `moved` says how that went.
    moving: Option<Screen>,
    /// Moves that failed in a row.
    misses: u32,
    /// Name of the monitor the overlay is wanted on; `None` for the home screen.
    target: Option<String>,
    /// Name of the home screen; `None` for the primary, which also stands in while it is unplugged.
    home: Option<String>,
    /// The monitor the page takes the creature to, until the overlay is there or cannot be.
    crossing: Option<Crossing>,
    /// The running search for the video's monitor.
    finding: Option<Receiver<Option<Screen>>>,
    /// When an alert started that the page has not heard of yet.
    preparing: Option<Instant>,
    /// The running check of the microphone, and when the last one was started.
    listening: Option<Receiver<bool>>,
    listened: Option<Instant>,
    microphone: bool,
    /// Whether the session was last said to be locked. That comes a little late.
    lock: bool,
    /// Since when it is, or the user is away for another reason.
    locked: Option<Instant>,
    /// The creature is being held.
    held: bool,
    /// When it was last let go, as the grip tells it.
    let_go: Option<Instant>,
    /// The alert on screen when it was last let go, if any: a throw may take that one along.
    thrown: Option<u64>,
    calm_since: Option<Instant>,
    /// The running agents, with their creation times. An idle one is only known from here.
    agents: HashMap<u32, Option<u64>>,
    /// Whether there ever was one. Without it the user opened the app for its own sake.
    needed: bool,
    /// Since when nobody has needed the app.
    deserted: Option<Instant>,
    pub meeting: Meeting,
    absence: Absence,
    summary: Summary,
    returns: u32,
}

impl<D: Desktop> Engine<D> {
    pub fn new(desktop: D) -> Self {
        let state = State::new();
        let now = Instant::now();
        let view = state.view(now);
        // If it starts out on another one, the first tick puts that right.
        let placed = desktop.screens().into_iter().next();
        Self {
            placed,
            moving: None,
            misses: 0,
            target: None,
            home: None,
            crossing: None,
            finding: None,
            preparing: None,
            listening: None,
            listened: None,
            microphone: false,
            lock: false,
            locked: None,
            held: false,
            let_go: None,
            thrown: None,
            calm_since: None,
            agents: HashMap::new(),
            needed: false,
            deserted: None,
            meeting: Meeting::default(),
            absence: Absence::default(),
            summary: Summary::default(),
            returns: 0,
            desktop,
            state,
            terminals: HashMap::new(),
            forgotten: HashMap::new(),
            lookups: 0,
            pauses: Pauses::default(),
            way_back: None,
            goal: None,
            front: (0, now),
            raised: (view.stage, view.alert),
            view,
            pause: true,
            linger: true,
            asking: None,
            asked: None,
            playing: None,
            muted: None,
            demo: None,
            demos: 0,
            sent: None,
            looking: None,
            ready: false,
            fullscreen: None,
            changing_since: None,
        }
    }

    /// The app stays for as long as this process runs.
    pub fn agent(&mut self, pid: u32) {
        self.needed = true;
        match self.desktop.life(pid) {
            Life::Running(created) => drop(self.agents.insert(pid, Some(created))),
            Life::Unknown => drop(self.agents.entry(pid).or_default()),
            Life::Gone => {}
        }
    }

    /// Whether the last agent has ended and nothing is left to tell. Asked again and again. While the
    /// creature is hidden nothing is told, so the ends of dead sessions do not keep the app.
    pub fn deserted(&mut self, now: Instant) -> bool {
        let Self { desktop, agents, .. } = self;
        agents.retain(|pid, known| match desktop.life(*pid) {
            Life::Gone => false,
            // One that Windows would not tell of at first is known from here on.
            Life::Running(created) => *known.get_or_insert(created) == created,
            Life::Unknown => true,
        });
        let hidden = self.hidden();
        let told = self.terminals.values().all(|terminal| hidden && terminal.gone);
        if !self.needed || !self.agents.is_empty() || !told || self.demo.is_some() {
            self.deserted = None;
            return false;
        }
        now.saturating_duration_since(*self.deserted.get_or_insert(now)) >= DESERTED
    }

    /// Whether the app can go and come back without spoiling anything: no session is at work, and no
    /// alert is up or coming, not even one held back by the mute or snoozed, which would not survive
    /// that. Nor is the first hint up, the creature held, the demo running, the video paused, or the app
    /// about to end anyway.
    pub fn idle(&self) -> bool {
        self.state.quiet()
            && !self.state.at_work()
            && self.view.stage == Stage::Calm
            && self.demo.is_none()
            && !self.meeting.up()
            && !self.held
            && !self.muted()
            && !self.pauses.paused
            && self.deserted.is_none()
    }

    /// Returns the session and process whose window should be looked up.
    pub fn event(&mut self, event: Event, pid: Option<u32>, now: Instant) -> Option<(String, u32)> {
        if let Some(pid) = pid {
            self.agent(pid);
        }
        if event.kind == Kind::Opened {
            self.state.apply(event, now);
            return None;
        }
        self.meeting.heard();
        // It may come late, and tells nothing about the window.
        if matches!(event.kind, Kind::Tool { .. }) {
            self.state.apply(event, now);
            return None;
        }
        let session = event.session.clone();
        let closed = event.kind == Kind::Closed;
        let submitted = self.state.begins_turn(&event);
        self.state.apply_from(pid, event, now);
        if closed {
            self.terminals.remove(&session);
            return None;
        }
        // Some events leave no session behind.
        if !self.state.knows(&session) {
            return None;
        }
        let pid = pid?;
        let created = match self.desktop.life(pid) {
            Life::Running(created) => Some(created),
            Life::Gone => Some(NEVER),
            Life::Unknown => None,
        };
        let terminal = self.terminals.entry(session.clone()).or_default();
        let other = |known| created.is_some_and(|created| created != NEVER && created != known);
        if terminal.pid != pid || terminal.created.is_some_and(other) {
            // Resumed before that was seen. The bell went with the old process.
            if terminal.gone {
                self.state.reset_bell(&session);
            }
            *terminal = Terminal { pid, created, first: self.lookups + 1, ..Terminal::default() };
        }
        terminal.created = terminal.created.or(created);
        if submitted {
            terminal.front = self.desktop.foreground();
        }
        let recent = terminal.asked_within(RETRY, now);
        let needed = match terminal.window {
            // The prompt was typed into the session's window, so this corrects a wrong guess.
            _ if submitted => true,
            _ if terminal.pending && recent => false,
            Some(window) => !self.desktop.alive(window),
            None => !recent,
        };
        if !needed {
            return None;
        }
        self.lookups += 1;
        terminal.newest = self.lookups;
        terminal.pending = true;
        terminal.asked = Some(now);
        Some((session, pid))
    }

    /// Where Warp shows the session, as an event of that process said.
    pub fn pane(&mut self, session: &str, pid: u32, pane: Pane) {
        if let Some(terminal) = self.terminals.get_mut(session).filter(|t| t.pid == pid) {
            terminal.pane = Some(pane);
        }
    }

    /// The windows a lookup should choose first, if they belong to the session's process.
    pub fn preferred(&self, session: &str) -> [isize; 2] {
        self.terminals.get(session).map_or([0; 2], |t| [t.front, t.window.unwrap_or(0)])
    }

    /// The number of the newest lookup for the session, to be given back with its answer.
    pub fn lookup(&self, session: &str) -> u64 {
        self.terminals.get(session).map_or(0, |t| t.newest)
    }

    /// The answer to a lookup. A late one is still useful, but the newest is yet to come.
    pub fn window(&mut self, session: &str, lookup: u64, window: Option<isize>) {
        if let Some(terminal) = self.terminals.get_mut(session).filter(|t| lookup >= t.first) {
            if lookup == terminal.newest {
                terminal.pending = false;
            }
            let keep = window.is_none() && terminal.window.is_some_and(|w| self.desktop.alive(w));
            if !keep {
                terminal.window = window;
            }
        }
    }

    /// There was no room for this lookup, so nothing waits for its answer. The next event asks again.
    pub fn unasked(&mut self, session: &str, lookup: u64) {
        if let Some(terminal) = self.terminals.get_mut(session).filter(|t| t.newest == lookup) {
            (terminal.pending, terminal.asked) = (false, None);
        }
    }

    /// Drops sessions whose process ended without a `SessionEnd`: nobody can answer them. What
    /// they finished is still worth telling, unless their window was closed too.
    fn drop_dead(&mut self) {
        let Self { desktop, state, terminals, forgotten, .. } = self;
        forgotten.retain(|session, terminal| {
            // Heard of again, or closed.
            if !state.forgot(session) {
                return false;
            }
            let gone = terminal.ended(desktop);
            if gone {
                state.remove(session);
            }
            !gone
        });
        terminals.retain(|session, terminal| {
            let window = terminal.window.is_some_and(|w| desktop.alive(w));
            let gone = terminal.ended(desktop);
            let closed = terminal.window.is_some() && !window && !terminal.pending;
            let keep = !gone || (!closed && state.untold(session));
            if !keep {
                state.remove(session);
            } else if gone {
                state.end_helpers(session);
            }
            terminal.gone = gone;
            keep
        });
    }

    pub fn ready(&mut self) {
        self.ready = true;
        self.sent = None;
    }

    /// Also in the middle of an alert: the next tick acts on it.
    pub fn settings(&mut self, settings: &Settings) {
        self.pause = settings.pause;
        self.linger = settings.linger;
        self.home = settings.screen.clone();
        self.state.patience = settings.patience;
    }

    /// Keeps every alert to itself, from now. At the end what is still unseen is told anew.
    pub fn mute(&mut self, mute: Mute, now: Instant) {
        match mute {
            Mute::For(time) => self.muted = Some(Muted::Until(now + time)),
            Mute::Hide => {
                self.muted = Some(Muted::Hidden);
                self.demo = None;
            }
            Mute::End => {
                if self.muted.take().is_some() {
                    self.state.restart_alerts(now);
                }
            }
        }
    }

    pub fn muted(&self) -> bool {
        self.muted.is_some()
    }

    /// Whether the user has hidden the creature.
    pub fn hidden(&self) -> bool {
        self.muted == Some(Muted::Hidden)
    }

    /// While the session is locked no stage advances, no video is paused and nothing sounds. Nor does
    /// a paused video go on only because time passes.
    pub fn lock(&mut self, on: bool, now: Instant) {
        self.lock = on;
        if on {
            self.absence.lock(now);
        }
        self.follow_lock(now);
    }

    /// Stops every clock that waits for the user, or lets them go on. The desktop shows a lock at
    /// once, before we are told of it.
    fn follow_lock(&mut self, now: Instant) {
        let on = self.lock || self.desktop.away();
        if on {
            self.locked.get_or_insert(now);
        } else if let Some(from) = self.locked.take() {
            let pauses = self.pauses.list.iter_mut().map(|pause| &mut pause.since);
            let way = self.way_back.iter_mut().map(|way| &mut way.since);
            for since in pauses.chain(way).chain([&mut self.front.1]) {
                *since += now.saturating_duration_since((*since).max(from));
            }
        }
        self.state.freeze(on, now);
    }

    pub fn held(&mut self, on: bool) {
        // Let go, it stays where it is until its new home is saved. An alert about to be shown still
        // goes to its own screen.
        if self.held && !on && self.preparing.is_none() {
            self.target = self.placed.as_ref().map(|screen| screen.name.clone());
            self.calm_since = None;
            let (stage, alert) = self.raised;
            self.thrown = (stage != Stage::Calm).then_some(alert);
        }
        self.held = on;
    }

    /// The same with the time it was last let go: it may have been picked up and thrown since the
    /// last tick.
    pub fn hand(&mut self, held: bool, let_go: Option<Instant>) {
        if std::mem::replace(&mut self.let_go, let_go) != let_go {
            self.held(true);
        }
        self.held(held);
    }

    /// Takes the creature to the monitor, also in the hand. Nothing happens if there is none of that
    /// name, or if it is in flight and an alert is up that came after the throw: that keeps the screen
    /// it picked. It goes back home unless its new home is saved in time.
    pub fn cross(&mut self, name: &str, now: Instant) {
        let (stage, alert) = self.raised;
        let alerted = stage != Stage::Calm && self.thrown != Some(alert);
        let refused = !self.held && (alerted || self.preparing.is_some());
        if refused || !self.desktop.screens().iter().any(|screen| screen.name == name) {
            return;
        }
        self.calm_since = Some(now);
        // The page may ask again before it hears of the move.
        if self.crossing.as_ref().is_none_or(|crossing| crossing.to != name) {
            self.finding = None;
            self.crossing = Some(Crossing { to: name.into(), ordered: false });
        }
    }

    /// How soon the next tick is due.
    pub fn wait(&self) -> Duration {
        if self.preparing.is_some() {
            PICK_POLL
        } else {
            TICK
        }
    }

    /// Does what a click on the shown alert does. Without an alert it returns the window the user was
    /// taken away from by the last one. Nothing for an alert the page has not heard of.
    pub fn shortcut(&mut self, now: Instant) -> Option<isize> {
        // It may have been answered since the last tick.
        let shown = self.view.session.clone().filter(|session| {
            self.view.stage != Stage::Calm && self.state.alerting(session)
        });
        let Some(session) = shown else { return self.go_back(now) };
        if self.muted() || !self.ready || self.preparing.is_some() {
            return None;
        }
        self.clicked(&session, now)
    }

    /// Whether the way back still leads to the window it was remembered for.
    fn leads(&self, way: &WayBack, now: Instant) -> bool {
        now.saturating_duration_since(way.since) < WAY_BACK
            && self.desktop.returnable(way.window) == Some(way.pid)
    }

    /// Uses the way back up.
    fn go_back(&mut self, now: Instant) -> Option<isize> {
        let way = self.way_back.take().filter(|way| self.leads(way, now))?;
        self.pauses.back(&self.state, |_| true);
        self.looking = None;
        Some(way.window)
    }

    /// Remembers the window in front before the user is taken to `to`.
    fn remember(&mut self, to: isize, now: Instant) {
        let front = self.desktop.foreground();
        let way = self.way_back.take().filter(|way| self.leads(way, now));
        // On from one session to the next, the way back still leads to where it began. The window of
        // the last one may not be in front yet, so it can be any of them.
        if let Some(mut way) = way.filter(|way| way.to.contains(&front) && way.window != to) {
            way.to.push(to);
            self.way_back = Some(WayBack { since: now, left: true, ..way });
        } else if front != to {
            let pid = self.desktop.returnable(front);
            self.way_back =
                pid.map(|pid| WayBack { window: front, pid, since: now, to: vec![to], left: false });
        }
    }

    /// Notices when the user goes back without us: to the window that is remembered, or if there is
    /// none, away from that of the session. `focused`: the sessions whose window is in front.
    fn follow_back(&mut self, front: isize, focused: &[String], now: Instant) {
        if self.front.0 != front {
            self.front = (front, now);
        }
        for pause in &mut self.pauses.list {
            pause.visited |= focused.contains(&pause.session);
        }
        self.way_back = self.way_back.take().filter(|way| self.leads(way, now));
        if let Some(way) = &mut self.way_back {
            way.left |= front != 0 && front != way.window;
            // Or never got away, if Windows refused.
            let stayed = now.saturating_duration_since(way.since) >= LEAVE;
            if front == way.window && (way.left || stayed) {
                self.pauses.back(&self.state, |p| way.covers(p));
                self.way_back = None;
            }
        }
        let stays = now.saturating_duration_since(self.front.1) >= LEAVE;
        if !self.pauses.list.is_empty() && stays && self.desktop.returnable(front).is_some() {
            let Self { state, pauses, way_back, .. } = self;
            pauses.back(state, |p| {
                let remembered = way_back.as_ref().is_some_and(|way| way.covers(p));
                p.visited && !remembered && !focused.contains(&p.session)
            });
        }
    }

    /// Pauses the video for the shown request, and lets it go on once every request that paused it is
    /// answered.
    fn follow_video(&mut self, next: &View, now: Instant) -> Option<Action> {
        // Then nothing is paused, whatever was before. What had its time does not get it again.
        if !self.pause || self.muted() {
            self.pauses.list.retain(|p| p.over);
        }
        let Self { state, pauses, .. } = self;
        pauses.list.retain(|p| state.wait(&p.session) == Some(p.wait));
        let mut new = false;
        // Nothing new is paused while locked; what already is stays so.
        if self.locked.is_none() {
            pauses.expire(now);
            let wait = next.session.as_ref().and_then(|session| state.wait(session));
            if let Some(wait) = wait.filter(|_| self.pause && self::pauses(next)) {
                new = pauses.add(next, wait, now);
            }
        }
        pauses.action(new)
    }

    /// The answer to the `screen` of a tick.
    pub fn moved(&mut self, screen: Screen, how: Move) {
        let newest = self.moving.as_ref() == Some(&screen);
        if newest {
            self.moving = None;
        }
        if how != Move::Held {
            self.placed = Some(screen);
        }
        // After a newer order this one only tells where the overlay is meanwhile.
        if !newest {
            return;
        }
        match how {
            Move::Done => self.misses = 0,
            Move::Failed => self.misses += 1,
            // An alert that starts or shows in the hand stays where the hand kept it.
            Move::Held if self.view.stage != Stage::Calm => {
                self.finding = None;
                self.stay();
            }
            Move::Held => {}
        }
    }

    /// Wants the overlay on the monitor it is on, or on its way to.
    fn stay(&mut self) {
        if let Some(screen) = self.moving.as_ref().or(self.placed.as_ref()) {
            self.target = Some(screen.name.clone());
        }
    }

    /// Follows the microphone and picks the overlay's monitor. Returns the one to move to. While the
    /// creature is held or an alert waits to be shown, that is only the one it crosses to.
    fn surroundings(&mut self, starting: bool, demoing: bool, now: Instant) -> Option<Screen> {
        if self.view.stage == Stage::Calm {
            self.finding = None;
            // Nobody saw that alert, so nothing goes where it would have been.
            if self.preparing.take().is_some() {
                self.stay();
            }
            (self.listening, self.listened) = (None, None);
            self.microphone = false;
            if demoing {
                self.calm_since = None;
                // It starts at home, and like an alert stays where the hand takes it.
                if self.demo.is_some_and(|(_, alert)| alert != self.raised.1) {
                    self.target = None;
                }
            } else {
                let since = *self.calm_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= RETURN {
                    self.target = None;
                }
            }
        } else {
            self.calm_since = None;
            if starting {
                self.preparing = Some(now);
                (self.listening, self.listened) = (None, None);
                self.finding = (!self.held).then(|| self.desktop.video_screen());
                if self.held {
                    self.stay();
                } else {
                    self.crossing = None; // the alert picks the screen
                }
            }
            let due = self.listened.map_or(true, |at| now.saturating_duration_since(at) >= LISTEN);
            if self.listening.is_none() && due {
                self.listening = Some(self.desktop.microphone());
                self.listened = Some(now);
            }
        }
        if let Some(answer) = self.listening.as_ref().map(Receiver::try_recv) {
            if answer != Err(TryRecvError::Empty) {
                self.microphone = answer.unwrap_or(false);
                self.listening = None;
            }
        }
        if let Some(answer) = self.finding.as_ref().map(Receiver::try_recv) {
            if answer != Err(TryRecvError::Empty) {
                self.target = answer.ok().flatten().map(|screen| screen.name);
                self.finding = None;
            }
        }
        if let Some(since) = self.preparing {
            let late = now.saturating_duration_since(since) >= PICK;
            if late && self.finding.take().is_some() {
                self.target = None;
            }
            if late || (self.finding.is_none() && self.listening.is_none()) {
                self.preparing = None;
                // Picked up meanwhile: the alert shows here, and does not move once let go.
                if self.held {
                    self.stay();
                }
            }
        }
        let screens = self.desktop.screens();
        // Windows may name none while it rearranges them. That says nothing about where to go.
        if screens.is_empty() {
            return None;
        }
        // It outranks all of the above, and goes ahead in the hand too.
        self.crossing = self.crossing.take().filter(|c| screens.iter().any(|s| s.name == c.to));
        if let Some(crossing) = &self.crossing {
            self.target = Some(crossing.to.clone());
        } else if self.held || self.preparing.is_some() {
            return None;
        }
        let target = screens.iter().find(|s| Some(&s.name) == self.target.as_ref());
        if target.is_none() {
            self.target = None;
        }
        let wanted = target.or_else(|| home_screen(&screens, self.home.as_deref()))?;
        // While an alert is up its screen does not change, though its home may.
        if self.view.stage != Stage::Calm {
            self.target = Some(wanted.name.clone());
        }
        let there = self.placed.as_ref() == Some(wanted);
        let settled = match &self.moving {
            Some(moving) => moving == wanted,
            // Another scale, for one, resizes the overlay where it is.
            None => there && (self.misses >= TRIES || self.desktop.covers(wanted)),
        };
        // A crossing is ordered in any case: the hand may refuse the same move made before it.
        let asked = self.crossing.as_ref().is_some_and(|crossing| !crossing.ordered);
        if settled && !asked {
            if self.moving.is_none() {
                self.crossing = None;
            }
            return None;
        }
        if !there {
            self.misses = 0;
        }
        if let Some(crossing) = &mut self.crossing {
            crossing.ordered = true;
        }
        self.moving = Some(wanted.clone());
        self.moving.clone()
    }

    /// Keeps up with whether a video plays.
    fn ask_playing(&mut self, now: Instant) {
        let waited = |asked: Option<Instant>| {
            asked.map_or(true, |at| now.saturating_duration_since(at) >= PLAYING)
        };
        if self.asking.is_none() && waited(self.asked) {
            self.asking = Some(self.desktop.playing());
            self.asked = Some(now);
        }
        if let Some(answer) = self.asking.as_ref().map(Receiver::try_recv) {
            if answer != Err(TryRecvError::Empty) || waited(self.asked) {
                // Not even asked, because the last call still runs: try again soon.
                if answer == Err(TryRecvError::Disconnected) {
                    self.asked = None;
                }
                self.playing = answer.ok().flatten();
                self.asking = None;
            }
        }
    }

    /// Lets alerts linger at their bubble while the user is not absorbed.
    fn linger(&mut self, now: Instant) {
        // Stage times stand still too.
        if self.locked.is_some() {
            return;
        }
        // Hidden alerts do not linger: they start over after the mute.
        if self.muted() || !self.linger || !self.state.may_linger() {
            (self.asking, self.asked, self.playing) = (None, None, None);
        } else {
            self.ask_playing(now);
        }
        if self.muted() {
            return;
        }
        let Self { desktop, state, terminals, linger, playing, .. } = self;
        let idle = if *playing == Some(false) { desktop.idle() } else { None };
        state.linger(now, idle, |session| {
            // While a lookup runs, the window may be a wrong guess.
            let terminal = terminals.get(session).filter(|t| *linger && !t.pending);
            terminal.and_then(|t| t.window).and_then(|w| desktop.in_view(w)) == Some(true)
        });
    }

    /// Shows every stage in a few seconds. A real alert or a click ends it.
    pub fn demo(&mut self, now: Instant) {
        self.demos += 1;
        self.demo = Some((now, DEMO_ALERTS + self.demos));
    }

    /// The sessions the card shows.
    pub fn list(&self, now: Instant) -> Vec<Row> {
        let rows = self.state.list(now).into_iter().map(|listed| {
            let window = self.terminals.get(&listed.session).and_then(|t| t.window);
            let window = window.is_some_and(|window| self.desktop.alive(window));
            let cause = self.state.cause(&listed.session);
            let running = self.state.running(&listed.session, now);
            Row { listed, window, running, cause }
        });
        rows.collect()
    }

    /// Silences the clicked session and returns the window to bring forward. The view may have
    /// moved on since the page drew it. While muted or snoozed the alert is hidden, so only going to
    /// its window counts as seeing it.
    pub fn clicked(&mut self, session: &str, now: Instant) -> Option<isize> {
        self.demo = None;
        self.looking = None;
        let window = self.terminals.get(session).and_then(|t| t.window);
        let window = window.filter(|window| self.desktop.alive(*window));
        let snoozed = self.state.snoozed(session);
        match window {
            Some(window) if snoozed || self.state.alerting(session) => self.remember(window, now),
            Some(_) => {}
            // Only silenced: the user is not taken to where an answer could be given.
            None => self.pauses.list.retain(|p| p.session != session),
        }
        let hidden = snoozed || self.muted();
        if !hidden || window.is_some() {
            self.state.seen(session);
        }
        let terminal = self.terminals.get(session).filter(|_| window.is_some());
        self.goal = terminal.map(|t| Goal {
            session: session.into(),
            pid: t.pid,
            created: t.created,
            pane: t.pane.clone(),
        });
        window
    }

    /// The session that the window belongs to which `clicked` or `shortcut` has just returned. `None`
    /// for the way back.
    pub fn goal(&mut self) -> Option<Goal> {
        self.goal.take()
    }

    /// The terminal the goal was made for, unless the session went on in another process.
    fn reached(&mut self, goal: &Goal) -> Option<&mut Terminal> {
        let same = |t: &&mut Terminal| t.pid == goal.pid && t.created == goal.created;
        self.terminals.get_mut(&goal.session).filter(same)
    }

    /// The tab of the session turned out to be in the window `found`, and not in `guess`, which
    /// `clicked` or `shortcut` returned. Not to be called after a newer choice.
    pub fn found(&mut self, goal: &Goal, guess: isize, found: isize) {
        if guess == found || !self.desktop.alive(found) {
            return;
        }
        let Some(terminal) = self.reached(goal) else { return };
        terminal.window = Some(found);
        // The user was taken there, unless that is where the way back leads.
        if let Some(way) = self.way_back.as_mut().filter(|way| way.to.last() == Some(&guess)) {
            if way.window == found {
                self.way_back = None;
            } else {
                way.to.push(found);
            }
        }
    }

    /// The window of the session came forward, but perhaps not its tab. A tick soon says so, as soon as
    /// the page can. Not to be called after a newer choice.
    pub fn look(&mut self, goal: Goal, now: Instant) {
        self.looking = Some((goal, now + LOOK_WITHIN));
    }

    /// What to say about that tab. Once for each process.
    fn look_for(&mut self, now: Instant) -> Option<String> {
        let (goal, _) = self.looking.take().filter(|(_, until)| now < *until)?;
        let row = self.state.list(now).into_iter().find(|row| row.session == goal.session)?;
        if std::mem::replace(&mut self.reached(&goal)?.told, true) {
            return None;
        }
        Some(match absence::short(&row.project) {
            name if name.is_empty() => "Oturumun sekmesine bak".into(),
            name => format!("{name} sekmesine bak"),
        })
    }

    /// The bell of the session was clicked. Whatever its next level is, the video no longer stays
    /// paused for what this session has asked so far.
    pub fn bell(&mut self, session: &str, now: Instant) {
        self.state.bell(session, now);
        self.pauses.list.retain(|p| p.session != session);
    }

    /// The user puts the alert of that `cause` off for a while, and the video no longer stays paused for
    /// it. Nothing happens if it is not up any more: the page may have drawn it before the answer. The
    /// demo does not come back, so it only ends.
    pub fn snooze(&mut self, session: &str, cause: u64, now: Instant) {
        if session == DEMO_SESSION {
            self.demo = self.demo.filter(|(_, alert)| *alert != cause);
        } else if self.state.alerting(session) && self.state.cause(session) == cause {
            self.state.snooze(session, now);
            self.pauses.list.retain(|p| p.session != session);
        }
    }

    /// The summary was clicked, or the card is open, which tells more.
    pub fn summarized(&mut self) {
        self.summary.read();
    }

    /// Gives the summary of what came up while the user was away, and counts the returns to nothing
    /// new. `alert`: one is on screen and can lend its balloon. `calm`: there is none, and the
    /// creature can be seen. What a mute or a lock cuts off is not made up for.
    fn greet(&mut self, alert: bool, calm: bool, now: Instant) -> Option<String> {
        let locked = self.locked.is_some();
        let back = self.absence.tick(self.desktop.idle(), locked, now);
        if self.muted() || locked {
            self.summary.end();
            return None;
        }
        let news = self.state.news(now);
        if let Some(away) = back {
            self.summary.offer(&news);
            if news.is_empty() && calm && away >= AWAY {
                self.returns += 1;
            }
        }
        self.summary.tick(&news, alert, now)
    }

    fn settled_fullscreen(&mut self, now: Instant) -> bool {
        let raw = self.desktop.fullscreen();
        let settled = *self.fullscreen.get_or_insert(raw);
        if raw == settled {
            self.changing_since = None;
        } else if now.duration_since(*self.changing_since.get_or_insert(now)) >= STABLE {
            self.fullscreen = Some(raw);
            self.changing_since = None;
            return raw;
        }
        settled
    }

    pub fn tick(&mut self, now: Instant) -> Tick {
        // In this order: what was in front before a lock is still true.
        let front = self.desktop.foreground();
        self.follow_lock(now);
        if matches!(self.muted, Some(Muted::Until(until)) if now >= until) {
            self.mute(Mute::End, now);
        }
        self.drop_dead();
        self.state.tick(now);
        self.state.settle(now);
        self.state.remind(now);
        // The end of a process is noticed by its terminal.
        self.state.drop_silent(now, |session| self.terminals.contains_key(session));
        let Self { state, terminals, forgotten, .. } = self;
        terminals.retain(|session, terminal| {
            let keep = state.remembers(session);
            if !keep && state.forgot(session) {
                forgotten.insert(session.clone(), std::mem::take(terminal));
            }
            keep
        });
        let mut focused = Vec::new();
        for (session, terminal) in &self.terminals {
            // A dead handle never equals the foreground window. While a lookup runs, the window may
            // be a wrong guess, and that must not silence anything.
            if front != 0 && terminal.window == Some(front) && !terminal.pending {
                focused.push(session.clone());
            }
        }
        // Every alert living in the focused window counts as seen, not only the shown one.
        for session in &focused {
            self.state.seen(session);
        }
        self.linger(now);
        // While muted every alert is held back.
        let muted = self.muted();
        let next = self.state.view_holding(now, |session, since| {
            muted || self.terminals.get(session).is_some_and(|t| t.holds(since, now))
        });
        let in_front = next.session.as_ref().is_some_and(|s| focused.contains(s));
        if self.locked.is_none() {
            self.follow_back(front, &focused, now);
        }
        let video = actions(self.follow_video(&next, now), &next, in_front);
        // The demo is only for the eyes: everything above follows the real alerts.
        let running = self.demo.filter(|_| next.stage == Stage::Calm);
        let demo = running.and_then(|(start, alert)| {
            demo_view(now.saturating_duration_since(start), alert)
        });
        if demo.is_none() {
            self.demo = None;
        }
        let starting = self.view.stage == Stage::Calm && next.stage != Stage::Calm;
        let demoing = demo.is_some();
        self.view = next;
        let screen = self.surroundings(starting, demoing, now);
        let carried = screen.is_some() && self.crossing.is_some();
        let on_screen = demo.unwrap_or_else(|| self.view.clone());
        let raised = (on_screen.stage, on_screen.alert);
        // An alert is raised when it is shown, on the screen it is shown on.
        let raise =
            self.preparing.is_none() && on_screen.stage != Stage::Calm && self.raised != raised;
        if self.preparing.is_none() {
            self.raised = raised;
        }
        let fullscreen = self.settled_fullscreen(now);
        let helpers = self.state.helpers(now);
        let hidden = self.hidden();
        let visible = visible(&on_screen, fullscreen || hidden);
        let quiet = self.microphone || self.locked.is_some();
        let calm = on_screen.stage == Stage::Calm;
        let clear = self.ready && visible && calm && !self.muted() && self.locked.is_none();
        let hint = self.meeting.tick(self.view.stage != Stage::Calm, clear, now);
        let working = on_screen.session.as_deref().filter(|_| on_screen.mood == Mood::Work);
        let job = working.and_then(|session| self.state.job(session, now));
        let worked = on_screen.session.as_deref().filter(|_| self.locked.is_none());
        let worked = worked.and_then(|session| self.state.worked(session));
        let alert = self.ready && visible && !calm && !demoing && self.preparing.is_none();
        let unhinted = hint.is_none();
        let summary = self.greet(alert, clear && unhinted, now);
        let returns = self.returns;
        let payload = Payload {
            visible, view: on_screen, helpers, quiet, muted, hidden, job, hint, worked, summary, returns,
        };
        let news = self.ready && self.preparing.is_none() && self.sent.as_ref() != Some(&payload);
        let payload = news.then(|| {
            self.sent = Some(payload.clone());
            payload
        });
        // What the page has heard by now lets it speak. After a click the overlay may still count as
        // hidden, until the end of a fullscreen video has settled.
        let speaks = clear && unhinted && !demoing && self.preparing.is_none();
        let look = if speaks { self.look_for(now) } else { None };
        Tick { video, payload, raise, screen, carried, met: self.meeting.news(), look }
    }
}

pub enum Video {
    Pause,
    Resume,
    /// Resume, report back and end.
    Stop(Sender<()>),
}

/// One thread runs the media calls in order, so a late pause is always followed by its resume.
pub fn video_worker<P: Player>(player: impl FnOnce() -> P + Send + 'static) -> Sender<Video> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut media = Media::new(player());
        loop {
            let command = if media.holding() {
                let close = media.settling(Instant::now());
                rx.recv_timeout(if close { WATCH_CLOSELY } else { WATCH })
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match command {
                Ok(Video::Pause) => media.pause_all(),
                Ok(Video::Resume) => media.resume(),
                Ok(Video::Stop(done)) => {
                    media.resume();
                    let _ = done.send(());
                    return;
                }
                Err(RecvTimeoutError::Timeout) => media.watch(Instant::now()),
                Err(RecvTimeoutError::Disconnected) => {
                    media.resume();
                    return;
                }
            }
        }
    });
    tx
}

fn stop_video(video: &Sender<Video>) {
    let (done, wait) = mpsc::channel();
    if video.send(Video::Stop(done)).is_ok() {
        let _ = wait.recv_timeout(Duration::from_secs(3));
    }
}

/// The mascot's rectangle in physical pixels.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Why the app let go of the creature before the page did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Released,
    Cancelled,
}

struct Hold {
    since: Instant,
    /// The button has been seen down.
    down: bool,
}

/// Where the overlay takes the mouse.
#[derive(Default)]
struct Grip {
    rect: Option<Rect>,
    /// The open card or menu, if any.
    card: Option<Rect>,
    /// The balloon, if a click on it does something.
    balloon: Option<Rect>,
    /// While the creature is held, everywhere: the pointer may outrun it.
    hold: Option<Hold>,
    /// When it was last let go.
    let_go: Option<Instant>,
    /// Where the overlay's top left corner is on the desktop; `rect` is relative to it.
    origin: (i32, i32),
}

impl Grip {
    /// `None` when the creature hides or the page starts anew, which also ends a drag.
    fn set_rect(&mut self, rect: Option<Rect>) {
        if rect.is_none() {
            self.hold = None;
            self.card = None;
            self.balloon = None;
        }
        self.rect = rect;
    }

    /// There is neither card nor menu without the creature.
    fn set_card(&mut self, card: Option<Rect>) {
        self.card = card.filter(|_| self.rect.is_some());
    }

    /// Nor a balloon.
    fn set_balloon(&mut self, balloon: Option<Rect>) {
        self.balloon = balloon.filter(|_| self.rect.is_some());
    }

    /// The overlay is there now. On another monitor nothing hangs above the creature where it did: until
    /// the page has told where, clicks go through.
    fn moved(&mut self, origin: (i32, i32)) {
        if std::mem::replace(&mut self.origin, origin) != origin {
            self.card = None;
            self.balloon = None;
        }
    }

    fn hold(&mut self, on: bool, now: Instant) {
        if self.hold.is_some() {
            self.let_go = Some(now);
        }
        self.hold = (on && self.rect.is_some()).then_some(Hold { since: now, down: false });
    }

    /// Whether the user is at the creature, its card or its menu, or it is not back in its place since.
    fn busy(&self, now: Instant) -> bool {
        let landing = |let_go| now.saturating_duration_since(let_go) < LANDING;
        self.hold.is_some() || self.card.is_some() || self.let_go.is_some_and(landing)
    }

    fn catches(&self, x: i32, y: i32) -> bool {
        let (x, y) = (x - self.origin.0, y - self.origin.1);
        let on = |rect: Option<Rect>| rect.is_some_and(|rect| rect.contains(x, y));
        self.hold.is_some() || on(self.rect) || on(self.card) || on(self.balloon)
    }

    /// Ends the hold with the button or Esc, whatever the page does.
    fn poll(&mut self, button: bool, escape: bool, now: Instant) -> Option<Ending> {
        let hold = self.hold.as_mut()?;
        hold.down |= button;
        let lost = !button && (hold.down || now.saturating_duration_since(hold.since) >= UNSEEN);
        let ending = match (escape, lost) {
            (true, _) => Ending::Cancelled,
            (_, true) => Ending::Released,
            _ => return None,
        };
        self.hold(false, now);
        Some(ending)
    }
}

enum Message {
    Settings(Settings),
    Demo,
    Mute(Mute),
    /// With its place in the queue, which is free again once the event is dealt with.
    Event(Event, Option<u32>, Option<Pane>, OwnedSemaphorePermit),
    Window(String, u64, Option<isize>),
    Ready,
    Lack(Lack),
    /// Claude Code or agy is linked now.
    Linked,
    /// The hint was clicked.
    Met,
    Clicked(String),
    /// How it went with the tab of a session, whose window was thought to be this one, at that turn.
    Brought(Goal, isize, u64, Brought),
    /// The bell of that session was clicked on the card.
    Bell(String),
    /// The alert of that session with that cause was put off.
    Snooze(String, u64),
    /// The summary was read.
    Summarized,
    /// The card asks what to show.
    List(Sender<Vec<Row>>),
    /// Whether the app can be updated now.
    Idle(Sender<bool>),
    /// The same, and if so the engine ends at once. That it has shows by the sender being gone. Only
    /// an answer that was taken counts, so nobody can miss that it ended.
    Leave(SyncSender<bool>),
    Shortcut,
    Lock(bool),
    Moved(Screen, Move),
    /// The creature leaves for the monitor of that name.
    Cross(String),
    Shutdown(Sender<()>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Way {
    #[default]
    Free,
    /// An update is about to end the engine and the process, or to think better of it.
    Update,
    /// The app exits.
    Exit,
    /// The engine has ended.
    Gone,
}

/// Lets only one of them end the engine, the exit of the app or an update. Whoever ends the process
/// waits for the other, or it would cut that short.
#[derive(Default)]
struct Door {
    way: Mutex<Way>,
    moved: Condvar,
}

impl Door {
    fn set(&self, way: Way) {
        *self.way.lock().unwrap_or_else(PoisonError::into_inner) = way;
        self.moved.notify_all();
    }

    /// For an update, which then has to `set` how it went on. `false` if the app exits.
    fn update(&self) -> bool {
        let mut way = self.way.lock().unwrap_or_else(PoisonError::into_inner);
        let free = *way == Way::Free;
        if free {
            *way = Way::Update;
        }
        free
    }

    /// For the exit of the app. Waits for the other one, but not forever. `true` if there is none:
    /// then the caller has to end the engine and to `set` that it has.
    fn exit(&self, patience: Duration) -> bool {
        let way = self.way.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = |way: &mut Way| matches!(way, Way::Update | Way::Exit);
        let waited = self.moved.wait_timeout_while(way, patience, taken);
        let mut way = waited.unwrap_or_else(PoisonError::into_inner).0;
        let free = *way == Way::Free;
        if free {
            *way = Way::Exit;
        }
        free
    }
}

/// What the commands and the exit handler reach.
pub struct Link {
    engine: Sender<Message>,
    grip: Arc<Mutex<Grip>>,
    door: Door,
}

impl Link {
    pub fn ready(&self) {
        let _ = self.engine.send(Message::Ready);
    }

    pub fn settings(&self, settings: &Settings) {
        let _ = self.engine.send(Message::Settings(settings.clone()));
    }

    pub fn linked(&self) {
        let _ = self.engine.send(Message::Linked);
    }

    pub fn met(&self) {
        let _ = self.engine.send(Message::Met);
    }

    pub fn demo(&self) {
        let _ = self.engine.send(Message::Demo);
    }

    /// Whether nothing speaks against an update now. An engine that does not answer is not idle.
    pub fn idle(&self) -> bool {
        let (answer, answered) = mpsc::channel();
        let _ = self.engine.send(Message::Idle(answer));
        answered.recv_timeout(ANSWER_WAIT).unwrap_or(false)
    }

    /// From here on the exit of the app waits for the update, until `open_door` or `engine_gone`.
    /// `false` if the app exits already.
    pub fn close_door(&self) -> bool {
        self.door.update()
    }

    /// The update does not take place, and the engine still runs.
    pub fn open_door(&self) {
        self.door.set(Way::Free);
    }

    /// The engine has ended for an update that failed after all.
    pub fn engine_gone(&self) {
        self.door.set(Way::Gone);
    }

    /// Ends the engine if nothing speaks against an update at that very moment, and says whether it
    /// did. Until then it goes on as ever.
    pub fn leave(&self) -> bool {
        leave(&self.engine)
    }

    fn mute(&self, mute: Mute) {
        let _ = self.engine.send(Message::Mute(mute));
    }
}

fn leave(engine: &Sender<Message>) -> bool {
    // Without room for an answer that nobody waits for any more.
    let (answer, answered) = mpsc::sync_channel(0);
    let _ = engine.send(Message::Leave(answer));
    let left = answered.recv_timeout(ANSWER_WAIT).unwrap_or(false);
    if left {
        let _ = answered.recv_timeout(END_WAIT);
    }
    left
}

/// The engine's side of `leave`. `true`: it has to end now.
fn may_leave(answer: &SyncSender<bool>, idle: bool) -> bool {
    answer.send(idle).is_ok() && idle
}

#[tauri::command]
pub fn clicked(session: String, link: tauri::State<'_, Link>) {
    let _ = link.engine.send(Message::Clicked(session));
}

/// The bell of a row was clicked. The answer to a later `sessions` has the new level.
#[tauri::command]
pub fn bell(session: String, link: tauri::State<'_, Link>) {
    let _ = link.engine.send(Message::Bell(session));
}

/// The alert on screen was put off for three minutes. `session` and `cause` are those of the view that
/// shows it: nothing happens if that alert is not up any more.
#[tauri::command]
pub fn snooze(session: String, cause: u64, link: tauri::State<'_, Link>) {
    let _ = link.engine.send(Message::Snooze(session, cause));
}

/// The same as the rows of the tray. The page hears `muted` and `hidden` with the next view.
#[tauri::command]
pub fn mute(mute: Mute, link: tauri::State<'_, Link>) {
    link.mute(mute);
}

/// The summary was clicked, or the card is open.
#[tauri::command]
pub fn summarized(link: tauri::State<'_, Link>) {
    let _ = link.engine.send(Message::Summarized);
}

/// What the card shows; nothing if the engine does not answer.
#[tauri::command]
pub async fn sessions(link: tauri::State<'_, Link>) -> Result<Vec<Row>, ()> {
    let (answer, answered) = mpsc::channel();
    let _ = link.engine.send(Message::List(answer));
    let wait = tauri::async_runtime::spawn_blocking(move || answered.recv_timeout(ANSWER_WAIT));
    Ok(wait.await.ok().and_then(Result::ok).unwrap_or_default())
}

/// All that takes the mouse. What is left out does not.
#[tauri::command]
pub fn hitbox(
    rect: Option<Rect>,
    card: Option<Rect>,
    balloon: Option<Rect>,
    link: tauri::State<'_, Link>,
) {
    let mut grip = link.grip.lock().unwrap_or_else(PoisonError::into_inner);
    grip.set_rect(rect);
    grip.set_card(card);
    grip.set_balloon(balloon);
}

/// The same as the row of the tray.
#[tauri::command]
pub fn quit(app: AppHandle) {
    app.exit(0);
}

/// The creature was pressed, or let go.
#[tauri::command]
pub fn hold(on: bool, link: tauri::State<'_, Link>) {
    link.grip.lock().unwrap_or_else(PoisonError::into_inner).hold(on, Instant::now());
}

/// The creature leaves for the monitor of that name, in the hand or in flight. The page hears
/// `screen` once the overlay is there. It hears nothing if there is no such monitor, or if an alert
/// came up in flight: not even a `view` need follow, as that alert may be answered before it is shown.
#[tauri::command]
pub fn cross(screen: String, link: tauri::State<'_, Link>) {
    let _ = link.engine.send(Message::Cross(screen));
}

/// Resumes the paused video before the process ends.
pub fn shutdown(app: &AppHandle) {
    if let Some(hotkey) = app.try_state::<Hotkey>() {
        hotkey.stop();
    }
    let Some(link) = app.try_state::<Link>() else { return };
    if !link.door.exit(DOOR_WAIT) {
        return;
    }
    let (done, wait) = mpsc::channel();
    if link.engine.send(Message::Shutdown(done)).is_ok() {
        let _ = wait.recv_timeout(END_WAIT);
    }
    link.door.set(Way::Gone);
}

struct Lookup {
    session: String,
    pid: u32,
    number: u64,
    prefer: [isize; 2],
}

/// How many lookups may wait for the one that runs.
const LOOKUPS: usize = 64;

/// Walking the processes takes a while, so one thread does it for all sessions, in order.
fn lookup_worker(engine: Sender<Message>) -> SyncSender<Lookup> {
    let (tx, rx) = mpsc::sync_channel::<Lookup>(LOOKUPS);
    std::thread::spawn(move || {
        for Lookup { session, pid, number, prefer } in rx {
            let found = window::window_of(pid, &prefer);
            if engine.send(Message::Window(session, number, found)).is_err() {
                return;
            }
        }
    });
    tx
}

/// Tells the engine when the session is locked or unlocked.
fn lock_worker(engine: Sender<Message>) {
    std::thread::spawn(move || {
        let mut locked = false;
        loop {
            let now = surroundings::locked();
            if now != locked {
                locked = now;
                if engine.send(Message::Lock(locked)).is_err() {
                    return;
                }
            }
            std::thread::sleep(LOCK_POLL);
        }
    });
}

/// Finds out whether there is something to say at the first meeting, unless this version has.
fn look_for_links(app: AppHandle, engine: Sender<Message>) {
    std::thread::spawn(move || {
        if app.state::<Store>().get().met == Some(panel::version(&app)) {
            return;
        }
        let claude = install::settings_status().map(|health| health.hooks);
        if let Some(lack) = meeting::lack(claude, agy::status(agy::Part::Hooks)) {
            let _ = engine.send(Message::Lack(lack));
        }
    });
}

/// Remembers that this version has said it. The pages need not hear of that.
fn remember_meeting(app: AppHandle) {
    std::thread::spawn(move || {
        let version = panel::version(&app);
        let saved = app.state::<Store>().change(|settings| settings.met = Some(version), |_| {});
        if let Err(error) = saved {
            eprintln!("first meeting: {error}");
        }
    });
}

/// Brings a window forward, and if it is that of a session, its tab.
fn bring(target: Option<isize>, goal: Option<Goal>, engine: &Sender<Message>) {
    let Some(target) = target else { return };
    let (turn, engine) = (tab::turn(), engine.clone());
    // Restoring a hung window can block, and so can its tabs.
    std::thread::spawn(move || match goal {
        None => drop(window::focus(target)),
        Some(goal) => {
            if let Some(brought) = tab::bring(target, &goal, turn) {
                let _ = engine.send(Message::Brought(goal, target, turn, brought));
            }
        }
    });
}

/// What a tick changes on the screen. Only for the UI thread.
trait Front {
    /// `carried`: also while the creature is held.
    fn place(&self, screen: &Screen, carried: bool) -> Move;
    fn raise(&self);
    /// Tells the page that the overlay was moved.
    fn tell_screen(&self);
    fn tell_view(&self, payload: Payload);
}

/// The order counts: the page hears of an alert only once the overlay is where it belongs and on
/// top. However the move went, the rest follows.
fn present(front: &impl Front, tick: Tick) -> Option<Move> {
    let how = tick.screen.map(|screen| front.place(&screen, tick.carried));
    if tick.raise {
        front.raise();
    }
    if how.is_some_and(|how| how != Move::Held) {
        front.tell_screen();
    }
    if let Some(payload) = tick.payload {
        front.tell_view(payload);
    }
    how
}

#[derive(Clone)]
struct Overlay {
    window: WebviewWindow,
    /// Asked for by the UI thread. Another one would wait for it, while it may be waiting too.
    handle: isize,
    grip: Arc<Mutex<Grip>>,
}

impl Overlay {
    /// Whether the overlay changes its scale on the way to the monitor, as far as is known.
    fn rescales(&self, screen: &Screen) -> bool {
        let monitors = self.window.available_monitors().unwrap_or_default();
        let monitor = monitors.iter().find(|monitor| {
            let corner = monitor.position();
            (corner.x, corner.y) == (screen.x, screen.y)
        });
        let next = monitor.map(|monitor| monitor.scale_factor());
        next.is_none() || self.window.scale_factor().ok() != next
    }
}

impl Front for Overlay {
    fn place(&self, screen: &Screen, carried: bool) -> Move {
        let to = if carried { carry } else { place };
        to(self.handle, &self.grip, screen, self.rescales(screen))
    }
    fn raise(&self) {
        raise(self.handle);
    }
    fn tell_screen(&self) {
        let _ = self.window.emit("screen", ());
    }
    fn tell_view(&self, payload: Payload) {
        let _ = self.window.emit("view", payload);
    }
}

fn run_engine(overlay: Overlay, tray: Tray, rx: Receiver<Message>, tx: Sender<Message>) {
    let app = overlay.window.app_handle().clone();
    let grip = overlay.grip.clone();
    let mut engine = Engine::new(Windows {
        overlay: overlay.handle,
        finding: RefCell::default(),
        asking: RefCell::default(),
    });
    let video = video_worker(WindowsPlayer::default);
    let lookups = lookup_worker(tx.clone());
    let mut due = Instant::now();
    let mut tip = tooltip(false, false);
    let mut looked = false;
    let mut leaving = false;
    // Sessions that were there first may be idle, and must not be left without the app.
    #[cfg(debug_assertions)]
    let alone = std::env::var_os("YARATIK_PORT").is_some(); // a trial next to real sessions
    #[cfg(not(debug_assertions))]
    let alone = false;
    let running = if alone { Vec::new() } else { relay::sessions() };
    for pid in launch::session().into_iter().chain(running) {
        engine.agent(pid);
    }
    let hand = || {
        let grip = grip.lock().unwrap_or_else(PoisonError::into_inner);
        (grip.hold.is_some(), grip.let_go)
    };
    // Whether an update may take the app away now.
    let idle = |engine: &Engine<Windows>, leaving: bool| {
        let busy = grip.lock().unwrap_or_else(PoisonError::into_inner).busy(Instant::now());
        !leaving && !busy && engine.idle() && !panel::is_open(&app)
    };
    loop {
        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(Message::Event(event, pid, pane, _place)) => {
                let about = event.session.clone();
                let lookup = engine.event(event, pid, Instant::now());
                if let Some((pid, pane)) = pid.zip(pane) {
                    engine.pane(&about, pid, pane);
                }
                if let Some((session, pid)) = lookup {
                    let prefer = engine.preferred(&session);
                    let number = engine.lookup(&session);
                    let asked = lookups.try_send(Lookup { session, pid, number, prefer });
                    if let Err(TrySendError::Full(l) | TrySendError::Disconnected(l)) = asked {
                        engine.unasked(&l.session, l.number);
                    }
                }
            }
            Ok(Message::Window(session, number, found)) => engine.window(&session, number, found),
            Ok(Message::Settings(settings)) => {
                engine.settings(&settings);
                due = Instant::now();
            }
            Ok(Message::Demo) => {
                engine.demo(Instant::now());
                due = Instant::now();
            }
            Ok(Message::Mute(mute)) => {
                engine.mute(mute, Instant::now());
                due = Instant::now();
            }
            Ok(Message::Ready) => {
                engine.ready();
                due = Instant::now();
                // Once, however often the page is loaded.
                if !std::mem::replace(&mut looked, true) {
                    look_for_links(app.clone(), tx.clone());
                }
            }
            Ok(Message::Lack(lack)) => engine.meeting.offer(lack),
            Ok(Message::Linked) => engine.meeting.end(),
            Ok(Message::Met) => {
                engine.meeting.clicked();
                due = Instant::now();
            }
            Ok(Message::Clicked(session)) => {
                bring(engine.clicked(&session, Instant::now()), engine.goal(), &tx);
                due = Instant::now();
            }
            Ok(Message::Brought(goal, guess, turn, brought)) if tab::latest(turn) => {
                if let Some(found) = brought.window {
                    engine.found(&goal, guess, found);
                }
                if brought.look {
                    engine.look(goal, Instant::now());
                    due = Instant::now();
                }
            }
            // The user has gone on.
            Ok(Message::Brought(..)) => {}
            Ok(Message::Bell(session)) => {
                engine.bell(&session, Instant::now());
                due = Instant::now();
            }
            Ok(Message::Snooze(session, cause)) => {
                engine.snooze(&session, cause, Instant::now());
                due = Instant::now();
            }
            Ok(Message::Summarized) => {
                engine.summarized();
                due = Instant::now();
            }
            Ok(Message::List(answer)) => {
                let _ = answer.send(engine.list(Instant::now()));
            }
            Ok(Message::Idle(answer)) => {
                let _ = answer.send(idle(&engine, leaving));
            }
            Ok(Message::Leave(answer)) => {
                if may_leave(&answer, idle(&engine, leaving)) {
                    stop_video(&video);
                    return;
                }
            }
            Ok(Message::Shortcut) => {
                bring(engine.shortcut(Instant::now()), engine.goal(), &tx);
                due = Instant::now();
            }
            Ok(Message::Lock(on)) => {
                engine.lock(on, Instant::now());
                due = Instant::now();
            }
            // The next tick is soon enough.
            Ok(Message::Moved(screen, how)) => engine.moved(screen, how),
            Ok(Message::Cross(name)) => {
                let now = Instant::now();
                let (held, let_go) = hand();
                engine.hand(held, let_go);
                engine.cross(&name, now);
                due = now;
            }
            Ok(Message::Shutdown(done)) => {
                stop_video(&video);
                let _ = done.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        if now < due {
            continue;
        }
        let (held, let_go) = hand();
        engine.hand(held, let_go);
        let mut tick = engine.tick(now);
        due = now + engine.wait();
        // Not under the hands of someone in the settings window. The exit handler still needs this
        // thread, so it goes on.
        if !leaving && engine.deserted(now) && !panel::is_open(&app) {
            leaving = true;
            app.exit(0);
        }
        if tick.met {
            remember_meeting(app.clone());
        }
        let muted = engine.muted();
        let next = tooltip(muted, engine.hidden());
        if next != tip {
            tip = next;
            let tray = tray.clone();
            // Posted to the UI thread without waiting: that thread may be waiting for this one.
            let _ = app.run_on_main_thread(move || tray.show_muted(muted, next));
        }
        for action in std::mem::take(&mut tick.video) {
            // `MarkSeen` is already applied by the tick itself.
            let _ = match action {
                Action::PauseVideo => video.send(Video::Pause),
                Action::ResumeVideo => video.send(Video::Resume),
                Action::MarkSeen => Ok(()),
            };
        }
        let look = tick.look.take();
        if tick.screen.is_some() || tick.raise || tick.payload.is_some() {
            let (overlay, answer) = (overlay.clone(), tx.clone());
            // Posted like the above. Every view goes this way, so none overtakes another.
            let _ = app.run_on_main_thread(move || {
                let screen = tick.screen.clone();
                if let Some((screen, how)) = screen.zip(present(&overlay, tick)) {
                    let _ = answer.send(Message::Moved(screen, how));
                }
            });
        }
        if let Some(text) = look {
            let page = overlay.window.clone();
            // Posted like the views, so it comes after the one that lets the page say it.
            let _ = app.run_on_main_thread(move || drop(page.emit("look", text)));
        }
    }
}

/// Back to the top of the topmost windows, without taking focus.
fn raise(overlay: isize) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: fails harmlessly on a stale handle.
    let _ = unsafe { SetWindowPos(HWND(overlay as *mut _), Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
}

fn pressed(key: VIRTUAL_KEY) -> bool {
    // SAFETY: no preconditions. The sign bit means the key is down.
    unsafe { GetAsyncKeyState(key.0.into()) < 0 }
}

/// Moves the overlay unless the creature is held. Only for the UI thread, on which the page's `hold`
/// arrives too. `rescales`: the monitor may have another scale than the overlay.
fn place(overlay: isize, grip: &Mutex<Grip>, screen: &Screen, rescales: bool) -> Move {
    // Moving calls back into this thread, so the lock must not be kept.
    if grip.lock().unwrap_or_else(PoisonError::into_inner).hold.is_some() {
        return Move::Held;
    }
    carry(overlay, grip, screen, rescales)
}

/// The same with the creature in the hand, which goes along.
fn carry(overlay: isize, grip: &Mutex<Grip>, screen: &Screen, rescales: bool) -> Move {
    cover(overlay, screen, rescales);
    let area = area(overlay);
    if let Some(area) = area {
        grip.lock().unwrap_or_else(PoisonError::into_inner).moved((area.left, area.top));
    }
    if area == Some(rect_of(screen)) {
        Move::Done
    } else {
        eprintln!("overlay: does not cover the screen");
        Move::Failed
    }
}

fn rect_of(screen: &Screen) -> RECT {
    let Screen { x, y, width, height, .. } = *screen;
    RECT { left: x, top: y, right: x + width, bottom: y + height }
}

/// Where the window is.
fn area(window: isize) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out parameter; fails harmlessly on a stale handle.
    unsafe { GetWindowRect(HWND(window as *mut _), &mut rect) }.ok().map(|()| rect)
}

/// Gives the window the rectangle of the monitor. Only for the UI thread.
///
/// A window that gets another scale is resized by it at once. At full size it could then reach
/// so far out of the monitor that it gets its old scale back, and so on. So it first goes there
/// small enough to stay inside whatever the scale, and has the new one when it gets its full size.
fn cover(overlay: isize, screen: &Screen, rescales: bool) {
    let Screen { x, y, width, height, .. } = *screen;
    let put = |x, y, width, height| {
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: fails harmlessly on a stale handle.
        let _ = unsafe { SetWindowPos(HWND(overlay as *mut _), None, x, y, width, height, flags) };
    };
    if !rescales {
        put(x, y, width, height);
        if area(overlay) == Some(rect_of(screen)) {
            return;
        }
    }
    put(x + width * 3 / 8, y + height * 3 / 8, width / 8, height / 8);
    put(x, y, width, height);
}

/// The overlay takes the mouse only while the cursor is on the mascot, its card, its menu or a balloon
/// that is worth a click, or holds it.
fn follow_cursor(overlay: WebviewWindow, grip: Arc<Mutex<Grip>>) {
    let mut inside = false;
    loop {
        std::thread::sleep(CURSOR_POLL);
        let mut point = POINT::default();
        // SAFETY: `point` is a valid out parameter.
        let known = unsafe { GetCursorPos(&mut point) }.is_ok();
        let (now, ending) = {
            let mut grip = grip.lock().unwrap_or_else(PoisonError::into_inner);
            let ending = if grip.hold.is_some() {
                // The key codes name the physical buttons.
                // SAFETY: no preconditions.
                let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) };
                let button = if swapped == 0 { VK_LBUTTON } else { VK_RBUTTON };
                grip.poll(pressed(button), pressed(VK_ESCAPE), Instant::now())
            } else {
                None
            };
            (known && grip.catches(point.x, point.y), ending)
        };
        if let Some(ending) = ending {
            let _ = overlay.emit("let-go", ending == Ending::Cancelled);
        }
        if now != inside && overlay.set_ignore_cursor_events(!now).is_ok() {
            inside = now;
            // The window no longer hears of the mouse, so the page may not know that it went.
            if !inside {
                let _ = overlay.emit("left", ());
            }
        }
    }
}

pub(crate) fn port() -> u16 {
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("YARATIK_PORT").ok().and_then(|v| v.parse().ok()) {
        return port;
    }
    server::PORT
}

/// How many events may wait for the engine, and as many again for a place among those.
const EVENTS: usize = 256;

/// Hands the events on to the engine. Its own queue has no end, so each event needs a place there.
async fn forward(mut events: tokio::sync::mpsc::Receiver<server::Report>, engine: Sender<Message>) {
    let places = Arc::new(Semaphore::new(EVENTS));
    while let Some((event, pid, pane)) = events.recv().await {
        let Ok(place) = places.clone().acquire_owned().await else { return };
        if engine.send(Message::Event(event, pid, pane, place)).is_err() {
            return;
        }
    }
}

fn listen(app: AppHandle, engine: Sender<Message>, heard: Arc<Heard>) {
    let port = port();
    let (tx, rx) = tokio::sync::mpsc::channel(EVENTS);
    tauri::async_runtime::spawn(forward(rx, engine));
    tauri::async_runtime::spawn(async move {
        match server::serve(port, tx, heard).await {
            Ok(()) if first_relaunch() => app.request_restart(),
            // The next session starts the app again.
            Ok(()) => app.exit(0),
            Err(error) => {
                eprintln!("port {port}: {error}");
                notify(&app, format!("{port} numaralı port kullanılamıyor, uygulama kapanıyor."));
                // The notification is sent in the background.
                std::thread::sleep(Duration::from_secs(1));
                app.exit(1);
            }
        }
    });
}

/// Whether this process may start the app once more, as the clock was set back during its own start.
/// The new one inherits the answer, so there is never a third.
fn first_relaunch() -> bool {
    const RELAUNCHED: &str = "YARATIK_YENIDEN";
    let first = std::env::var_os(RELAUNCHED).is_none();
    std::env::set_var(RELAUNCHED, "1");
    first
}

fn notify(app: &AppHandle, body: String) {
    let _ = app.notification().builder().title("Masaüstü Maskotu").body(body).show();
}

fn tooltip(muted: bool, hidden: bool) -> &'static str {
    match (muted, hidden) {
        (_, true) => "Masaüstü Maskotu (gizli, susturuldu)",
        (true, false) => "Masaüstü Maskotu (susturuldu)",
        (false, false) => "Masaüstü Maskotu",
    }
}

/// The parts of the tray that change while muted.
#[derive(Clone)]
struct Tray {
    icon: TrayIcon,
    unmute: MenuItem<Wry>,
}

impl Tray {
    fn show_muted(&self, muted: bool, tooltip: &str) {
        let _ = self.unmute.set_enabled(muted);
        let _ = self.icon.set_tooltip(Some(tooltip));
    }
}

fn ask_mute(app: &AppHandle, mute: Mute) {
    if let Some(link) = app.try_state::<Link>() {
        link.mute(mute);
    }
}

fn tray(app: &tauri::App) -> Result<Tray, Box<dyn std::error::Error>> {
    let settings = MenuItem::with_id(app, "settings", "Ayarlar", true, None::<&str>)?;
    let mute5 = MenuItem::with_id(app, "mute5", "5 dakika sustur", true, None::<&str>)?;
    let mute30 = MenuItem::with_id(app, "mute30", "30 dakika sustur", true, None::<&str>)?;
    let hide = MenuItem::with_id(app, "hide", "Ben açana kadar gizle", true, None::<&str>)?;
    let unmute = MenuItem::with_id(app, "unmute", "Susturmayı bitir", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Çık", true, None::<&str>)?;
    let icon = app.default_window_icon().ok_or("app icon is missing")?;
    let menu = Menu::with_items(app, &[&settings, &mute5, &mute30, &hide, &unmute, &quit])?;
    let icon = TrayIconBuilder::new()
        .icon(icon.clone())
        .tooltip(tooltip(false, false))
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "settings" => panel::open(app.clone()),
            "mute5" => ask_mute(app, Mute::For(Duration::from_secs(5 * 60))),
            "mute30" => ask_mute(app, Mute::For(Duration::from_secs(30 * 60))),
            "hide" => ask_mute(app, Mute::Hide),
            "unmute" => ask_mute(app, Mute::End),
            "quit" => self::quit(app.clone()),
            _ => {}
        })
        .build(app)?;
    Ok(Tray { icon, unmute })
}

pub fn start(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let overlay = app.get_webview_window("main").ok_or("window `main` is missing")?;
    let grip = Arc::new(Mutex::new(Grip::default()));
    let handle = overlay.hwnd()?.0 as isize;
    let front = Overlay { window: overlay.clone(), handle, grip: grip.clone() };
    let store = Store::load(app.path().app_data_dir().ok().map(|dir| dir.join("ayarlar.json")));
    let screens = screen::screens();
    let home = home_screen(&screens, store.get().screen.as_deref()).ok_or("no primary monitor")?;
    front.place(home, false);
    if !crate::floating::keep(overlay.hwnd()?) {
        eprintln!("overlay: may freeze the video under it");
    }
    overlay.set_ignore_cursor_events(true)?;
    let tray = tray(app)?;

    let (tx, rx) = mpsc::channel();
    // First in the queue: no event may meet the default settings.
    tx.send(Message::Settings(store.get()))?;
    let pressed = tx.clone();
    let hotkey = Hotkey::new(move || {
        let _ = pressed.send(Message::Shortcut);
    });
    hotkey.set(store.get().shortcut);
    app.manage(hotkey);
    app.manage(store);
    app.manage(Mutex::new(Draft::default()));
    let heard = Arc::<Heard>::default();
    app.manage(heard.clone());
    app.manage(Link { engine: tx.clone(), grip: grip.clone(), door: Door::default() });
    app.manage(Capture::default());
    // Needs all of the above, and comes before a recording can show it.
    panel::hide_new(app.handle());
    overlay.show()?;
    std::thread::spawn(move || follow_cursor(overlay, grip));
    let events = tx.clone();
    std::thread::spawn(move || run_engine(front, tray, rx, events));
    lock_worker(tx.clone());
    listen(app.handle().clone(), tx, heard);
    update::start(app.handle().clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::Digest;
    use crate::media::Playback;
    use crate::settings::Patience;
    use crate::state::Bell;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, SetWindowLongPtrW, GWLP_WNDPROC,
        WM_WINDOWPOSCHANGED, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    fn view(stage: Stage) -> View {
        View { agent: Agent::Claude, mood: Mood::Wait, stage, text: String::new(), question: false, session: Some("a".into()), alert: 1, cause: 1 }
    }

    /// What the video does when this is shown next.
    fn step(pauses: &mut Pauses, view: &View) -> Option<Action> {
        let new = super::pauses(view) && pauses.add(view, 1, Instant::now());
        pauses.action(new)
    }

    #[test]
    fn pause_stage_pauses_once() {
        let (center, pause) = (view(Stage::Center), view(Stage::Pause));
        let mut p = Pauses::default();
        assert_eq!(step(&mut p, &center), None);
        assert_eq!(step(&mut p, &pause), Some(Action::PauseVideo));
        assert_eq!(step(&mut p, &pause), None);
    }

    #[test]
    fn failure_never_pauses() {
        for stage in [Stage::Pause, Stage::Sulk] {
            let failed = View { mood: Mood::Failed, ..view(stage) };
            assert_eq!(step(&mut Pauses::default(), &failed), None);
        }
    }

    #[test]
    fn demo_is_a_permission() {
        assert!(!demo_view(Duration::ZERO, 1).unwrap().question);
    }

    #[test]
    fn only_the_end_of_the_request_resumes() {
        for stage in [Stage::Calm, Stage::Bubble, Stage::Center] {
            let mut p = Pauses::default();
            step(&mut p, &view(Stage::Pause));
            assert_eq!(step(&mut p, &view(stage)), None);
            p.list.clear();
            assert_eq!(step(&mut p, &view(stage)), Some(Action::ResumeVideo));
            assert_eq!(step(&mut p, &view(stage)), None);
        }
    }

    #[test]
    fn focused_alert_is_marked_seen() {
        for stage in [Stage::Bubble, Stage::Center] {
            assert_eq!(actions(None, &view(stage), true), [Action::MarkSeen]);
            assert_eq!(actions(None, &view(stage), false), []);
        }
        assert_eq!(actions(None, &view(Stage::Calm), true), []);
    }

    #[test]
    fn fullscreen_hides_only_calm() {
        assert!(!visible(&view(Stage::Calm), true));
        for stage in [Stage::Bubble, Stage::Center, Stage::Pause] {
            assert!(visible(&view(stage), true));
        }
        assert!(visible(&view(Stage::Calm), false));
    }

    #[derive(Default, Clone)]
    struct Fake {
        front: Rc<Cell<isize>>,
        full: Rc<Cell<bool>>,
        dead: Rc<RefCell<Vec<isize>>>,
        /// Processes that are not simply running since time 1.
        lives: Rc<RefCell<HashMap<u32, Life>>>,
        screens: Rc<RefCell<Vec<Screen>>>,
        /// The overlay does not cover its screen.
        askew: Rc<Cell<bool>>,
        /// Where the video is.
        video: Rc<RefCell<Option<Screen>>>,
        mic: Rc<Cell<bool>>,
        mic_reads: Rc<Cell<u32>>,
        /// Holds the answers back.
        slow: Rc<Cell<bool>>,
        finding: Rc<RefCell<Vec<Sender<Option<Screen>>>>>,
        listening: Rc<RefCell<Vec<Sender<bool>>>>,
        /// The windows of which it is known whether they can be seen.
        views: Rc<RefCell<HashMap<isize, bool>>>,
        idle: Rc<Cell<Option<Duration>>>,
        /// Whether a video plays.
        plays: Rc<Cell<Option<bool>>>,
        plays_reads: Rc<Cell<u32>>,
        asking: Rc<RefCell<Vec<Sender<Option<bool>>>>>,
        /// The processes of windows the user can be taken back to.
        owners: Rc<RefCell<HashMap<isize, u32>>>,
        /// The lock screen is up.
        away: Rc<Cell<bool>>,
    }

    impl Desktop for Fake {
        fn foreground(&self) -> isize {
            self.front.get()
        }
        fn fullscreen(&self) -> bool {
            self.full.get()
        }
        fn alive(&self, window: isize) -> bool {
            !self.dead.borrow().contains(&window)
        }
        fn life(&self, pid: u32) -> Life {
            self.lives.borrow().get(&pid).copied().unwrap_or(Life::Running(1))
        }
        fn screens(&self) -> Vec<Screen> {
            self.screens.borrow().clone()
        }
        fn covers(&self, _: &Screen) -> bool {
            !self.askew.get()
        }
        fn video_screen(&self) -> Receiver<Option<Screen>> {
            let (tx, rx) = mpsc::channel();
            if self.slow.get() {
                self.finding.borrow_mut().push(tx);
            } else {
                tx.send(self.video.borrow().clone()).unwrap();
            }
            rx
        }
        fn microphone(&self) -> Receiver<bool> {
            self.mic_reads.set(self.mic_reads.get() + 1);
            let (tx, rx) = mpsc::channel();
            if self.slow.get() {
                self.listening.borrow_mut().push(tx);
            } else {
                tx.send(self.mic.get()).unwrap();
            }
            rx
        }
        fn in_view(&self, window: isize) -> Option<bool> {
            self.views.borrow().get(&window).copied()
        }
        fn idle(&self) -> Option<Duration> {
            self.idle.get()
        }
        fn playing(&self) -> Receiver<Option<bool>> {
            self.plays_reads.set(self.plays_reads.get() + 1);
            let (tx, rx) = mpsc::channel();
            if self.slow.get() {
                self.asking.borrow_mut().push(tx);
            } else {
                tx.send(self.plays.get()).unwrap();
            }
            rx
        }
        fn returnable(&self, window: isize) -> Option<u32> {
            self.owners.borrow().get(&window).copied().filter(|_| self.alive(window))
        }
        fn away(&self) -> bool {
            self.away.get()
        }
    }

    fn event(session: &str, kind: Kind) -> Event {
        let (project, parent) = ("p".into(), String::new());
        Event { agent: Agent::Claude, session: session.into(), project, parent, title: None, kind }
    }
    fn waiting() -> Kind {
        Kind::Waiting { tool: "Bash".into(), input: Digest::default() }
    }
    fn answer() -> Kind {
        Kind::ToolDone { tool: "Bash".into(), input: Digest::default(), id: None, helper: false }
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Answers the newest lookup of the session.
    fn found(engine: &mut Engine<Fake>, session: &str, window: Option<isize>) {
        engine.window(session, engine.lookup(session), window);
    }

    /// An engine with each session waiting in its window.
    fn engine(sessions: &[(&str, u32, isize)], t: Instant) -> (Engine<Fake>, Fake) {
        let fake = Fake::default();
        let mut engine = Engine::new(fake.clone());
        for &(id, pid, window) in sessions {
            assert_eq!(engine.event(event(id, waiting()), Some(pid), t), Some((id.into(), pid)));
            found(&mut engine, id, Some(window));
        }
        (engine, fake)
    }

    #[test]
    fn the_app_ends_after_the_last_agent() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        // Opened by hand, and no session yet.
        assert!(!e.deserted(t) && !e.deserted(t + ms(60_000)));
        // Neither has had a prompt.
        for pid in [1, 2] {
            assert_eq!(e.event(event("", Kind::Opened), Some(pid), t), None);
        }
        fake.lives.borrow_mut().insert(1, Life::Gone);
        assert!(!e.deserted(t) && !e.deserted(t + ms(60_000)));
        // The id went to another process.
        fake.lives.borrow_mut().insert(2, Life::Running(9));
        assert!(!e.deserted(t + ms(60_000)) && !e.deserted(t + ms(62_900)));
        assert!(e.deserted(t + ms(63_000)));
    }

    #[test]
    fn a_new_agent_in_time_keeps_the_app() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        e.agent(1);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        assert!(!e.deserted(t));
        e.agent(2);
        assert!(!e.deserted(t + ms(5000)));
        fake.lives.borrow_mut().insert(2, Life::Gone);
        assert!(!e.deserted(t + ms(6000)));
        assert!(e.deserted(t + ms(9000)));
    }

    #[test]
    fn the_end_of_a_session_alone_does_not_end_the_app() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        // As `/clear` does.
        e.event(event("a", Kind::Closed), Some(1), t);
        e.tick(t);
        assert!(!e.deserted(t) && !e.deserted(t + ms(60_000)));
    }

    #[test]
    fn an_untold_end_keeps_the_app_until_its_window_is_closed() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t + ms(1000));
        assert!(!e.deserted(t + ms(1000)) && !e.deserted(t + ms(60_000)));
        fake.dead.borrow_mut().push(10);
        e.tick(t + ms(61_000));
        assert!(!e.deserted(t + ms(61_000)));
        assert!(e.deserted(t + ms(64_000)));
    }

    #[test]
    fn it_is_idle_only_while_nothing_would_be_missed() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        assert!(e.idle());
        // Not while at work, from the event on. Between two turns is fine.
        e.event(event("a", Kind::Working), Some(1), t);
        assert!(!e.idle());
        found(&mut e, "a", Some(10));
        e.tick(t);
        assert!(!e.idle());
        e.event(event("a", Kind::Interrupted), Some(1), t);
        assert!(e.idle());
        e.tick(t);
        assert!(e.idle());

        // From the event on, before any tick, until the screen is calm again.
        e.event(event("a", waiting()), Some(1), t);
        assert!(!e.idle());
        e.tick(t);
        assert!(!e.idle());
        e.event(event("a", answer()), Some(1), t);
        e.event(event("a", Kind::Interrupted), Some(1), t);
        assert!(!e.idle());
        e.tick(t);
        assert!(e.idle());

        e.held(true);
        assert!(!e.idle());
        e.held(false);
        assert!(e.idle());
        e.demo(t);
        assert!(!e.idle());
        e.tick(t + ms(DEMO_END));
        assert!(e.idle());

        // The last session is gone, so the app is about to end.
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t + ms(DEMO_END));
        assert!(!e.deserted(t + ms(DEMO_END)) && !e.idle());
    }

    #[test]
    fn no_update_in_the_middle_of_work() {
        let t = Instant::now();
        // The end of the turn got lost.
        let (mut e, _) = engine(&[], t);
        e.event(event("a", Kind::Working), Some(1), t);
        for minute in 0..120 {
            e.tick(t + minute * MINUTE);
            assert!(!e.idle(), "{minute}");
        }
        e.tick(t + 120 * MINUTE);
        assert!(e.idle());
        assert_eq!(e.list(t + 120 * MINUTE)[0].listed.status, crate::state::Status::Working);

        // After a night of sleep it goes on, whoever asks first.
        let (mut e, _) = engine(&[], t);
        e.event(event("a", Kind::Working), Some(1), t);
        e.tick(t + MINUTE);
        let morning = t + 600 * MINUTE;
        assert!(!e.idle());
        e.tick(morning);
        assert!(!e.idle());
        // Between two turns, once the end was seen.
        e.event(event("a", Kind::Done { background: false }), Some(1), morning);
        e.tick(morning);
        assert!(!e.idle());
        e.clicked("a", morning);
        e.tick(morning);
        assert!(e.idle());
        // A subagent, also without a turn.
        e.event(event("a", started("1")), Some(1), morning);
        assert!(!e.idle());
        e.event(event("a", Kind::AgentStopped { id: "1".into() }), Some(1), morning);
        assert!(e.idle());
    }

    #[test]
    fn no_update_while_hidden_however_long() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.mute(Mute::Hide, t);
        for minute in 0..600 {
            e.tick(t + minute * MINUTE);
            assert!(!e.idle(), "{minute}");
        }
        e.mute(Mute::End, t + 600 * MINUTE);
        e.tick(t + 600 * MINUTE);
        assert!(e.idle());
    }

    #[test]
    fn it_is_not_idle_while_the_hint_is_up() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.meeting.offer(Lack::Missing);
        assert!(e.idle(), "it can still be told after the update");
        assert!(e.tick(t).payload.unwrap().hint.is_some());
        assert!(!e.idle());
        e.meeting.clicked();
        assert!(e.idle());
    }

    #[test]
    fn the_app_is_busy_until_the_creature_is_back_in_its_place() {
        let t = Instant::now();
        let rect = Some(Rect { x: 0, y: 0, width: 10, height: 10 });
        let mut grip = Grip::default();
        grip.set_rect(rect);
        assert!(!grip.busy(t));
        grip.set_card(rect);
        assert!(grip.busy(t));
        grip.set_card(None);
        assert!(!grip.busy(t));

        // Whoever notices first that the button is up: the page is only told, and saves the spot later.
        type End = fn(&mut Grip, Instant);
        let endings: [End; 2] =
            [|g, t| assert!(g.poll(false, false, t).is_some()), |g, t| g.hold(false, t)];
        for end in endings {
            let mut grip = Grip::default();
            grip.set_rect(rect);
            grip.hold(true, t);
            grip.poll(true, false, t);
            assert!(grip.busy(t + MINUTE));
            end(&mut grip, t + MINUTE);
            // The page says it once more, which does not count.
            grip.hold(false, t + MINUTE + ms(100));
            assert!(grip.busy(t + MINUTE + LANDING - ms(1)));
            assert!(!grip.busy(t + MINUTE + LANDING));
        }
    }

    #[test]
    fn the_engine_ends_only_for_one_who_hears_of_it() {
        for idle in [true, false] {
            let (tx, rx) = mpsc::channel();
            let engine = std::thread::spawn(move || {
                let Ok(Message::Leave(answer)) = rx.recv() else { panic!() };
                may_leave(&answer, idle)
            });
            assert_eq!(leave(&tx), idle);
            assert_eq!(engine.join().unwrap(), idle);
        }
        // The answer comes too late: the engine goes on, and so does the one who asked.
        let (tx, rx) = mpsc::channel();
        assert!(!leave(&tx));
        let Ok(Message::Leave(answer)) = rx.recv() else { panic!() };
        assert!(!may_leave(&answer, true));
        // There is no engine any more.
        drop(rx);
        assert!(!leave(&tx));
    }

    #[test]
    fn whoever_has_left_waits_until_the_engine_has_ended() {
        let (tx, rx) = mpsc::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let end = ended.clone();
        std::thread::spawn(move || {
            let Ok(Message::Leave(answer)) = rx.recv() else { panic!() };
            assert!(may_leave(&answer, true));
            std::thread::sleep(ms(50)); // the video goes on
            end.store(true, SeqCst);
        });
        assert!(leave(&tx) && ended.load(SeqCst));
    }

    #[test]
    fn the_exit_waits_for_an_update_and_the_other_way_round_there_is_none() {
        // How the update went on, and whether the exit then has to end the engine.
        for (end, mine) in [(Way::Free, true), (Way::Gone, false)] {
            let door = Door::default();
            assert!(door.update());
            std::thread::scope(|scope| {
                let exit = scope.spawn(|| door.exit(MINUTE));
                std::thread::sleep(ms(50));
                assert!(!exit.is_finished());
                door.set(end);
                assert_eq!(exit.join().unwrap(), mine);
            });
            assert!(!door.update(), "the app exits");
        }
        // An update that never comes to an end does not keep the app.
        let door = Door::default();
        assert!(door.update() && !door.exit(ms(20)));
    }

    #[test]
    fn a_second_exit_waits_for_the_first() {
        let door = Door::default();
        assert!(door.exit(MINUTE));
        std::thread::scope(|scope| {
            let second = scope.spawn(|| door.exit(MINUTE));
            std::thread::sleep(ms(50));
            assert!(!second.is_finished());
            door.set(Way::Gone);
            assert!(!second.join().unwrap());
        });
    }

    #[test]
    fn it_is_not_idle_while_muted_or_with_the_video_paused() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        let late = t + Duration::from_secs(30);
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
        // Seen, but not answered.
        fake.front.set(10);
        e.tick(late);
        assert!(e.state.quiet() && e.view.stage == Stage::Calm && !e.idle());
        e.event(event("a", answer()), Some(1), late);
        e.event(event("a", Kind::Interrupted), Some(1), late);
        assert!(!e.idle());
        assert_eq!(e.tick(late).video, [Action::ResumeVideo]);
        assert!(e.idle());

        e.mute(Mute::For(5 * MINUTE), late);
        assert!(!e.idle());
        e.tick(late + 5 * MINUTE);
        assert!(e.idle());
    }

    #[test]
    fn an_approval_of_agy_that_is_about_to_be_told_is_not_idle() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        let line = |pending, at| agy(Kind::Approval { pending, idle: false, at });
        e.event(agy(Kind::TurnStarted), Some(1), t);
        e.event(line(true, 1), Some(1), t);
        e.event(agy(Kind::Working), Some(1), t + ms(100));
        e.tick(t + ms(100));
        assert!(e.state.quiet());
        // So soon after the answer it is held back.
        e.event(line(true, 2), Some(1), t + ms(200));
        e.tick(t + ms(200));
        assert!(e.view.stage == Stage::Calm && !e.state.quiet() && !e.idle());
        e.event(line(false, 3), Some(1), t + ms(300));
        e.tick(t + ms(300));
        assert!(e.state.quiet());
        e.event(agy(Kind::Interrupted), Some(1), t + ms(300));
        assert!(e.idle());
    }

    #[test]
    fn a_step_of_agy_is_not_a_new_prompt() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        fake.front.set(10);
        assert!(e.event(agy(Kind::Working), Some(1), t).is_some());
        found(&mut e, "a", Some(10));
        // The user has gone to another window meanwhile.
        fake.front.set(99);
        assert_eq!(e.event(agy(Kind::Working), Some(1), t + ms(9000)), None);
        e.event(agy(waiting()), Some(1), t + ms(9000));
        assert_eq!(e.event(agy(Kind::Working), Some(1), t + ms(9500)), None);
        assert_eq!(e.preferred("a"), [10, 10]);
        assert_eq!(e.tick(t + ms(9500)).video, []);
        e.event(agy(Kind::Done { background: false }), Some(1), t + ms(9600));
        assert!(e.event(agy(Kind::Working), Some(1), t + ms(9700)).is_some());
        assert_eq!(e.preferred("a"), [99, 10]);
    }

    #[test]
    fn a_status_line_without_a_session_leaves_no_trace() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        let line = |pending, at| {
            Event { agent: Agent::Agy, ..event("a", Kind::Approval { pending, idle: false, at }) }
        };
        assert_eq!(e.event(line(false, 1), Some(1), t), None);
        assert!(e.terminals.is_empty());
        assert!(e.event(line(true, 2), Some(1), t).is_some());
    }

    #[test]
    fn a_new_turn_of_agy_is_a_new_prompt_although_the_last_one_never_ended() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        fake.front.set(10);
        e.event(agy(Kind::TurnStarted), Some(1), t);
        found(&mut e, "a", Some(10));
        fake.front.set(99);
        assert!(e.event(agy(Kind::TurnStarted), Some(1), t + ms(9000)).is_some());
        assert_eq!(e.preferred("a"), [99, 10]);
        // Woken up by a background task: the user may be anywhere.
        e.event(agy(Kind::Done { background: true }), Some(1), t + ms(9100));
        found(&mut e, "a", Some(10));
        fake.front.set(50);
        assert_eq!(e.event(agy(Kind::TurnStarted), Some(1), t + ms(9200)), None);
        assert_eq!(e.preferred("a"), [99, 10]);
    }

    #[test]
    fn a_new_approval_in_the_same_tick_does_not_keep_the_video_paused() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        let line = |pending, at| agy(Kind::Approval { pending, idle: false, at });
        e.event(agy(Kind::TurnStarted), Some(1), t);
        found(&mut e, "a", Some(10));
        e.event(line(true, 1), Some(1), t);
        let late = t + Duration::from_secs(30);
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
        e.event(line(false, 2), Some(1), late);
        e.event(line(true, 3), Some(1), late);
        assert_eq!(e.tick(late).video, [Action::ResumeVideo]);
        assert_eq!(e.view.stage, Stage::Bubble);
    }

    #[test]
    fn a_forgotten_session_leaves_no_window_behind() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("claude", 1, 10)], t);
        e.event(Event { agent: Agent::Agy, ..event("a", Kind::Working) }, Some(2), t);
        let late = t + Duration::from_secs(30 * 60);
        e.tick(late - ms(1));
        assert_eq!(e.terminals.len(), 2);
        e.tick(late);
        assert_eq!(e.terminals.keys().collect::<Vec<_>>(), ["claude"]);
    }

    #[test]
    fn first_state_waits_for_ready_then_only_changes() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        assert!(e.tick(t).payload.is_none());
        e.ready();
        assert!(e.tick(t).payload.is_some());
        assert!(e.tick(t).payload.is_none());
        e.event(event("a", waiting()), None, t);
        assert_eq!(e.tick(t).payload.unwrap().view.stage, Stage::Bubble);
        e.ready(); // the page reloaded
        assert!(e.tick(t).payload.is_some());
    }

    #[test]
    fn the_hint_waits_until_it_can_be_seen() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        let hint = |e: &mut Engine<Fake>, at| {
            let tick = e.tick(t + ms(at));
            let shown = e.sent.as_ref().is_some_and(|sent| sent.hint.is_some());
            assert!(tick.video.is_empty() && !(shown && tick.raise) && tick.screen.is_none());
            shown
        };
        e.meeting.offer(Lack::Missing);
        assert!(!hint(&mut e, 0)); // no page yet
        fake.full.set(true);
        e.fullscreen = Some(true);
        e.ready();
        assert!(!hint(&mut e, 250));
        fake.full.set(false);
        e.fullscreen = Some(false);
        assert!(hint(&mut e, 500));
        assert_eq!(e.view.stage, Stage::Calm);
        fake.away.set(true);
        assert!(!hint(&mut e, 750));
        fake.away.set(false);
        assert!(hint(&mut e, 1000));
        e.mute(Mute::For(ms(1000)), t + ms(1000));
        assert!(!hint(&mut e, 1250));
        assert!(hint(&mut e, 2250));
        e.demo(t + ms(2250));
        assert!(!hint(&mut e, 2500));
        e.demo = None;
        assert!(hint(&mut e, 2750));
        e.meeting.end();
        assert!(!hint(&mut e, 3000));
    }

    #[test]
    fn a_real_alert_replaces_the_hint_as_soon_as_ever() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.meeting.offer(Lack::Partial);
        assert!(e.tick(t).payload.unwrap().hint.is_some());
        e.event(event("a", waiting()), None, t + ms(10));
        let payload = e.tick(t + ms(10)).payload.unwrap();
        assert_eq!((payload.view.stage, payload.hint), (Stage::Bubble, None));
        e.event(event("a", answer()), None, t + ms(20));
        let payload = e.tick(t + ms(20)).payload.unwrap();
        assert_eq!((payload.view.stage, payload.hint), (Stage::Calm, None));
    }

    #[test]
    fn a_hint_that_was_seen_is_told_once() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.meeting.offer(Lack::Missing);
        let told: Vec<_> = (0..20).filter(|i| e.tick(t + ms(250 * i)).met).collect();
        assert_eq!(told, [8]);
    }

    fn started(id: &str) -> Kind {
        Kind::AgentStarted { id: id.into() }
    }

    fn starts(tool: &str) -> Kind {
        Kind::Tool { tool: tool.into(), id: None, running: true }
    }

    #[test]
    fn the_job_of_the_session_on_screen_is_sent_and_nothing_else_happens() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10), ("b", 2, 20)], t);
        e.event(event("a", Kind::Working), Some(1), t);
        found(&mut e, "a", Some(10));
        e.event(event("b", Kind::Working), Some(2), t + ms(10));
        found(&mut e, "b", Some(20));
        e.ready();
        let first = e.tick(t + ms(250)).payload.unwrap();
        assert_eq!((first.view.session.as_deref(), first.job), (Some("a"), None));
        // Not that of the other session.
        assert_eq!(e.event(event("b", starts("WebFetch")), Some(2), t + ms(300)), None);
        assert!(e.tick(t + ms(500)).payload.is_none());
        assert_eq!(e.event(event("a", starts("Bash")), Some(1), t + ms(600)), None);
        let tick = e.tick(t + ms(750));
        assert!(tick.video.is_empty() && !tick.raise && tick.screen.is_none());
        assert_eq!(tick.payload.unwrap(), Payload { job: Some(Job::Run), ..first });
        let running = |after| e.list(t + ms(after)).into_iter().map(|row| row.running).collect::<Vec<_>>();
        assert_eq!(running(2600), [None, None]);
        let told = |name: &str, seconds| Some(Running { name: name.into(), seconds });
        assert_eq!(running(12_600), [told("Bash", 12), told("WebFetch", 12)]);
        // An alert has no job, nor has one that is held back.
        e.event(event("a", waiting()), Some(1), t + ms(3000));
        let payload = e.tick(t + ms(3000)).payload.unwrap();
        assert_eq!((payload.view.mood, payload.job), (Mood::Wait, None));
        e.mute(Mute::For(ms(60_000)), t + ms(3000));
        let payload = e.tick(t + ms(3250)).payload.unwrap();
        assert_eq!((payload.view.session.as_deref(), payload.view.mood, payload.job), (Some("b"), Mood::Work, Some(Job::Web)));
    }

    #[test]
    fn a_late_start_of_a_tool_looks_for_no_window_and_no_session() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Closed), Some(1), t);
        for after in [100, 60_000] {
            assert_eq!(e.event(event("a", starts("Bash")), Some(1), t + ms(after)), None);
            assert!(!e.state.knows("a") && e.terminals.is_empty());
        }
    }

    #[test]
    fn helpers_are_sent_when_they_change() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.event(event("a", Kind::Working), None, t);
        assert_eq!(e.tick(t).payload.unwrap().helpers, 0);
        e.event(event("a", started("1")), None, t);
        let payload = e.tick(t).payload.unwrap();
        assert_eq!(serde_json::to_value(&payload).unwrap()["helpers"], 1);
        assert!(e.tick(t).payload.is_none());
        // Muted, and during the demo, the real count shows.
        e.mute(Mute::For(ms(60_000)), t);
        e.event(event("a", started("2")), None, t);
        assert_eq!(e.tick(t).payload.unwrap().helpers, 2);
        e.demo(t);
        assert_eq!(e.tick(t).payload.unwrap().helpers, 2);
        e.event(event("a", Kind::AgentStopped { id: "1".into() }), None, t);
        assert_eq!(e.tick(t).payload.unwrap().helpers, 1);
    }

    #[test]
    fn subagent_events_look_up_a_window_like_other_events() {
        let t = Instant::now();
        let stopped = || Kind::AgentStopped { id: "1".into() };
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        let later = t + ms(6000);
        assert_eq!(e.event(event("a", started("1")), Some(1), later), None);
        assert_eq!(e.event(event("a", stopped()), Some(1), later), None);
        assert_eq!(e.preferred("a"), [0, 10]);
        // A stop of a session nobody knows leaves no trace.
        assert_eq!(e.event(event("b", stopped()), Some(2), later), None);
        assert_eq!(e.lookup("b"), 0);
        assert!(e.event(event("c", started("1")), Some(3), later).is_some());
    }

    #[test]
    fn helpers_of_a_dead_process_are_gone() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        e.event(event("a", started("1")), Some(1), t);
        assert_eq!(e.tick(t).payload.unwrap().helpers, 1);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        // The finished turn is still told.
        let payload = e.tick(t).payload.unwrap();
        assert_eq!((payload.helpers, payload.view.mood), (0, Mood::Done));
    }

    #[test]
    fn one_window_marks_all_its_sessions() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10), ("b", 2, 10), ("c", 3, 30)], t);
        fake.front.set(10);
        e.ready();
        let shown = e.tick(t).payload.unwrap().view;
        assert_eq!((shown.session.as_deref(), shown.stage), (Some("c"), Stage::Bubble));
        fake.front.set(30);
        let after = e.tick(t + ms(250)).payload.unwrap().view;
        assert_eq!(after.stage, Stage::Calm);
        fake.front.set(0);
        assert_eq!(e.tick(t + Duration::from_secs(90)).video, []);
    }

    #[test]
    fn window_is_looked_up_again_only_when_needed() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        let old = e.lookup("a");
        assert_eq!(e.event(event("a", waiting()), Some(1), t), None);
        assert_eq!(e.event(event("a", waiting()), Some(2), t), Some(("a".into(), 2)));
        found(&mut e, "a", Some(20));
        e.window("a", old, Some(99)); // late answer for the old process
        e.tick(t);
        assert_eq!(e.clicked("a", t), Some(20));
        fake.dead.borrow_mut().push(20);
        assert_eq!(e.clicked("a", t), None);
        assert_eq!(e.event(event("a", waiting()), Some(2), t), Some(("a".into(), 2)));
    }

    #[test]
    fn prompt_corrects_the_window() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        fake.front.set(11);
        assert_eq!(e.event(event("a", Kind::Working), Some(1), t), Some(("a".into(), 1)));
        assert_eq!(e.preferred("a"), [11, 10]);
        found(&mut e, "a", None); // a failed lookup keeps what is known
        assert_eq!(e.clicked("a", t), Some(10));
        found(&mut e, "a", Some(11));
        assert_eq!(e.clicked("a", t), Some(11));
    }

    #[test]
    fn new_alert_waits_for_the_window() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        e.ready();
        fake.front.set(10);
        e.event(event("a", waiting()), Some(1), t);
        let tick = e.tick(t);
        assert_eq!((tick.payload.unwrap().view.stage, tick.raise), (Stage::Calm, false));
        found(&mut e, "a", Some(10));
        let tick = e.tick(t + ms(250));
        assert_eq!((tick.payload.unwrap().view.stage, tick.raise), (Stage::Calm, false));

        // An answer that never comes delays the alert, and does not lose it.
        e.event(event("b", waiting()), Some(2), t);
        assert_eq!(e.tick(t + ms(900)).payload, None);
        assert_eq!(e.tick(t + HOLD).payload.unwrap().view.session.as_deref(), Some("b"));
    }

    #[test]
    fn missing_window_is_not_looked_up_on_every_event() {
        let t = Instant::now();
        let mut e = Engine::new(Fake::default());
        let ask = |e: &mut Engine<Fake>, at| {
            e.event(event("a", waiting()), Some(1), t + at).is_some()
        };
        assert!(ask(&mut e, ms(0)));
        assert!(!ask(&mut e, ms(10))); // still running
        found(&mut e, "a", None);
        assert!(!ask(&mut e, ms(20)));
        e.tick(t + ms(250));
        // The alert that is already up does not blink while the lookup is repeated.
        assert!(ask(&mut e, RETRY));
        let tick = e.tick(t + RETRY);
        assert_eq!((e.view.stage, tick.raise), (Stage::Bubble, false));
    }

    #[test]
    fn dead_process_ends_its_session() {
        // Ended, or its id given to a later process.
        for life in [Life::Gone, Life::Running(2)] {
            let t = Instant::now();
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            let late = t + Duration::from_secs(60);
            assert_eq!(e.tick(late).video, [Action::PauseVideo]);
            fake.lives.borrow_mut().insert(1, life);
            assert_eq!(e.tick(late).video, [Action::ResumeVideo]);
            assert_eq!(e.view.session, None);
            assert!(e.terminals.is_empty());
        }
    }

    #[test]
    fn closed_window_alone_does_not_end_a_running_session() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        fake.dead.borrow_mut().push(10);
        e.tick(t);
        assert_eq!(e.view.stage, Stage::Bubble);
        // If Windows will not tell about the process, the window decides.
        fake.lives.borrow_mut().insert(1, Life::Unknown);
        e.tick(t);
        assert_eq!(e.view.session, None);
    }

    #[test]
    fn finished_turn_outlives_its_process_while_the_window_is_open() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t);
        assert_eq!((e.view.mood, e.view.stage), (Mood::Done, Stage::Bubble));
        fake.dead.borrow_mut().push(10);
        e.tick(t);
        assert_eq!(e.view.session, None);
    }

    #[test]
    fn finished_turn_is_told_even_if_the_process_ends_before_its_window_is_found() {
        // The late answer may name the window or, with the process gone, nothing.
        for window in [None, Some(10)] {
            let t = Instant::now();
            let fake = Fake::default();
            let mut e = Engine::new(fake.clone());
            e.event(event("a", Kind::Done { background: false }), Some(1), t);
            fake.lives.borrow_mut().insert(1, Life::Gone);
            e.tick(t);
            found(&mut e, "a", window);
            e.tick(t + ms(250));
            assert_eq!((e.view.mood, e.view.stage), (Mood::Done, Stage::Bubble));
            assert_eq!(e.clicked("a", t), window);
            e.tick(t + ms(500));
            assert!(e.terminals.is_empty() && !e.state.untold("a"));
        }
    }

    #[test]
    fn unanswered_request_ends_with_its_process_even_without_a_window() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        e.event(event("a", waiting()), Some(1), t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t);
        assert!(e.terminals.is_empty() && e.view.session.is_none());
    }

    #[test]
    fn finished_turn_is_forgotten_once_seen_and_its_process_is_gone() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        fake.front.set(10);
        e.tick(t);
        assert_eq!(e.terminals.len(), 1); // seen, but the process still runs
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t);
        assert!(e.terminals.is_empty());
    }

    #[test]
    fn late_answer_does_not_end_the_wait_for_a_newer_one() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        fake.front.set(20);
        e.event(event("a", Kind::Working), Some(1), t);
        let slow = e.lookup("a");
        let later = t + RETRY;
        assert!(e.event(event("a", Kind::Working), Some(1), later).is_some());
        e.event(event("a", waiting()), Some(1), later);
        e.window("a", slow, Some(10));
        assert_eq!(e.terminals["a"].window, Some(10));
        e.tick(later + ms(250));
        assert_eq!(e.view.stage, Stage::Calm);
        // The newer answer shows that the user is already there.
        found(&mut e, "a", Some(20));
        let tick = e.tick(later + ms(500));
        assert_eq!((e.view.stage, tick.raise), (Stage::Calm, false));
        fake.front.set(0);
        e.tick(later + HOLD * 2);
        assert_eq!(e.view.stage, Stage::Calm);
    }

    #[test]
    fn window_in_doubt_does_not_silence_an_alert() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        // The prompt was typed into window 20, and window 10 only guessed.
        fake.front.set(20);
        e.event(event("a", Kind::Working), Some(1), t);
        e.event(event("a", waiting()), Some(1), t);
        fake.front.set(10);
        e.tick(t + ms(250));
        found(&mut e, "a", Some(20));
        e.tick(t + ms(500));
        assert_eq!(e.view.stage, Stage::Bubble);
        fake.front.set(20);
        e.tick(t + ms(750));
        assert_eq!(e.view.stage, Stage::Calm);
    }

    #[test]
    fn click_goes_to_the_clicked_session() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        e.tick(t);
        assert_eq!(e.view.session.as_deref(), Some("a"));
        // Another session takes the view before the click arrives.
        e.event(event("b", waiting()), Some(2), t);
        found(&mut e, "b", Some(20));
        e.tick(t);
        assert_eq!(e.clicked("a", t), Some(10));
        e.tick(t);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Bubble));
    }

    #[test]
    fn a_click_and_the_shortcut_name_the_session_of_the_window_and_the_way_back_none() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10), ("b", 2, 10)], t);
        let pane = |c: char| Pane::parse(&format!("warp://session/{}", c.to_string().repeat(32))).unwrap();
        e.pane("a", 1, pane('a'));
        e.pane("a", 9, pane('b')); // not its process
        e.pane("c", 1, pane('c')); // no such session
        fake.owners.borrow_mut().insert(50, 5);
        fake.front.set(50);
        e.ready();
        e.tick(t);
        assert!(e.goal().is_none());
        assert_eq!(e.shortcut(t), Some(10));
        let goal = e.goal().unwrap();
        assert_eq!((goal.session.as_str(), goal.pid, goal.created), ("a", 1, Some(1)));
        assert_eq!(goal.pane, Some(pane('a')));
        assert!(e.goal().is_none());
        assert_eq!(e.clicked("b", t), Some(10));
        let goal = e.goal().unwrap();
        assert_eq!((goal.session.as_str(), goal.pid, goal.pane), ("b", 2, None));
        e.tick(t);
        assert_eq!(e.shortcut(t), Some(50));
        assert!(e.goal().is_none());
        // Resumed in another process, it is somewhere else.
        e.event(event("a", waiting()), Some(3), t);
        found(&mut e, "a", Some(10));
        assert_eq!(e.clicked("a", t), Some(10));
        assert_eq!(e.goal().unwrap().pane, None);
        fake.dead.borrow_mut().push(10);
        assert_eq!(e.clicked("a", t), None);
        assert!(e.goal().is_none());
    }

    fn goal(session: &str, pid: u32) -> Goal {
        Goal { session: session.into(), pid, created: Some(1), pane: None }
    }

    #[test]
    fn the_tab_to_look_for_is_named_only_while_nothing_else_is_up() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10), ("b", 2, 20)], t);
        e.ready();
        e.tick(t);
        e.clicked("a", t);
        e.look(goal("a", 1), t);
        assert_eq!(e.tick(t).look, None); // the alert of the other one
        e.clicked("b", t);
        e.look(goal("b", 2), t);
        e.demo(t);
        assert_eq!(e.tick(t).look, None);
        e.clicked("b", t);
        e.look(goal("b", 2), t);
        e.mute(Mute::For(ms(1000)), t);
        assert_eq!(e.tick(t).look, None);
        e.mute(Mute::End, t);
        e.lock(true, t);
        assert_eq!(e.tick(t).look, None);
        e.lock(false, t);
        // None of these counted as told.
        assert_eq!(e.tick(t).look.as_deref(), Some("p 2 sekmesine bak"));
        assert_eq!(e.tick(t).look, None);
        e.look(goal("c", 1), t);
        assert_eq!(e.tick(t).look, None);
        for (project, text) in [("", "Oturumun sekmesine bak".to_owned()), (&"ş".repeat(99), format!("{}… sekmesine bak", "ş".repeat(23)))] {
            e.event(Event { project: project.into(), ..event("n", Kind::Working) }, Some(3), t);
            e.look(goal("n", 3), t);
            assert_eq!(e.tick(t).look, Some(text));
            e.event(event("n", Kind::Closed), Some(3), t);
        }
    }

    #[test]
    fn the_tab_to_look_for_waits_until_the_page_can_say_it() {
        let t = Instant::now();
        let start = || {
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            e.ready();
            fake.full.set(true);
            e.tick(t);
            assert_eq!(e.clicked("a", t), Some(10));
            fake.full.set(false); // the terminal is in front of the video now
            e.look(goal("a", 1), t);
            (e, fake)
        };
        let (mut e, _) = start();
        let mut visible = false;
        let said: Vec<_> = (0..12)
            .filter(|i| {
                let tick = e.tick(t + ms(250 * i));
                visible = tick.payload.map_or(visible, |payload| payload.visible);
                assert!(visible || tick.look.is_none());
                tick.look.is_some()
            })
            .collect();
        assert_eq!(said, [2]); // as soon as the end of the fullscreen has settled
        // Hidden for too long it is no news any more, and it does not count as told.
        let (mut e, fake) = start();
        fake.full.set(true);
        assert!((0..20).all(|i| e.tick(t + ms(250 * i)).look.is_none()));
        fake.full.set(false);
        assert!((20..40).all(|i| e.tick(t + ms(250 * i)).look.is_none()));
        e.look(goal("a", 1), t + ms(10_000));
        assert!(e.tick(t + ms(10_000)).look.is_some());
        // The user has gone on meanwhile.
        let (mut e, _) = start();
        e.clicked("a", t + ms(100));
        assert!((1..20).all(|i| e.tick(t + ms(250 * i)).look.is_none()));
    }

    #[test]
    fn each_process_is_told_once_to_look_for_its_tab() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10), ("b", 2, 10)], t);
        e.ready();
        e.clicked("a", t);
        e.clicked("b", t);
        let told = |e: &mut Engine<Fake>, session, pid| {
            e.look(goal(session, pid), t);
            e.tick(t).look.is_some()
        };
        assert!(told(&mut e, "a", 1));
        assert!(!told(&mut e, "a", 1));
        assert!(told(&mut e, "b", 2));
        // Resumed in another process, and what was meant for the old one comes too late.
        e.event(event("a", Kind::Working), Some(3), t);
        assert!(!told(&mut e, "a", 1));
        assert!(told(&mut e, "a", 3));
        assert!(!told(&mut e, "a", 3));
    }

    #[test]
    fn the_window_that_really_holds_the_tab_takes_the_place_of_the_guess() {
        let t = Instant::now();
        let start = || {
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            fake.owners.borrow_mut().extend([(50, 5), (10, 6), (20, 6)]);
            fake.front.set(50);
            e.ready();
            e.tick(t);
            assert_eq!(e.clicked("a", t), Some(10));
            (e, fake)
        };
        let to = |e: &Engine<Fake>| e.way_back.as_ref().map(|way| way.to.clone());
        let (mut e, fake) = start();
        e.found(&goal("a", 1), 10, 20);
        assert_eq!((e.terminals["a"].window, to(&e)), (Some(20), Some(vec![10, 20])));
        // On to the next session from there, the way back still leads to where it began.
        fake.front.set(20);
        e.tick(t);
        e.event(event("b", waiting()), Some(2), t);
        found(&mut e, "b", Some(30));
        assert_eq!(e.clicked("b", t), Some(30));
        assert_eq!(e.way_back.as_ref().map(|way| way.window), Some(50));
        // The guess was right, the window is gone, or the session went on elsewhere.
        let (mut e, fake) = start();
        fake.dead.borrow_mut().push(21);
        for (goal, found) in [(goal("a", 1), 10), (goal("a", 1), 21), (goal("a", 9), 20), (goal("c", 1), 20)] {
            e.found(&goal, 10, found);
            assert_eq!((e.terminals["a"].window, to(&e)), (Some(10), Some(vec![10])));
        }
        // The user was there all along.
        e.found(&goal("a", 1), 10, 50);
        assert_eq!((e.terminals["a"].window, to(&e)), (Some(50), None));
    }

    #[test]
    fn a_wrong_guess_about_the_window_does_not_let_the_video_go_on() {
        let t = Instant::now();
        for (told, resumes) in [(true, 0), (false, 1)] {
            let (mut e, fake) = paused(1, t);
            // The user was in the other window of the terminal, where the session really is.
            fake.owners.borrow_mut().insert(20, 1);
            fake.front.set(20);
            e.tick(t + ms(500));
            assert_eq!(e.clicked("a", t + ms(1000)), Some(10));
            if told {
                e.found(&goal("a", 1), 10, 20);
            }
            let videos = (0..40).flat_map(|i| e.tick(t + ms(1000 + 250 * i)).video);
            assert_eq!(videos.filter(|action| *action == Action::ResumeVideo).count(), resumes);
        }
    }

    #[test]
    fn every_stage_raises_the_overlay_once() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        for seconds in [0, 10, 15, 20, 30, 40] {
            let at = t + Duration::from_secs(seconds);
            assert!(e.tick(at).raise);
            assert!(!e.tick(at + ms(250)).raise);
        }
    }

    #[test]
    fn click_without_window_only_silences() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        assert_eq!(e.clicked("a", t), None);
        e.ready();
        assert_eq!(e.tick(t).payload.unwrap().view.stage, Stage::Calm);
    }

    #[test]
    fn video_pauses_once_and_stays_paused_until_answered_at_sulk() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        for quarter in 0..240 {
            let expected: &[Action] = if quarter == 120 { &[Action::PauseVideo] } else { &[] };
            assert_eq!(e.tick(t + ms(quarter * 250)).video, expected, "at {quarter} / 4 s");
        }
        assert_eq!((e.view.stage, pauses(&e.view)), (Stage::Sulk, true));
        // Going there is not the answer yet.
        assert_eq!(e.clicked("a", t), Some(10));
        assert_eq!(e.tick(t + ms(60_000)).video, []);
        assert_eq!(e.view.stage, Stage::Calm);
        e.event(event("a", answer()), Some(1), t + ms(70_000));
        assert_eq!(e.tick(t + ms(70_000)).video, [Action::ResumeVideo]);
        assert_eq!(e.tick(t + ms(70_250)).video, []);
    }

    #[test]
    fn finished_or_failed_turn_never_touches_the_video() {
        for (kind, mood) in [(Kind::Done { background: false }, Mood::Done), (Kind::Failed, Mood::Failed)] {
            let t = Instant::now();
            let (mut e, _) = engine(&[], t);
            e.event(event("a", kind), None, t);
            for quarter in 0..240 {
                assert_eq!(e.tick(t + ms(quarter * 250)).video, []);
            }
            assert_eq!((e.view.mood, e.view.stage), (mood, Stage::Sulk));
            e.clicked("a", t);
            assert_eq!(e.tick(t + ms(60_000)).video, []);
        }
    }

    #[test]
    fn video_resumes_however_the_alert_ends() {
        let done = Kind::Done { background: false };
        let kinds = [answer(), Kind::Interrupted, Kind::Closed, Kind::Working, done, Kind::Failed];
        // `None`: a click, with no window to go to.
        for end in kinds.into_iter().map(Some).chain([None]) {
            let t = Instant::now();
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            let late = t + Duration::from_secs(60);
            assert_eq!(e.tick(late).video, [Action::PauseVideo]);
            match end {
                None => {
                    fake.dead.borrow_mut().push(10);
                    assert_eq!(e.clicked("a", late), None);
                }
                Some(kind) => drop(e.event(event("a", kind), Some(1), late)),
            }
            assert_eq!(e.tick(late).video, [Action::ResumeVideo]);
        }
    }

    #[test]
    fn unwanted_pause_never_touches_the_video() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.settings(&Settings { pause: false, ..Settings::default() });
        for s in 0..60 {
            assert_eq!(e.tick(t + Duration::from_secs(s)).video, []);
        }
        assert_eq!(e.view.stage, Stage::Sulk); // everything else goes on
        assert_eq!(e.clicked("a", t), Some(10));
        assert_eq!(e.tick(t + Duration::from_secs(60)).video, []);
    }

    #[test]
    fn pause_setting_applies_in_the_middle_of_an_alert() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        let late = t + Duration::from_secs(30);
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
        e.settings(&Settings { pause: false, ..Settings::default() });
        assert_eq!(e.tick(late).video, [Action::ResumeVideo]);
        assert_eq!(e.tick(late).video, []);
        e.settings(&Settings::default());
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
    }

    #[test]
    fn patience_applies_in_the_middle_of_an_alert() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        let at = t + Duration::from_secs(10);
        for (patience, stage) in
            [(Patience::Normal, Stage::Center), (Patience::Calm, Stage::Bubble), (Patience::Hasty, Stage::Flushed)]
        {
            e.settings(&Settings { patience, ..Settings::default() });
            e.tick(at);
            assert_eq!(e.view.stage, stage);
        }
    }

    #[test]
    fn demo_shows_every_stage_and_never_touches_the_video() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.demo(t);
        let (mut stages, mut raised) = (Vec::new(), 0);
        for step in 0..60 {
            let tick = e.tick(t + ms(step * 250));
            assert_eq!(tick.video, []);
            raised += usize::from(tick.raise);
            stages.extend(tick.payload.map(|p| p.view.stage));
        }
        assert_eq!(stages, [
            Stage::Bubble, Stage::Center, Stage::Impatient, Stage::Flushed, Stage::Pause, Stage::Sulk, Stage::Calm,
        ]);
        assert_eq!(raised, 6);
        assert!(e.demo.is_none());
    }

    #[test]
    fn click_or_real_alert_ends_the_demo() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        e.demo(t);
        let shown = e.tick(t).payload.unwrap().view;
        assert_eq!(e.clicked(shown.session.as_deref().unwrap(), t), None);
        assert_eq!(e.tick(t).payload.unwrap().view.stage, Stage::Calm);

        e.demo(t);
        let demo = e.tick(t + ms(9000)).payload.unwrap().view;
        assert_eq!(demo.stage, Stage::Pause);
        assert_ne!(demo.alert, shown.alert);
        e.event(event("a", waiting()), None, t + ms(9000));
        let tick = e.tick(t + ms(9000));
        let real = tick.payload.unwrap().view;
        assert_eq!((real.session.as_deref(), real.stage, tick.raise), (Some("a"), Stage::Bubble, true));
        assert_eq!(tick.video, []);
        // It does not come back once the alert is over, nor start during one.
        e.demo(t + ms(9000));
        e.tick(t + ms(9000));
        e.event(event("a", Kind::Closed), None, t + ms(9250));
        assert_eq!(e.tick(t + ms(9250)).payload.unwrap().view.stage, Stage::Calm);
    }

    const MINUTE: Duration = Duration::from_secs(60);

    fn calm(tick: &Tick) -> bool {
        tick.payload.as_ref().is_none_or(|p| p.view.stage == Stage::Calm && p.view.text.is_empty())
    }

    #[test]
    fn mute_silences_every_alert_and_resumes_the_video() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        let late = t + Duration::from_secs(60);
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
        e.mute(Mute::For(5 * MINUTE), late);
        assert!(e.muted());
        let tick = e.tick(late);
        assert_eq!(tick.video, [Action::ResumeVideo]);
        assert!(!tick.raise && calm(&tick));
        e.event(event("b", Kind::Failed), None, late);
        for second in 0..299 {
            let tick = e.tick(late + Duration::from_secs(second));
            assert!(tick.video.is_empty() && !tick.raise && calm(&tick), "{second}");
        }
    }

    #[test]
    fn the_page_hears_of_a_mute() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.ready();
        let first = e.tick(t).payload.unwrap();
        assert!(!first.muted);
        // Nothing else changes, and it is told in the same tick.
        e.mute(Mute::For(ms(1000)), t);
        let muted = e.tick(t).payload.unwrap();
        assert_eq!(muted, Payload { muted: true, ..first.clone() });
        assert_eq!(serde_json::to_value(&muted).unwrap()["muted"], true);
        assert!(e.tick(t + ms(999)).payload.is_none());
        assert_eq!(e.tick(t + ms(1000)).payload, Some(first.clone())); // it ran out
        e.mute(Mute::For(ms(1000)), t + ms(1000));
        assert!(e.tick(t + ms(1000)).payload.unwrap().muted);
        e.mute(Mute::End, t + ms(1100));
        assert_eq!(e.tick(t + ms(1100)).payload, Some(first)); // it was ended
    }

    #[test]
    fn hiding_silences_and_hides_until_it_is_ended() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        let late = t + MINUTE;
        assert_eq!(e.tick(late).video, [Action::PauseVideo]);
        e.mute(Mute::Hide, late);
        let tick = e.tick(late);
        assert_eq!(tick.video, [Action::ResumeVideo]);
        assert!(!tick.raise && calm(&tick) && !e.idle());
        let payload = tick.payload.unwrap();
        assert!(payload.muted && payload.hidden && !payload.visible);
        e.event(event("b", Kind::Failed), None, late);
        for minute in 1..600 {
            let tick = e.tick(late + minute * MINUTE);
            assert!(tick.video.is_empty() && !tick.raise && calm(&tick), "{minute}");
            assert!(tick.payload.is_none_or(|p| !p.visible && p.hint.is_none() && p.summary.is_none()));
        }
        let end = late + 600 * MINUTE;
        e.mute(Mute::End, end);
        let tick = e.tick(end);
        let payload = tick.payload.unwrap();
        assert!(tick.raise && payload.visible && !payload.muted && !payload.hidden);
        assert_eq!(payload.view.stage, Stage::Bubble);
    }

    #[test]
    fn hiding_and_a_timed_mute_replace_each_other() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        let seen = |e: &mut Engine<Fake>, now| {
            let payload = e.tick(now).payload.unwrap();
            (payload.muted, payload.hidden, payload.visible)
        };
        e.mute(Mute::For(5 * MINUTE), t);
        assert_eq!(seen(&mut e, t), (true, false, true));
        e.mute(Mute::Hide, t);
        assert_eq!(seen(&mut e, t), (true, true, false));
        assert!(e.tick(t + 6 * MINUTE).payload.is_none(), "the time is gone");
        e.mute(Mute::For(5 * MINUTE), t + 6 * MINUTE);
        assert_eq!(seen(&mut e, t + 6 * MINUTE), (true, false, true));
        assert_eq!(seen(&mut e, t + 11 * MINUTE), (false, false, true));
        assert_eq!(e.view.stage, Stage::Bubble);
    }

    #[test]
    fn the_demo_shows_a_hidden_creature_only_while_it_runs() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.mute(Mute::Hide, t);
        e.tick(t);
        e.demo(t);
        assert!(e.tick(t).payload.unwrap().visible);
        assert!(!e.tick(t + ms(DEMO_END)).payload.unwrap().visible);
        // Hiding ends one that runs.
        e.demo(t + MINUTE);
        e.tick(t + MINUTE);
        e.mute(Mute::Hide, t + MINUTE);
        let tick = e.tick(t + MINUTE);
        assert!(calm(&tick) && !tick.payload.unwrap().visible);
    }

    #[test]
    fn the_shortcut_does_not_show_a_hidden_creature() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.tick(t);
        e.mute(Mute::Hide, t);
        assert_eq!(e.shortcut(t), None); // before the next tick
        assert!(!e.tick(t).payload.unwrap().visible);
        assert_eq!(e.shortcut(t), None);
        assert!(e.tick(t).payload.is_none() && e.hidden());
        e.mute(Mute::End, t);
        e.tick(t);
        assert_eq!(e.view.stage, Stage::Bubble, "nothing was seen");
    }

    #[test]
    fn an_end_nobody_can_see_keeps_the_app_only_during_a_timed_mute() {
        let t = Instant::now();
        for (mute, stays) in [(Mute::For(30 * MINUTE), true), (Mute::Hide, false)] {
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            e.event(event("a", DONE), Some(1), t);
            e.mute(mute, t);
            e.tick(t);
            assert!(!e.deserted(t) && !e.deserted(t + DESERTED), "it still runs");
            let end = t + MINUTE;
            fake.lives.borrow_mut().insert(1, Life::Gone);
            e.tick(end);
            assert!(!e.deserted(end));
            assert_eq!(e.deserted(end + DESERTED), !stays);
            // Shown again in time, the end is told first.
            e.mute(Mute::End, end + DESERTED);
            e.tick(end + DESERTED);
            assert!(!e.deserted(end + DESERTED) && e.view.stage == Stage::Bubble);
        }
    }

    #[test]
    fn a_snoozed_alert_keeps_its_time_after_hiding() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.tick(t);
        snooze(&mut e, t);
        e.mute(Mute::Hide, t);
        e.tick(t);
        e.mute(Mute::End, t + MINUTE);
        e.tick(t + 3 * MINUTE - ms(1));
        assert_eq!(e.view.stage, Stage::Calm);
        e.tick(t + 3 * MINUTE);
        assert_eq!(e.view.stage, Stage::Bubble);
    }

    #[test]
    fn the_page_can_ask_for_every_mute() {
        let ask = |json| serde_json::from_str::<Mute>(json).ok();
        assert_eq!(ask(r#"{"for":5}"#), Some(Mute::For(5 * MINUTE)));
        assert_eq!(ask(r#""hide""#), Some(Mute::Hide));
        assert_eq!(ask(r#""end""#), Some(Mute::End));
        assert_eq!(ask(r#"{"for":99999999999}"#), None);
    }

    #[test]
    fn the_tooltip_tells_the_mutes_apart() {
        assert_eq!(tooltip(false, false), "Masaüstü Maskotu");
        assert_eq!(tooltip(true, false), "Masaüstü Maskotu (susturuldu)");
        assert_eq!(tooltip(true, true), "Masaüstü Maskotu (gizli, susturuldu)");
    }

    #[test]
    fn mute_runs_out_and_unseen_alerts_start_anew() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        let before = e.tick(t).payload.unwrap().view.alert;
        e.mute(Mute::For(5 * MINUTE), t);
        e.tick(t);
        let end = t + 5 * MINUTE;
        let tick = e.tick(end);
        assert!(!e.muted() && tick.raise);
        let view = tick.payload.unwrap().view;
        assert_eq!(view.stage, Stage::Bubble);
        assert_ne!(view.alert, before);
        e.tick(end + Duration::from_secs(10));
        assert_eq!(e.view.stage, Stage::Center);
    }

    #[test]
    fn mute_restarts_from_now_and_can_be_ended() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.mute(Mute::For(5 * MINUTE), t);
        e.mute(Mute::For(5 * MINUTE), t + 4 * MINUTE);
        e.tick(t + 6 * MINUTE);
        assert!(e.muted());
        e.mute(Mute::End, t + 7 * MINUTE);
        e.tick(t + 7 * MINUTE);
        assert!(!e.muted());
        assert_eq!(e.view.stage, Stage::Bubble);
        // Ending a mute that is not there changes nothing.
        e.mute(Mute::End, t + 8 * MINUTE);
        e.tick(t + 8 * MINUTE);
        assert_eq!(e.view.stage, Stage::Sulk);
    }

    #[test]
    fn looking_at_the_window_while_muted_counts_as_seen() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.mute(Mute::For(30 * MINUTE), t);
        fake.front.set(10);
        e.tick(t);
        fake.front.set(0);
        e.mute(Mute::End, t + MINUTE);
        e.tick(t + MINUTE);
        assert_eq!(e.view.stage, Stage::Calm);
    }

    #[test]
    fn a_click_while_muted_marks_seen_only_what_it_can_bring_forward() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.event(event("b", waiting()), None, t);
        e.mute(Mute::For(5 * MINUTE), t);
        e.tick(t);
        assert_eq!(e.clicked("b", t), None);
        assert_eq!(e.clicked("a", t), Some(10));
        e.mute(Mute::End, t + MINUTE);
        e.tick(t + MINUTE);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Bubble));
        assert!(!e.view.text.contains("(+"));
    }

    #[test]
    fn demo_works_while_muted() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.mute(Mute::For(5 * MINUTE), t);
        e.tick(t);
        e.demo(t);
        let tick = e.tick(t + ms(2000));
        assert!(tick.raise && tick.video.is_empty());
        assert_eq!(tick.payload.unwrap().view.stage, Stage::Center);
    }

    #[test]
    fn a_held_creature_catches_the_mouse_everywhere_until_any_ending() {
        let t = Instant::now();
        let rect = Some(Rect { x: 10, y: 10, width: 10, height: 10 });
        let held = || {
            let mut grip = Grip::default();
            grip.set_rect(rect);
            assert!(grip.catches(15, 15) && !grip.catches(500, 500));
            grip.hold(true, t);
            assert_eq!(grip.poll(true, false, t), None);
            assert!(grip.catches(500, 500));
            grip
        };
        type End = fn(&mut Grip, Instant) -> Option<Ending>;
        let endings: [(End, Option<Ending>); 4] = [
            // Let go or lost capture, told by the page.
            (|g, t| { g.hold(false, t); None }, None),
            // Hidden, or the page was loaded again.
            (|g, _| { g.set_rect(None); None }, None),
            // The page says nothing.
            (|g, t| g.poll(false, false, t), Some(Ending::Released)),
            (|g, t| g.poll(true, true, t), Some(Ending::Cancelled)),
        ];
        for (end, expected) in endings {
            let mut grip = held();
            assert_eq!(end(&mut grip, t), expected);
            assert!(!grip.catches(500, 500));
            assert_eq!(grip.poll(false, true, t), None); // told once
        }
        // The creature moving along does not end it.
        let mut grip = held();
        grip.set_rect(rect);
        assert!(grip.catches(500, 500));
    }

    #[test]
    fn the_balloon_and_the_menu_take_clicks_only_while_they_are_there() {
        let rect = |x| Some(Rect { x, y: 0, width: 10, height: 10 });
        let shown = || {
            let mut grip = Grip::default();
            grip.set_rect(rect(0));
            grip.set_card(rect(100));
            grip.set_balloon(rect(200));
            assert!([5, 105, 205].into_iter().all(|x| grip.catches(x, 5)));
            assert!([50, 110, 210].into_iter().all(|x| !grip.catches(x, 5)));
            grip
        };
        type End = fn(&mut Grip);
        let endings: [End; 3] = [
            // Hidden, or the page was loaded again.
            |g| {
                g.set_rect(None);
                g.set_rect(Some(Rect { x: 0, y: 0, width: 10, height: 10 }));
            },
            // On another monitor, before the page has told where they are now.
            |g| {
                g.moved((1000, 0));
                g.moved((0, 0));
            },
            |g| {
                g.set_card(None);
                g.set_balloon(None);
            },
        ];
        for end in endings {
            let mut grip = shown();
            end(&mut grip);
            assert!(grip.catches(5, 5) && !grip.catches(105, 5) && !grip.catches(205, 5));
        }
        // The overlay is put back where it was: the page has nothing new to tell.
        let mut grip = shown();
        grip.moved((0, 0));
        assert!(grip.catches(105, 5) && grip.catches(205, 5));
        // Neither is there without the creature.
        grip.set_rect(None);
        grip.set_card(rect(100));
        grip.set_balloon(rect(200));
        assert!(!grip.catches(105, 5) && !grip.catches(205, 5));
    }

    #[test]
    fn a_balloon_does_not_keep_the_app_busy() {
        let rect = Some(Rect { x: 0, y: 0, width: 10, height: 10 });
        let mut grip = Grip::default();
        grip.set_rect(rect);
        grip.set_balloon(rect);
        assert!(!grip.busy(Instant::now())); // the engine knows of the alert or the hint
    }

    #[test]
    fn the_page_knows_the_session_of_the_demo() {
        let page = include_str!("../../src/balloon.ts");
        assert!(page.contains(&format!("DEMO = \"{DEMO_SESSION}\"")));
    }

    #[test]
    fn a_button_windows_never_reports_ends_the_hold_in_time() {
        let t = Instant::now();
        let mut grip = Grip::default();
        grip.hold(true, t);
        assert!(!grip.catches(0, 0)); // nothing on screen to hold
        grip.set_rect(Some(Rect { x: 0, y: 0, width: 1, height: 1 }));
        grip.hold(true, t);
        assert_eq!(grip.poll(false, false, t + UNSEEN - ms(1)), None);
        assert_eq!(grip.poll(false, false, t + UNSEEN), Some(Ending::Released));
    }

    #[test]
    fn fullscreen_needs_to_be_stable_but_alerts_do_not_wait() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        e.ready();
        assert!(e.tick(t).payload.unwrap().visible);
        fake.full.set(true);
        assert!(e.tick(t + ms(250)).payload.is_none());
        assert!(e.tick(t + ms(500)).payload.is_none());
        assert!(!e.tick(t + ms(750)).payload.unwrap().visible);
        e.event(event("a", waiting()), None, t + ms(800));
        let tick = e.tick(t + ms(800));
        assert!(tick.payload.unwrap().visible && tick.raise);
        assert!(!e.tick(t + ms(1000)).raise);
        // A short blink out of fullscreen changes nothing.
        e.event(event("a", Kind::Closed), None, t + ms(1100));
        fake.full.set(false);
        assert!(!e.tick(t + ms(1100)).payload.unwrap().visible);
        fake.full.set(true);
        assert!(e.tick(t + ms(1350)).payload.is_none());
    }

    #[derive(Default)]
    struct Speaker {
        playing: AtomicBool,
    }

    impl Player for Arc<Speaker> {
        type Session = ();
        fn playing(&self) -> Vec<()> {
            std::thread::sleep(ms(100)); // a slow WinRT call
            if self.playing.load(SeqCst) { vec![()] } else { Vec::new() }
        }
        fn playback(&self, _: &()) -> Playback {
            if self.playing.load(SeqCst) { Playback::Playing } else { Playback::Paused }
        }
        fn pause(&self, _: &()) -> bool {
            self.playing.store(false, SeqCst);
            true
        }
        fn play(&self, _: &()) -> bool {
            self.playing.store(true, SeqCst);
            true
        }
    }

    #[test]
    fn slow_pause_cannot_outlast_a_newer_resume() {
        let speaker = Arc::new(Speaker::default());
        speaker.playing.store(true, SeqCst);
        let shared = speaker.clone();
        let video = video_worker(move || shared);
        video.send(Video::Pause).unwrap();
        video.send(Video::Resume).unwrap();
        stop_video(&video);
        assert!(speaker.playing.load(SeqCst));
    }

    #[test]
    fn exit_resumes_the_video() {
        let speaker = Arc::new(Speaker::default());
        speaker.playing.store(true, SeqCst);
        let shared = speaker.clone();
        let video = video_worker(move || shared);
        video.send(Video::Pause).unwrap();
        stop_video(&video);
        assert!(speaker.playing.load(SeqCst));
    }

    #[test]
    fn video_the_user_restarted_is_let_go() {
        let speaker = Arc::new(Speaker::default());
        speaker.playing.store(true, SeqCst);
        let shared = speaker.clone();
        let video = video_worker(move || shared);
        video.send(Video::Pause).unwrap();
        std::thread::sleep(WATCH * 3);
        speaker.playing.store(true, SeqCst);
        std::thread::sleep(WATCH * 3);
        speaker.playing.store(false, SeqCst); // the user pauses it
        stop_video(&video);
        assert!(!speaker.playing.load(SeqCst));
    }

    #[test]
    fn video_restarted_right_after_the_pause_is_let_go() {
        let speaker = Arc::new(Speaker::default());
        speaker.playing.store(true, SeqCst);
        let shared = speaker.clone();
        let video = video_worker(move || shared);
        video.send(Video::Pause).unwrap();
        while speaker.playing.load(SeqCst) {
            std::thread::sleep(ms(5));
        }
        std::thread::sleep(ms(120)); // sooner than the usual watch would notice the pause
        speaker.playing.store(true, SeqCst);
        std::thread::sleep(WATCH * 2);
        speaker.playing.store(false, SeqCst); // the user pauses it
        stop_video(&video);
        assert!(!speaker.playing.load(SeqCst));
    }

    #[test]
    fn cursor_inside_hitbox() {
        let rect = Rect { x: 10, y: 20, width: 5, height: 5 };
        assert!(rect.contains(10, 20) && rect.contains(14, 24));
        assert!(!rect.contains(15, 20) && !rect.contains(10, 19));
    }

    fn screen(name: &str, x: i32) -> Screen {
        Screen { name: name.into(), x, y: 0, width: 1920, height: 1080 }
    }

    /// Two screens with the video on the second, and a ready page.
    fn two_screens(t: Instant) -> (Engine<Fake>, Fake) {
        let fake = Fake::default();
        *fake.screens.borrow_mut() = vec![screen("1", 0), screen("2", -1920)];
        *fake.video.borrow_mut() = Some(screen("2", -1920));
        let mut engine = Engine::new(fake.clone());
        engine.ready();
        assert!(engine.tick(t).screen.is_none());
        (engine, fake)
    }

    #[test]
    fn an_alert_goes_to_the_screen_of_the_video_and_back() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        let tick = e.tick(t);
        assert_eq!(tick.screen, Some(screen("2", -1920)));
        assert!(tick.payload.is_some());
        // A later stage or a further alert stays where it is.
        *fake.video.borrow_mut() = None;
        e.event(event("b", waiting()), None, t + ms(100));
        assert_eq!(e.tick(t + ms(11_000)).screen, None);
        e.event(event("a", Kind::Closed), None, t + ms(11_000));
        assert_eq!(e.tick(t + ms(11_100)).screen, None);
        e.event(event("b", Kind::Closed), None, t + ms(12_000));
        assert_eq!(e.tick(t + ms(12_000)).screen, None);
        assert_eq!(e.tick(t + ms(14_999)).screen, None);
        assert_eq!(e.tick(t + ms(15_000)).screen, Some(screen("1", 0)));
        assert_eq!(e.tick(t + ms(16_000)).screen, None);
    }

    #[test]
    fn a_slow_lookup_holds_the_alert_only_briefly() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        let tick = e.tick(t);
        assert!(tick.payload.is_none() && tick.screen.is_none());
        assert!(e.wait() < ms(50));
        assert!(e.tick(t + PICK - ms(1)).payload.is_none());
        let tick = e.tick(t + PICK);
        assert!(tick.payload.is_some() && tick.screen.is_none());
        assert_eq!(e.wait(), TICK);
        assert!(PICK <= ms(300));
    }

    #[test]
    fn a_late_answer_moves_before_the_alert_is_shown() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t).payload.is_none());
        fake.finding.borrow()[0].send(Some(screen("2", -1920))).unwrap();
        fake.listening.borrow()[0].send(true).unwrap();
        let tick = e.tick(t + ms(50));
        assert_eq!(tick.screen, Some(screen("2", -1920)));
        assert!(tick.payload.unwrap().quiet);
    }

    #[test]
    fn an_alert_is_raised_and_moved_when_it_is_shown() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        let quiet = |tick: Tick| !tick.raise && tick.screen.is_none() && tick.payload.is_none();
        assert!(quiet(e.tick(t)));
        fake.finding.borrow()[0].send(Some(screen("2", -1920))).unwrap();
        // The screen is known, the microphone not yet.
        assert!(quiet(e.tick(t + ms(50))));
        assert_eq!(e.shortcut(t), None);
        fake.listening.borrow()[0].send(false).unwrap();
        let tick = e.tick(t + ms(60));
        assert!(tick.raise && tick.payload.is_some());
        assert_eq!(tick.screen, Some(screen("2", -1920)));
        assert!(!e.tick(t + ms(70)).raise);
    }

    #[test]
    fn an_alert_that_ends_before_it_is_shown_moves_nothing() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        fake.finding.borrow()[0].send(Some(screen("2", -1920))).unwrap();
        e.tick(t + ms(50));
        e.event(event("a", Kind::Closed), None, t + ms(60));
        for at in [60, 310, 5000] {
            let tick = e.tick(t + ms(at));
            assert!(!tick.raise && tick.screen.is_none(), "{at}");
        }
    }

    #[test]
    fn an_alert_shown_in_the_hand_stays_there_after_the_drop() {
        // Held past the way home, until after the next alert.
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        e.moved(screen("2", -1920), Move::Done);
        e.held(true);
        e.event(event("a", Kind::Closed), None, t + ms(1000));
        e.tick(t + ms(1000));
        e.tick(t + ms(9000));
        *fake.video.borrow_mut() = None;
        e.event(event("b", waiting()), None, t + ms(9100));
        assert!(e.tick(t + ms(9100)).payload.is_some());
        e.held(false);
        assert_eq!(e.tick(t + ms(9200)).screen, None);
        e.event(event("b", Kind::Closed), None, t + ms(10_000));
        e.tick(t + ms(10_000));
        assert_eq!(e.tick(t + ms(13_000)).screen, Some(screen("1", 0)));

        // Picked up while the screen was looked for.
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        e.held(true);
        fake.finding.borrow()[0].send(Some(screen("2", -1920))).unwrap();
        fake.listening.borrow()[0].send(false).unwrap();
        let tick = e.tick(t + ms(50));
        assert!(tick.payload.is_some() && tick.screen.is_none());
        e.held(false);
        assert_eq!(e.tick(t + ms(300)).screen, None);
    }

    #[test]
    fn a_move_refused_by_the_hand_is_not_made_up_for_during_the_alert() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t).screen.is_some());
        e.moved(screen("2", -1920), Move::Held);
        assert_eq!(e.tick(t + ms(250)).screen, None);

        // On the way home it is.
        let (mut e, _) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        e.moved(screen("2", -1920), Move::Done);
        e.event(event("a", Kind::Closed), None, t + ms(1000));
        e.tick(t + ms(1000));
        assert_eq!(e.tick(t + ms(4000)).screen, Some(screen("1", 0)));
        e.moved(screen("1", 0), Move::Held);
        assert_eq!(e.tick(t + ms(4250)).screen, Some(screen("1", 0)));
        e.moved(screen("1", 0), Move::Done);
        assert_eq!(e.tick(t + ms(4500)).screen, None);
    }

    #[test]
    fn a_failed_move_is_made_again_a_few_times() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        fake.askew.set(true);
        for _ in 0..TRIES {
            assert_eq!(e.tick(t).screen, Some(screen("2", -1920)));
            assert_eq!(e.tick(t).screen, None); // not answered yet
            e.moved(screen("2", -1920), Move::Failed);
        }
        assert_eq!(e.tick(t).screen, None);
        // It still finds the way home.
        e.event(event("a", Kind::Closed), None, t);
        e.tick(t);
        assert_eq!(e.tick(t + RETURN).screen, Some(screen("1", 0)));
    }

    #[test]
    fn a_late_answer_does_not_undo_a_newer_move() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        fake.screens.borrow_mut().pop();
        assert_eq!(e.tick(t + ms(250)).screen, Some(screen("1", 0)));
        e.moved(screen("2", -1920), Move::Done);
        assert_eq!(e.tick(t + ms(500)).screen, None);
        e.moved(screen("1", 0), Move::Done);
        assert_eq!(e.tick(t + ms(750)).screen, None);
    }

    #[test]
    fn a_new_scale_puts_the_overlay_back_on_its_screen_once() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.askew.set(true);
        e.held(true);
        assert_eq!(e.tick(t).screen, None);
        e.held(false);
        assert_eq!(e.tick(t).screen, Some(screen("1", 0)));
        e.moved(screen("1", 0), Move::Held);
        assert_eq!(e.tick(t).screen, Some(screen("1", 0)));
        fake.askew.set(false);
        e.moved(screen("1", 0), Move::Done);
        assert_eq!(e.tick(t).screen, None);
    }

    #[test]
    fn an_alert_starting_in_the_hand_stays_though_the_way_home_was_ordered() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        e.moved(screen("2", -1920), Move::Done);
        e.event(event("a", Kind::Closed), None, t + ms(1000));
        e.tick(t + ms(1000));
        assert_eq!(e.tick(t + ms(4000)).screen, Some(screen("1", 0)));
        // Picked up before the move, and the next alert is there before the refusal.
        fake.slow.set(true);
        e.held(true);
        e.event(event("b", waiting()), None, t + ms(4250));
        assert!(e.tick(t + ms(4250)).payload.is_none());
        e.moved(screen("1", 0), Move::Held);
        e.held(false);
        fake.listening.borrow()[0].send(false).unwrap();
        let tick = e.tick(t + ms(4300));
        assert!(tick.payload.is_some() && tick.screen.is_none());
        assert_eq!(e.tick(t + ms(4550)).screen, None);
    }

    #[test]
    fn an_older_failure_costs_the_newer_move_no_try() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        fake.screens.borrow_mut().pop();
        assert_eq!(e.tick(t).screen, Some(screen("1", 0)));
        fake.askew.set(true);
        e.moved(screen("2", -1920), Move::Failed);
        for _ in 0..TRIES {
            assert_eq!(e.tick(t).screen, None);
            e.moved(screen("1", 0), Move::Failed);
            e.tick(t);
        }
        assert!(e.moving.is_none());
        assert_eq!(e.misses, TRIES);
    }

    #[derive(Default)]
    struct Log {
        refuses: Option<Move>,
        steps: RefCell<Vec<&'static str>>,
        carried: Cell<bool>,
    }

    impl Front for Log {
        fn place(&self, _: &Screen, carried: bool) -> Move {
            self.carried.set(carried);
            self.steps.borrow_mut().push("place");
            self.refuses.unwrap_or(Move::Done)
        }
        fn raise(&self) {
            self.steps.borrow_mut().push("raise");
        }
        fn tell_screen(&self) {
            self.steps.borrow_mut().push("screen");
        }
        fn tell_view(&self, _: Payload) {
            self.steps.borrow_mut().push("view");
        }
    }

    #[test]
    fn the_page_hears_of_an_alert_after_the_move() {
        let t = Instant::now();
        for (refuses, steps) in [
            (None, &["place", "raise", "screen", "view"][..]),
            (Some(Move::Failed), &["place", "raise", "screen", "view"]),
            (Some(Move::Held), &["place", "raise", "view"]),
        ] {
            let (mut e, _) = two_screens(t);
            e.event(event("a", waiting()), None, t);
            let log = Log { refuses, ..Log::default() };
            assert_eq!(present(&log, e.tick(t)), Some(refuses.unwrap_or(Move::Done)));
            assert_eq!(*log.steps.borrow(), steps);
        }
        // Nowhere to go.
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = None;
        e.event(event("a", waiting()), None, t);
        let log = Log::default();
        assert_eq!(present(&log, e.tick(t)), None);
        assert_eq!(*log.steps.borrow(), ["raise", "view"]);
    }

    #[test]
    fn a_held_creature_keeps_the_overlay_from_moving() {
        let grip = Mutex::new(Grip::default());
        {
            let mut grip = grip.lock().unwrap();
            grip.set_rect(Some(Rect { x: 0, y: 0, width: 1, height: 1 }));
            grip.hold(true, Instant::now());
        }
        // There is no window 0, so a move that is made fails.
        assert_eq!(place(0, &grip, &screen("2", -1920), false), Move::Held);
        grip.lock().unwrap().hold(false, Instant::now());
        assert_eq!(place(0, &grip, &screen("2", -1920), false), Move::Failed);
        assert_eq!(grip.lock().unwrap().origin, (0, 0));
    }

    /// Shrinks itself after the first move, as a window does that gets a smaller scale.
    unsafe extern "system" fn shrinking(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        thread_local!(static SHRUNK: Cell<bool> = const { Cell::new(false) });
        // SAFETY: the window is alive while it gets messages.
        unsafe {
            if message == WM_WINDOWPOSCHANGED && !SHRUNK.replace(true) {
                let _ = SetWindowPos(hwnd, None, -5, 7, 40, 30, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            DefWindowProcW(hwnd, message, w, l)
        }
    }

    #[test]
    fn a_window_resized_on_its_way_still_covers_the_screen() {
        // SAFETY: a window of this thread that is never shown, destroyed once.
        unsafe {
            let class = windows::core::w!("STATIC");
            let hwnd =
                CreateWindowExW(WS_EX_TOOLWINDOW, class, None, WS_POPUP, 0, 0, 9, 9, None, None, None, None)
                    .unwrap();
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, shrinking as *const () as isize);
            let wanted = Screen { name: "2".into(), x: -300, y: 20, width: 60, height: 50 };
            let grip = Mutex::new(Grip::default());
            assert_eq!(place(hwnd.0 as isize, &grip, &wanted, false), Move::Done);
            assert_eq!(grip.lock().unwrap().origin, (-300, 20));
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).unwrap();
            assert_eq!(rect, RECT { left: -300, top: 20, right: -240, bottom: 70 });
            DestroyWindow(hwnd).unwrap();
        }
    }

    /// Two monitors side by side, and the scale of each in percent: a big one and a small one.
    const BIG: (RECT, i32) = (RECT { left: 0, top: 0, right: 384, bottom: 216 }, 100);
    const SMALL: (RECT, i32) = (RECT { left: -192, top: 0, right: 0, bottom: 108 }, 175);

    thread_local! {
        static SCALE: Cell<i32> = const { Cell::new(100) };
        static RESIZES: Cell<u32> = const { Cell::new(0) };
    }

    /// Takes the scale of the monitor that most of it is on, and is resized by it, as tao does.
    unsafe extern "system" fn scaled(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: the window is alive while it gets messages.
        unsafe {
            if message == WM_WINDOWPOSCHANGED {
                let rect = area(hwnd.0 as isize).unwrap();
                let on = |monitor: RECT| {
                    let width = rect.right.min(monitor.right) - rect.left.max(monitor.left);
                    let height = rect.bottom.min(monitor.bottom) - rect.top.max(monitor.top);
                    width.max(0) * height.max(0)
                };
                let scale = if on(SMALL.0) > on(BIG.0) { SMALL.1 } else { BIG.1 };
                let old = SCALE.replace(scale);
                // Enough to see that it would never end.
                if scale != old && RESIZES.replace(RESIZES.get() + 1) < 20 {
                    let size = |length: i32| length * scale / old;
                    let (width, height) = (size(rect.right - rect.left), size(rect.bottom - rect.top));
                    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                    let _ = SetWindowPos(hwnd, None, rect.left, rect.top, width, height, flags);
                }
            }
            DefWindowProcW(hwnd, message, w, l)
        }
    }

    #[test]
    fn a_monitor_of_another_scale_is_covered_without_bouncing() {
        // SAFETY: a window of this thread that is never shown, destroyed once.
        unsafe {
            let class = windows::core::w!("STATIC");
            let hwnd =
                CreateWindowExW(WS_EX_TOOLWINDOW, class, None, WS_POPUP, 0, 0, 384, 216, None, None, None, None)
                    .unwrap();
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, scaled as *const () as isize);
            let grip = Mutex::new(Grip::default());
            for (monitor, scale) in [SMALL, BIG, SMALL] {
                RESIZES.set(0);
                let RECT { left: x, top: y, right, bottom } = monitor;
                let wanted = Screen { name: "2".into(), x, y, width: right - x, height: bottom - y };
                assert_eq!(place(hwnd.0 as isize, &grip, &wanted, true), Move::Done);
                assert_eq!((area(hwnd.0 as isize), SCALE.get()), (Some(monitor), scale));
                assert_eq!(RESIZES.get(), 1);
            }
            DestroyWindow(hwnd).unwrap();
        }
    }

    #[test]
    fn a_call_that_hangs_is_not_started_again() {
        let running = RefCell::new(None);
        let (free, hang) = mpsc::channel::<()>();
        let hung = alone(&running, move || hang.recv().is_ok());
        assert_eq!(alone(&running, || true).recv(), Err(mpsc::RecvError));
        free.send(()).unwrap();
        assert_eq!(hung.recv(), Ok(true));
        running.borrow_mut().take().unwrap().join().unwrap();
        assert_eq!(alone(&running, || true).recv(), Ok(true));
    }

    #[test]
    fn a_screen_that_disappears_or_changes_is_followed_at_once() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        let smaller = Screen { width: 1280, ..screen("2", -1280) };
        fake.screens.borrow_mut()[1] = smaller.clone();
        assert_eq!(e.tick(t + ms(250)).screen, Some(smaller));
        fake.screens.borrow_mut().pop();
        assert_eq!(e.tick(t + ms(500)).screen, Some(screen("1", 0)));
        // Back again: the running alert does not return to it.
        fake.screens.borrow_mut().push(screen("2", -1920));
        assert_eq!(e.tick(t + ms(750)).screen, None);
        // At home a new resolution is followed too.
        fake.screens.borrow_mut()[0].width = 1600;
        assert_eq!(e.tick(t + ms(1000)).screen.unwrap().width, 1600);
    }

    #[test]
    fn a_held_creature_is_never_moved() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.held(true);
        e.event(event("a", waiting()), None, t);
        let tick = e.tick(t);
        assert!(tick.screen.is_none() && tick.payload.is_some());
        e.held(false);
        assert_eq!(e.tick(t + ms(250)).screen, None);
        // Away, then picked up: it goes home only when let go.
        e.event(event("a", Kind::Closed), None, t + ms(500));
        e.tick(t + ms(500));
        e.event(event("b", waiting()), None, t + ms(750));
        assert!(e.tick(t + ms(750)).screen.is_some());
        e.held(true);
        e.event(event("b", Kind::Closed), None, t + ms(1000));
        e.tick(t + ms(1000));
        assert_eq!(e.tick(t + ms(9000)).screen, None);
        fake.screens.borrow_mut()[0].width = 1600;
        assert_eq!(e.tick(t + ms(9100)).screen, None);
        e.held(false);
        assert_eq!(e.tick(t + ms(9200)).screen.unwrap().name, "1");
    }

    #[test]
    fn the_demo_stays_on_the_primary_screen() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.demo(t);
        assert_eq!(e.tick(t).screen, None);
        e.event(event("a", waiting()), None, t + ms(100));
        assert!(e.tick(t + ms(100)).screen.is_some());
        e.event(event("a", Kind::Closed), None, t + ms(200));
        e.tick(t + ms(200));
        e.demo(t + ms(300));
        assert_eq!(e.tick(t + ms(300)).screen, Some(screen("1", 0)));
    }

    /// Lets the engine think that it is where it was told to go.
    fn arrive(e: &mut Engine<Fake>, tick: Tick) -> Screen {
        let screen = tick.screen.expect("no move");
        e.moved(screen.clone(), Move::Done);
        screen
    }

    fn lives_on(screen: &str) -> Settings {
        Settings { screen: Some(screen.into()), ..Settings::default() }
    }

    #[test]
    fn a_home_on_the_second_screen_is_where_it_returns() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.settings(&lives_on("2"));
        let tick = e.tick(t);
        assert!(!tick.carried);
        assert_eq!(arrive(&mut e, tick).name, "2");
        // Without a video the alert shows there.
        *fake.video.borrow_mut() = None;
        e.event(event("a", waiting()), None, t);
        let tick = e.tick(t);
        assert!(tick.screen.is_none() && tick.payload.is_some());
        e.event(event("a", Kind::Closed), None, t + ms(100));
        e.tick(t + ms(100));
        // With one it goes there, and comes back.
        *fake.video.borrow_mut() = Some(screen("1", 0));
        e.event(event("b", waiting()), None, t + ms(200));
        let tick = e.tick(t + ms(200));
        assert_eq!(arrive(&mut e, tick).name, "1");
        e.event(event("b", Kind::Closed), None, t + ms(1000));
        assert_eq!(e.tick(t + ms(1000)).screen, None);
        assert_eq!(e.tick(t + ms(3999)).screen, None);
        let tick = e.tick(t + ms(4000));
        assert_eq!(arrive(&mut e, tick).name, "2");
        // The reset takes it to the primary one.
        e.settings(&Settings::default());
        assert_eq!(e.tick(t + ms(4250)).screen, Some(screen("1", 0)));
    }

    #[test]
    fn a_missing_home_screen_falls_back_and_comes_back() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        let second = fake.screens.borrow_mut().pop().unwrap();
        e.settings(&lives_on("2"));
        assert_eq!(e.tick(t).screen, None);
        fake.screens.borrow_mut().push(second.clone());
        let tick = e.tick(t + ms(250));
        assert_eq!(arrive(&mut e, tick), second);
        fake.screens.borrow_mut().pop();
        let tick = e.tick(t + ms(500));
        assert_eq!(arrive(&mut e, tick), screen("1", 0));
        assert_eq!(e.tick(t + ms(60_000)).screen, None);
        fake.screens.borrow_mut().push(second.clone());
        assert_eq!(e.tick(t + ms(60_250)).screen, Some(second));
    }

    #[test]
    fn crossing_moves_a_held_creature() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.held(true);
        assert_eq!(e.tick(t).screen, None);
        e.cross("2", t);
        let tick = e.tick(t);
        assert!(tick.carried);
        assert_eq!(tick.screen, Some(screen("2", -1920)));
        // Asked again and again on the way: one move is enough.
        e.cross("2", t + ms(20));
        assert_eq!(e.tick(t + ms(20)).screen, None);
        e.moved(screen("2", -1920), Move::Done);
        for at in [250, 3000, 9000] {
            let tick = e.tick(t + ms(at));
            assert!(tick.screen.is_none() && !tick.carried, "{at}");
        }
        // And back in the same hold.
        e.cross("1", t + ms(9100));
        let tick = e.tick(t + ms(9100));
        assert!(tick.carried);
        assert_eq!(arrive(&mut e, tick), screen("1", 0));
        e.cross("2", t + ms(9200));
        let tick = e.tick(t + ms(9200));
        assert_eq!(arrive(&mut e, tick), screen("2", -1920));
        // Held for longer than the way home takes. Let go, it waits for its new home.
        e.tick(t + ms(20_000));
        e.held(false);
        assert_eq!(e.tick(t + ms(20_250)).screen, None);
        e.settings(&lives_on("2"));
        assert_eq!(e.tick(t + ms(20_500)).screen, None);
        assert_eq!(e.tick(t + ms(60_000)).screen, None);
    }

    #[test]
    fn an_unknown_screen_is_not_crossed_to() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        for held in [false, true] {
            e.held(held);
            for name in ["", "3", "2 "] {
                e.cross(name, t);
                let tick = e.tick(t);
                assert!(tick.screen.is_none() && !tick.carried, "{name}");
            }
        }
        // Nor does it cost the crossing before it.
        e.cross("2", t);
        e.cross("3", t);
        assert_eq!(e.tick(t).screen, Some(screen("2", -1920)));
    }

    #[test]
    fn a_cancelled_carry_goes_home() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.held(true);
        e.cross("2", t);
        let tick = e.tick(t);
        arrive(&mut e, tick);
        e.tick(t + ms(10_000));
        // Esc: no new home is saved.
        e.held(false);
        assert_eq!(e.tick(t + ms(10_100)).screen, None);
        assert_eq!(e.tick(t + ms(13_099)).screen, None);
        let tick = e.tick(t + ms(13_100));
        assert!(!tick.carried);
        assert_eq!(tick.screen, Some(screen("1", 0)));
    }

    #[test]
    fn a_crossing_in_flight_waits_for_its_new_home() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.tick(t + ms(60_000));
        e.cross("2", t + ms(60_100));
        let tick = e.tick(t + ms(60_100));
        assert!(tick.carried, "it may be caught again on the way");
        arrive(&mut e, tick);
        assert_eq!(e.tick(t + ms(63_099)).screen, None);
        e.settings(&lives_on("2"));
        assert_eq!(e.tick(t + ms(63_100)).screen, None);
        assert_eq!(e.tick(t + ms(90_000)).screen, None);
    }

    #[test]
    fn a_crossing_survives_a_failed_or_late_answer() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.askew.set(true);
        e.held(true);
        e.cross("2", t);
        for _ in 0..TRIES {
            let tick = e.tick(t);
            assert!(tick.carried);
            assert_eq!(tick.screen, Some(screen("2", -1920)));
            e.moved(screen("2", -1920), Move::Failed);
        }
        assert_eq!(e.tick(t).screen, None);
        e.held(false);
        assert_eq!(e.tick(t + ms(250)).screen, None);

        // Ordered home before it was picked up; the refusal comes after the crossing.
        let (mut e, _) = two_screens(t);
        e.settings(&lives_on("2"));
        assert_eq!(e.tick(t).screen, Some(screen("2", -1920)));
        e.held(true);
        e.cross("2", t);
        let tick = e.tick(t);
        assert!(tick.carried, "the first order may be refused");
        e.moved(screen("2", -1920), Move::Held);
        e.moved(screen("2", -1920), Move::Done);
        assert_eq!(e.tick(t).screen, None);

        // Let go before the answer.
        let (mut e, _) = two_screens(t);
        e.held(true);
        e.cross("2", t);
        assert!(e.tick(t).carried);
        e.held(false);
        assert_eq!(e.tick(t + ms(250)).screen, None);
        e.moved(screen("2", -1920), Move::Done);
        assert_eq!(e.tick(t + ms(500)).screen, None);
        assert_eq!(e.tick(t + ms(3250)).screen, Some(screen("1", 0)));
    }

    #[test]
    fn a_crossing_ends_with_its_screen() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        e.held(true);
        e.cross("2", t);
        fake.screens.borrow_mut().pop();
        assert_eq!(e.tick(t).screen, None);
        fake.screens.borrow_mut().push(screen("2", -1920));
        assert_eq!(e.tick(t).screen, None);

        // On its way there: it is brought back only when let go.
        e.cross("2", t);
        assert!(e.tick(t).carried);
        fake.screens.borrow_mut().pop();
        e.moved(screen("2", -1920), Move::Failed);
        assert_eq!(e.tick(t + ms(250)).screen, None);
        e.held(false);
        let tick = e.tick(t + ms(500));
        assert!(!tick.carried);
        assert_eq!(tick.screen, Some(screen("1", 0)));
    }

    #[test]
    fn an_alert_carried_to_another_screen_stays_there() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = None;
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t).screen.is_none());
        e.held(true);
        e.cross("2", t + ms(100));
        let tick = e.tick(t + ms(100));
        assert_eq!(arrive(&mut e, tick), screen("2", -1920));
        e.held(false);
        assert_eq!(e.tick(t + ms(250)).screen, None);
        assert_eq!(e.tick(t + ms(20_000)).screen, None);
        e.event(event("a", Kind::Closed), None, t + ms(21_000));
        e.tick(t + ms(21_000));
        assert_eq!(e.tick(t + ms(23_999)).screen, None);
        assert_eq!(e.tick(t + ms(24_000)).screen, Some(screen("1", 0)));

        // It starts in the hand, on the way.
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.held(true);
        e.cross("2", t);
        assert!(e.tick(t).carried);
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t + ms(10)).screen.is_none());
        e.moved(screen("2", -1920), Move::Done);
        assert!(e.tick(t + PICK + ms(10)).payload.is_some());
        e.held(false);
        assert_eq!(e.tick(t + ms(1000)).screen, None);
    }

    #[test]
    fn an_alert_in_flight_goes_to_the_video() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = Some(screen("1", 0));
        fake.slow.set(true);
        e.cross("2", t);
        assert!(e.tick(t).carried);
        e.event(event("a", waiting()), None, t);
        e.tick(t + ms(10));
        // The page has not heard of the alert yet.
        e.cross("2", t + ms(20));
        fake.finding.borrow()[0].send(Some(screen("1", 0))).unwrap();
        fake.listening.borrow()[0].send(false).unwrap();
        let tick = e.tick(t + ms(30));
        assert!(tick.payload.is_some() && !tick.carried);
        assert_eq!(tick.screen, Some(screen("1", 0)));
    }

    #[test]
    fn a_flight_does_not_take_an_alert_from_its_screen() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = Some(screen("1", 0));
        // Thrown before the alert, it gets to the edge once that is shown.
        e.held(true);
        e.tick(t);
        e.held(false);
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t + ms(100)).payload.is_some());
        e.cross("2", t + ms(200));
        let tick = e.tick(t + ms(200));
        assert!(tick.screen.is_none() && !tick.carried);
        assert_eq!(e.tick(t + ms(9000)).screen, None);

        // Thrown during the alert it crosses, and stays.
        e.held(true);
        e.tick(t + ms(9250));
        e.held(false);
        e.cross("2", t + ms(9500));
        let tick = e.tick(t + ms(9500));
        assert!(tick.carried);
        assert_eq!(arrive(&mut e, tick), screen("2", -1920));
        assert_eq!(e.tick(t + ms(20_000)).screen, None);

        // That says nothing about the next alert.
        e.event(event("a", Kind::Closed), None, t + ms(20_100));
        e.event(event("b", waiting()), None, t + ms(20_100));
        e.tick(t + ms(20_100));
        e.cross("1", t + ms(20_200));
        assert_eq!(e.tick(t + ms(20_200)).screen, None);
        // In the hand it always goes along.
        e.held(true);
        e.cross("1", t + ms(20_300));
        assert!(e.tick(t + ms(20_300)).carried);
    }

    #[test]
    fn a_throw_shorter_than_a_tick_is_noticed() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = None;
        // Let go before the alert.
        e.hand(false, Some(t));
        e.event(event("a", waiting()), None, t);
        e.tick(t + ms(100));
        e.hand(false, Some(t));
        e.cross("2", t + ms(200));
        assert_eq!(e.tick(t + ms(200)).screen, None);
        // Picked up and thrown since the last tick.
        e.hand(false, Some(t + ms(300)));
        assert!(!e.held);
        e.cross("2", t + ms(300));
        assert_eq!(e.tick(t + ms(300)).screen, Some(screen("2", -1920)));
    }

    #[test]
    fn a_running_alert_keeps_its_screen() {
        // Its home is plugged in again.
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        *fake.video.borrow_mut() = None;
        let second = fake.screens.borrow_mut().pop().unwrap();
        e.settings(&lives_on("2"));
        e.event(event("a", waiting()), None, t);
        assert!(e.tick(t).payload.is_some());
        fake.screens.borrow_mut().push(second.clone());
        assert_eq!(e.tick(t + ms(250)).screen, None);
        e.event(event("a", Kind::Closed), None, t + ms(500));
        assert_eq!(e.tick(t + ms(500)).screen, None);
        assert_eq!(e.tick(t + ms(3499)).screen, None);
        let tick = e.tick(t + ms(3500));
        assert_eq!(arrive(&mut e, tick), second);

        // It is sent to the primary one.
        let t = t + ms(10_000);
        e.event(event("b", waiting()), None, t);
        assert_eq!(e.tick(t).screen, None);
        e.settings(&Settings::default());
        assert_eq!(e.tick(t + ms(250)).screen, None);
        // Where it is goes away: it must be seen, but does not come back.
        fake.screens.borrow_mut().pop();
        let tick = e.tick(t + ms(500));
        assert_eq!(arrive(&mut e, tick), screen("1", 0));
        e.settings(&lives_on("2"));
        fake.screens.borrow_mut().push(second.clone());
        assert_eq!(e.tick(t + ms(750)).screen, None);
        e.event(event("b", Kind::Closed), None, t + ms(1000));
        e.tick(t + ms(1000));
        assert_eq!(e.tick(t + ms(4000)).screen, Some(second));
    }

    #[test]
    fn no_screens_for_a_moment_change_nothing() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        // On its way.
        e.held(true);
        e.cross("2", t);
        let screens = fake.screens.take();
        assert_eq!(e.tick(t).screen, None);
        *fake.screens.borrow_mut() = screens;
        let tick = e.tick(t);
        assert!(tick.carried);
        arrive(&mut e, tick);

        // There, during an alert.
        e.event(event("a", waiting()), None, t);
        e.tick(t + ms(250));
        e.held(false);
        let screens = fake.screens.take();
        assert_eq!(e.tick(t + ms(500)).screen, None);
        *fake.screens.borrow_mut() = screens;
        assert_eq!(e.tick(t + ms(750)).screen, None);
    }

    #[test]
    fn only_a_crossing_is_presented_as_carried() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.held(true);
        e.cross("2", t);
        let log = Log::default();
        assert_eq!(present(&log, e.tick(t)), Some(Move::Done));
        assert!(log.carried.get());
        e.moved(screen("2", -1920), Move::Done);
        e.held(false);
        e.tick(t);
        assert_eq!(present(&log, e.tick(t + RETURN)), Some(Move::Done));
        assert!(!log.carried.get());
    }

    #[test]
    fn a_short_touch_does_not_keep_an_alert_from_the_video() {
        let t = Instant::now();
        let (mut e, fake) = two_screens(t);
        fake.slow.set(true);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        fake.finding.borrow()[0].send(Some(screen("2", -1920))).unwrap();
        e.held(true);
        e.tick(t + ms(10));
        e.held(false);
        e.tick(t + ms(20));
        fake.listening.borrow()[0].send(false).unwrap();
        assert_eq!(e.tick(t + ms(30)).screen, Some(screen("2", -1920)));
    }

    #[test]
    fn the_demo_plays_at_home_or_where_it_is_carried() {
        let t = Instant::now();
        let (mut e, _) = two_screens(t);
        e.settings(&lives_on("2"));
        let tick = e.tick(t);
        arrive(&mut e, tick);
        e.demo(t);
        assert_eq!(e.tick(t).screen, None);
        e.held(true);
        e.cross("1", t + ms(500));
        let tick = e.tick(t + ms(500));
        assert!(tick.carried);
        arrive(&mut e, tick);
        e.tick(t + ms(750));
        e.held(false);
        for at in [1000, 5000, DEMO_END - 1, DEMO_END, DEMO_END + 2999] {
            assert_eq!(e.tick(t + ms(at)).screen, None, "{at}");
        }
        assert_eq!(e.tick(t + ms(DEMO_END + 3000)).screen, Some(screen("2", -1920)));
    }

    #[test]
    fn only_a_carried_move_passes_the_hand() {
        let grip = Mutex::new(Grip::default());
        {
            let mut grip = grip.lock().unwrap();
            grip.set_rect(Some(Rect { x: 0, y: 0, width: 1, height: 1 }));
            grip.hold(true, Instant::now());
        }
        let class = windows::core::w!("STATIC");
        // SAFETY: a window of this thread that is never shown, destroyed once.
        let hwnd = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, class, None, WS_POPUP, 0, 0, 9, 9, None, None, None, None)
        }
        .unwrap();
        let wanted = Screen { x: -300, y: 20, width: 200, height: 100, name: "2".into() };
        let window = hwnd.0 as isize;
        assert_eq!(place(window, &grip, &wanted, false), Move::Held);
        assert_eq!(carry(window, &grip, &wanted, false), Move::Done);
        let grip = grip.into_inner().unwrap();
        assert_eq!(grip.origin, (-300, 20));
        assert!(grip.hold.is_some(), "it is still in the hand");
        // SAFETY: created above.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    #[test]
    fn the_shortcut_is_a_click_on_the_shown_alert() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.mute(Mute::For(ms(1000)), t);
        e.tick(t);
        assert_eq!(e.shortcut(t), None);
        e.tick(t + ms(1000));
        assert_eq!(e.shortcut(t), Some(10));
        assert!(calm(&e.tick(t + ms(1250))));
        assert_eq!(e.shortcut(t), None);
        // The demo is not an alert.
        e.demo(t + ms(1500));
        e.tick(t + ms(1500));
        assert_eq!(e.shortcut(t), None);
        assert!(e.demo.is_some());
    }

    #[test]
    fn the_microphone_is_read_only_while_an_alert_is_up() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        e.ready();
        fake.mic.set(true);
        assert!(!e.tick(t).payload.unwrap().quiet);
        assert_eq!(fake.mic_reads.get(), 0);
        e.event(event("a", waiting()), None, t);
        let payload = e.tick(t).payload.unwrap();
        assert_eq!((payload.quiet, payload.view.stage), (true, Stage::Bubble));
        assert_eq!(serde_json::to_value(&payload).unwrap()["quiet"], true);
        e.tick(t + ms(1999));
        assert_eq!(fake.mic_reads.get(), 1);
        fake.mic.set(false);
        assert!(!e.tick(t + ms(2000)).payload.unwrap().quiet);
        assert_eq!(fake.mic_reads.get(), 2);
        e.event(event("a", Kind::Closed), None, t + ms(2100));
        e.tick(t + ms(9000));
        assert_eq!(fake.mic_reads.get(), 2);
    }

    #[test]
    fn a_locked_screen_stops_stages_video_and_sound() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.tick(t);
        e.lock(true, t + ms(29_000));
        let tick = e.tick(t + ms(29_000));
        assert!(tick.payload.unwrap().quiet);
        let tick = e.tick(t + ms(100_000));
        assert!(tick.video.is_empty() && tick.payload.is_none());
        e.lock(false, t + ms(100_000));
        let payload = e.tick(t + ms(100_000)).payload.unwrap();
        assert_eq!((payload.quiet, payload.view.stage), (false, Stage::Flushed));
        assert_eq!(e.tick(t + ms(101_000)).video, [Action::PauseVideo]);
        // A video paused before the lock stays paused until the alert is seen.
        e.lock(true, t + ms(102_000));
        assert!(e.tick(t + ms(200_000)).video.is_empty());
        e.event(event("a", Kind::Closed), None, t + ms(200_000));
        assert_eq!(e.tick(t + ms(200_250)).video, [Action::ResumeVideo]);
    }

    #[test]
    fn a_lock_starts_no_pause() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.tick(t);
        e.lock(true, t + ms(29_000));
        // A change that would bring the pause on right away.
        e.settings(&Settings { patience: Patience::Hasty, ..Settings::default() });
        assert!(e.tick(t + ms(29_000)).video.is_empty());
        e.lock(false, t + ms(60_000));
        assert_eq!(e.tick(t + ms(60_000)).video, [Action::PauseVideo]);
    }

    #[test]
    fn a_lock_does_not_shift_the_mute() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.mute(Mute::For(ms(60_000)), t);
        e.lock(true, t + ms(1000));
        e.tick(t + ms(1000));
        assert!(e.muted());
        e.tick(t + ms(60_000));
        assert!(!e.muted());
    }

    /// Ticks at the given seconds after `t` and tells the stage at each.
    fn stages(e: &mut Engine<Fake>, t: Instant, at: &[u64]) -> Vec<Stage> {
        let tick = |second: &u64| {
            e.tick(t + Duration::from_secs(*second));
            e.view.stage
        };
        at.iter().map(tick).collect()
    }

    #[test]
    fn an_alert_whose_window_is_in_view_lingers_for_half_a_minute() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        fake.front.set(99); // on the other monitor
        fake.views.borrow_mut().insert(10, true);
        let (bubble, center) = (Stage::Bubble, Stage::Center);
        assert_eq!(stages(&mut e, t, &[0, 10, 29, 30, 39, 40]), [bubble, bubble, bubble, bubble, bubble, center]);
    }

    /// An engine with a waiting session, its window out of view, and a user who types and has no
    /// video on.
    fn busy(t: Instant) -> (Engine<Fake>, Fake) {
        let (engine, fake) = engine(&[("a", 1, 10)], t);
        fake.views.borrow_mut().insert(10, false);
        fake.idle.set(Some(ms(500)));
        fake.plays.set(Some(false));
        (engine, fake)
    }

    #[test]
    fn a_user_busy_without_a_video_gets_only_the_bubble_for_two_minutes() {
        let t = Instant::now();
        let (mut e, _) = busy(t);
        e.ready();
        for quarter in 0..520 {
            let tick = e.tick(t + ms(quarter * 250));
            // Told once, never blinks and stops no video.
            assert_eq!((tick.payload.is_some(), tick.raise), (quarter == 0, quarter == 0), "{quarter}");
            assert_eq!((e.view.stage, tick.video), (Stage::Bubble, vec![]));
        }
        assert_eq!(stages(&mut e, t, &[130, 135, 140]), [Stage::Center, Stage::Impatient, Stage::Flushed]);
        assert_eq!(e.tick(t + ms(150_000)).video, [Action::PauseVideo]);
    }

    #[test]
    fn a_playing_video_or_an_idle_user_changes_nothing() {
        let t = Instant::now();
        let as_ever = [Stage::Bubble, Stage::Center, Stage::Pause];
        // Also when it is not known.
        let cases = [
            (Some(ms(500)), Some(true)),
            (Some(ms(500)), None),
            (Some(ms(10_000)), Some(false)),
            (None, Some(false)),
        ];
        for (idle, plays) in cases {
            let (mut e, fake) = busy(t);
            fake.idle.set(idle);
            fake.plays.set(plays);
            assert_eq!(stages(&mut e, t, &[0, 10, 30]), as_ever, "{idle:?} {plays:?}");
        }
        // Nor does a window of which nothing is known, or which may be a wrong guess.
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        fake.views.borrow_mut().insert(20, true);
        assert_eq!(stages(&mut e, t, &[0, 10, 30]), as_ever);
        fake.views.borrow_mut().insert(10, true);
        e.event(event("a", Kind::Working), Some(1), t);
        e.event(event("a", waiting()), Some(1), t);
        assert_eq!(stages(&mut e, t, &[1, 10, 30]), as_ever);
    }

    #[test]
    fn a_video_that_starts_ends_the_lingering_for_good() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        fake.plays.set(Some(true));
        assert_eq!(stages(&mut e, t, &[22]), [Stage::Bubble]);
        fake.plays.set(Some(false));
        assert_eq!(stages(&mut e, t, &[24, 31, 32]), [Stage::Bubble, Stage::Bubble, Stage::Center]);
    }

    #[test]
    fn a_slow_answer_about_the_video_neither_blocks_nor_lingers() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.slow.set(true);
        e.ready();
        e.tick(t);
        // The alert is shown without it.
        fake.finding.borrow()[0].send(None).unwrap();
        fake.listening.borrow()[0].send(false).unwrap();
        assert!(e.tick(t + ms(10)).payload.is_some());
        assert!(e.playing.is_none() && fake.asking.borrow().len() == 1);
        // One that never comes counts as unknown, and one that comes in time counts.
        assert_eq!(stages(&mut e, t, &[1, 2]), [Stage::Bubble; 2]);
        e.tick(t + ms(2250));
        assert_eq!(fake.asking.borrow().len(), 2);
        fake.asking.borrow()[1].send(Some(false)).unwrap();
        assert_eq!(stages(&mut e, t, &[3, 5]), [Stage::Bubble; 2]);
        // The next one hangs: what was known gets too old.
        assert_eq!(fake.asking.borrow().len(), 3);
        assert_eq!(stages(&mut e, t, &[6, 7]), [Stage::Bubble; 2]);
        assert_eq!(e.playing, None);
        assert_eq!(stages(&mut e, t, &[16, 17]), [Stage::Bubble, Stage::Center]);
    }

    #[test]
    fn the_video_is_asked_about_only_while_an_alert_may_linger() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        stages(&mut e, t, &[0, 1, 2]);
        assert_eq!(fake.plays_reads.get(), 2);
        fake.idle.set(None);
        stages(&mut e, t, &[3, 4, 20, 30]);
        assert_eq!(fake.plays_reads.get(), 2);
        e.clicked("a", t);
        stages(&mut e, t, &[40]);
        assert_eq!(fake.plays_reads.get(), 2);
        // The old answer says nothing about the next alert.
        fake.plays.set(None);
        e.event(event("a", waiting()), Some(1), t + ms(50_000));
        assert_eq!(stages(&mut e, t, &[50, 60]), [Stage::Bubble, Stage::Center]);
    }

    #[test]
    fn lingering_can_be_switched_off_also_in_the_middle() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.views.borrow_mut().insert(10, true);
        let off = Settings { linger: false, ..Settings::default() };
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        e.settings(&off);
        assert_eq!(stages(&mut e, t, &[20, 29, 30]), [Stage::Bubble, Stage::Bubble, Stage::Center]);
        e.event(event("b", waiting()), Some(2), t);
        found(&mut e, "b", Some(20));
        fake.views.borrow_mut().insert(20, true);
        e.event(event("a", Kind::Closed), None, t);
        let asked = fake.plays_reads.get();
        assert_eq!(stages(&mut e, t, &[1, 10, 30]), [Stage::Bubble, Stage::Center, Stage::Pause]);
        assert_eq!(fake.plays_reads.get(), asked);
    }

    #[test]
    fn going_to_a_window_in_view_counts_as_seen_while_lingering() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.views.borrow_mut().insert(10, true);
        assert_eq!(stages(&mut e, t, &[0, 15]), [Stage::Bubble; 2]);
        fake.front.set(10);
        assert_eq!(stages(&mut e, t, &[16]), [Stage::Calm]);
        fake.front.set(0);
        assert_eq!(stages(&mut e, t, &[300]), [Stage::Calm]);
    }

    #[test]
    fn a_mute_ends_the_lingering_but_a_new_alert_may_linger_after_it() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        e.mute(Mute::For(5 * MINUTE), t + ms(20_000));
        assert_eq!(stages(&mut e, t, &[20, 200]), [Stage::Calm; 2]);
        let asked = fake.plays_reads.get();
        assert_eq!(stages(&mut e, t, &[320, 330]), [Stage::Bubble, Stage::Center]);
        assert_eq!(fake.plays_reads.get(), asked);

        let (mut e, fake) = busy(t);
        e.mute(Mute::For(5 * MINUTE), t);
        assert_eq!(stages(&mut e, t, &[0, 299]), [Stage::Calm; 2]);
        assert_eq!(fake.plays_reads.get(), 0);
        assert_eq!(stages(&mut e, t, &[300, 419, 420, 430]), [Stage::Bubble, Stage::Bubble, Stage::Bubble, Stage::Center]);
    }

    #[test]
    fn a_lock_stops_the_lingering_with_the_stage_times() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.views.borrow_mut().insert(10, true);
        fake.idle.set(None);
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        e.lock(true, t + ms(20_000));
        fake.views.borrow_mut().insert(10, false); // under the lock screen
        assert_eq!(stages(&mut e, t, &[21, 900]), [Stage::Bubble; 2]);
        fake.views.borrow_mut().insert(10, true);
        e.lock(false, t + ms(1_000_000));
        let (bubble, center) = (Stage::Bubble, Stage::Center);
        assert_eq!(stages(&mut e, t, &[1000, 1009, 1010, 1019, 1020]), [bubble, bubble, bubble, bubble, center]);
    }

    #[test]
    fn an_old_answer_about_the_video_survives_a_lock_until_the_next_one() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        e.lock(true, t + ms(21_000));
        e.tick(t + ms(500_000));
        fake.slow.set(true);
        e.lock(false, t + ms(500_000));
        assert_eq!(stages(&mut e, t, &[500]), [Stage::Bubble]);
        fake.asking.borrow()[0].send(Some(false)).unwrap();
        fake.slow.set(false);
        assert_eq!(stages(&mut e, t, &[501, 515, 598]), [Stage::Bubble; 3]);
    }

    #[test]
    fn the_demo_does_not_linger_and_a_lingering_alert_still_ends_it() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[], t);
        fake.idle.set(Some(ms(0)));
        fake.plays.set(Some(false));
        e.ready();
        e.demo(t);
        assert_eq!(e.tick(t + ms(1500)).payload.unwrap().view.stage, Stage::Center);
        e.event(event("a", waiting()), None, t + ms(2000));
        let shown = e.tick(t + ms(2000)).payload.unwrap().view;
        assert_eq!((shown.session.as_deref(), shown.stage), (Some("a"), Stage::Bubble));
        assert_eq!(stages(&mut e, t, &[30, 100]), [Stage::Bubble; 2]);
    }

    /// The window with the video, and another one. The sessions have windows 10, 20 and so on.
    const FILM: isize = 90;
    const OTHER: isize = 91;

    /// Sessions "a", "b" and so on, the first of which has paused the video at `t`, with the video's
    /// window in front. The others wait since `t`.
    fn paused(sessions: usize, t: Instant) -> (Engine<Fake>, Fake) {
        let (mut e, fake) = engine(&[("a", 1, 10)], t - ms(30_000));
        e.ready();
        fake.front.set(FILM);
        fake.owners.borrow_mut().extend([(FILM, 9), (OTHER, 9), (10, 1), (20, 2)]);
        assert_eq!(e.tick(t).video, [Action::PauseVideo]);
        if sessions > 1 {
            e.event(event("b", waiting()), Some(2), t);
            found(&mut e, "b", Some(20));
        }
        (e, fake)
    }

    /// Ticks and tells what the video is told, at `seconds` after `t`.
    fn video(e: &mut Engine<Fake>, t: Instant, seconds: u64) -> Vec<Action> {
        e.tick(t + Duration::from_secs(seconds)).video
    }

    #[test]
    fn the_video_goes_on_with_the_answer_and_not_with_the_window() {
        // Taken there, or gone there without us.
        for click in [true, false] {
            let t = Instant::now();
            let (mut e, fake) = paused(1, t);
            if click {
                assert_eq!(e.clicked("a", t), Some(10));
            }
            fake.front.set(10);
            assert_eq!(video(&mut e, t, 1), []);
            assert_eq!(e.view.stage, Stage::Calm);
            // What other tools and subagents do is not the answer.
            let other = Kind::ToolDone { tool: "Read".into(), input: Digest::default(), id: None, helper: false };
            for kind in [other, started("1"), Kind::Done { background: true }] {
                e.event(event("a", kind), Some(1), t);
                assert_eq!(video(&mut e, t, 5), []);
            }
            e.event(event("a", answer()), Some(1), t);
            assert_eq!(video(&mut e, t, 6), [Action::ResumeVideo]);
            // The way back says nothing more to the video.
            fake.front.set(FILM);
            assert_eq!(video(&mut e, t, 7), []);
        }
    }

    #[test]
    fn a_request_right_after_the_answer_is_a_new_one() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        e.event(event("a", answer()), Some(1), t);
        e.event(event("a", waiting()), Some(1), t);
        assert_eq!(video(&mut e, t, 0), [Action::ResumeVideo]);
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
    }

    #[test]
    fn the_next_prompt_of_the_same_wait_keeps_the_video_paused() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        let write = Kind::Waiting { tool: "Write".into(), input: Digest::default() };
        e.event(event("a", write), Some(1), t);
        e.clicked("a", t);
        e.event(event("a", answer()), Some(1), t);
        assert_eq!((video(&mut e, t, 0), e.view.stage), (vec![], Stage::Bubble));
        // The user may have started it again: it is paused again, and has its full time.
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
        assert_eq!(video(&mut e, t, 629), []);
        assert_eq!(video(&mut e, t, 630), [Action::ResumeVideo]);
    }

    #[test]
    fn going_back_without_us_ends_the_pause_if_no_answer_was_heard_of() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        // Windows takes a moment, during which nothing may be in front.
        assert_eq!(video(&mut e, t, 0), []);
        fake.front.set(0);
        assert_eq!(video(&mut e, t, 1), []);
        fake.front.set(FILM);
        assert_eq!(video(&mut e, t, 1), []);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 2), []);
        fake.front.set(OTHER);
        assert_eq!(video(&mut e, t, 20), []);
        fake.front.set(FILM);
        assert_eq!(video(&mut e, t, 21), [Action::ResumeVideo]);
        assert_eq!(video(&mut e, t, 22), []);
    }

    #[test]
    fn a_user_who_never_gets_away_is_back_soon() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        e.clicked("a", t);
        assert_eq!(video(&mut e, t, 1), []);
        assert_eq!(video(&mut e, t, 2), [Action::ResumeVideo]);
    }

    #[test]
    fn the_shortcut_goes_back_once() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        assert_eq!(e.shortcut(t), Some(10));
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 0), []);
        assert_eq!(e.shortcut(t), Some(FILM));
        // Without waiting for the window, and without having heard of an answer.
        assert_eq!(video(&mut e, t, 1), [Action::ResumeVideo]);
        assert_eq!(e.shortcut(t), None);
    }

    #[test]
    fn the_shortcut_goes_to_a_new_alert_before_it_goes_back() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.shortcut(t);
        fake.front.set(10);
        e.event(event("a", answer()), Some(1), t);
        e.event(event("b", waiting()), Some(2), t);
        found(&mut e, "b", Some(20));
        e.tick(t);
        assert_eq!(e.shortcut(t), Some(20));
        // From one session to the next: the way back leads to the video, not to the first session.
        fake.front.set(20);
        e.tick(t);
        assert_eq!(e.shortcut(t), Some(FILM));
    }

    #[test]
    fn the_way_back_is_gone_with_its_window_or_after_ten_minutes() {
        let t = Instant::now();
        let back = |change: fn(&Fake), seconds: u64| {
            let (mut e, fake) = paused(1, t);
            e.clicked("a", t);
            fake.front.set(10);
            e.tick(t);
            change(&fake);
            e.tick(t + Duration::from_secs(seconds));
            e.shortcut(t + Duration::from_secs(seconds))
        };
        assert_eq!(back(|_| {}, 599), Some(FILM));
        assert_eq!(back(|_| {}, 600), None);
        assert_eq!(back(|fake| fake.dead.borrow_mut().push(FILM), 1), None);
        // Its handle belongs to the window of another program now.
        assert_eq!(back(|fake| fake.owners.borrow_mut().extend([(FILM, 8)]), 1), None);
        // Another window with that handle is not the way back for the video either.
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        fake.front.set(10);
        e.tick(t);
        fake.owners.borrow_mut().insert(FILM, 8);
        fake.front.set(FILM);
        assert_eq!(video(&mut e, t, 5), []);
    }

    #[test]
    fn only_a_window_worth_it_is_remembered_and_only_for_an_alert() {
        let t = Instant::now();
        let back = |front: isize| {
            let (mut e, fake) = paused(1, t);
            fake.front.set(front);
            e.clicked("a", t);
            fake.front.set(10);
            e.tick(t);
            e.shortcut(t)
        };
        assert_eq!(back(OTHER), Some(OTHER));
        // Ours or the shell's, none at all, and the session's own.
        for front in [77, 0, 10] {
            assert_eq!(back(front), None, "{front}");
        }
        // A click on the calm creature is not a way from an alert.
        let (mut e, fake) = paused(1, t);
        e.event(event("a", answer()), Some(1), t);
        e.tick(t);
        assert_eq!(e.clicked("a", t), Some(10));
        fake.front.set(10);
        e.tick(t);
        assert_eq!(e.shortcut(t), None);
    }

    #[test]
    fn the_shortcut_leaves_an_alert_that_is_not_shown_yet_and_goes_back_while_muted() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        fake.front.set(10);
        e.tick(t);
        fake.slow.set(true);
        e.event(event("b", waiting()), None, t);
        e.tick(t);
        assert!(e.preparing.is_some());
        assert_eq!(e.shortcut(t), None);
        e.mute(Mute::For(MINUTE), t);
        assert_eq!(e.shortcut(t), None); // still on its way
        e.tick(t);
        assert_eq!(e.shortcut(t), Some(FILM));
    }

    #[test]
    fn every_session_that_paused_the_video_needs_its_answer() {
        let t = Instant::now();
        // Whichever is answered first.
        for (first, last) in [("a", "b"), ("b", "a")] {
            let (mut e, fake) = paused(2, t);
            e.clicked("a", t);
            fake.front.set(10);
            assert_eq!(video(&mut e, t, 20), []);
            // It pauses also what the user has started since.
            assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
            assert_eq!(video(&mut e, t, 31), []);
            e.event(event(first, answer()), None, t);
            assert_eq!(video(&mut e, t, 32), []);
            e.event(event(last, answer()), None, t);
            assert_eq!(video(&mut e, t, 33), [Action::ResumeVideo]);
        }
        // One that has paused nothing is not waited for.
        let (mut e, _) = paused(2, t);
        e.event(event("a", answer()), None, t);
        assert_eq!(video(&mut e, t, 5), [Action::ResumeVideo]);
    }

    #[test]
    fn going_back_answers_only_for_the_sessions_that_were_looked_at() {
        let t = Instant::now();
        let (mut e, fake) = paused(2, t);
        e.clicked("a", t);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
        fake.front.set(FILM);
        assert_eq!(video(&mut e, t, 40), []);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Sulk));
        // Nor does silencing one of them speak for the other.
        let (mut e, fake) = paused(2, t);
        e.clicked("a", t);
        fake.front.set(10);
        video(&mut e, t, 30);
        fake.dead.borrow_mut().push(20);
        assert_eq!(e.clicked("b", t), None);
        assert_eq!(video(&mut e, t, 31), []);
        e.event(event("a", answer()), None, t);
        assert_eq!(video(&mut e, t, 32), [Action::ResumeVideo]);
    }

    #[test]
    fn a_video_is_let_go_after_ten_minutes_and_not_paused_again_for_the_same_alert() {
        let t = Instant::now();
        for click in [true, false] {
            let (mut e, _) = paused(1, t);
            if click {
                e.clicked("a", t);
                e.way_back = None;
            }
            assert_eq!(video(&mut e, t, 599), []);
            assert_eq!(video(&mut e, t, 600), [Action::ResumeVideo]);
            for seconds in [601, 700, 2000] {
                assert_eq!(video(&mut e, t, seconds), []);
            }
            // The next request pauses as ever.
            let late = t + Duration::from_secs(2000);
            e.event(event("a", answer()), Some(1), late);
            e.event(event("a", waiting()), Some(1), late);
            assert_eq!(video(&mut e, late, 0), []);
            assert_eq!(video(&mut e, late, 30), [Action::PauseVideo]);
        }
    }

    #[test]
    fn a_lock_stops_the_ten_minutes_of_the_video() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        e.clicked("a", t);
        e.way_back = None;
        e.lock(true, t + ms(100_000));
        e.lock(true, t + ms(200_000)); // told twice
        assert_eq!(video(&mut e, t, 5000), []);
        e.lock(false, t + ms(5_100_000));
        assert_eq!(video(&mut e, t, 5599), []);
        assert_eq!(video(&mut e, t, 5600), [Action::ResumeVideo]);
        // The answer counts also while locked.
        let (mut e, _) = paused(1, t);
        e.clicked("a", t);
        e.lock(true, t);
        e.event(event("a", answer()), Some(1), t);
        assert_eq!(video(&mut e, t, 1), [Action::ResumeVideo]);
    }

    #[test]
    fn no_setting_mute_or_demo_leaves_a_seen_video_paused() {
        let t = Instant::now();
        let seen = || {
            let (mut e, fake) = paused(1, t);
            e.clicked("a", t);
            fake.front.set(10);
            assert_eq!(video(&mut e, t, 1), []);
            (e, fake)
        };
        let (mut e, _) = seen();
        e.settings(&Settings { pause: false, ..Settings::default() });
        assert_eq!(video(&mut e, t, 2), [Action::ResumeVideo]);
        e.settings(&Settings::default());
        assert_eq!(video(&mut e, t, 3), []);

        let (mut e, _) = seen();
        e.mute(Mute::For(MINUTE), t);
        assert_eq!(video(&mut e, t, 2), [Action::ResumeVideo]);
        assert_eq!(video(&mut e, t, 100), []);

        let (mut e, _) = seen();
        e.demo(t + ms(2000));
        for seconds in 2..20 {
            assert_eq!(video(&mut e, t, seconds), []);
        }
        e.demo(t + ms(20_000));
        e.event(event("a", answer()), Some(1), t);
        assert_eq!(video(&mut e, t, 21), [Action::ResumeVideo]);
        assert!(e.demo.is_some());

        // The session ends, or its process does.
        let (mut e, _) = seen();
        e.event(event("a", Kind::Closed), None, t);
        assert_eq!(video(&mut e, t, 2), [Action::ResumeVideo]);
        let (mut e, fake) = seen();
        fake.lives.borrow_mut().insert(1, Life::Gone);
        assert_eq!(video(&mut e, t, 2), [Action::ResumeVideo]);
    }

    #[test]
    fn a_lock_counts_from_the_moment_the_desktop_shows_it() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.idle.set(None);
        fake.views.borrow_mut().insert(10, true);
        assert_eq!(stages(&mut e, t, &[0, 20]), [Stage::Bubble; 2]);
        // The lock screen covers the window, and we are not told of the lock yet.
        fake.away.set(true);
        fake.views.borrow_mut().insert(10, false);
        assert_eq!(stages(&mut e, t, &[20, 21]), [Stage::Bubble; 2]);
        e.lock(true, t + ms(21_000));
        assert_eq!(stages(&mut e, t, &[500]), [Stage::Bubble]);
        // The end of it is told late too.
        fake.away.set(false);
        assert_eq!(stages(&mut e, t, &[1000]), [Stage::Bubble]);
        fake.views.borrow_mut().insert(10, true);
        e.lock(false, t + ms(1_000_000));
        let (bubble, center) = (Stage::Bubble, Stage::Center);
        assert_eq!(stages(&mut e, t, &[1000, 1009, 1010, 1019, 1020]), [bubble, bubble, bubble, bubble, center]);
        // Away without a lock, no video is paused either.
        fake.away.set(true);
        assert_eq!(video(&mut e, t, 1021), []);
        assert_eq!(video(&mut e, t, 2000), []);
        fake.away.set(false);
        assert_eq!(video(&mut e, t, 2000), []);
        assert_eq!(video(&mut e, t, 2018), []);
        assert_eq!(video(&mut e, t, 2019), [Action::PauseVideo]);
    }

    #[test]
    fn a_question_about_the_video_that_could_not_be_asked_is_asked_again_soon() {
        let t = Instant::now();
        let (mut e, fake) = busy(t);
        fake.slow.set(true);
        e.tick(t);
        fake.asking.borrow_mut().clear(); // no answer will come
        e.tick(t + ms(250));
        fake.slow.set(false);
        e.tick(t + ms(500));
        assert_eq!((fake.plays_reads.get(), e.playing), (2, Some(false)));
        // An answer keeps its time.
        e.tick(t + ms(750));
        assert_eq!(fake.plays_reads.get(), 2);
    }

    #[test]
    fn the_way_back_is_used_up_by_going_back_without_us() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        for front in [10, FILM, OTHER] {
            fake.front.set(front);
            e.tick(t);
        }
        assert_eq!(e.shortcut(t), None);
        // The same when the user never got away.
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        video(&mut e, t, 2);
        fake.front.set(OTHER);
        video(&mut e, t, 3);
        assert_eq!(e.shortcut(t + ms(3000)), None);
    }

    #[test]
    fn the_way_back_is_that_of_the_last_alert() {
        let t = Instant::now();
        // From nowhere to go back to, and from the window of the session itself.
        for front in [77, 0, 20] {
            let (mut e, fake) = paused(2, t);
            e.clicked("a", t);
            fake.front.set(10);
            e.tick(t);
            fake.front.set(front);
            e.clicked("b", t);
            fake.front.set(20);
            e.tick(t);
            assert_eq!(e.shortcut(t), None, "{front}");
        }
    }

    #[test]
    fn a_quick_walk_through_the_alerts_leads_back_to_its_start() {
        let t = Instant::now();
        let (mut e, fake) = paused(2, t);
        fake.owners.borrow_mut().insert(30, 3);
        e.event(event("c", waiting()), Some(3), t);
        found(&mut e, "c", Some(30));
        e.clicked("a", t);
        fake.front.set(10);
        e.tick(t);
        // The window of "b" is not in front yet when "c" is asked for.
        e.clicked("b", t);
        e.tick(t);
        e.clicked("c", t);
        fake.front.set(30);
        e.tick(t);
        assert_eq!(e.shortcut(t), Some(FILM));
    }

    #[test]
    fn a_lock_stops_the_time_of_the_way_back() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 20), []);
        e.lock(true, t + ms(20_000));
        assert_eq!(video(&mut e, t, 5000), []);
        e.lock(false, t + ms(5_000_000));
        assert_eq!(video(&mut e, t, 5000), []);
        assert_eq!(e.shortcut(t + ms(5_000_000)), Some(FILM));
        assert_eq!(video(&mut e, t, 5001), [Action::ResumeVideo]);
        // Locked before the window was left: that does not look like staying there.
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        e.lock(true, t);
        e.lock(false, t + ms(60_000));
        assert_eq!(video(&mut e, t, 61), []);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 62), []);
    }

    #[test]
    fn the_shortcut_goes_back_as_soon_as_the_answer_is_heard_of() {
        let t = Instant::now();
        let (mut e, fake) = paused(2, t);
        e.clicked("a", t);
        fake.front.set(10);
        e.tick(t);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Bubble));
        e.event(event("b", answer()), None, t);
        assert_eq!(e.shortcut(t), Some(FILM));
    }

    #[test]
    fn a_setting_does_not_give_an_alert_its_ten_minutes_again() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        assert_eq!(video(&mut e, t, 600), [Action::ResumeVideo]);
        e.settings(&Settings { pause: false, ..Settings::default() });
        assert_eq!(video(&mut e, t, 601), []);
        e.settings(&Settings::default());
        assert_eq!(video(&mut e, t, 602), []);
    }

    /// Goes to the window of "a" without us, having paused the video.
    fn visited(t: Instant) -> (Engine<Fake>, Fake) {
        let (mut e, fake) = paused(1, t);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 1), []);
        (e, fake)
    }

    #[test]
    fn leaving_the_session_for_two_seconds_is_going_back_if_no_window_is_remembered() {
        let t = Instant::now();
        let (mut e, fake) = visited(t);
        assert_eq!(video(&mut e, t, 100), []);
        fake.front.set(OTHER);
        assert_eq!(video(&mut e, t, 100), []);
        assert_eq!(e.tick(t + ms(101_999)).video, []);
        assert_eq!(video(&mut e, t, 102), [Action::ResumeVideo]);
        assert_eq!(video(&mut e, t, 103), []);
        // The next request pauses as ever.
        e.event(event("a", answer()), Some(1), t + ms(103_000));
        e.event(event("a", waiting()), Some(1), t + ms(103_000));
        assert_eq!(video(&mut e, t, 103), []);
        assert_eq!(video(&mut e, t, 133), [Action::PauseVideo]);
        // Not looked at yet, so it does not matter where the user is.
        assert_eq!(video(&mut e, t, 140), []);
    }

    #[test]
    fn passing_by_other_windows_is_not_going_back() {
        let t = Instant::now();
        let (mut e, fake) = visited(t);
        // One second in each, and long in the shell or in none.
        for (second, front) in [(2, OTHER), (3, FILM), (4, 10), (5, OTHER), (6, 77), (20, 77), (21, 0), (40, 0), (41, 10)] {
            fake.front.set(front);
            assert_eq!(video(&mut e, t, second), [], "{second}");
        }
        // Nor is a lock while elsewhere.
        fake.front.set(OTHER);
        assert_eq!(video(&mut e, t, 50), []);
        e.lock(true, t + ms(51_000));
        assert_eq!(video(&mut e, t, 90), []);
        e.lock(false, t + ms(90_000));
        assert_eq!(video(&mut e, t, 90), []);
        assert_eq!(video(&mut e, t, 91), [Action::ResumeVideo]);
    }

    #[test]
    fn a_way_back_from_an_earlier_alert_says_nothing_about_a_later_pause() {
        let t = Instant::now();
        let start = || {
            let (mut e, fake) = paused(1, t);
            e.clicked("a", t);
            fake.front.set(10);
            e.tick(t);
            e.event(event("a", answer()), Some(1), t);
            fake.front.set(OTHER);
            assert_eq!(video(&mut e, t, 1), [Action::ResumeVideo]);
            e.event(event("b", waiting()), Some(2), t + ms(1000));
            found(&mut e, "b", Some(20));
            assert_eq!(video(&mut e, t, 31), [Action::PauseVideo]);
            fake.front.set(20);
            assert_eq!(video(&mut e, t, 32), []);
            (e, fake)
        };
        // Passing by the remembered window is not enough, staying there or elsewhere is.
        let (mut e, fake) = start();
        fake.front.set(FILM);
        assert_eq!(video(&mut e, t, 33), []);
        fake.front.set(20);
        assert_eq!(video(&mut e, t, 34), []);
        for front in [FILM, OTHER] {
            let (mut e, fake) = start();
            fake.front.set(front);
            assert_eq!(video(&mut e, t, 33), []);
            assert_eq!(video(&mut e, t, 35), [Action::ResumeVideo]);
        }
    }

    #[test]
    fn when_the_remembered_window_is_closed_leaving_the_session_is_enough() {
        let t = Instant::now();
        let (mut e, fake) = paused(1, t);
        e.clicked("a", t);
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 1), []);
        fake.front.set(OTHER);
        assert_eq!(video(&mut e, t, 2), []);
        assert_eq!(video(&mut e, t, 10), []);
        fake.dead.borrow_mut().push(FILM);
        assert_eq!(video(&mut e, t, 11), [Action::ResumeVideo]);
    }

    #[test]
    fn the_hitbox_is_relative_to_the_overlay() {
        let mut grip = Grip::default();
        grip.set_rect(Some(Rect { x: 10, y: 20, width: 5, height: 5 }));
        grip.origin = (-1920, -100);
        assert!(grip.catches(-1910, -80));
        assert!(!grip.catches(10, 20));
    }

    #[test]
    fn a_listed_session_says_whether_its_window_is_there() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10), ("b", 2, 20)], t);
        e.event(event("c", waiting()), None, t + ms(1));
        fake.dead.borrow_mut().push(20);
        let rows = e.list(t + ms(2000));
        let windows: Vec<_> = rows.iter().map(|row| (row.listed.session.as_str(), row.window)).collect();
        assert_eq!(windows, [("a", true), ("b", false), ("c", false)]);
        let told = serde_json::to_value(&rows[0]).unwrap();
        let expected = serde_json::json!(
            { "session": "a", "project": "p 1", "status": "approval", "seconds": 2, "bell": "all", "window": true, "running": null, "cause": 1 }
        );
        assert_eq!(told, expected);
    }

    /// Clicks the bell that often, from its first level.
    fn bell(e: &mut Engine<Fake>, session: &str, clicks: u32, now: Instant) {
        for _ in 0..clicks {
            e.bell(session, now);
        }
    }
    const BALLOON: u32 = 1;
    const SILENT: u32 = 2;

    #[test]
    fn a_session_with_only_its_balloon_neither_walks_nor_pauses() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        bell(&mut e, "a", BALLOON, t);
        let first = e.tick(t);
        assert!(first.raise && first.payload.unwrap().view.stage == Stage::Bubble);
        for second in 1..700 {
            let tick = e.tick(t + Duration::from_secs(second));
            assert!(tick.video.is_empty() && !tick.raise && tick.payload.is_none(), "{second}");
        }
    }

    #[test]
    fn a_silent_session_shows_nothing() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        bell(&mut e, "a", SILENT, t);
        for second in 0..60 {
            let tick = e.tick(t + Duration::from_secs(second));
            assert!(tick.video.is_empty() && !tick.raise && calm(&tick), "{second}");
        }
        e.event(event("a", Kind::Done { background: false }), Some(1), t + MINUTE);
        for second in 60..120 {
            let tick = e.tick(t + Duration::from_secs(second));
            assert!(tick.video.is_empty() && !tick.raise && calm(&tick), "{second}");
        }
        assert_eq!(e.shortcut(t + 2 * MINUTE), None);
    }

    #[test]
    fn the_bell_of_one_session_leaves_the_others_alone() {
        for clicks in [BALLOON, SILENT] {
            let t = Instant::now();
            let (mut e, _) = engine(&[("a", 1, 10), ("b", 2, 20)], t);
            bell(&mut e, "a", clicks, t);
            for (second, stage) in [(0, Stage::Bubble), (10, Stage::Center), (20, Stage::Flushed)] {
                assert!(e.tick(t + Duration::from_secs(second)).video.is_empty());
                assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), stage));
            }
            assert_eq!(e.tick(t + Duration::from_secs(30)).video, [Action::PauseVideo]);
        }
    }

    #[test]
    fn the_bell_lets_the_video_go_on_at_once() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        e.bell("a", t);
        let tick = e.tick(t);
        assert_eq!(tick.video, [Action::ResumeVideo]);
        assert_eq!(tick.payload.unwrap().view.stage, Stage::Bubble);
        e.bell("a", t);
        let tick = e.tick(t);
        assert!(tick.video.is_empty() && tick.payload.unwrap().view.stage == Stage::Calm);
        // All of it again: from the start, and the video is paused in its time.
        e.bell("a", t);
        let tick = e.tick(t);
        assert!(tick.video.is_empty() && tick.raise);
        assert_eq!(e.view.stage, Stage::Bubble);
        assert_eq!(video(&mut e, t, 29), []);
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
    }

    #[test]
    fn the_bell_touches_only_a_video_the_app_has_paused() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.tick(t + ms(29_000));
        for _ in 0..3 {
            e.bell("a", t + ms(29_000));
            assert!(e.tick(t + ms(29_000)).video.is_empty());
        }
    }

    #[test]
    fn the_video_stays_paused_for_another_session_that_has_its_bell() {
        let t = Instant::now();
        // Seen, but not answered.
        let (mut e, fake) = paused(2, t);
        assert_eq!(e.clicked("a", t), Some(10));
        fake.front.set(10);
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
        assert_eq!(e.view.session.as_deref(), Some("b"));
        let now = t + ms(30_000);
        e.bell("b", now);
        assert_eq!(e.tick(now).video, []);
        e.bell("a", now);
        assert_eq!(e.tick(now).video, [Action::ResumeVideo]);
        // Not shown yet, because it came second: it takes over without a gap.
        let (mut e, _) = engine(&[("a", 1, 10), ("b", 2, 20)], t);
        assert_eq!(e.tick(now).video, [Action::PauseVideo]);
        e.bell("a", now);
        assert_eq!(e.tick(now).video, [Action::PauseVideo]);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Pause));
    }

    #[test]
    fn a_mute_and_a_bell_do_not_undo_each_other() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.mute(Mute::For(5 * MINUTE), t);
        bell(&mut e, "a", 3, t);
        e.tick(t);
        assert!(e.muted() && e.view.stage == Stage::Calm);
        bell(&mut e, "a", SILENT, t);
        e.mute(Mute::End, t);
        e.tick(t);
        assert_eq!(e.view.stage, Stage::Calm);
    }

    #[test]
    fn the_bell_ends_with_the_process() {
        for kind in [waiting(), Kind::Done { background: false }] {
            let t = Instant::now();
            let (mut e, fake) = engine(&[("a", 1, 10)], t);
            e.event(event("a", kind), Some(1), t);
            bell(&mut e, "a", SILENT, t);
            fake.lives.borrow_mut().insert(1, Life::Gone);
            e.tick(t);
            assert!(e.list(t).is_empty() && e.terminals.is_empty());
            e.event(event("a", waiting()), Some(2), t);
            assert_eq!(e.list(t)[0].listed.bell, Bell::All);
        }
    }

    #[test]
    fn the_bell_of_a_forgotten_turn_waits_for_the_session_or_its_end() {
        let t = Instant::now();
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        let forgotten = || {
            let (mut e, fake) = engine(&[], t);
            e.event(agy(Kind::Working), Some(1), t);
            bell(&mut e, "a", SILENT, t);
            e.tick(t + 31 * MINUTE);
            assert!(e.list(t).is_empty() && !e.idle());
            (e, fake)
        };
        let later = t + 40 * MINUTE;
        let (mut e, _) = forgotten();
        e.tick(later);
        e.event(agy(waiting()), Some(1), later);
        e.tick(later);
        assert_eq!((e.list(later)[0].listed.bell, e.view.stage), (Bell::Silent, Stage::Calm));
        // The process has ended, or the session was closed: nothing is left.
        let (mut e, fake) = forgotten();
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(later);
        assert!(e.terminals.is_empty() && e.idle());
        e.event(agy(waiting()), Some(2), later);
        assert_eq!(e.list(later)[0].listed.bell, Bell::All);
        let (mut e, _) = forgotten();
        e.event(agy(Kind::Closed), Some(1), later);
        e.tick(later);
        assert!(e.terminals.is_empty() && e.idle());
        // Without a process nobody would hear of the end.
        let (mut e, _) = engine(&[], t);
        e.event(agy(Kind::Working), None, t);
        bell(&mut e, "a", SILENT, t);
        e.tick(t + 31 * MINUTE);
        assert!(!e.state.remembers("a") && e.idle());
    }

    #[test]
    fn a_forgotten_turn_holds_an_update_back_until_its_process_ends_but_not_the_exit() {
        let t = Instant::now();
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        let forgotten = || {
            let (mut e, fake) = engine(&[], t);
            e.event(agy(Kind::Working), Some(1), t);
            for minute in 0..=31 {
                e.tick(t + minute * MINUTE);
            }
            assert!(e.list(t).is_empty() && e.terminals.is_empty() && !e.idle());
            (e, fake)
        };
        let (mut e, _) = forgotten();
        for minute in 32..=119 {
            e.tick(t + minute * MINUTE);
            assert!(!e.idle(), "{minute}");
        }
        e.tick(t + 120 * MINUTE);
        assert!(e.idle());
        let later = t + 32 * MINUTE;
        let (mut e, fake) = forgotten();
        fake.lives.borrow_mut().insert(1, Life::Gone);
        assert!(!e.deserted(later));
        assert!(e.deserted(later + DESERTED));
        let (mut e, fake) = forgotten();
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(later);
        assert!(e.idle() && e.forgotten.is_empty());
        // Its number goes with the process too.
        e.event(event("b", Kind::Working), Some(2), later);
        assert_eq!(e.list(later)[0].listed.project, "p");
        // Back in another process, the end of the first one ends nothing.
        let (mut e, fake) = forgotten();
        e.event(agy(Kind::Working), Some(2), later);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(later);
        assert!(e.list(later).len() == 1 && !e.idle() && e.forgotten.is_empty());
    }

    #[test]
    fn a_long_job_is_celebrated_after_the_lock_and_stays_one_finish() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", Kind::TurnStarted, t);
        e.lock(true, t + ms(1000));
        told(&mut e, "a", DONE, t + ms(700_000));
        let locked = at(&mut e, &fake, t, 700, 0);
        assert_eq!((locked.view.stage, locked.worked), (Stage::Bubble, None));
        e.lock(false, t + ms(800_000));
        let worked = at(&mut e, &fake, t, 800, 800).worked;
        assert_eq!(worked.map(|w| w.seconds), Some(700));
        // Another alert, and the same finish: after a mute, and after a round of the bell.
        e.mute(Mute::For(MINUTE), t + ms(801_000));
        assert_eq!(at(&mut e, &fake, t, 801, 801).view.stage, Stage::Calm);
        e.mute(Mute::End, t + ms(802_000));
        assert_eq!(at(&mut e, &fake, t, 802, 802).worked, worked);
        bell(&mut e, "a", 3, t + ms(803_000));
        assert_eq!(at(&mut e, &fake, t, 803, 803).worked, worked);
    }

    #[test]
    fn a_session_resumed_before_its_end_was_seen_has_its_bell_again() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        bell(&mut e, "a", BALLOON, t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.tick(t);
        assert_eq!((e.view.stage, e.list(t)[0].listed.bell), (Stage::Bubble, Bell::Balloon));
        e.event(event("a", Kind::TurnStarted), Some(2), t);
        assert_eq!(e.list(t)[0].listed.bell, Bell::All);
        // Another process alone does not mean that the first one has ended.
        bell(&mut e, "a", BALLOON, t);
        e.event(event("a", Kind::TurnStarted), Some(3), t);
        assert_eq!(e.list(t)[0].listed.bell, Bell::Balloon);
    }

    #[test]
    fn it_is_not_idle_while_a_bell_would_be_forgotten() {
        let t = Instant::now();
        let (mut e, _) = engine(&[], t);
        e.event(event("a", Kind::Interrupted), Some(1), t);
        e.tick(t);
        for idle in [false, false, true] {
            e.bell("a", t);
            e.tick(t);
            assert_eq!(e.idle(), idle);
        }
    }

    const PLENTY: Duration = Duration::from_secs(100_000);

    /// Ticks at `second` after `t`, when the last input was at `input`, and gives what the page now
    /// has.
    fn at(e: &mut Engine<Fake>, fake: &Fake, t: Instant, second: u64, input: u64) -> Payload {
        fake.idle.set(Some(Duration::from_secs(second - input)));
        e.tick(t + Duration::from_secs(second));
        e.sent.clone().unwrap()
    }

    /// An engine without sessions, and a user who is there at `t`.
    fn at_work(t: Instant) -> (Engine<Fake>, Fake) {
        let (mut e, fake) = engine(&[], t);
        e.ready();
        at(&mut e, &fake, t, 0, 0);
        (e, fake)
    }

    fn told(e: &mut Engine<Fake>, session: &str, kind: Kind, now: Instant) {
        let project = format!("p{session}");
        e.event(Event { project, ..event(session, kind) }, None, now);
    }
    const DONE: Kind = Kind::Done { background: false };

    #[test]
    fn a_return_to_two_pieces_of_news_gets_one_summary() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(60_000));
        told(&mut e, "b", waiting(), t + ms(100_000));
        for second in 100..340 {
            assert_eq!(at(&mut e, &fake, t, second, 0).summary, None, "{second}");
        }
        let before = e.sent.clone().unwrap();
        assert_eq!(before.view.stage, Stage::Sulk);
        // It is up for a while, and nothing but the text of the alert is another.
        for second in 340..355 {
            let now = at(&mut e, &fake, t, second, second);
            assert_eq!(now.summary.as_deref(), Some("pb 4 dakikadır bekliyor, pa bitti"), "{second}");
            assert_eq!(Payload { summary: None, ..now }, before);
        }
        for second in 355..700 {
            assert_eq!(at(&mut e, &fake, t, second, second), before, "{second}");
        }
    }

    #[test]
    fn a_summary_neither_delays_the_stages_nor_the_video() {
        let run = |back: bool| {
            let t = Instant::now() + PLENTY;
            let (mut e, fake) = at_work(t);
            told(&mut e, "a", waiting(), t + ms(395_000));
            told(&mut e, "b", waiting(), t + ms(395_000));
            let mut summaries = 0;
            let seen: Vec<_> = (395..450)
                .map(|second| {
                    let input = if back && second >= 400 { 400 } else { 0 };
                    fake.idle.set(Some(Duration::from_secs(second - input)));
                    let tick = e.tick(t + Duration::from_secs(second));
                    let sent = e.sent.clone().unwrap();
                    summaries += u32::from(sent.summary.is_some());
                    let Payload { mut view, .. } = sent;
                    view.text.clear();
                    (tick.video, tick.raise, view)
                })
                .collect();
            (seen, summaries)
        };
        // Touched once in the middle of the film, or never.
        let (back, summaries) = run(true);
        let (never, none) = run(false);
        assert_eq!(back, never);
        assert_eq!((summaries, none), (15, 0));
        assert!(never.iter().any(|(video, ..)| video == &[Action::PauseVideo]));
    }

    #[test]
    fn a_lock_however_short_gets_a_summary_but_no_greeting() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        e.lock(true, t + ms(1000));
        told(&mut e, "a", DONE, t + ms(2000));
        told(&mut e, "b", waiting(), t + ms(3000));
        assert_eq!(at(&mut e, &fake, t, 5, 4).summary, None); // the password
        e.lock(false, t + ms(5000));
        let now = at(&mut e, &fake, t, 6, 4);
        assert_eq!(now.summary.as_deref(), Some("pb bekliyor, pa bitti"));
        assert_eq!((now.view.stage, now.returns), (Stage::Bubble, 0));
        // Nothing to tell.
        let (mut e, fake) = at_work(t);
        e.lock(true, t + ms(1000));
        e.lock(false, t + ms(9000)); // before any tick
        let now = at(&mut e, &fake, t, 11, 10);
        assert_eq!((now.summary, now.returns), (None, 0));
    }

    #[test]
    fn one_piece_of_news_is_left_to_its_alert() {
        let t = Instant::now() + PLENTY;
        for kinds in [vec![DONE], vec![DONE, Kind::Working], vec![DONE, Kind::Interrupted]] {
            let (mut e, fake) = at_work(t);
            for (kind, session) in kinds.into_iter().zip(["a", "b"]) {
                told(&mut e, session, kind, t + ms(60_000));
            }
            at(&mut e, &fake, t, 399, 0);
            let now = at(&mut e, &fake, t, 400, 400);
            assert_eq!((now.summary, now.returns, now.view.text.as_str()), (None, 0, "pa bitti"));
        }
    }

    #[test]
    fn what_was_settled_meanwhile_is_no_news() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        for session in ["a", "b", "c"] {
            told(&mut e, session, waiting(), t + ms(60_000));
        }
        told(&mut e, "a", answer(), t + ms(90_000));
        at(&mut e, &fake, t, 399, 0);
        let now = at(&mut e, &fake, t, 400, 400);
        assert_eq!(now.summary.as_deref(), Some("pb 5 dakikadır bekliyor, pc 5 dakikadır bekliyor"));
        // Nor is there a summary left when less than two are.
        told(&mut e, "b", answer(), t + ms(401_000));
        let now = at(&mut e, &fake, t, 401, 401);
        assert_eq!((now.summary, now.view.session.as_deref()), (None, Some("c")));
        // All of it settled, it is a return like any other.
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", waiting(), t + ms(60_000));
        told(&mut e, "a", answer(), t + ms(90_000));
        at(&mut e, &fake, t, 399, 0);
        let now = at(&mut e, &fake, t, 400, 400);
        assert_eq!((now.summary, now.returns), (None, 1));
    }

    #[test]
    fn the_summary_goes_on_with_what_is_left() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        for session in ["a", "b", "c", "d", "e"] {
            told(&mut e, session, DONE, t + ms(60_000));
        }
        at(&mut e, &fake, t, 399, 0);
        let now = at(&mut e, &fake, t, 400, 400);
        assert_eq!(now.summary.as_deref(), Some("pa bitti, pb bitti, pc bitti ve 2 oturum daha"));
        e.clicked("a", t + ms(401_000)); // on the alert, before the summary came up
        let now = at(&mut e, &fake, t, 401, 401);
        assert_eq!(now.summary.as_deref(), Some("pb bitti, pc bitti, pd bitti ve 1 oturum daha"));
    }

    #[test]
    fn a_new_alert_ends_the_summary() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(60_000));
        told(&mut e, "b", DONE, t + ms(60_000));
        at(&mut e, &fake, t, 399, 0);
        assert!(at(&mut e, &fake, t, 400, 400).summary.is_some());
        told(&mut e, "c", Kind::Working, t + ms(401_000));
        assert!(at(&mut e, &fake, t, 401, 401).summary.is_some()); // no alert
        told(&mut e, "c", waiting(), t + ms(402_000));
        let now = at(&mut e, &fake, t, 402, 402);
        assert_eq!((now.summary, now.view.text.as_str()), (None, "pc: Bash onayı bekliyor (+2)"));
        assert_eq!(at(&mut e, &fake, t, 403, 403).summary, None);
    }

    #[test]
    fn a_mute_keeps_the_summary_to_itself() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(60_000));
        told(&mut e, "b", DONE, t + ms(60_000));
        e.mute(Mute::For(30 * MINUTE), t + ms(60_000));
        at(&mut e, &fake, t, 399, 0);
        let now = at(&mut e, &fake, t, 400, 400);
        assert_eq!((now.summary, now.returns, now.view.stage), (None, 0, Stage::Calm));
        // The alerts come back by themselves after it.
        e.mute(Mute::End, t + ms(500_000));
        assert_eq!(at(&mut e, &fake, t, 500, 500).summary, None);
        // One that starts now ends it.
        at(&mut e, &fake, t, 899, 500);
        assert!(at(&mut e, &fake, t, 900, 900).summary.is_some());
        e.mute(Mute::For(MINUTE), t + ms(901_000));
        assert_eq!(at(&mut e, &fake, t, 901, 901).summary, None);
        // Nor is there a greeting.
        let (mut e, fake) = at_work(t);
        e.mute(Mute::For(30 * MINUTE), t);
        at(&mut e, &fake, t, 399, 0);
        assert_eq!(at(&mut e, &fake, t, 400, 400).returns, 0);
    }

    #[test]
    fn silent_sessions_are_left_out_and_balloons_are_not() {
        let t = Instant::now() + PLENTY;
        for (clicks, summary) in [(BALLOON, Some("pb 5 dakikadır bekliyor, pa bitti")), (SILENT, None)] {
            let (mut e, fake) = at_work(t);
            told(&mut e, "a", DONE, t + ms(60_000));
            told(&mut e, "b", waiting(), t + ms(60_000));
            bell(&mut e, "b", clicks, t + ms(60_000));
            at(&mut e, &fake, t, 399, 0);
            assert_eq!(at(&mut e, &fake, t, 400, 400).summary.as_deref(), summary);
        }
        // Silence is nothing new either.
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", waiting(), t);
        bell(&mut e, "a", SILENT, t);
        at(&mut e, &fake, t, 399, 0);
        assert_eq!(at(&mut e, &fake, t, 400, 400).returns, 1);
    }

    #[test]
    fn the_same_news_is_summed_up_once() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(60_000));
        told(&mut e, "b", waiting(), t + ms(60_000));
        at(&mut e, &fake, t, 399, 0);
        for second in 400..420 {
            at(&mut e, &fake, t, second, 400);
        }
        // Away again, also behind a lock.
        assert_eq!(at(&mut e, &fake, t, 1000, 1000).summary, None);
        e.lock(true, t + ms(1_001_000));
        e.lock(false, t + ms(1_005_000));
        assert_eq!(at(&mut e, &fake, t, 1006, 1006).summary, None);
        told(&mut e, "c", DONE, t + ms(1_100_000));
        at(&mut e, &fake, t, 1999, 1006);
        let now = at(&mut e, &fake, t, 2000, 2000);
        assert_eq!(now.summary.as_deref(), Some("pb 32 dakikadır bekliyor, pa bitti, pc bitti"));
        // Read on the card.
        e.summarized();
        assert_eq!(at(&mut e, &fake, t, 2001, 2001).summary, None);
        assert_eq!(at(&mut e, &fake, t, 3000, 3000).summary, None);
    }

    #[test]
    fn the_summary_marks_nothing_as_seen() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(60_000));
        told(&mut e, "b", waiting(), t + ms(60_000));
        at(&mut e, &fake, t, 399, 0);
        let up = at(&mut e, &fake, t, 400, 400);
        assert!(up.summary.is_some());
        e.summarized();
        let after = at(&mut e, &fake, t, 401, 401);
        assert_eq!(after, Payload { summary: None, ..up });
        assert!(e.state.alerting("a") && e.state.alerting("b"));
    }

    #[test]
    fn a_summary_waits_for_the_screen_of_its_alert() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        // Both come up with the return itself, and the video is still being looked for.
        fake.slow.set(true);
        at(&mut e, &fake, t, 399, 0);
        told(&mut e, "a", DONE, t + ms(400_000));
        told(&mut e, "b", DONE, t + ms(400_000));
        assert_eq!(at(&mut e, &fake, t, 400, 400).view.stage, Stage::Calm);
        let now = at(&mut e, &fake, t, 401, 401);
        assert_eq!((now.view.stage, now.summary.as_deref()), (Stage::Bubble, Some("pa bitti, pb bitti")));
    }

    #[test]
    fn a_long_absence_without_news_is_greeted_once_if_it_can_be_seen() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", Kind::Working, t);
        at(&mut e, &fake, t, 298, 0);
        assert_eq!(at(&mut e, &fake, t, 299, 299).returns, 0);
        at(&mut e, &fake, t, 598, 299);
        assert_eq!(at(&mut e, &fake, t, 599, 599).returns, 1);
        assert_eq!(at(&mut e, &fake, t, 600, 600).returns, 1);
        // Behind a film nobody would see it, and it is not made up for.
        fake.full.set(true);
        at(&mut e, &fake, t, 700, 600);
        at(&mut e, &fake, t, 701, 600);
        assert_eq!(at(&mut e, &fake, t, 1000, 1000).returns, 1);
        fake.full.set(false);
        at(&mut e, &fake, t, 1001, 1001);
        assert_eq!(at(&mut e, &fake, t, 1002, 1002).returns, 1);
        // A long lock.
        e.lock(true, t + ms(1_003_000));
        at(&mut e, &fake, t, 1400, 1002);
        e.lock(false, t + ms(1_400_000));
        assert_eq!(at(&mut e, &fake, t, 1401, 1002).returns, 1); // nobody there yet
        assert_eq!(at(&mut e, &fake, t, 1402, 1402).returns, 2);
        // Not over the demo, nor the hint.
        e.demo(t + ms(1_800_000));
        assert_eq!(at(&mut e, &fake, t, 1800, 1800).returns, 2);
        let (mut e, fake) = at_work(t);
        e.meeting.offer(Lack::Missing);
        at(&mut e, &fake, t, 399, 0);
        assert_eq!(at(&mut e, &fake, t, 400, 400).returns, 0);
    }

    #[test]
    fn a_question_for_the_rights_of_an_administrator_is_no_absence() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t);
        told(&mut e, "b", DONE, t);
        fake.away.set(true);
        at(&mut e, &fake, t, 5, 5);
        fake.away.set(false);
        assert_eq!(at(&mut e, &fake, t, 6, 6).summary, None);
    }

    #[test]
    fn the_open_card_catches_the_mouse_too() {
        let creature = Some(Rect { x: 0, y: 100, width: 10, height: 10 });
        let card = Some(Rect { x: 0, y: 0, width: 10, height: 100 });
        let mut grip = Grip::default();
        grip.set_card(card);
        assert!(!grip.catches(5, 5)); // no creature, no card
        grip.set_rect(creature);
        grip.set_card(card);
        assert!(grip.catches(5, 5) && grip.catches(5, 105) && !grip.catches(50, 50));
        grip.set_card(None);
        assert!(!grip.catches(5, 5) && grip.catches(5, 105));
        grip.set_card(card);
        grip.set_rect(None);
        assert!(!grip.catches(5, 5) && !grip.catches(5, 105));
    }

    /// Puts off the alert that is on screen, as the page does.
    fn snooze(e: &mut Engine<Fake>, now: Instant) {
        let View { session, cause, .. } = e.view.clone();
        e.snooze(&session.unwrap(), cause, now);
    }

    #[test]
    fn a_snooze_lets_the_video_go_on_and_comes_back_by_itself() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        let mut start = t;
        for _ in 0..2 {
            let old = e.view.clone();
            snooze(&mut e, start);
            let tick = e.tick(start);
            assert_eq!(tick.video, [Action::ResumeVideo]);
            assert!(!tick.raise && calm(&tick) && tick.payload.is_some());
            // Only time passes.
            for quarter in 1..720 {
                let tick = e.tick(start + ms(quarter * 250));
                assert!(tick.video.is_empty() && !tick.raise && calm(&tick), "{quarter}");
            }
            start += 3 * MINUTE;
            let tick = e.tick(start);
            let view = tick.payload.unwrap().view;
            assert!(tick.raise && view.alert != old.alert && view.cause == old.cause);
            assert_eq!((view.stage, view.text), (Stage::Bubble, old.text));
            assert_eq!(video(&mut e, start, 29), []);
            assert_eq!(video(&mut e, start, 30), [Action::PauseVideo]);
            start += ms(30_000);
        }
    }

    #[test]
    fn a_late_request_to_snooze_does_nothing() {
        let t = Instant::now();
        let (mut e, _) = paused(1, t);
        let old = e.view.cause;
        // Answered since the page drew it.
        e.event(event("a", answer()), Some(1), t);
        e.snooze("a", old, t);
        assert_eq!(video(&mut e, t, 0), [Action::ResumeVideo]);
        // Another one has taken its place.
        e.event(event("a", waiting()), Some(1), t);
        e.snooze("a", old, t);
        e.snooze("nobody", 0, t);
        assert_eq!(video(&mut e, t, 1), []);
        assert_eq!(e.view.stage, Stage::Bubble);
        // Seen already.
        assert_eq!(e.clicked("a", t), Some(10));
        e.snooze("a", e.state.cause("a"), t);
        assert!(!e.state.snoozed("a"));
    }

    #[test]
    fn a_snooze_leaves_the_other_sessions_alone() {
        let t = Instant::now();
        let (mut e, _) = paused(2, t);
        snooze(&mut e, t);
        // Shown at the stage it has, which does not pause yet.
        assert_eq!(video(&mut e, t, 0), [Action::ResumeVideo]);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Bubble));
        assert!(!e.view.text.contains('+'));
        assert_eq!(video(&mut e, t, 30), [Action::PauseVideo]);
        // The video stays paused for what the other one has asked.
        assert_eq!(video(&mut e, t, 200), []);
        assert!(e.view.text.ends_with("(+1)"));
        e.snooze("a", e.state.cause("a"), t + ms(200_000));
        assert_eq!(video(&mut e, t, 200), []);
        assert_eq!((e.view.session.as_deref(), e.view.stage), (Some("b"), Stage::Sulk));
    }

    #[test]
    fn no_update_during_a_snooze() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.event(event("a", DONE), Some(1), t);
        e.tick(t);
        snooze(&mut e, t);
        for second in 0..180 {
            e.tick(t + Duration::from_secs(second));
            assert!(e.view.stage == Stage::Calm && !e.idle(), "{second}");
        }
        e.event(event("a", Kind::TurnStarted), Some(1), t + 3 * MINUTE);
        e.event(event("a", Kind::Interrupted), Some(1), t + 3 * MINUTE);
        e.tick(t + 3 * MINUTE);
        assert!(e.idle());
    }

    #[test]
    fn the_app_stays_until_a_snoozed_end_was_told() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        e.event(event("a", DONE), Some(1), t);
        e.tick(t);
        snooze(&mut e, t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        for second in 0..180 {
            let now = t + Duration::from_secs(second);
            e.tick(now);
            assert!(!e.deserted(now) && e.view.stage == Stage::Calm, "{second}");
        }
        let due = t + 3 * MINUTE;
        e.tick(due);
        assert_eq!((e.view.mood, e.view.stage), (Mood::Done, Stage::Bubble));
        assert!(!e.deserted(due));
        assert_eq!(e.clicked("a", due), Some(10));
        e.tick(due);
        assert!(!e.deserted(due) && e.deserted(due + DESERTED));
    }

    #[test]
    fn going_to_the_window_of_a_snoozed_alert_counts_as_seen() {
        let t = Instant::now();
        // By itself, or by a click on the creature or the card, from which there is a way back.
        for click in [false, true] {
            let (mut e, fake) = paused(1, t);
            snooze(&mut e, t);
            e.tick(t);
            if click {
                assert_eq!(e.clicked("a", t), Some(10));
            }
            fake.front.set(10);
            assert_eq!(video(&mut e, t, 1), []);
            assert!(!e.state.snoozed("a") && e.state.news(t).is_empty());
            assert_eq!(e.shortcut(t + ms(1000)), click.then_some(FILM));
            fake.front.set(FILM);
            e.tick(t + 4 * MINUTE);
            assert_eq!(e.view.stage, Stage::Calm);
        }
        // A click that leads nowhere is not how a hidden alert is seen.
        let (mut e, _) = engine(&[], t);
        e.event(event("a", waiting()), None, t);
        e.tick(t);
        snooze(&mut e, t);
        e.tick(t);
        assert_eq!((e.clicked("a", t), e.shortcut(t)), (None, None));
        e.tick(t + 3 * MINUTE);
        assert_eq!(e.view.stage, Stage::Bubble);
    }

    #[test]
    fn a_snooze_and_a_mute_wait_for_each_other() {
        let t = Instant::now();
        // The mute ends after the snooze, and with it, and before it.
        for (mute, shown) in [(5, 5), (3, 3), (1, 3)] {
            let (mut e, _) = engine(&[("a", 1, 10)], t);
            e.ready();
            e.tick(t);
            snooze(&mut e, t);
            e.mute(Mute::For(mute * MINUTE), t);
            for second in 0..shown * 60 {
                let tick = e.tick(t + Duration::from_secs(second.into()));
                assert!(!tick.raise && calm(&tick), "{mute} {second}");
            }
            let tick = e.tick(t + shown * MINUTE);
            assert!(tick.raise && tick.payload.unwrap().view.stage == Stage::Bubble);
        }
    }

    #[test]
    fn a_lock_stops_the_snooze() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.tick(t);
        snooze(&mut e, t);
        e.lock(true, t + MINUTE);
        e.tick(t + 60 * MINUTE);
        assert_eq!(e.view.stage, Stage::Calm);
        e.lock(false, t + 60 * MINUTE);
        e.tick(t + 62 * MINUTE - ms(1));
        assert_eq!(e.view.stage, Stage::Calm);
        e.tick(t + 62 * MINUTE);
        assert_eq!(e.view.stage, Stage::Bubble);
    }

    #[test]
    fn a_snoozed_end_is_the_same_finish_and_part_of_the_summary() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", Kind::TurnStarted, t);
        told(&mut e, "a", DONE, t + ms(700_000));
        let first = at(&mut e, &fake, t, 700, 700);
        assert!(first.worked.is_some());
        snooze(&mut e, t + ms(700_000));
        assert_eq!(at(&mut e, &fake, t, 701, 701).worked, None);
        // Back after a short lock: the balloon of the other alert tells of both.
        told(&mut e, "b", waiting(), t + ms(702_000));
        e.lock(true, t + ms(703_000));
        e.lock(false, t + ms(713_000));
        let now = at(&mut e, &fake, t, 714, 714);
        assert_eq!(now.summary.as_deref(), Some("pb bekliyor, pa bitti"));
        assert_eq!(now.view.text, "pb: Bash onayı bekliyor");
        told(&mut e, "b", answer(), t + ms(715_000));
        assert_eq!(at(&mut e, &fake, t, 889, 889).view.stage, Stage::Calm);
        let again = at(&mut e, &fake, t, 890, 890);
        assert_eq!((again.view.stage, again.worked), (Stage::Bubble, first.worked));
    }

    #[test]
    fn no_greeting_while_there_is_a_snoozed_alert() {
        let t = Instant::now() + PLENTY;
        let (mut e, fake) = at_work(t);
        told(&mut e, "a", DONE, t + ms(300_000));
        at(&mut e, &fake, t, 300, 0);
        snooze(&mut e, t + ms(300_000));
        at(&mut e, &fake, t, 399, 0);
        let now = at(&mut e, &fake, t, 400, 400);
        assert_eq!((now.view.stage, now.summary, now.returns), (Stage::Calm, None, 0));
    }

    #[test]
    fn the_demo_is_ended_by_a_snooze_and_by_a_snoozed_alert() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        e.ready();
        e.tick(t);
        snooze(&mut e, t);
        e.tick(t);
        let old = {
            e.demo(t);
            e.tick(t).payload.unwrap().view
        };
        e.demo(t);
        let new = e.tick(t).payload.unwrap().view;
        e.snooze(DEMO_SESSION, old.cause, t);
        assert!(e.demo.is_some());
        e.snooze(DEMO_SESSION, new.cause, t);
        assert!(calm(&e.tick(t)) && e.demo.is_none());
        // Nothing comes back but the real one.
        e.demo(t + 3 * MINUTE - ms(1000));
        assert_eq!(e.tick(t + 3 * MINUTE - ms(1000)).payload.unwrap().view.session.as_deref(), Some(DEMO_SESSION));
        let view = e.tick(t + 3 * MINUTE).payload.unwrap().view;
        assert_eq!((view.session.as_deref(), view.stage), (Some("a"), Stage::Bubble));
        assert!(e.demo.is_none());
    }

    #[test]
    fn a_process_that_had_ended_already_is_not_taken_for_its_successor() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        // It ended between its last words and their arrival here.
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.event(event("a", waiting()), Some(1), t);
        assert!(e.state.alerting("a"));
        // Its id is in use again before anyone has looked.
        fake.lives.borrow_mut().insert(1, Life::Running(5));
        e.tick(t);
        assert!(e.terminals.is_empty() && !e.state.knows("a"));
    }

    #[test]
    fn an_agent_whose_age_was_not_known_does_not_keep_the_app_for_its_successor() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        fake.lives.borrow_mut().insert(1, Life::Unknown);
        e.agent(1);
        assert!(!e.deserted(t) && !e.deserted(t + DESERTED));
        fake.lives.borrow_mut().insert(1, Life::Running(5));
        assert!(!e.deserted(t) && !e.deserted(t + DESERTED));
        fake.lives.borrow_mut().insert(1, Life::Running(6));
        assert!(!e.deserted(t) && e.deserted(t + DESERTED));
    }

    #[test]
    fn a_flood_from_one_process_leaves_the_sessions_of_others_alone() {
        let t = Instant::now();
        let (mut e, _) = engine(&[("a", 1, 10)], t);
        for n in 0..1000 {
            e.event(event(&format!("x{n}"), waiting()), Some(2), t + ms(1));
        }
        e.tick(t + ms(2));
        assert_eq!(e.view.session.as_deref(), Some("a"));
        // Nothing is left of those that had to go.
        assert!(e.terminals.len() < 200 && e.terminals.keys().all(|id| e.state.knows(id)));
        e.event(event("b", waiting()), Some(3), t + ms(3));
        assert!(e.state.alerting("a") && e.state.alerting("b"));
    }

    #[test]
    fn events_wait_for_the_engine_in_a_queue_with_an_end() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(EVENTS);
        let (engine, queue) = mpsc::channel();
        let send = |count: usize| {
            let sent = (0..count).filter(|_| tx.try_send((event("a", waiting()), Some(1), None)).is_ok()).count();
            // Everything that can go on does.
            runtime.block_on(async { for _ in 0..4 * EVENTS { tokio::task::yield_now().await } });
            sent
        };
        runtime.spawn(forward(rx, engine));
        assert_eq!((send(EVENTS), send(EVENTS)), (EVENTS, EVENTS));
        // The engine is busy: the hooks do not wait, and nothing piles up.
        assert!(send(3 * EVENTS) <= 1);
        let first: Vec<_> = queue.try_iter().collect();
        assert_eq!(first.len(), EVENTS);
        assert_eq!(send(0), 0);
        assert_eq!(queue.try_iter().count(), 0);
        // Dealt with, they make room for the next.
        drop(first);
        assert_eq!(send(0), 0);
        assert!(queue.try_iter().count() >= EVENTS);
    }

    #[test]
    fn a_process_that_windows_would_not_tell_of_at_first_is_not_dead() {
        let t = Instant::now();
        let fake = Fake::default();
        let mut e = Engine::new(fake.clone());
        fake.lives.borrow_mut().insert(1, Life::Unknown);
        e.event(event("a", waiting()), Some(1), t);
        found(&mut e, "a", Some(10));
        fake.lives.borrow_mut().insert(1, Life::Running(5));
        e.tick(t);
        assert!(e.state.alerting("a"));
        // Nor is it another one, so its window is kept.
        e.event(event("a", waiting()), Some(1), t + ms(1));
        assert_eq!(e.terminals["a"].window, Some(10));
        // From here on it is known.
        fake.lives.borrow_mut().insert(1, Life::Running(6));
        e.tick(t + ms(2));
        assert!(!e.state.knows("a"));
    }

    #[test]
    fn the_last_words_of_a_process_do_not_cost_it_its_window() {
        let t = Instant::now();
        let (mut e, fake) = engine(&[("a", 1, 10)], t);
        fake.lives.borrow_mut().insert(1, Life::Gone);
        e.event(event("a", Kind::Done { background: false }), Some(1), t);
        assert_eq!(e.terminals["a"].window, Some(10));
        fake.lives.borrow_mut().insert(1, Life::Running(99));
        e.tick(t);
        assert!(e.terminals.get("a").is_none_or(|t| t.gone));
    }

    #[test]
    fn a_lookup_that_found_no_room_is_asked_for_again() {
        let t = Instant::now();
        let mut e = Engine::new(Fake::default());
        assert!(e.event(event("a", waiting()), Some(1), t).is_some());
        let first = e.lookup("a");
        // It is on its way, so another is not needed.
        assert!(e.event(event("a", waiting()), Some(1), t).is_none());
        // Of an older one nothing is expected any more.
        e.unasked("a", first - 1);
        assert!(e.terminals["a"].pending);
        e.unasked("a", first);
        assert!(!e.terminals["a"].pending);
        assert!(e.event(event("a", waiting()), Some(1), t).is_some());
        e.unasked("b", 1);
    }

    #[test]
    fn the_app_starts_itself_again_only_once() {
        assert!(first_relaunch());
        // The new process has the variables of this one.
        assert!(!first_relaunch() && !first_relaunch());
    }
}
