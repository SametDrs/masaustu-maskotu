use crate::digest::Digest;
use crate::event::{clean, Agent, Event, Kind};
use crate::settings::Patience;
use crate::tool::{Job, Tools};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const QUESTION_TOOL: &str = "AskUserQuestion";
/// How many sessions are known at once, and how many forgotten ones are remembered. Far more than
/// anyone runs, so this is only met when something floods us: see `make_room`.
const SESSIONS: usize = 128;
/// A process with more of them than this is a flood. All conversations of agy run in one, though.
const CROWD: usize = 32;
/// How many unanswered requests of a session are told apart. Beyond that it still waits.
const REQUESTS: usize = 64;
/// How many running subagents of a session are counted. The oldest are the first to be taken for
/// interrupted ones that never reported their end.
const HELPERS: usize = 256;
/// How many folders a session keeps its number in.
const FOLDERS: usize = 64;
/// A subagent this old is taken to be gone: an interrupted one may never report its end.
const HELPER_LIFE: Duration = Duration::from_secs(2 * 60 * 60);
/// A turn that is silent for this long no longer keeps an update waiting: its end may have been lost.
/// Long, as nothing is heard while a single tool runs.
const WORK_LIFE: Duration = Duration::from_secs(2 * 60 * 60);
/// More than this between two ticks means that the computer was asleep.
const ASLEEP: Duration = Duration::from_secs(60);
/// A turn of agy that is silent for this long is taken to be over: not every end is reported.
const SILENCE: Duration = Duration::from_secs(30 * 60);
/// An approval that agy's status line reports this soon after the answer or the end of a turn may be
/// a late word.
const LATE: Duration = Duration::from_secs(2);
/// A question of agy is taken to be gone once its status line has called agy idle for this long. Not
/// sooner: it is not certain that agy never calls itself so while a question is open.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// The card tells of a tool that has run for this long. Most are over sooner, and would only flicker.
const LONG_TOOL: Duration = Duration::from_secs(10);

/// The tool name as the bubble shows it; may be empty.
fn tool_label(tool: &str) -> String {
    // MCP tools are `mcp__server__tool`.
    let name = match tool.strip_prefix("mcp__") {
        Some(rest) => rest.rsplit("__").next().unwrap_or_default(),
        None => tool,
    };
    clean(name)
}

/// When an unanswered alert reaches each stage, in seconds, latest first.
const STAGES: [(f64, Stage); 5] = [
    (40.0, Stage::Sulk),
    (30.0, Stage::Pause),
    (20.0, Stage::Flushed),
    (15.0, Stage::Impatient),
    (10.0, Stage::Center),
];

/// A job shorter than this, in seconds, is only worth a bubble.
const SHORT_JOB: f64 = 30.0;

/// The longest an alert lingers at its bubble while the user is busy at the computer, and while the
/// window of its session is in view. In seconds from its start, so together never longer either.
const LINGER_BUSY: f64 = 120.0;
const LINGER_IN_VIEW: f64 = 30.0;
/// Input older than this, in seconds, no longer shows that the user is busy at the computer.
const RECENT: f64 = 10.0;

/// How long a snoozed alert is hidden. Patience does not stretch it.
const SNOOZE: f64 = 180.0;

/// An unknown duration counts as long.
fn is_short(took: Option<Duration>, speed: f64) -> bool {
    took.is_some_and(|took| took < Duration::from_secs_f64(SHORT_JOB / speed))
}

/// Kademe sürelerinin böleni. Debug derlemede `YARATIK_HIZ=2` bütün süreleri yarıya indirir.
fn speed() -> f64 {
    #[cfg(debug_assertions)]
    {
        static SPEED: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
        return *SPEED.get_or_init(|| {
            let value = std::env::var("YARATIK_HIZ").ok().and_then(|v| v.trim().parse().ok());
            value.filter(|speed| (0.01..=1000.0).contains(speed)).unwrap_or(1.0)
        });
    }
    #[cfg(not(debug_assertions))]
    1.0
}

fn stage_at(age: Duration, speed: f64) -> Stage {
    STAGES
        .iter()
        .find(|(after, _)| age >= Duration::from_secs_f64(after / speed))
        .map_or(Stage::Bubble, |(_, stage)| *stage)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    Sleep,
    Work,
    Wait,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Calm,
    Bubble,
    Center,
    Impatient,
    Flushed,
    /// Frowns. A request also pauses the video from here on; "done" and "failed" never do.
    Pause,
    Sulk,
}

/// Whether an alert lingers at its bubble because the user is not absorbed. Once only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Linger {
    NotYet,
    On,
    Over,
    /// It left the bubble without having lingered.
    Missed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    pub agent: Agent,
    pub mood: Mood,
    pub stage: Stage,
    pub text: String,
    /// The alert on screen is a question, not a permission request.
    pub question: bool,
    pub session: Option<String>,
    /// Tells one alert from another, so the page knocks once for each. Zero when calm.
    pub alert: u64,
    /// Number of the event behind the alert: the same when it is only told anew. Zero when calm.
    pub cause: u64,
}

/// What a session is doing, as the card tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Approval,
    Question,
    Done,
    Failed,
    Working,
    Idle,
}

/// How much of a session's alerts gets through. The user picks it on the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Bell {
    All,
    /// Its alerts never get past their bubble.
    Balloon,
    /// It raises none.
    Silent,
}

impl Bell {
    fn next(self) -> Self {
        match self {
            Bell::All => Bell::Balloon,
            Bell::Balloon => Bell::Silent,
            Bell::Silent => Bell::All,
        }
    }
}

/// A row of the card. Never a command, an input or a path.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Listed {
    pub session: String,
    /// The name of the session, as `State::name` makes it.
    pub project: String,
    pub status: Status,
    /// How long it has been waiting or working; `None` for the rest.
    pub seconds: Option<u64>,
    pub bell: Bell,
}

/// The tool a session is using.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Running {
    /// As the bubble of an approval shows it. Never what the tool was given.
    pub name: String,
    /// For how long.
    pub seconds: u64,
}

/// The end of a turn that we saw start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Worked {
    /// Tells one end from another. The same when its alert is told anew.
    pub finish: u64,
    /// How long the turn took.
    pub seconds: u64,
}

/// An alert the user has not seen.
#[derive(Debug, Clone, PartialEq)]
pub struct News {
    /// Tells one piece of news from another. The same through all prompts of a wait, and when the
    /// alert is told anew.
    pub number: u64,
    /// Number of the alert that tells it now.
    pub alert: u64,
    pub listed: Listed,
}

enum Phase {
    Idle,
    Working,
    /// Unanswered requests as (tool, input), oldest first. Never empty.
    Waiting(Vec<(String, Digest)>),
    Done { took: Option<Duration> },
    Failed,
}

impl Phase {
    /// Whether the turn still goes on.
    fn open(&self) -> bool {
        matches!(self, Phase::Working | Phase::Waiting(_))
    }
}

/// What tells one folder from another: the names of the project and its parent, in lower case.
type Folder = (String, String);

struct Session {
    agent: Agent,
    /// The process that its last event came from, if that is known.
    process: Option<u32>,
    project: String,
    parent: String,
    /// The name the user gave it, if any. Like all of this only in memory.
    title: String,
    /// Its number in every folder it has been in, all kept until it ends.
    numbers: HashMap<Folder, u32>,
    phase: Phase,
    /// The last sign of life, of its subagents too. Time that the computer slept does not count, time
    /// that it was locked does: the work goes on then.
    heard: Instant,
    /// When the current alert started.
    since: Instant,
    linger: Linger,
    /// What the stage times count from: the start of the alert, or the end of its lingering.
    from: Instant,
    /// Number of the current alert.
    alert: u64,
    /// The number that alert had before it was told anew, if it was.
    cause: u64,
    /// Number of the alert that began the current phase.
    news: u64,
    /// Number of the alert that began the current wait for an answer, or the last such.
    wait: u64,
    /// When that wait began.
    waited: Instant,
    /// When the current turn started, if we saw it start.
    started: Option<Instant>,
    seen: bool,
    /// When the user put the current alert off, while that hides it.
    snoozed: Option<Instant>,
    /// Running subagents by id, with when each started.
    helpers: HashMap<String, Instant>,
    /// What the session itself uses; its subagents do not count.
    tools: Tools,
    /// The last word of agy's status line: when it came, by its own clock, and whether an approval
    /// is open. Any other event since makes that a no.
    approval: (bool, u64),
    /// When an event ended a wait or an open approval. `None` once the status line has said so too.
    answered: Option<Instant>,
    /// Since when the status line calls agy idle, if no other event came after.
    idle: Option<Instant>,
    /// The turn is over but for tasks in the background, whose end will wake agy up.
    background: bool,
    /// Ends with the session, and is kept nowhere else.
    bell: Bell,
}

impl Session {
    fn folder(&self) -> Folder {
        (self.project.to_lowercase(), self.parent.to_lowercase())
    }

    /// Whether agy waits for an approval. Like its status line, that names no tool.
    fn awaits_approval(&self) -> bool {
        let Phase::Waiting(pending) = &self.phase else { return false };
        self.agent == Agent::Agy && pending.iter().all(|(tool, _)| tool.is_empty())
    }

    /// Follows agy's status line, which only tells how things are: an alert is raised once, when an
    /// approval opens, and is answered when that one closes.
    fn approval(&mut self, pending: bool, at: u64, known: bool, now: Instant, alert: u64) {
        let (before, last) = self.approval;
        // Overtaken by a newer one on its way.
        if at <= last {
            return;
        }
        self.approval = (pending, at);
        if !pending {
            self.answered = None;
        }
        match self.phase {
            Phase::Waiting(_) if !pending && self.awaits_approval() => self.work(now, alert),
            // A question is told by its own hook, and an approval is told already.
            Phase::Waiting(_) => {}
            _ if !pending => {}
            // `State::settle` raises it if it stays.
            Phase::Working if self.just_answered(now) => {}
            Phase::Working => self.await_approval(now, alert),
            _ if before => {}
            _ if known && now.saturating_duration_since(self.since) < LATE => {}
            _ => self.await_approval(now, alert),
        }
    }

    /// Whether what the status line says may still be about the approval that was answered.
    fn just_answered(&self, now: Instant) -> bool {
        self.answered.is_some_and(|at| now.saturating_duration_since(at) < LATE)
    }

    /// An event other than from the status line: what that said before is out of date.
    fn hooked(&mut self, now: Instant) {
        if self.approval.0 || matches!(self.phase, Phase::Waiting(_)) {
            self.answered = Some(now);
        }
        self.approval.0 = false;
        self.idle = None;
    }

    fn await_approval(&mut self, now: Instant, alert: u64) {
        self.enter(Phase::Waiting(vec![(String::new(), Digest::default())]), now, alert);
        (self.wait, self.waited) = (alert, now);
    }

    fn enter(&mut self, phase: Phase, now: Instant, alert: u64) {
        if !phase.open() {
            self.tools.clear();
        }
        self.phase = phase;
        self.heard = now;
        self.news = alert;
        self.alert_anew(now, alert);
    }

    fn alert_anew(&mut self, now: Instant, alert: u64) {
        self.since = now;
        self.linger = Linger::NotYet;
        self.from = now;
        self.alert = alert;
        self.cause = alert;
        self.seen = false;
        self.snoozed = None;
    }

    /// The alert starts over as a new one. If it has lingered it does not do so again.
    fn retell(&mut self, now: Instant, alert: u64) {
        let lingered = matches!(self.linger, Linger::On | Linger::Over);
        let cause = self.cause;
        self.alert_anew(now, alert);
        self.cause = cause;
        if lingered {
            self.linger = Linger::Over;
        }
    }

    /// Back to work, keeping the start of the turn.
    fn work(&mut self, now: Instant, alert: u64) {
        self.started.get_or_insert(now);
        self.enter(Phase::Working, now, alert);
    }

    /// What the user would miss if the session were forgotten, the least first. `None` while it waits
    /// for an answer.
    fn worth(&self) -> Option<(u8, bool)> {
        let rank = match self.phase {
            Phase::Waiting(_) => return None,
            // The next event brings it back.
            Phase::Working => 1,
            Phase::Done { .. } | Phase::Failed if self.unseen() => 2,
            Phase::Idle | Phase::Done { .. } | Phase::Failed => 0,
        };
        Some((rank, self.bell != Bell::All))
    }

    /// Whether there is an alert the user has not seen, snoozed or not.
    fn unseen(&self) -> bool {
        let news = matches!(self.phase, Phase::Waiting(_) | Phase::Done { .. } | Phase::Failed);
        news && !self.seen && self.bell != Bell::Silent
    }

    /// Whether such an alert is up now.
    fn alerting(&self) -> bool {
        self.unseen() && self.snoozed.is_none()
    }

    fn lingering(&self) -> bool {
        self.alerting() && self.linger == Linger::On
    }

    /// The session as a row of the card, and what the rows are sorted by. `name`: from `State::name`.
    fn row(&self, id: &str, name: String, now: Instant) -> ((u8, Instant, u64), Listed) {
        let (rank, status, from) = match &self.phase {
            Phase::Waiting(pending) => {
                let question = pending.first().is_some_and(|(tool, _)| tool == QUESTION_TOOL);
                (0, if question { Status::Question } else { Status::Approval }, self.waited)
            }
            Phase::Done { .. } => (if self.seen { 3 } else { 1 }, Status::Done, self.since),
            Phase::Failed => (if self.seen { 3 } else { 1 }, Status::Failed, self.since),
            Phase::Working => (2, Status::Working, self.started.unwrap_or(self.since)),
            Phase::Idle => (3, Status::Idle, self.since),
        };
        let seconds = (rank == 0 || status == Status::Working)
            .then(|| now.saturating_duration_since(from).as_secs());
        let row = Listed { session: id.to_owned(), project: name, status, seconds, bell: self.bell };
        ((rank, from, self.alert), row)
    }

    /// Whether the alert, if there is one, never gets past its bubble.
    fn minor(&self) -> bool {
        self.bell == Bell::Balloon || matches!(self.phase, Phase::Done { took } if is_short(took, speed()))
    }
}

/// How many sessions go by the same name: for each project, and for each folder with its parent, by
/// title. Under an empty title all count, whatever theirs is.
struct Names(HashMap<(String, Option<String>, String), usize>);

impl Names {
    fn of<'a>(sessions: impl Iterator<Item = &'a Session>) -> Self {
        let mut names = HashMap::new();
        for s in sessions {
            let ((project, parent), title) = (s.folder(), s.title.to_lowercase());
            let titles = if title.is_empty() { vec![title] } else { vec![String::new(), title] };
            for title in titles {
                *names.entry((project.clone(), Some(parent.clone()), title.clone())).or_default() += 1;
                *names.entry((project.clone(), None, title)).or_default() += 1;
            }
        }
        Self(names)
    }

    /// Whether another session of the same folder has the name of `s`, and whether one of another
    /// folder does.
    fn shared(&self, s: &Session) -> (bool, bool) {
        let ((project, parent), title) = (s.folder(), s.title.to_lowercase());
        let count = |key| self.0.get(&key).copied().unwrap_or(0);
        let here = count((project.clone(), Some(parent), title.clone()));
        (here > 1, count((project, None, title)) > here)
    }
}

/// What is kept of a turn of agy that nothing was heard of for long, while its process lives.
struct Forgotten {
    /// As in `Session`: they stay taken.
    numbers: HashMap<Folder, u32>,
    /// As in `Session`. The turn may still go on, unseen.
    heard: Instant,
}

#[derive(Default)]
pub struct State {
    sessions: HashMap<String, Session>,
    /// Counts events; an alert is numbered after the event that started it.
    events: u64,
    /// May change while an alert is up; its stage follows at once.
    pub patience: Patience,
    /// Since when stage times stand still.
    frozen: Option<Instant>,
    /// The last tick.
    ticked: Option<Instant>,
    /// The bells of sessions that `drop_silent` has forgotten, for when they are heard of again.
    /// Never of a session we know, and none that is on "all".
    bells: HashMap<String, Bell>,
    /// All sessions that `drop_silent` has forgotten and that may be heard of again. Never one we know.
    forgotten: HashMap<String, Forgotten>,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, e: Event, now: Instant) {
        self.apply_from(None, e, now);
    }

    /// `process`: where the event comes from. A session it begins may not be taken in: ask `knows`.
    pub fn apply_from(&mut self, process: Option<u32>, e: Event, now: Instant) {
        if e.kind == Kind::Closed {
            self.remove(&e.session);
            return;
        }
        // The status line repeats itself even if nothing goes on. What it changes counts: see `enter`.
        if !matches!(e.kind, Kind::Approval { .. }) {
            if let Some(session) = self.sessions.get_mut(&e.session) {
                session.heard = now;
            } else if let Some(forgotten) = self.forgotten.get_mut(&e.session) {
                forgotten.heard = now;
            }
        }
        // Never creates a session. The first prompt of one tells its title too.
        if e.kind == Kind::Opened {
            if let (Some(session), Some(title)) = (self.sessions.get_mut(&e.session), e.title) {
                session.title = title;
            }
            return;
        }
        // Never creates a session: an end says nothing about one we do not know.
        if let Kind::AgentStopped { id } = &e.kind {
            if let Some(session) = self.sessions.get_mut(&e.session) {
                session.helpers.remove(id);
            }
            return;
        }
        // Neither creates a session nor touches its phase: a start may come long after the turn has
        // ended, and says nothing about an answer.
        if let Kind::Tool { tool, id, running } = &e.kind {
            if let Some(session) = self.sessions.get_mut(&e.session) {
                if !running {
                    session.tools.finish(tool, id.as_deref(), now);
                } else if session.phase.open() {
                    session.tools.start(tool, id.as_deref(), now);
                }
            }
            return;
        }
        let known = self.sessions.contains_key(&e.session);
        // Nothing to answer, so nothing to know the session for.
        if !known && matches!(e.kind, Kind::Approval { pending: false, .. }) {
            return;
        }
        if !known && !self.make_room() {
            return;
        }
        let begins = self.begins_turn(&e);
        self.events += 1;
        let alert = self.events;
        let bell = self.bells.remove(&e.session).unwrap_or(Bell::All);
        let numbers = self.forgotten.remove(&e.session).map(|f| f.numbers).unwrap_or_default();
        let id = e.session.clone();
        let session = self.sessions.entry(e.session).or_insert_with(|| Session {
            agent: e.agent,
            process,
            project: String::new(),
            parent: String::new(),
            title: String::new(),
            numbers,
            phase: Phase::Idle,
            heard: now,
            since: now,
            linger: Linger::NotYet,
            from: now,
            alert,
            cause: alert,
            news: alert,
            wait: 0,
            waited: now,
            started: None,
            seen: false,
            snoozed: None,
            helpers: HashMap::new(),
            tools: Tools::default(),
            approval: (false, 0),
            answered: None,
            idle: None,
            background: false,
            bell,
        });
        session.process = process.or(session.process);
        // Not every event names its folder.
        if !e.project.is_empty() {
            (session.project, session.parent) = (e.project, e.parent);
        }
        if let Some(title) = e.title {
            session.title = title;
        }
        if !matches!(e.kind, Kind::Approval { .. }) {
            session.hooked(now);
            session.background = e.kind == Kind::Done { background: true };
        }
        match e.kind {
            _ if begins => session.tools.clear(),
            Kind::Done { .. } => session.tools.clear(),
            // agy calls its model only when no tool runs any more.
            Kind::Working | Kind::TurnStarted => session.tools.finish_all(now),
            _ => {}
        }
        match e.kind {
            Kind::TurnStarted if begins => {
                session.started = Some(now);
                session.enter(Phase::Working, now, alert);
            }
            Kind::TurnStarted => session.work(now, alert),
            // agy says so before every step of a turn. It only shows that the turn goes on.
            Kind::Working if e.agent == Agent::Agy && matches!(session.phase, Phase::Working) => {
                session.since = now;
            }
            Kind::Working => session.work(now, alert),
            Kind::Approval { pending, idle, at } => {
                if at > session.approval.1 {
                    session.idle = (idle && !pending).then(|| session.idle.unwrap_or(now));
                }
                session.approval(pending, at, known, now, alert);
            }
            Kind::Waiting { tool, input } => {
                // agy shows one prompt at a time: the question takes the place of the approval.
                if session.awaits_approval() {
                    session.phase = Phase::Working;
                }
                if let Phase::Waiting(pending) = &mut session.phase {
                    let known = pending.iter().any(|(t, i)| *t == tool && *i == input);
                    // A question arrives twice (PreToolUse, PermissionRequest): same alert.
                    // Any other tool that asks again shows a new prompt.
                    let new_prompt = !known || tool != QUESTION_TOOL;
                    if !known && pending.len() < REQUESTS {
                        pending.push((tool, input));
                    }
                    if new_prompt && (session.seen || session.snoozed.is_some()) {
                        session.alert_anew(now, alert);
                    }
                } else {
                    session.enter(Phase::Waiting(vec![(tool, input)]), now, alert);
                    (session.wait, session.waited) = (alert, now);
                }
            }
            Kind::ToolDone { tool, input, id, helper } => {
                if !helper {
                    session.tools.finish(&tool, id.as_deref(), now);
                }
                match &mut session.phase {
                    Phase::Waiting(pending) => {
                        // The answer to a question is added to its input, so match by name only.
                        let answered = pending.iter().position(|(t, i)| {
                            *t == tool && (tool == QUESTION_TOOL || *i == input)
                        });
                        if let Some(index) = answered {
                            pending.remove(index);
                            if pending.is_empty() {
                                session.work(now, alert);
                            } else if index == 0 {
                                // Prompts show one at a time: the next one takes the place of the
                                // oldest now, and nobody has seen or been told about it.
                                session.alert_anew(now, alert);
                            }
                        }
                    }
                    // First event of a session that was already running when we started.
                    Phase::Idle if !known => session.work(now, alert),
                    _ => {}
                }
            }
            Kind::Done { background: true } => {
                // A background agent may still be waiting for an answer.
                if !matches!(session.phase, Phase::Waiting(_)) {
                    session.work(now, alert);
                }
            }
            Kind::Done { background: false } => {
                session.helpers.clear();
                if !matches!(session.phase, Phase::Done { .. } | Phase::Failed) {
                    let took = session.started.take().map(|start| now.duration_since(start));
                    session.enter(Phase::Done { took }, now, alert);
                }
            }
            Kind::Failed => {
                session.helpers.clear();
                if !matches!(session.phase, Phase::Failed) {
                    session.started = None;
                    session.enter(Phase::Failed, now, alert);
                }
            }
            Kind::Interrupted => {
                session.helpers.clear();
                session.started = None;
                session.enter(Phase::Idle, now, alert);
            }
            Kind::AgentStarted { id } => {
                if session.helpers.len() >= HELPERS && !session.helpers.contains_key(&id) {
                    let oldest = session.helpers.iter().min_by_key(|(_, since)| **since);
                    if let Some(oldest) = oldest.map(|(id, _)| id.clone()) {
                        session.helpers.remove(&oldest);
                    }
                }
                session.helpers.entry(id).or_insert(now);
                if !known {
                    session.work(now, alert);
                }
            }
            Kind::Closed | Kind::Opened | Kind::AgentStopped { .. } | Kind::Tool { .. } => {}
        }
        self.number(&id);
    }

    /// Makes room for one more session. First goes what the user would miss the least, and of that the
    /// longest silent. Whoever floods us loses their own before that: of others only what nobody would
    /// miss goes, and only once all of the flood wait for an answer. If nothing else is left, the
    /// process with the most sessions gives up the newest of those that wait, as a flood came after
    /// the one that counts. `false` if every session waits and has a process of its own.
    fn make_room(&mut self) -> bool {
        if self.sessions.len() < SESSIONS {
            return true;
        }
        let mut counts = HashMap::<_, usize>::new();
        for s in self.sessions.values() {
            *counts.entry(s.process).or_default() += 1;
        }
        let most = counts.values().copied().max().unwrap_or(0);
        let crowd = |s: &Session| counts[&s.process] == most;
        let flood = most > CROWD;
        let spare = self.sessions.iter().filter_map(|(id, s)| {
            let ((rank, bell), other) = (s.worth()?, !crowd(s));
            (!flood || !other || rank == 0).then_some(((flood && other, rank, other, bell, s.heard), id))
        });
        let last = spare.min().map(|(_, id)| id).or_else(|| {
            let waiting = self.sessions.iter().filter(|(_, s)| most > 1 && crowd(s));
            waiting.max_by_key(|(_, s)| s.wait).map(|(id, _)| id)
        });
        let Some(last) = last.cloned() else { return false };
        self.remove(&last);
        true
    }

    /// Gives the session the lowest free number of its folder, unless it has one there.
    fn number(&mut self, id: &str) {
        let Some(session) = self.sessions.get(id) else { return };
        let folder = session.folder();
        if session.numbers.contains_key(&folder) {
            return;
        }
        let forgotten = self.forgotten.values().map(|f| &f.numbers);
        let all = self.sessions.values().map(|s| &s.numbers).chain(forgotten);
        let taken: HashSet<_> = all.filter_map(|numbers| numbers.get(&folder)).copied().collect();
        let free = (1..).find(|number| !taken.contains(number)).unwrap_or(u32::MAX);
        if let Some(session) = self.sessions.get_mut(id) {
            if session.numbers.len() >= FOLDERS {
                session.numbers.clear();
            }
            session.numbers.insert(folder, free);
        }
    }

    fn names(&self) -> Names {
        Names::of(self.sessions.values())
    }

    /// The name of the session wherever the user sees it: `project`, with the title if it has one.
    /// Others with the same are told apart by the parent folder, and in the same folder by number.
    /// Empty if its folder is not known. `names`: those of all sessions.
    fn name(names: &Names, s: &Session) -> String {
        let (folder, title) = (s.folder(), &s.title);
        let (near, far) = names.shared(s);
        let number = s.numbers.get(&folder).copied().unwrap_or(1);
        let above = far && !s.parent.is_empty();
        let mut name = if above { format!("{}/{}", s.parent, s.project) } else { s.project.clone() };
        if !title.is_empty() {
            if !name.is_empty() {
                name.push_str(" · ");
            }
            name.push_str(title);
        }
        // The one that is left of several keeps its number, but a first one alone needs none.
        let numbered = near || far && !above || title.is_empty() && number > 1;
        if numbered && !name.is_empty() {
            name.push_str(&format!(" {number}"));
        }
        name
    }

    /// The user has looked at this session: stop nudging for its current alert.
    pub fn seen(&mut self, session: &str) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.seen = true;
            session.snoozed = None;
        }
    }

    /// Hides the alert of the session for a while. Nothing happens without one that is up.
    pub fn snooze(&mut self, session: &str, now: Instant) {
        if let Some(session) = self.sessions.get_mut(session).filter(|s| s.alerting()) {
            session.snoozed = Some(now);
        }
    }

    /// Whether the session has an alert that is hidden by that.
    pub fn snoozed(&self, session: &str) -> bool {
        self.sessions.get(session).is_some_and(|s| s.unseen() && s.snoozed.is_some())
    }

    /// Tells every alert anew that was snoozed for long enough. Call it often.
    pub fn remind(&mut self, now: Instant) {
        if self.frozen.is_some() {
            return;
        }
        let time = Duration::from_secs_f64(SNOOZE / speed());
        let over = |since| now.saturating_duration_since(since) >= time;
        self.retell(now, |s| s.snoozed.is_some_and(over));
    }

    /// Whether an alert lingers or may still begin to.
    pub fn may_linger(&self) -> bool {
        let open = |s: &Session| matches!(s.linger, Linger::NotYet | Linger::On);
        self.sessions.values().any(|s| s.alerting() && !s.minor() && open(s))
    }

    /// Keeps alerts at their bubble while the user is not absorbed. Call it often: when the reason is
    /// gone the stages start, and that alert does not linger again.
    ///
    /// `idle`: how long ago the last input was, only if it is known that no video plays.
    /// `in_view`: whether the window of the session is known to be in view.
    pub fn linger(&mut self, now: Instant, idle: Option<Duration>, in_view: impl Fn(&str) -> bool) {
        if self.frozen.is_some() {
            return;
        }
        let speed = self.speed();
        let within = |time: Duration, limit: f64| time < Duration::from_secs_f64(limit / speed);
        let busy = idle.is_some_and(|idle| within(idle, RECENT));
        for (id, s) in self.sessions.iter_mut().filter(|(_, s)| s.alerting()) {
            if s.minor() || matches!(s.linger, Linger::Over | Linger::Missed) {
                continue;
            }
            let age = now.saturating_duration_since(s.since);
            let on = busy && within(age, LINGER_BUSY) || within(age, LINGER_IN_VIEW) && in_view(id);
            if s.linger == Linger::On {
                if !on {
                    (s.linger, s.from) = (Linger::Over, now);
                }
            } else if stage_at(age, speed) != Stage::Bubble {
                // It has left the bubble and does not go back.
                s.linger = Linger::Missed;
            } else if on {
                s.linger = Linger::On;
            }
        }
    }

    /// Divides every time that patience stretches.
    fn speed(&self) -> f64 {
        speed() / self.patience.factor()
    }

    /// Every unseen alert starts over as a new one, the oldest first as before. One that has
    /// lingered does not do so again. A snoozed one still waits for its time.
    pub fn restart_alerts(&mut self, now: Instant) {
        self.retell(now, Session::alerting);
    }

    fn retell(&mut self, now: Instant, which: impl Fn(&Session) -> bool) {
        let mut due: Vec<_> = self.sessions.values_mut().filter(|s| which(s)).collect();
        due.sort_by_key(|s| (s.since, s.alert));
        for session in due {
            self.events += 1;
            session.retell(now, self.events);
        }
    }

    /// The bell of the session was clicked. What is still unseen when it rings again is told anew.
    pub fn bell(&mut self, session: &str, now: Instant) {
        let Some(session) = self.sessions.get_mut(session) else { return };
        session.bell = session.bell.next();
        if session.bell == Bell::All && session.alerting() {
            self.events += 1;
            session.retell(now, self.events);
        }
    }

    /// For a session that goes on in a new process.
    pub fn reset_bell(&mut self, session: &str) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.bell = Bell::All;
        }
    }

    /// Stops the stage times and the snoozes, or lets them go on: every alert then has the age it had,
    /// and one raised in between starts at age 0. Told twice, the first time counts.
    pub fn freeze(&mut self, on: bool, now: Instant) {
        if on {
            self.frozen.get_or_insert(now);
        } else if let Some(from) = self.frozen.take() {
            for session in self.sessions.values_mut() {
                session.since += now.saturating_duration_since(session.since.max(from));
                session.from += now.saturating_duration_since(session.from.max(from));
                if let Some(since) = &mut session.snoozed {
                    *since += now.saturating_duration_since((*since).max(from));
                }
            }
        }
    }

    pub fn remove(&mut self, session: &str) {
        self.sessions.remove(session);
        self.bells.remove(session);
        self.forgotten.remove(session);
    }

    pub fn knows(&self, session: &str) -> bool {
        self.sessions.contains_key(session)
    }

    /// Whether `drop_silent` has forgotten the session, but for what it may still need. The end of its
    /// process has to be told by `remove` then.
    pub fn forgot(&self, session: &str) -> bool {
        self.forgotten.contains_key(session)
    }

    /// Whether the user can still tell the session apart from a new one, be it only by its bell. The end
    /// of its process has to be told by `remove` then.
    pub fn remembers(&self, session: &str) -> bool {
        self.knows(session) || self.bells.contains_key(session)
    }

    /// Whether the user has just sent a prompt. Ask before the event is applied.
    pub fn begins_turn(&self, e: &Event) -> bool {
        let turn = self.sessions.get(&e.session).filter(|s| s.phase.open());
        match e.kind {
            // agy says so before every step.
            Kind::Working => e.agent == Agent::Claude || turn.is_none(),
            // The turn before may have ended without a word.
            Kind::TurnStarted => turn.is_none_or(|s| !s.background),
            _ => false,
        }
    }

    /// Acts on what agy's status line has kept saying for long enough. Call it often.
    pub fn settle(&mut self, now: Instant) {
        for s in self.sessions.values_mut() {
            let idle = s.idle.is_some_and(|since| now.saturating_duration_since(since) >= IDLE);
            match s.phase {
                // Not the approval that was answered, or we would have heard of its end.
                Phase::Working if s.approval.0 && !s.just_answered(now) => {
                    self.events += 1;
                    s.await_approval(now, self.events);
                }
                // The turn that asked has ended without a word.
                Phase::Waiting(_) if idle => {
                    self.events += 1;
                    s.started = None;
                    s.enter(Phase::Idle, now, self.events);
                }
                _ => {}
            }
        }
    }

    /// Forgets the turns of agy whose end nobody reported. The session may go on, so its bell and its
    /// numbers are kept if it `lives`: if the end of its process will be noticed. So may the turn, which
    /// `at_work` goes on counting then.
    pub fn drop_silent(&mut self, now: Instant, lives: impl Fn(&str) -> bool) {
        let Self { sessions, bells, forgotten, .. } = self;
        sessions.retain(|id, s| {
            let working = s.agent == Agent::Agy && matches!(s.phase, Phase::Working);
            let keep = !working || now.saturating_duration_since(s.since) < SILENCE;
            if !keep && lives(id) {
                if s.bell != Bell::All {
                    bells.insert(id.clone(), s.bell);
                }
                let numbers = std::mem::take(&mut s.numbers);
                forgotten.insert(id.clone(), Forgotten { numbers, heard: s.heard });
            }
            keep
        });
        while forgotten.len() > SESSIONS {
            // Those with a bell of their own last.
            let oldest = forgotten.iter().min_by_key(|(id, f)| (bells.contains_key(*id), f.heard));
            let Some(oldest) = oldest.map(|(id, _)| id.clone()) else { break };
            forgotten.remove(&oldest);
            bells.remove(&oldest);
        }
    }

    /// The tool the session has been using for a while. `None` also while it waits for an answer.
    pub fn running(&self, session: &str, now: Instant) -> Option<Running> {
        let (tool, since) = self.working(session)?.tools.running_for(LONG_TOOL, now)?;
        let name = Some(tool_label(tool)).filter(|name| !name.is_empty())?;
        Some(Running { name, seconds: now.saturating_duration_since(since).as_secs() })
    }

    /// The kind of work the session is at, if there is a picture for it.
    pub fn job(&self, session: &str, now: Instant) -> Option<Job> {
        self.working(session)?.tools.job(now)
    }

    fn working(&self, session: &str) -> Option<&Session> {
        self.sessions.get(session).filter(|s| matches!(s.phase, Phase::Working))
    }

    /// The number of the session's wait for an answer, the same through all its prompts. `None` once
    /// an event has ended it, or the session.
    pub fn wait(&self, session: &str) -> Option<u64> {
        let session = self.sessions.get(session)?;
        matches!(session.phase, Phase::Waiting(_)).then_some(session.wait)
    }

    /// Whether the session has an alert the user has not seen, and that is not snoozed.
    pub fn alerting(&self, session: &str) -> bool {
        self.sessions.get(session).is_some_and(Session::alerting)
    }

    /// The `cause` of the session's alert, seen or not. An alert that comes later has a higher one.
    pub fn cause(&self, session: &str) -> u64 {
        self.sessions.get(session).map_or(0, |s| s.cause)
    }

    /// Whether no session has an alert that is unseen, snoozed or not, or about to be raised by `settle`,
    /// nor a bell that a restart of the app would forget.
    pub fn quiet(&self) -> bool {
        let coming = |s: &Session| s.approval.0 && matches!(s.phase, Phase::Working);
        self.bells.is_empty()
            && !self.sessions.values().any(|s| s.unseen() || coming(s) || s.bell != Bell::All)
    }

    /// Tells the time, for `at_work`. Call it often.
    pub fn tick(&mut self, now: Instant) {
        let Some(last) = self.ticked.replace(now) else { return };
        if now.saturating_duration_since(last) > ASLEEP {
            let forgotten = self.forgotten.values_mut().map(|f| &mut f.heard);
            for heard in self.sessions.values_mut().map(|s| &mut s.heard).chain(forgotten) {
                *heard += now.saturating_duration_since((*heard).max(last));
            }
        }
    }

    /// Whether a turn goes on or a subagent runs, as of the last tick: right after a sleep, what was at
    /// work before still is. A turn that waits counts even if the user has seen that, as nothing is
    /// heard between the approval of a tool and its end. So does a forgotten one.
    pub fn at_work(&self) -> bool {
        let lives = |heard: Instant| {
            self.ticked.is_none_or(|now| now.saturating_duration_since(heard) < WORK_LIFE)
        };
        self.sessions.values().any(|s| (s.phase.open() || !s.helpers.is_empty()) && lives(s.heard))
            || self.forgotten.values().any(|f| lives(f.heard))
    }

    /// Running subagents over all sessions.
    pub fn helpers(&self, now: Instant) -> u32 {
        let all = self.sessions.values().flat_map(|s| s.helpers.values());
        all.filter(|since| now.saturating_duration_since(**since) <= HELPER_LIFE).count() as u32
    }

    /// For a session that is still told about although its process is gone.
    pub fn end_helpers(&mut self, session: &str) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.helpers.clear();
        }
    }

    /// Whether the turn is over and the user does not know: worth telling without the process.
    pub fn untold(&self, session: &str) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|s| s.unseen() && !matches!(s.phase, Phase::Waiting(_)))
    }

    /// Every session: those waiting for an answer first, then the ends nobody has seen, then those
    /// at work, then the rest; the oldest first in each.
    pub fn list(&self, now: Instant) -> Vec<Listed> {
        let names = self.names();
        let mut rows: Vec<_> =
            self.sessions.iter().map(|(id, s)| s.row(id, Self::name(&names, s), now)).collect();
        rows.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.session.cmp(&y.session)));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Every alert the user has not seen, snoozed or not, in the order of the card.
    pub fn news(&self, now: Instant) -> Vec<News> {
        let names = self.names();
        let unseen = self.sessions.iter().filter(|(_, s)| s.unseen());
        let mut news: Vec<_> = unseen
            .map(|(id, s)| {
                let (key, listed) = s.row(id, Self::name(&names, s), now);
                (key, News { number: s.news, alert: s.alert, listed })
            })
            .collect();
        news.sort_by_key(|(key, _)| *key);
        news.into_iter().map(|(_, news)| news).collect()
    }

    /// The finished turn of that session, if it is done and we saw it start. `None` also for a session
    /// with only its balloon: there is nothing to celebrate then.
    pub fn worked(&self, session: &str) -> Option<Worked> {
        let session = self.sessions.get(session).filter(|s| s.bell == Bell::All)?;
        match session.phase {
            Phase::Done { took } => {
                took.map(|took| Worked { finish: session.news, seconds: took.as_secs() })
            }
            _ => None,
        }
    }

    pub fn view(&self, now: Instant) -> View {
        self.view_holding(now, |_, _| false)
    }

    /// Like `view`, but an alert for which `hold(session, since)` is true looks like work.
    pub fn view_holding(&self, now: Instant, hold: impl Fn(&str, Instant) -> bool) -> View {
        const WORK: u8 = 7;
        // Lowest rank wins, then the one furthest in its stages, then the lower alert number so ties
        // are stable. An alert that stays at its bubble, for now or for good, comes after every one
        // that moves on: it must not keep that from its stages. A session with only its bubble left
        // comes after all that have their bell, and a silent one that waits is as good as seen, but
        // comes last. Calm work is Claude's first, so the mascot does not change with every step.
        let best = self
            .sessions
            .iter()
            .filter_map(|(id, s)| {
                let held = s.alerting() && hold(id, s.since);
                let stays = s.lingering() || s.minor();
                let balloon = s.bell == Bell::Balloon;
                let rank = match (&s.phase, s.alerting()) {
                    _ if held => WORK,
                    (Phase::Waiting(_), true) if !stays => 0,
                    (Phase::Done { .. } | Phase::Failed, true) if !stays => 1,
                    (Phase::Waiting(_), true) => if balloon { 4 } else { 2 },
                    (Phase::Done { .. } | Phase::Failed, true) => if balloon { 5 } else { 3 },
                    (Phase::Waiting(_), false) if s.bell == Bell::Silent => WORK + 1,
                    (Phase::Waiting(_), false) => 6,
                    (Phase::Working, _) => WORK,
                    _ => return None,
                };
                let second = rank == WORK && s.agent != Agent::Claude;
                Some(((rank, second, s.from, s.alert), id, s, held))
            })
            .min_by_key(|(key, ..)| *key);
        let Some((_, id, s, held)) = best else {
            return View {
                agent: Agent::Claude,
                mood: Mood::Sleep,
                stage: Stage::Calm,
                text: String::new(),
                question: false,
                session: None,
                alert: 0,
                cause: 0,
            };
        };
        let age_at = self.frozen.map_or(now, |from| from.min(now));
        let age = age_at.saturating_duration_since(s.from);
        let stays = s.lingering() || s.minor();
        let nudge = if stays { Stage::Bubble } else { stage_at(age, self.speed()) };
        let project = Self::name(&self.names(), s);
        let mut question = false;
        let (mood, mut stage, mut text) = match &s.phase {
            _ if held => (Mood::Work, Stage::Calm, String::new()),
            Phase::Waiting(pending) => {
                // Only the tool's name, never its input.
                let tool = pending.first().map_or("", |(tool, _)| tool.as_str());
                question = tool == QUESTION_TOOL;
                let what = if question {
                    "sana soru sordu".to_owned()
                } else {
                    match tool_label(tool) {
                        name if name.is_empty() => "onay bekliyor".to_owned(),
                        name => format!("{name} onayı bekliyor"),
                    }
                };
                (Mood::Wait, nudge, format!("{project}: {what}"))
            }
            Phase::Done { took } => {
                let minutes = took.map_or(0, |took| took.as_secs() / 60);
                let text = if minutes > 0 {
                    format!("{project} bitti, {minutes} dk")
                } else {
                    format!("{project} bitti")
                };
                (Mood::Done, nudge, text)
            }
            Phase::Failed => (Mood::Failed, nudge, format!("{project} hata verdi")),
            Phase::Working | Phase::Idle => (Mood::Work, Stage::Calm, String::new()),
        };
        if !s.alerting() {
            stage = Stage::Calm;
            text.clear();
            question = false;
        }
        if !text.is_empty() {
            let others = self
                .sessions
                .iter()
                .filter(|(other, o)| *other != id && o.alerting() && !hold(other, o.since))
                .count();
            if others > 0 {
                text.push_str(&format!(" (+{others})"));
            }
        }
        let (alert, cause) = if stage == Stage::Calm { (0, 0) } else { (s.alert, s.cause) };
        View { agent: s.agent, mood, stage, text, question, session: Some(id.clone()), alert, cause }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::fixtures::*;
    use crate::event::{parse_claude, Agent, Event, Kind};
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};

    #[test]
    fn worked_is_the_time_from_the_prompt_to_the_stop() {
        let t = Instant::now();
        let mut s = State::new();
        let after = |secs| t + Duration::from_secs(secs);
        s.apply(event("a", Kind::TurnStarted), t);
        assert_eq!(s.worked("a"), None);
        s.apply(event("a", Kind::Done { background: false }), after(700));
        let worked = Worked { finish: 2, seconds: 700 };
        assert_eq!(s.worked("a"), Some(worked));
        // A repeated end changes nothing.
        s.apply(event("a", Kind::Done { background: false }), after(900));
        assert_eq!(s.worked("a"), Some(worked));
        // Only a balloon, so no confetti.
        s.bell("a", after(900));
        assert_eq!(s.worked("a"), None);
        ring(&mut s, "a", Bell::All, after(900));
        assert_eq!(s.worked("a"), Some(worked));
        // Told anew, it is still the same end.
        let alert = s.view(after(900)).alert;
        s.restart_alerts(after(900));
        assert_ne!(s.view(after(900)).alert, alert);
        assert_eq!(s.worked("a"), Some(worked));
        s.apply(event("a", Kind::Failed), after(901));
        assert_eq!(s.worked("a"), None);
        assert_eq!(s.worked("b"), None);
        s.apply(event("a", Kind::TurnStarted), after(902));
        s.apply(event("a", Kind::Done { background: false }), after(1602));
        assert!(s.worked("a").is_some_and(|w| w.seconds == 700 && w.finish != worked.finish));
    }

    fn event(session: &str, kind: Kind) -> Event {
        let (project, parent) = ("sbypass".into(), String::new());
        Event { agent: Agent::Claude, session: session.into(), project, parent, title: None, kind }
    }
    /// A prompt in `parent/project`. An empty title means none.
    fn prompt(session: &str, parent: &str, project: &str, title: &str) -> Event {
        let (project, parent, title) = (project.into(), parent.into(), Some(title.into()));
        Event { project, parent, title, ..event(session, Kind::Working) }
    }
    /// The names of all sessions, by their ids.
    fn names(state: &State) -> Vec<String> {
        let mut rows = state.list(Instant::now());
        rows.sort_by(|a, b| a.session.cmp(&b.session));
        rows.into_iter().map(|row| row.project).collect()
    }

    #[test]
    fn sessions_of_a_folder_are_numbered_until_they_end() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(prompt("a", "is", "portfolyo", ""), t);
        assert_eq!(names(&s), ["portfolyo"]);
        s.apply(Event { agent: Agent::Agy, title: None, ..prompt("b", "IS", "Portfolyo", "") }, t);
        assert_eq!(names(&s), ["portfolyo 1", "Portfolyo 2"]);
        s.apply(event("a", Kind::Closed), t);
        assert_eq!(names(&s), ["Portfolyo 2"]);
        s.apply(prompt("c", "is", "portfolyo", ""), t);
        s.apply(prompt("d", "is", "portfolyo", ""), t);
        assert_eq!(names(&s), ["Portfolyo 2", "portfolyo 1", "portfolyo 3"]);
        s.remove("b");
        s.remove("d");
        assert_eq!(names(&s), ["portfolyo"]);
    }

    #[test]
    fn a_forgotten_session_keeps_its_number_while_it_lives() {
        let t = Instant::now();
        let at_agy = |id: &str| Event { agent: Agent::Agy, ..prompt(id, "is", "web", "") };
        let forgotten = |lives: bool| {
            let mut s = State::new();
            s.apply(at_agy("a"), t);
            s.apply(prompt("b", "is", "web", ""), t);
            s.drop_silent(t + SILENCE, |_| lives);
            assert_eq!(names(&s), ["web 2"]);
            s
        };
        let mut s = forgotten(true);
        s.apply(prompt("c", "is", "web", ""), t);
        assert_eq!(names(&s), ["web 2", "web 3"]);
        s.apply(at_agy("a"), t);
        assert_eq!(names(&s), ["web 1", "web 2", "web 3"]);
        // Free again after its end, or if that would not be noticed.
        let mut ended = forgotten(true);
        ended.remove("a");
        for mut s in [ended, forgotten(false)] {
            s.apply(prompt("c", "is", "web", ""), t);
            assert_eq!(names(&s), ["web 2", "web 1"]);
        }
    }

    #[test]
    fn projects_of_one_name_are_told_apart_by_their_parents() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(prompt("a", "is", "web", ""), t);
        s.apply(prompt("b", "okul", "Web", ""), t);
        assert_eq!(names(&s), ["is/web", "okul/Web"]);
        s.apply(prompt("c", "is", "web", ""), t);
        assert_eq!(names(&s), ["is/web 1", "okul/Web", "is/web 2"]);
        // At the root of a drive, or right in the user's folder.
        s.apply(prompt("d", "", "web", ""), t);
        assert_eq!(names(&s), ["is/web 1", "okul/Web", "is/web 2", "web 1"]);
        s.apply(prompt("e", "", "web", ""), t);
        assert_eq!(names(&s)[3..], ["web 1", "web 2"]);
    }

    #[test]
    fn a_session_with_a_title_is_called_by_it() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(prompt("a", "is", "web", "Ödeme"), t);
        s.apply(prompt("b", "is", "web", ""), t);
        assert_eq!(names(&s), ["web · Ödeme", "web 2"]);
        s.apply(prompt("b", "is", "web", "ödeme"), t);
        assert_eq!(names(&s), ["web · Ödeme 1", "web · ödeme 2"]);
        s.apply(prompt("c", "okul", "web", "Ödeme"), t);
        assert_eq!(names(&s), ["is/web · Ödeme 1", "is/web · ödeme 2", "okul/web · Ödeme"]);
        s.apply(prompt("b", "is", "web", "Sepet"), t);
        s.remove("c");
        // Other events do not say.
        s.apply(event("a", waiting("Bash", json!(1))), t);
        assert_eq!(s.view(t).text, "sbypass · Ödeme: Bash onayı bekliyor");
        assert_eq!(s.news(t)[0].listed.project, "sbypass · Ödeme");
        s.apply(prompt("a", "is", "web", ""), t);
        assert_eq!(names(&s), ["web 1", "web · Sepet"]);
        // Of an unknown folder.
        s.apply(prompt("a", "", "", "Tek"), t);
        assert_eq!(names(&s)[0], "web · Tek");
        s.apply(prompt("d", "", "", "Tek"), t);
        assert_eq!(names(&s)[2], "Tek");
    }

    #[test]
    fn a_start_tells_the_title_but_begins_no_session() {
        let t = Instant::now();
        let mut s = State::new();
        let opened = |title: Option<&str>| Event { title: title.map(Into::into), ..event("a", Kind::Opened) };
        s.apply(opened(Some("Ödeme")), t);
        assert!(s.list(t).is_empty() && !s.remembers("a"));
        s.apply(event("a", Kind::Working), t);
        s.apply(opened(Some("Ödeme")), t);
        s.apply(opened(None), t);
        assert_eq!(names(&s), ["sbypass · Ödeme"]);
        assert_eq!(s.view(t).mood, Mood::Work);
    }

    #[test]
    fn a_session_that_moves_gets_its_number_back() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(prompt("a", "is", "web", ""), t);
        s.apply(prompt("a", "web", "src", ""), t);
        s.apply(prompt("b", "is", "web", ""), t);
        assert_eq!(names(&s), ["src", "web 2"]);
        s.apply(prompt("a", "is", "web", ""), t);
        assert_eq!(names(&s), ["web 1", "web 2"]);
    }
    fn waiting(tool: &str, input: Value) -> Kind {
        Kind::Waiting { tool: tool.into(), input: Digest::of(&input) }
    }
    fn tool_done(tool: &str, input: Value) -> Kind {
        Kind::ToolDone { tool: tool.into(), input: Digest::of(&input), id: None, helper: false }
    }
    fn done() -> Kind {
        Kind::Done { background: false }
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }
    fn check(state: &State, now: Instant, mood: Mood, stage: Stage) {
        let view = state.view(now);
        assert_eq!((view.mood, view.stage), (mood, stage));
    }
    /// Just before and at each boundary of an alert raised at `t`.
    fn check_every_stage(state: &State, t: Instant, mood: Mood) {
        let stages = [
            (0, Stage::Bubble),
            (10, Stage::Center),
            (15, Stage::Impatient),
            (20, Stage::Flushed),
            (30, Stage::Pause),
            (40, Stage::Sulk),
        ];
        for pair in stages.windows(2) {
            let ((from, stage), (to, _)) = (pair[0], pair[1]);
            check(state, t + secs(from), mood, stage);
            check(state, t + secs(to) - Duration::from_millis(1), mood, stage);
        }
        check(state, t + secs(40), mood, Stage::Sulk);
        check(state, t + secs(3600), mood, Stage::Sulk);
    }
    /// The user typed just now, and no video plays.
    const BUSY: Option<Duration> = Some(Duration::ZERO);
    fn replay(state: &mut State, now: Instant, body: &[u8]) {
        state.apply(parse_claude(body).expect("fixture must parse"), now);
    }

    fn starts(tool: &str, id: &str) -> Kind {
        Kind::Tool { tool: tool.into(), id: Some(id.into()), running: true }
    }
    fn ends(tool: &str, id: &str) -> Kind {
        Kind::ToolDone { tool: tool.into(), input: Digest::of(&json!({})), id: Some(id.into()), helper: false }
    }
    /// The tool that runs, however short, and the work.
    fn at(state: &State, session: &str, now: Instant) -> (Option<String>, Option<Job>) {
        let tool = state.working(session).and_then(|s| s.tools.running(now));
        (tool.map(|(tool, _)| tool_label(tool)), state.job(session, now))
    }

    #[test]
    fn a_session_tells_its_tool_and_since_when() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        assert_eq!(at(&s, "a", t), (None, None));
        s.apply(event("a", starts("Bash", "1")), t + secs(1));
        assert_eq!(s.running("a", t + secs(721)), Some(Running { name: "Bash".into(), seconds: 720 }));
        assert_eq!(s.job("a", t + secs(721)), Some(Job::Run));
        s.apply(event("a", ends("Bash", "1")), t + secs(721));
        assert_eq!(at(&s, "a", t + secs(721)), (None, Some(Job::Run)));
        assert_eq!(at(&s, "a", t + secs(740)), (None, None));
        s.apply(event("a", starts("mcp__playwright__browser_click", "2")), t + secs(740));
        assert_eq!(at(&s, "a", t + secs(740)), (Some("browser_click".into()), Some(Job::Web)));
        // Every session has its own.
        s.apply(event("b", Kind::Working), t + secs(740));
        assert_eq!(at(&s, "b", t + secs(740)), (None, None));
        assert_eq!(at(&s, "c", t + secs(740)), (None, None));
        assert_eq!(serde_json::to_value(s.running("a", t + secs(750))).unwrap(), json!({ "name": "browser_click", "seconds": 10 }));
        assert_eq!(s.running("a", t + secs(749)), None);
    }

    #[test]
    fn a_tool_of_a_subagent_is_not_that_of_the_session() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", starts("Task", "1")), t);
        let read = Kind::ToolDone { tool: "Read".into(), input: Digest::of(&json!({})), id: Some("2".into()), helper: true };
        s.apply(event("a", read), t);
        assert_eq!(at(&s, "a", t), (Some("Task".into()), None));
        s.apply(event("a", ends("Task", "1")), t);
        assert_eq!(at(&s, "a", t), (None, None));
    }

    #[test]
    fn a_stray_start_answers_nothing() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", waiting("Bash", json!({}))), t);
        let before = (s.view(t + secs(12)), s.wait("a"), s.cause("a"), s.list(t + secs(12)));
        for (tool, after) in [("Bash", 1), ("Read", 11)] {
            s.apply(event("a", starts(tool, tool)), t + secs(after));
        }
        assert_eq!((s.view(t + secs(12)), s.wait("a"), s.cause("a"), s.list(t + secs(12))), before);
        assert_eq!(at(&s, "a", t + secs(12)), (None, None));
        // Seen, it stays so.
        s.seen("a");
        s.apply(event("a", starts("Grep", "3")), t + secs(13));
        assert!(!s.alerting("a"));
        check(&s, t + secs(13), Mood::Wait, Stage::Calm);
        // What still runs when the answer has come is told.
        s.apply(event("a", ends("Bash", "Bash")), t + secs(14));
        check(&s, t + secs(14), Mood::Work, Stage::Calm);
        assert_eq!(at(&s, "a", t + secs(14)), (Some("Grep".into()), Some(Job::Read)));
    }

    /// The hooks that wait for us come in order; that of a starting tool runs beside them, and was seen
    /// after each of these.
    #[test]
    fn a_start_told_in_the_background_may_come_after_anything() {
        let body = |event: &str| {
            let input = json!({ "command": "echo" });
            json!({
                "session_id": "a", "cwd": r"C:\x\sbypass", "hook_event_name": event, "tool_name": "Bash",
                "tool_use_id": "toolu_1", "tool_input": input, "background_tasks": [],
            })
        };
        let order = |events: &[&str]| {
            let t = Instant::now();
            let mut s = State::new();
            for (n, event) in events.iter().enumerate() {
                replay(&mut s, t + ms(100 * n as u64), body(event).to_string().as_bytes());
            }
            (s, t + ms(100 * events.len() as u64))
        };
        let (start, ask, end) = ("PreToolUse", "PermissionRequest", "PostToolUse");
        // As it should be.
        let (s, now) = order(&["UserPromptSubmit", start]);
        assert_eq!(at(&s, "a", now), (Some("Bash".into()), Some(Job::Run)));
        // After its end.
        for events in [&["UserPromptSubmit", end, start][..], &["UserPromptSubmit", ask, end, start]] {
            let (s, now) = order(events);
            check(&s, now, Mood::Work, Stage::Calm);
            assert_eq!(at(&s, "a", now), (None, Some(Job::Run)));
            assert_eq!(s.running("a", now + LONG_TOOL), None);
        }
        // After it had to ask: that goes on until the answer.
        let (mut s, now) = order(&["UserPromptSubmit", ask, start]);
        check(&s, now, Mood::Wait, Stage::Bubble);
        assert!(s.alerting("a") && s.running("a", now + LONG_TOOL).is_none());
        replay(&mut s, now, body(end).to_string().as_bytes());
        check(&s, now, Mood::Work, Stage::Calm);
        assert_eq!(at(&s, "a", now).0, None);
        // After the turn, whether its end was heard of or not.
        for events in [&["UserPromptSubmit", end, "Stop", start][..], &["UserPromptSubmit", "Stop", start]] {
            let (mut s, now) = order(events);
            check(&s, now, Mood::Done, Stage::Bubble);
            assert_eq!(at(&s, "a", now), (None, None));
            replay(&mut s, now, body("UserPromptSubmit").to_string().as_bytes());
            assert_eq!(at(&s, "a", now), (None, None));
        }
        // Around a denial, which is told in the background as well and is the only end there is.
        let denied = "PermissionDenied";
        for events in [&["UserPromptSubmit", start, denied][..], &["UserPromptSubmit", denied, start]] {
            let (mut s, now) = order(events);
            check(&s, now, Mood::Work, Stage::Calm);
            assert_eq!(at(&s, "a", now).0, None);
            assert_eq!(s.running("a", now + LONG_TOOL), None);
            assert_eq!(s.job("a", now + LONG_TOOL), None);
            replay(&mut s, now, body("Stop").to_string().as_bytes());
            check(&s, now, Mood::Done, Stage::Bubble);
        }
        // It answers nothing, and ends no other tool.
        let (s, now) = order(&["UserPromptSubmit", ask, denied]);
        check(&s, now, Mood::Wait, Stage::Bubble);
        let (mut s, now) = order(&["UserPromptSubmit", start]);
        let mut other = body(denied);
        other["tool_use_id"] = "toolu_2".into();
        replay(&mut s, now, other.to_string().as_bytes());
        assert_eq!(at(&s, "a", now).0, Some("Bash".into()));
        // Never.
        let (s, now) = order(&["UserPromptSubmit", end]);
        assert_eq!(at(&s, "a", now), (None, Some(Job::Run)));
    }

    #[test]
    fn a_stray_start_brings_back_no_turn() {
        for (end, mood) in [(done(), Mood::Done), (Kind::Failed, Mood::Failed), (Kind::Interrupted, Mood::Sleep)] {
            let t = Instant::now();
            let mut s = State::new();
            s.apply(event("a", Kind::Working), t);
            s.apply(event("a", starts("Bash", "1")), t);
            s.apply(event("a", end), t);
            s.apply(event("a", starts("Read", "2")), t + ms(100));
            assert_eq!(s.view(t + ms(100)).mood, mood);
            assert_eq!(at(&s, "a", t + ms(100)), (None, None));
            // Nor has the next turn anything of it.
            s.apply(event("a", ends("Read", "2")), t + ms(200));
            s.apply(event("a", Kind::Working), t + ms(300));
            assert_eq!(at(&s, "a", t + ms(300)), (None, None));
        }
        // Nor a session, known or not.
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", Kind::Closed), t);
        s.apply(event("a", starts("Bash", "1")), t);
        assert!(!s.knows("a"));
        check(&s, t, Mood::Sleep, Stage::Calm);
    }

    #[test]
    fn a_tool_whose_end_was_lost_ends_with_the_turn() {
        for end in [Kind::Working, Kind::Done { background: true }, done()] {
            let t = Instant::now();
            let mut s = State::new();
            s.apply(event("a", Kind::Working), t);
            s.apply(event("a", starts("Bash", "1")), t);
            s.apply(event("a", end), t + secs(1));
            assert_eq!(at(&s, "a", t + secs(1)), (None, None));
        }
    }

    #[test]
    fn a_tool_of_agy_leaves_its_approval_alone() {
        let t = Instant::now();
        let agy = |kind| Event { agent: Agent::Agy, ..event("a", kind) };
        let tool = |running| Kind::Tool { tool: "run_command".into(), id: None, running };
        let line = |pending, at| Kind::Approval { pending, idle: false, at };
        let mut s = State::new();
        s.apply(agy(Kind::TurnStarted), t);
        s.apply(agy(tool(true)), t);
        assert_eq!(at(&s, "a", t), (Some("run_command".into()), Some(Job::Run)));
        s.apply(agy(line(true, 1)), t + secs(1));
        for running in [true, false] {
            s.apply(agy(tool(running)), t + secs(2));
            assert_eq!(s.view(t + secs(2)).mood, Mood::Wait);
        }
        s.apply(agy(line(false, 2)), t + secs(3));
        assert_eq!(s.view(t + secs(3)).mood, Mood::Work);
        // The next step says that the tools of the last one have ended.
        s.apply(agy(Kind::Working), t + secs(4));
        assert_eq!(at(&s, "a", t + secs(4)), (None, Some(Job::Run)));
        // No tool keeps a silent turn alive.
        s.apply(agy(tool(true)), t + SILENCE);
        s.drop_silent(t + secs(4) + SILENCE, |_| true);
        assert!(!s.knows("a"));
    }

    #[test]
    fn waiting_stages() {
        let t = Instant::now();
        let mut s = State::new();
        check(&s, t, Mood::Sleep, Stage::Calm);
        s.apply(event("a", waiting("Bash", json!({}))), t);
        check_every_stage(&s, t, Mood::Wait);
        let view = s.view(t);
        assert_eq!(view.text, "sbypass: Bash onayı bekliyor");
        assert_eq!(view.session.as_deref(), Some("a"));
    }

    #[test]
    fn speed_divides_every_stage() {
        for (after, stage) in STAGES {
            let at = Duration::from_secs_f64(after / 2.0);
            assert_eq!(stage_at(at, 2.0), stage);
            assert_ne!(stage_at(at - Duration::from_millis(1), 2.0), stage);
        }
    }

    #[test]
    fn patience_multiplies_every_stage() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!({}))), t);
        for (patience, factor) in [(Patience::Calm, 2.0), (Patience::Normal, 1.0), (Patience::Hasty, 0.5)] {
            s.patience = patience;
            for (after, stage) in STAGES {
                let at = t + Duration::from_secs_f64(after * factor);
                assert_eq!(s.view(at).stage, stage, "{patience:?}");
                assert_ne!(s.view(at - Duration::from_millis(1)).stage, stage, "{patience:?}");
            }
        }
    }

    #[test]
    fn question_text() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("AskUserQuestion", json!({}))), t);
        assert_eq!(s.view(t).text, "sbypass: sana soru sordu");
    }

    #[test]
    fn done_never_pauses() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", done()), t + secs(240));
        check_every_stage(&s, t + secs(240), Mood::Done);
        assert_eq!(s.view(t + secs(840)).text, "sbypass bitti, 4 dk");

        let mut short = State::new();
        short.apply(event("b", Kind::Working), t);
        short.apply(event("b", done()), t + secs(59));
        assert_eq!(short.view(t + secs(59)).text, "sbypass bitti");
    }

    #[test]
    fn short_job_stays_a_bubble() {
        let t = Instant::now();
        let finished = |took: Duration| {
            let mut s = State::new();
            s.apply(event("a", Kind::Working), t);
            s.apply(event("a", done()), t + took);
            s
        };
        let mut short = finished(Duration::from_millis(29_999));
        for patience in [Patience::Calm, Patience::Normal, Patience::Hasty] {
            short.patience = patience;
            check(&short, t + secs(3600), Mood::Done, Stage::Bubble);
        }
        check_every_stage(&finished(secs(30)), t + secs(30), Mood::Done);
    }

    #[test]
    fn speed_divides_the_short_job_limit() {
        assert!(is_short(Some(Duration::from_millis(14_999)), 2.0));
        assert!(!is_short(Some(secs(15)), 2.0));
        assert!(!is_short(None, 1.0));
    }

    #[test]
    fn restarted_alerts_are_new_and_keep_their_order() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("z", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(1));
        s.apply(event("seen", done()), t);
        s.seen("seen");
        let old = s.view(t + secs(100));
        s.restart_alerts(t + secs(100));
        let new = s.view(t + secs(100));
        assert_eq!((new.session.as_deref(), new.stage), (Some("z"), Stage::Bubble));
        assert_ne!(new.alert, old.alert);
        assert_eq!(new.text, "sbypass 1: Bash onayı bekliyor (+1)");
    }

    fn agy(session: &str, kind: Kind) -> Event {
        Event { agent: Agent::Agy, ..event(session, kind) }
    }
    fn question() -> Kind {
        waiting("AskUserQuestion", Value::Null)
    }
    /// What agy's status line says at `at`.
    fn line(pending: bool, at: u64) -> Event {
        agy("a", Kind::Approval { pending, idle: false, at })
    }
    fn idle_line(at: u64) -> Event {
        agy("a", Kind::Approval { pending: false, idle: true, at })
    }
    /// A state with a turn of agy that started at `t`.
    fn agy_working(t: Instant) -> State {
        let mut s = State::new();
        s.apply(agy("a", Kind::Working), t);
        s
    }

    #[test]
    fn agy_question_is_answered_by_its_own_event_or_the_next_step() {
        let t = Instant::now();
        for answer in [tool_done("AskUserQuestion", Value::Null), Kind::Working] {
            let mut s = agy_working(t);
            s.apply(agy("a", question()), t + secs(1));
            let view = s.view(t + secs(1));
            assert_eq!((view.text.as_str(), view.question, view.agent), ("sbypass: sana soru sordu", true, Agent::Agy));
            s.apply(agy("a", answer), t + secs(5));
            check(&s, t + secs(500), Mood::Work, Stage::Calm);
            // The next one is a new alert.
            s.apply(agy("a", question()), t + secs(600));
            check(&s, t + secs(600), Mood::Wait, Stage::Bubble);
        }
    }

    #[test]
    fn steps_of_a_turn_keep_its_start() {
        let t = Instant::now();
        let mut s = agy_working(t);
        for step in 1..5 {
            s.apply(agy("a", Kind::Working), t + secs(step * 40));
        }
        s.apply(agy("a", done()), t + secs(180));
        assert_eq!(s.view(t + secs(180)).text, "sbypass bitti, 3 dk");
    }

    #[test]
    fn approval_is_raised_once_and_answered_once() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(line(false, 1), t);
        check(&s, t, Mood::Work, Stage::Calm);
        s.apply(line(true, 2), t + secs(1));
        let first = s.view(t + secs(1));
        assert_eq!((first.text.as_str(), first.question), ("sbypass: onay bekliyor", false));
        // Said again: the same alert goes on, and one that was seen stays seen.
        s.apply(line(true, 3), t + secs(5));
        let same = s.view(t + secs(11));
        assert_eq!((same.alert, same.stage), (first.alert, Stage::Center));
        s.seen("a");
        s.apply(line(true, 4), t + secs(20));
        check(&s, t + secs(20), Mood::Wait, Stage::Calm);
        s.apply(line(false, 5), t + secs(21));
        check(&s, t + secs(21), Mood::Work, Stage::Calm);
        s.apply(line(true, 6), t + secs(22));
        check(&s, t + secs(22), Mood::Wait, Stage::Bubble);
        assert_ne!(s.view(t + secs(22)).alert, first.alert);
    }

    #[test]
    fn a_step_answers_an_approval_and_a_late_word_does_not_bring_it_back() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(line(true, 1), t);
        s.apply(agy("a", Kind::Working), t + secs(3));
        check(&s, t + secs(3), Mood::Work, Stage::Calm);
        s.apply(line(true, 2), t + secs(3));
        check(&s, t + secs(3), Mood::Work, Stage::Calm);
        s.apply(line(false, 3), t + secs(3));
        s.apply(line(true, 4), t + secs(4));
        check(&s, t + secs(4), Mood::Wait, Stage::Bubble);
    }

    #[test]
    fn the_status_line_leaves_a_question_alone() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(agy("a", question()), t);
        let alert = s.view(t).alert;
        s.apply(line(true, 1), t + secs(1));
        s.apply(line(false, 2), t + secs(2));
        s.apply(line(true, 3), t + secs(3));
        let view = s.view(t + secs(3));
        assert_eq!((view.alert, view.question), (alert, true));
        s.apply(agy("a", tool_done("AskUserQuestion", Value::Null)), t + secs(4));
        // Still what it said during the question.
        s.apply(line(true, 4), t + secs(4));
        check(&s, t + secs(4), Mood::Work, Stage::Calm);
    }

    #[test]
    fn a_question_takes_the_place_of_an_approval() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(line(true, 1), t);
        s.seen("a");
        s.apply(agy("a", question()), t + secs(1));
        assert_eq!(s.view(t + secs(1)).text, "sbypass: sana soru sordu");
        s.apply(line(false, 2), t + secs(2));
        assert!(s.view(t + secs(2)).question);
        s.apply(agy("a", tool_done("AskUserQuestion", Value::Null)), t + secs(3));
        check(&s, t + secs(3), Mood::Work, Stage::Calm);
    }

    #[test]
    fn an_approval_right_after_the_end_is_a_late_word() {
        let t = Instant::now();
        for end in [done(), Kind::Failed, Kind::Interrupted] {
            let mut s = agy_working(t);
            s.apply(agy("a", end), t + secs(60));
            let before = s.view(t + secs(61));
            s.apply(line(true, 1), t + secs(61));
            s.apply(line(true, 2), t + secs(65));
            assert_eq!(s.view(t + secs(61)), before);
            // The next turn is told as usual.
            s.apply(line(false, 3), t + secs(66));
            s.apply(agy("a", Kind::Working), t + secs(70));
            s.apply(line(true, 4), t + secs(71));
            check(&s, t + secs(71), Mood::Wait, Stage::Bubble);
        }
    }

    #[test]
    fn status_lines_that_overtook_each_other_count_in_order() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(line(true, 20), t);
        s.apply(line(false, 10), t);
        check(&s, t, Mood::Wait, Stage::Bubble);
        s.apply(line(false, 30), t);
        s.apply(line(true, 25), t);
        check(&s, t, Mood::Work, Stage::Calm);
    }

    #[test]
    fn every_approval_is_a_wait_of_its_own() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(agy("a", question()), t);
        let mut waits = vec![s.wait("a").unwrap()];
        s.apply(agy("a", tool_done("AskUserQuestion", Value::Null)), t + secs(1));
        for at in [3, 5] {
            s.apply(line(false, at - 1), t + secs(at));
            s.apply(line(true, at), t + secs(at));
            waits.push(s.wait("a").unwrap());
        }
        assert!(waits.is_sorted_by(|a, b| a < b), "{waits:?}");
    }

    #[test]
    fn an_approval_is_raised_although_the_end_of_the_last_one_was_not_heard_of() {
        let t = Instant::now();
        let answers = [Kind::Working, Kind::TurnStarted, tool_done("AskUserQuestion", Value::Null)];
        // The word about the end comes too late, or never.
        for (answer, late) in answers.iter().flat_map(|a| [(a, true), (a, false)]) {
            let mut s = agy_working(t);
            s.apply(line(true, 10), t);
            if matches!(answer, Kind::ToolDone { .. }) {
                s.apply(agy("a", question()), t);
            }
            s.apply(agy("a", answer.clone()), t + secs(1));
            s.apply(line(true, 25), t + ms(1500));
            if late {
                s.apply(line(false, 20), t + ms(1500));
            }
            s.settle(t + ms(2900));
            check(&s, t + ms(2900), Mood::Work, Stage::Calm);
            s.settle(t + secs(3));
            check(&s, t + secs(3), Mood::Wait, Stage::Bubble);
            // Once only, and it is answered as usual.
            let alert = s.view(t + secs(3)).alert;
            s.settle(t + secs(4));
            s.apply(line(true, 30), t + secs(4));
            assert_eq!(s.view(t + secs(4)).alert, alert);
            s.apply(line(false, 40), t + secs(5));
            s.settle(t + secs(50));
            check(&s, t + secs(50), Mood::Work, Stage::Calm);
        }
    }

    #[test]
    fn a_late_word_is_not_raised_later() {
        let t = Instant::now();
        // It is taken back, or the turn has gone on or ended since.
        let ends = [line(false, 3), agy("a", Kind::Working), agy("a", Kind::Interrupted)];
        for end in ends {
            let mut s = agy_working(t);
            s.apply(line(true, 1), t);
            s.apply(agy("a", Kind::Working), t + secs(1));
            s.apply(line(true, 2), t + secs(1));
            s.apply(end, t + secs(2));
            for at in 2..20 {
                s.settle(t + secs(at));
                assert_eq!(s.view(t + secs(at)).stage, Stage::Calm);
            }
        }
    }

    #[test]
    fn an_approval_of_the_next_turn_is_raised_whatever_was_heard_of_the_last() {
        let t = Instant::now();
        for end in [done(), Kind::Failed, Kind::Interrupted] {
            let mut s = agy_working(t);
            s.apply(line(true, 1), t);
            s.apply(agy("a", end), t + secs(1));
            s.apply(line(true, 2), t + secs(1));
            s.apply(agy("a", Kind::TurnStarted), t + secs(60));
            s.apply(line(true, 9), t + secs(70));
            check(&s, t + secs(70), Mood::Wait, Stage::Bubble);
        }
    }

    #[test]
    fn a_question_ends_once_agy_has_been_idle_for_long() {
        let t = Instant::now();
        let mut s = agy_working(t);
        // From before the question, so it says nothing about it.
        s.apply(idle_line(1), t);
        s.apply(agy("a", question()), t);
        s.settle(t + secs(100_000));
        assert!(s.wait("a").is_some());
        s.apply(idle_line(2), t + secs(10));
        s.apply(line(false, 3), t + secs(20));
        s.settle(t + secs(400));
        assert!(s.wait("a").is_some());
        // Said again it counts from the first time, and one that was overtaken does not count.
        s.apply(idle_line(5), t + secs(500));
        s.apply(line(false, 4), t + secs(600));
        s.apply(idle_line(6), t + secs(700));
        s.settle(t + secs(799));
        assert!(s.wait("a").is_some());
        s.settle(t + secs(800));
        assert_eq!(s.wait("a"), None);
        check(&s, t + secs(800), Mood::Sleep, Stage::Calm);
        // The next turn is a new one.
        s.apply(agy("a", Kind::Working), t + secs(900));
        s.apply(agy("a", done()), t + secs(905));
        assert_eq!(s.view(t + secs(1000)).stage, Stage::Bubble);
    }

    #[test]
    fn a_turn_whose_end_was_not_reported_does_not_count_for_the_next() {
        let t = Instant::now();
        for asked in [false, true] {
            let mut s = agy_working(t);
            if asked {
                s.apply(agy("a", question()), t + secs(1));
            }
            s.apply(agy("a", Kind::TurnStarted), t + secs(120));
            s.apply(agy("a", Kind::Working), t + secs(122));
            s.apply(agy("a", done()), t + secs(125));
            // A short job never gets past its bubble.
            check(&s, t + secs(200), Mood::Done, Stage::Bubble);
        }
    }

    #[test]
    fn a_background_task_that_wakes_agy_up_keeps_the_start_of_the_turn() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(agy("a", Kind::TurnStarted), t);
        s.apply(agy("a", Kind::Done { background: true }), t + secs(5));
        s.apply(line(false, 1), t + secs(6));
        let woken = agy("a", Kind::TurnStarted);
        assert!(!s.begins_turn(&woken));
        s.apply(woken, t + secs(178));
        assert!(s.begins_turn(&agy("a", Kind::TurnStarted)));
        s.apply(agy("a", done()), t + secs(180));
        assert_eq!(s.view(t + secs(180)).text, "sbypass bitti, 3 dk");
    }

    #[test]
    fn only_an_open_approval_makes_a_session_known() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(line(false, 1), t);
        assert!(!s.knows("a"));
        s.apply(line(true, 2), t);
        check(&s, t, Mood::Wait, Stage::Bubble);
        s.apply(line(false, 3), t);
        check(&s, t, Mood::Work, Stage::Calm);
    }

    #[test]
    fn calm_work_of_claude_comes_before_that_of_agy() {
        let t = Instant::now();
        let mut s = agy_working(t);
        assert_eq!(s.view(t).agent, Agent::Agy);
        s.apply(event("c", Kind::Working), t + secs(1));
        for step in 1..5 {
            s.apply(agy("a", Kind::Working), t + secs(step));
            s.apply(event("c", Kind::Working), t + secs(step));
            assert_eq!(s.view(t + secs(step)).agent, Agent::Claude);
        }
        // Between alerts nothing changes: the oldest is shown.
        s.apply(agy("a", question()), t + secs(5));
        s.apply(event("c", waiting("Bash", json!(1))), t + secs(6));
        assert_eq!(s.view(t + secs(6)).agent, Agent::Agy);
        // An alert that is held back looks like work, and ranks like it.
        assert_eq!(s.view_holding(t + secs(6), |_, _| true).agent, Agent::Claude);
    }

    #[test]
    fn only_a_silent_turn_of_agy_is_forgotten() {
        let t = Instant::now();
        let mut s = agy_working(t);
        s.apply(event("claude", Kind::Working), t);
        s.apply(agy("asks", question()), t);
        s.apply(agy("done", done()), t);
        s.apply(agy("a", Kind::Working), t + secs(60));
        s.drop_silent(t + secs(30 * 60 + 59), |_| true);
        assert!(s.knows("a"));
        s.drop_silent(t + secs(31 * 60), |_| true);
        assert!(!s.knows("a"));
        for kept in ["claude", "asks", "done"] {
            assert!(s.knows(kept), "{kept}");
        }
    }

    #[test]
    fn failed_text() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Failed), t);
        assert_eq!(s.view(t).text, "sbypass hata verdi");
        check_every_stage(&s, t, Mood::Failed);
        assert_eq!(serde_json::to_value(s.view(t)).unwrap()["mood"], "failed");
    }

    #[test]
    fn permission_names_the_tool() {
        let t = Instant::now();
        let text = |tool: &str| {
            let mut s = State::new();
            s.apply(event("a", waiting(tool, json!({"command": "secret"}))), t);
            s.view(t).text
        };
        assert_eq!(text("Write"), "sbypass: Write onayı bekliyor");
        assert_eq!(text("mcp__my_server__read_file"), "sbypass: read_file onayı bekliyor");
        assert_eq!(text("a__b"), "sbypass: a__b onayı bekliyor");
        assert_eq!(text(" Do\r\n\t \u{7} it "), "sbypass: Do it onayı bekliyor");
        let long = "ş".repeat(50);
        assert_eq!(text(&long), format!("sbypass: {} onayı bekliyor", "ş".repeat(40)));
        for empty in ["", " \n ", "mcp__server__"] {
            assert_eq!(text(empty), "sbypass: onay bekliyor");
        }
    }

    #[test]
    fn oldest_request_names_the_tool_and_the_sign() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("AskUserQuestion", json!(2))), t);
        assert_eq!((s.view(t).text.as_str(), s.view(t).question), ("sbypass: Bash onayı bekliyor", false));
        s.apply(event("a", tool_done("Bash", json!(1))), t);
        assert_eq!((s.view(t).text.as_str(), s.view(t).question), ("sbypass: sana soru sordu", true));
    }

    #[test]
    fn question_flag_only_for_a_shown_unseen_question() {
        let t = Instant::now();
        let mut s = State::new();
        assert!(!s.view(t).question);
        s.apply(event("a", waiting("AskUserQuestion", json!({}))), t);
        assert!(s.view(t).question);
        assert!(!s.view_holding(t, |_, _| true).question);
        s.seen("a");
        assert!(!s.view(t).question);
    }

    #[test]
    fn other_unseen_alerts_are_counted() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        assert_eq!(s.view(t).text, "sbypass: Bash onayı bekliyor");
        s.apply(event("b", done()), t + secs(1));
        s.apply(event("c", Kind::Failed), t + secs(2));
        s.apply(event("d", Kind::Working), t + secs(2));
        assert_eq!(s.view(t + secs(3)).text, "sbypass 1: Bash onayı bekliyor (+2)");
        // A held alert does not count, nor does a seen one.
        assert_eq!(s.view_holding(t + secs(3), |id, _| id == "c").text, "sbypass 1: Bash onayı bekliyor (+1)");
        s.seen("a");
        assert_eq!(s.view(t + secs(3)).text, "sbypass 2 bitti (+1)");
        s.seen("b");
        assert_eq!(s.view(t + secs(3)).text, "sbypass 3 hata verdi");
        s.seen("c");
        assert_eq!(s.view(t + secs(3)).text, "");
    }

    #[test]
    fn parallel_tool_keeps_waiting() {
        let t = Instant::now();
        let mut s = State::new();
        let bash = json!({"command": "x"});
        s.apply(event("a", waiting("Bash", bash.clone())), t);
        s.apply(event("a", tool_done("Read", json!({"file_path": "x"}))), t);
        s.apply(event("a", tool_done("Bash", json!({"command": "y"}))), t);
        check(&s, t, Mood::Wait, Stage::Bubble);
        s.apply(event("a", tool_done("Bash", bash)), t);
        check(&s, t, Mood::Work, Stage::Calm);
    }

    #[test]
    fn two_pending_tools_need_both_answers() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Write", json!(2))), t + secs(5));
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(20));
        check(&s, t + secs(20), Mood::Wait, Stage::Bubble);
        s.apply(event("a", tool_done("Write", json!(2))), t + secs(21));
        check(&s, t + secs(21), Mood::Work, Stage::Calm);
    }

    #[test]
    fn question_events_are_one_alert() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PRE_QUESTION);
        replay(&mut s, t + secs(5), PERMISSION_QUESTION);
        check(&s, t + secs(10), Mood::Wait, Stage::Center);
        replay(&mut s, t + secs(21), POST_QUESTION);
        check(&s, t + secs(21), Mood::Work, Stage::Calm);
    }

    #[test]
    fn question_answer_clears_waiting() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("AskUserQuestion", json!({"questions": []}))), t);
        let answered = json!({"questions": [], "answers": {}, "annotations": {}});
        s.apply(event("a", tool_done("AskUserQuestion", answered)), t);
        check(&s, t, Mood::Work, Stage::Calm);
    }

    #[test]
    fn repeated_done_is_ignored() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", done()), t + secs(120));
        s.apply(event("a", done()), t + secs(200));
        check(&s, t + secs(130), Mood::Done, Stage::Center);
        assert_eq!(s.view(t + secs(200)).text, "sbypass bitti, 2 dk");
        s.seen("a");
        s.apply(event("a", done()), t + secs(201));
        check(&s, t + secs(201), Mood::Sleep, Stage::Calm);
    }

    #[test]
    fn background_stop_is_work() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Done { background: true }), t);
        check(&s, t + secs(600), Mood::Work, Stage::Calm);
    }

    #[test]
    fn background_stop_keeps_waiting() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!({}))), t);
        s.apply(event("a", Kind::Done { background: true }), t);
        check(&s, t, Mood::Wait, Stage::Bubble);
    }

    #[test]
    fn interrupt_is_calm() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!({}))), t);
        s.apply(event("a", Kind::Interrupted), t);
        check(&s, t + secs(60), Mood::Sleep, Stage::Calm);
    }

    #[test]
    fn closed_removes_session() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!({}))), t);
        s.apply(event("a", Kind::Closed), t);
        check(&s, t + secs(60), Mood::Sleep, Stage::Calm);
        assert_eq!(s.view(t).session, None);
    }

    #[test]
    fn seen_silences() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.seen("a");
        check(&s, t + secs(60), Mood::Wait, Stage::Calm);
        s.apply(event("a", waiting("Bash", json!(2))), t + secs(100));
        check(&s, t + secs(100), Mood::Wait, Stage::Bubble);
        check(&s, t + secs(110), Mood::Wait, Stage::Center);
    }

    #[test]
    fn next_prompt_alerts_after_the_seen_one_is_answered() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Write", json!(2))), t);
        s.apply(event("a", waiting("Edit", json!(3))), t);
        s.seen("a");
        // The prompt on screen is still the seen one.
        s.apply(event("a", tool_done("Write", json!(2))), t + secs(5));
        check(&s, t + secs(90), Mood::Wait, Stage::Calm);
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(100));
        check(&s, t + secs(100), Mood::Wait, Stage::Bubble);
        check(&s, t + secs(110), Mood::Wait, Stage::Center);
        check(&s, t + secs(130), Mood::Wait, Stage::Pause);
    }

    #[test]
    fn next_prompt_has_its_own_alert_even_if_the_first_was_not_seen() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Write", json!(2))), t + secs(5));
        check(&s, t + secs(70), Mood::Wait, Stage::Sulk);
        let first = s.view(t + secs(70)).alert;
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(70));
        check_every_stage(&s, t + secs(70), Mood::Wait);
        assert_ne!(s.view(t + secs(70)).alert, first);
    }

    #[test]
    fn first_prompt_keeps_its_alert_when_a_later_one_is_answered() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Write", json!(2))), t + secs(5));
        let first = s.view(t + secs(5)).alert;
        s.apply(event("a", tool_done("Write", json!(2))), t + secs(9));
        check(&s, t + secs(9), Mood::Wait, Stage::Bubble);
        check(&s, t + secs(10), Mood::Wait, Stage::Center);
        check(&s, t + secs(30), Mood::Wait, Stage::Pause);
        assert_eq!(s.view(t + secs(30)).alert, first);
    }

    #[test]
    fn same_tool_asking_again_alerts_again() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.seen("a");
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(30));
        check(&s, t + secs(30), Mood::Wait, Stage::Bubble);
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(31));
        check(&s, t + secs(31), Mood::Work, Stage::Calm);
    }

    #[test]
    fn second_question_event_does_not_undo_seen() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PRE_QUESTION);
        s.seen(&s.view(t).session.unwrap());
        replay(&mut s, t, PERMISSION_QUESTION);
        check(&s, t + secs(60), Mood::Wait, Stage::Calm);
    }

    #[test]
    fn event_without_folder_keeps_the_project() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(Event { project: String::new(), ..event("a", waiting("Bash", json!(1))) }, t);
        assert_eq!(s.view(t).text, "sbypass: Bash onayı bekliyor");
    }

    #[test]
    fn alert_number_survives_another_session() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", done()), t);
        let first = s.view(t + secs(10));
        assert_eq!((first.session.as_deref(), first.stage), (Some("a"), Stage::Center));
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(21));
        let other = s.view(t + secs(21));
        assert_eq!((other.session.as_deref(), other.stage), (Some("b"), Stage::Bubble));
        assert_ne!(other.alert, first.alert);
        s.apply(event("b", Kind::Closed), t + secs(22));
        assert_eq!(s.view(t + secs(22)).alert, first.alert);
        // A new alert of the same session, even after it was closed, has a new number.
        s.apply(event("a", Kind::Closed), t + secs(23));
        s.apply(event("a", done()), t + secs(23));
        assert_ne!(s.view(t + secs(23)).alert, first.alert);
    }

    #[test]
    fn waiting_beats_done() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("d", done()), t);
        s.apply(event("old", waiting("Bash", json!({}))), t + secs(1));
        s.apply(event("new", waiting("Bash", json!({}))), t + secs(2));
        assert_eq!(s.view(t + secs(3)).session.as_deref(), Some("old"));
        s.seen("old");
        assert_eq!(s.view(t + secs(3)).session.as_deref(), Some("new"));
        s.seen("new");
        assert_eq!(s.view(t + secs(3)).session.as_deref(), Some("d"));
    }

    #[test]
    fn view_serializes_lowercase() {
        let view = State::new().view(Instant::now());
        let value = serde_json::to_value(view).unwrap();
        assert_eq!(value["agent"], "claude");
        assert_eq!(value["mood"], "sleep");
        assert_eq!(value["stage"], "calm");
    }

    #[test]
    fn sequence_approve() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        check(&s, t, Mood::Work, Stage::Calm);
        replay(&mut s, t, PERMISSION_WRITE);
        check(&s, t, Mood::Wait, Stage::Bubble);
        replay(&mut s, t + secs(5), POST_WRITE);
        check(&s, t + secs(5), Mood::Work, Stage::Calm);
        replay(&mut s, t + secs(8), STOP);
        check(&s, t + secs(8), Mood::Done, Stage::Bubble);
    }

    #[test]
    fn sequence_deny() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        replay(&mut s, t, PERMISSION_WRITE);
        replay(&mut s, t + secs(5), INTERRUPT_DENIED);
        check(&s, t + secs(60), Mood::Sleep, Stage::Calm);
    }

    #[test]
    fn sequence_question() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        replay(&mut s, t, PRE_QUESTION);
        replay(&mut s, t, PERMISSION_QUESTION);
        check(&s, t, Mood::Wait, Stage::Bubble);
        replay(&mut s, t + secs(5), POST_QUESTION);
        check(&s, t + secs(5), Mood::Work, Stage::Calm);
        replay(&mut s, t + secs(8), STOP);
        check(&s, t + secs(8), Mood::Done, Stage::Bubble);
    }

    #[test]
    fn sequence_background_agent() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        replay(&mut s, t + secs(10), STOP_BACKGROUND);
        check(&s, t + secs(10), Mood::Work, Stage::Calm);
        replay(&mut s, t + secs(120), PROMPT);
        replay(&mut s, t + secs(130), STOP);
        check(&s, t + secs(130), Mood::Done, Stage::Bubble);
        assert_eq!(s.view(t + secs(130)).text, "sbypass bitti, 2 dk");
    }

    #[test]
    fn sequence_double_stop() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        replay(&mut s, t + secs(40), STOP);
        replay(&mut s, t + Duration::from_millis(42_300), STOP);
        check(&s, t + secs(50), Mood::Done, Stage::Center);
    }

    #[test]
    fn sequence_interrupt_after_stop() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PROMPT);
        replay(&mut s, t + secs(10), STOP);
        replay(&mut s, t + secs(12), INTERRUPT_STOP);
        check(&s, t + secs(30), Mood::Sleep, Stage::Calm);
    }

    fn started(id: &str) -> Kind {
        Kind::AgentStarted { id: id.into() }
    }
    fn stopped(id: &str) -> Kind {
        Kind::AgentStopped { id: id.into() }
    }

    #[test]
    fn subagents_are_counted_by_id_over_all_sessions() {
        let t = Instant::now();
        let mut s = State::new();
        assert_eq!(s.helpers(t), 0);
        // A stop before its start, for an unknown and then for a known session.
        s.apply(event("a", stopped("1")), t);
        check(&s, t, Mood::Sleep, Stage::Calm);
        assert_eq!(s.view(t).session, None);
        replay(&mut s, t, SUBAGENT_START);
        replay(&mut s, t, SUBAGENT_START);
        assert_eq!(s.helpers(t), 1);
        s.apply(event("b", Kind::Working), t);
        s.apply(event("b", stopped("1")), t);
        s.apply(event("b", started("1")), t);
        s.apply(event("b", started("2")), t);
        assert_eq!(s.helpers(t), 3);
        replay(&mut s, t, SUBAGENT_STOP);
        replay(&mut s, t, SUBAGENT_STOP);
        assert_eq!(s.helpers(t), 2);
    }

    #[test]
    fn subagent_events_leave_a_known_session_alone() {
        let t = Instant::now();
        for kind in [Kind::Working, waiting("Bash", json!(1)), done(), Kind::Failed, Kind::Interrupted] {
            for seen in [false, true] {
                let mut s = State::new();
                s.apply(event("a", kind.clone()), t);
                if seen {
                    s.seen("a");
                }
                let before = s.view(t + secs(12));
                s.apply(event("a", started("1")), t + secs(11));
                assert_eq!(s.view(t + secs(12)), before, "{kind:?} {seen}");
                s.apply(event("a", stopped("1")), t + secs(11));
                assert_eq!(s.view(t + secs(12)), before, "{kind:?} {seen}");
            }
        }
    }

    #[test]
    fn a_start_makes_an_unknown_session_work() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", started("1")), t);
        check(&s, t, Mood::Work, Stage::Calm);
        assert_eq!(s.view(t).session.as_deref(), Some("a"));
    }

    #[test]
    fn subagents_end_with_the_turn_or_the_session() {
        let t = Instant::now();
        let after = |kind: Kind| {
            let mut s = State::new();
            s.apply(event("a", started("1")), t);
            s.apply(event("a", kind), t);
            s.helpers(t)
        };
        for kind in [done(), Kind::Failed, Kind::Interrupted, Kind::Closed] {
            assert_eq!(after(kind.clone()), 0, "{kind:?}");
        }
        let background = Kind::Done { background: true };
        for kind in [Kind::Working, waiting("Bash", json!(1)), tool_done("Bash", json!(1)), background] {
            assert_eq!(after(kind.clone()), 1, "{kind:?}");
        }
        // Also when the turn's end changes nothing else.
        for kind in [done(), Kind::Failed] {
            let mut s = State::new();
            s.apply(event("a", kind.clone()), t);
            s.apply(event("a", started("1")), t);
            s.apply(event("a", kind), t);
            assert_eq!(s.helpers(t), 0);
        }
        let mut s = State::new();
        s.apply(event("a", started("1")), t);
        s.remove("a");
        assert_eq!(s.helpers(t), 0);
    }

    #[test]
    fn a_subagent_older_than_two_hours_is_dropped() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", started("1")), t);
        s.apply(event("a", started("1")), t + secs(3600));
        s.apply(event("a", started("2")), t + secs(3600));
        assert_eq!(s.helpers(t + secs(7200)), 2);
        assert_eq!(s.helpers(t + secs(7201)), 1);
        assert_eq!(s.helpers(t + secs(10801)), 0);
    }

    /// Ticks every minute from `from` to `to`, in minutes after `t`, and says whether it is at work then.
    fn works(s: &mut State, t: Instant, from: u64, to: u64) -> bool {
        for minute in from..=to {
            s.tick(t + secs(60 * minute));
        }
        s.at_work()
    }

    #[test]
    fn a_turn_is_at_work_until_it_ends() {
        let t = Instant::now();
        let mut s = State::new();
        assert!(!s.at_work());
        // Neither starts a turn.
        s.apply(event("a", Kind::Opened), t);
        s.apply(event("a", starts("Bash", "0")), t);
        assert!(!s.at_work());
        for end in [done(), Kind::Failed, Kind::Interrupted, Kind::Closed] {
            for start in [Kind::Working, Kind::TurnStarted, waiting("Bash", json!(1)), started("1")] {
                s.apply(event("a", start.clone()), t);
                assert!(s.at_work(), "{start:?}");
                s.tick(t);
                s.seen("a");
                assert!(s.at_work(), "{start:?}");
                s.apply(event("a", end.clone()), t);
                assert!(!s.at_work(), "{start:?} {end:?}");
            }
        }
        // Work in the background goes on after the stop.
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", Kind::Done { background: true }), t);
        assert!(s.at_work());
        // One session is enough.
        s.apply(event("b", done()), t);
        assert!(s.at_work());
        s.remove("a");
        assert!(!s.at_work());
    }

    #[test]
    fn a_turn_silent_for_two_hours_is_not_at_work_but_still_listed() {
        let t = Instant::now();
        let background = Kind::Done { background: true };
        for kind in [Kind::Working, background, waiting("Bash", json!(1))] {
            let mut s = State::new();
            s.apply(event("a", kind.clone()), t);
            s.seen("a");
            assert!(works(&mut s, t, 0, 119), "{kind:?}");
            s.tick(t + secs(7200) - ms(1));
            assert!(s.at_work(), "{kind:?}");
            let before = s.list(t)[0].status;
            assert!(!works(&mut s, t, 120, 120), "{kind:?}");
            assert_eq!(s.list(t + secs(7200))[0].status, before);
            // It was only a long tool after all.
            s.apply(event("a", tool_done("Bash", json!(1))), t + secs(7300));
            assert!(s.at_work(), "{kind:?}");
        }
    }

    #[test]
    fn every_event_of_a_turn_is_a_sign_of_life() {
        let t = Instant::now();
        let read = Kind::ToolDone { tool: "Read".into(), input: Digest::of(&json!({})), id: None, helper: true };
        let denied = Kind::Tool { tool: "Bash".into(), id: None, running: false };
        for kind in [
            Kind::Working, Kind::TurnStarted, waiting("Bash", json!(1)), waiting("Bash", json!(2)),
            tool_done("Bash", json!(1)), tool_done("Bash", json!(3)), read, denied, starts("Bash", "1"),
            started("1"), stopped("1"), Kind::Done { background: true }, Kind::Opened,
        ] {
            for before in [Kind::Working, waiting("Bash", json!(1))] {
                for agent in [Agent::Claude, Agent::Agy] {
                    let event = |kind: &Kind| Event { agent, ..event("a", kind.clone()) };
                    let mut s = State::new();
                    s.apply(event(&before), t);
                    assert!(works(&mut s, t, 0, 100));
                    s.apply(event(&kind), t + secs(6000));
                    assert!(works(&mut s, t, 100, 219), "{before:?} {kind:?}");
                    assert!(!works(&mut s, t, 220, 220), "{before:?} {kind:?}");
                }
            }
        }
    }

    #[test]
    fn a_late_event_does_not_bring_an_ended_turn_back() {
        let t = Instant::now();
        let read = Kind::ToolDone { tool: "Read".into(), input: Digest::of(&json!({})), id: None, helper: true };
        for end in [done(), Kind::Failed, Kind::Interrupted] {
            let mut s = State::new();
            s.apply(event("a", Kind::Working), t);
            s.apply(event("a", started("1")), t);
            s.apply(event("a", end.clone()), t);
            for late in [starts("Bash", "1"), ends("Bash", "1"), read.clone(), stopped("1"), Kind::Opened] {
                s.apply(event("a", late.clone()), t + secs(1));
                assert!(!s.at_work(), "{end:?} {late:?}");
            }
        }
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", Kind::Closed), t);
        s.apply(event("a", starts("Bash", "1")), t);
        assert!(!s.at_work());
    }

    #[test]
    fn a_subagent_is_at_work_after_the_turn_for_two_hours() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", done()), t);
        s.seen("a");
        s.apply(event("a", started("1")), t);
        assert!(works(&mut s, t, 0, 119));
        assert!(!works(&mut s, t, 120, 120));
        s.apply(event("a", started("2")), t + secs(7200));
        assert!(s.at_work());
        s.apply(event("a", stopped("2")), t + secs(7200));
        s.apply(event("a", stopped("1")), t + secs(7200));
        assert!(!s.at_work());
    }

    #[test]
    fn the_status_line_is_a_sign_of_life_only_when_it_changes_something() {
        let t = Instant::now();
        let mut s = State::new();
        let line = |pending, at| {
            Event { agent: Agent::Agy, ..event("a", Kind::Approval { pending, idle: false, at }) }
        };
        s.apply(line(true, 1), t);
        for minute in 0..120 {
            s.apply(line(true, 2 + minute), t + secs(60 * minute));
            assert!(works(&mut s, t, minute, minute), "{minute}");
        }
        assert!(!works(&mut s, t, 120, 120));
        // The approval was given.
        s.apply(line(false, 200), t + secs(7200));
        assert!(works(&mut s, t, 120, 239));
        assert!(!works(&mut s, t, 240, 240));
    }

    /// A turn of agy that began at `t`, used a tool 20 minutes later and is forgotten after 30.
    fn forgotten(t: Instant) -> State {
        let mut s = agy_working(t);
        s.apply(agy("a", starts("Bash", "1")), t + secs(20 * 60));
        assert!(works(&mut s, t, 0, 30));
        s.drop_silent(t + SILENCE, |_| true);
        assert!(!s.knows("a") && s.list(t + SILENCE).is_empty());
        s
    }

    #[test]
    fn a_forgotten_turn_is_at_work_for_two_hours_after_its_last_event() {
        let t = Instant::now();
        let mut s = forgotten(t);
        assert!(works(&mut s, t, 30, 139));
        assert!(!works(&mut s, t, 140, 140));
        // The tool goes on for longer than that, or ends and brings no session back.
        s.apply(agy("a", Kind::Tool { tool: "Bash".into(), id: None, running: false }), t + secs(140 * 60));
        assert!(!s.knows("a") && works(&mut s, t, 140, 259));
        // The status line repeats itself.
        s.apply(idle_line(1), t + secs(259 * 60));
        assert!(!works(&mut s, t, 260, 260));
        // Ten hours asleep do not count.
        let mut s = forgotten(t);
        assert!(works(&mut s, t, 30, 60));
        assert!(works(&mut s, t, 660, 739));
        assert!(!works(&mut s, t, 740, 740));
    }

    #[test]
    fn a_forgotten_turn_is_at_work_until_its_end_is_told() {
        let t = Instant::now();
        let now = t + SILENCE;
        for end in [done(), Kind::Failed, Kind::Interrupted, Kind::Closed] {
            let mut s = forgotten(t);
            s.apply(agy("a", end.clone()), now);
            assert!(!s.at_work(), "{end:?}");
        }
        let mut s = forgotten(t);
        s.remove("a");
        assert!(!s.at_work());
        // Back at work, it is a session like any other.
        let mut s = forgotten(t);
        s.apply(agy("a", Kind::Working), now);
        s.apply(agy("a", done()), now);
        assert!(!s.at_work());
        // Without a process nobody would hear of its end.
        let mut s = agy_working(t);
        s.drop_silent(now, |_| false);
        assert!(!s.at_work());
    }

    #[test]
    fn a_sleep_does_not_count_but_a_lock_does() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        assert!(works(&mut s, t, 0, 60));
        // Ten hours. Asked before the first tick after it, too.
        assert!(s.at_work());
        assert!(works(&mut s, t, 660, 718));
        assert!(works(&mut s, t, 719, 719));
        assert!(!works(&mut s, t, 720, 720));
        // Asleep once more: what was over stays so, and what came right after it has its full time.
        s.apply(event("b", Kind::Working), t + secs(60 * 1000) - ms(500));
        s.remove("a");
        assert!(works(&mut s, t, 1000, 1119));
        assert!(!works(&mut s, t, 1120, 1120));

        // The work goes on behind the lock, so it blocks for as long as ever.
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.freeze(true, t + secs(60));
        assert!(works(&mut s, t, 0, 119));
        assert!(!works(&mut s, t, 120, 200));
        s.freeze(false, t + secs(200 * 60));
        assert!(!works(&mut s, t, 201, 201));
    }

    #[test]
    fn frozen_stages_stand_still_and_go_on_where_they_were() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.freeze(true, t + secs(12));
        s.freeze(true, t + secs(50)); // told twice
        check(&s, t + secs(500), Mood::Wait, Stage::Center);
        // Raised while frozen: age 0.
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(100));
        s.freeze(false, t + secs(1000));
        check(&s, t + secs(1002), Mood::Wait, Stage::Center);
        check(&s, t + secs(1003), Mood::Wait, Stage::Impatient);
        s.seen("a");
        check(&s, t + secs(1009), Mood::Wait, Stage::Bubble);
        check(&s, t + secs(1010), Mood::Wait, Stage::Center);
    }

    #[test]
    fn a_wait_ends_with_its_answer_or_the_session() {
        let t = Instant::now();
        let after = |kind: Kind| {
            let mut s = State::new();
            s.apply(event("a", waiting("Bash", json!(1))), t);
            let wait = s.wait("a").unwrap();
            s.apply(event("a", kind), t);
            s.wait("a") == Some(wait)
        };
        // The answer itself, a denial, and what shows that the answer was missed.
        let bash = tool_done("Bash", json!(1));
        for kind in [bash.clone(), Kind::Interrupted, Kind::Working, done(), Kind::Failed, Kind::Closed] {
            assert!(!after(kind.clone()), "{kind:?}");
        }
        // Another tool, a further prompt, and subagents that come, go or still run.
        let others = [
            tool_done("Read", json!(1)),
            waiting("Write", json!(2)),
            waiting("Bash", json!(1)),
            Kind::Done { background: true },
            started("1"),
            stopped("1"),
        ];
        for kind in others {
            assert!(after(kind.clone()), "{kind:?}");
        }
        // The next prompt of the same wait, and then another wait.
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("a", waiting("Write", json!(2))), t);
        let wait = s.wait("a");
        s.seen("a");
        s.apply(event("a", bash), t);
        assert!(s.wait("a") == wait && s.alerting("a"));
        s.apply(event("a", tool_done("Write", json!(2))), t);
        assert_eq!(s.wait("a"), None);
        s.apply(event("a", waiting("Bash", json!(1))), t);
        assert!(s.wait("a").is_some() && s.wait("a") != wait);
        // A finished turn is an alert, but waits for nothing.
        s.apply(event("b", done()), t);
        assert!(s.alerting("b") && s.wait("b").is_none());
    }

    fn alerting(t: Instant) -> State {
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s
    }

    #[test]
    fn a_busy_user_keeps_the_bubble_for_two_minutes_at_most() {
        let t = Instant::now();
        let mut s = alerting(t);
        for second in 0..120 {
            s.linger(t + secs(second), BUSY, |_| false);
            check(&s, t + secs(second), Mood::Wait, Stage::Bubble);
        }
        let alert = s.view(t).alert;
        s.linger(t + secs(120), BUSY, |_| true);
        assert!(!s.may_linger());
        check_every_stage(&s, t + secs(120), Mood::Wait);
        // Still the same alert, and it does not linger again.
        assert_eq!(s.view(t + secs(120)).alert, alert);
        s.linger(t + secs(121), BUSY, |_| true);
        check(&s, t + secs(130), Mood::Wait, Stage::Center);
    }

    #[test]
    fn input_counts_for_ten_seconds() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t + secs(5), Some(Duration::from_millis(9_999)), |_| false);
        check(&s, t + secs(60), Mood::Wait, Stage::Bubble);
        s.linger(t + secs(60), Some(secs(10)), |_| false);
        check_every_stage(&s, t + secs(60), Mood::Wait);
        // Typing again changes nothing.
        s.linger(t + secs(61), BUSY, |_| false);
        check(&s, t + secs(70), Mood::Wait, Stage::Center);
    }

    #[test]
    fn a_window_in_view_keeps_the_bubble_for_half_a_minute() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, None, |id| id == "a");
        s.linger(t + Duration::from_millis(29_999), None, |_| true);
        assert!(s.may_linger());
        s.linger(t + secs(30), None, |_| true);
        check_every_stage(&s, t + secs(30), Mood::Wait);
        // Covered before that, it ends at once.
        let mut s = alerting(t);
        s.linger(t, None, |_| true);
        s.linger(t + secs(12), None, |_| false);
        check_every_stage(&s, t + secs(12), Mood::Wait);
    }

    #[test]
    fn both_reasons_together_last_two_minutes_from_the_start() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, None, |_| true);
        for second in 1..120 {
            s.linger(t + secs(second), BUSY, |_| true);
        }
        check(&s, t + secs(119), Mood::Wait, Stage::Bubble);
        s.linger(t + secs(120), BUSY, |_| true);
        check_every_stage(&s, t + secs(120), Mood::Wait);
        // One that begins late is not longer for it.
        let mut s = alerting(t);
        s.linger(t + secs(9), BUSY, |_| false);
        s.linger(t + secs(120), BUSY, |_| false);
        check_every_stage(&s, t + secs(120), Mood::Wait);
    }

    #[test]
    fn without_a_reason_the_stages_are_as_ever() {
        let t = Instant::now();
        let mut s = alerting(t);
        for second in 0..10 {
            s.linger(t + secs(second), None, |_| false);
        }
        check_every_stage(&s, t, Mood::Wait);
        // Nor does an alert go back to its bubble.
        s.linger(t + secs(10), BUSY, |_| true);
        check_every_stage(&s, t, Mood::Wait);
        s.patience = Patience::Calm;
        s.linger(t + secs(11), BUSY, |_| true);
        check(&s, t + secs(20), Mood::Wait, Stage::Center);
    }

    #[test]
    fn patience_stretches_the_lingering() {
        let t = Instant::now();
        let ms = |seconds: f64| Duration::from_secs_f64(seconds);
        let bit = Duration::from_millis(1);
        for (patience, factor) in [(Patience::Calm, 2.0), (Patience::Hasty, 0.5)] {
            let state = || State { patience, ..alerting(t) };
            for (limit, busy) in [(120.0, true), (30.0, false)] {
                let mut s = state();
                let idle = busy.then_some(ms(10.0 * factor) - bit);
                s.linger(t, idle, |_| !busy);
                s.linger(t + ms(limit * factor) - bit, idle, |_| !busy);
                assert!(s.may_linger(), "{patience:?} {limit}");
                s.linger(t + ms(limit * factor), idle, |_| !busy);
                assert!(!s.may_linger(), "{patience:?} {limit}");
            }
            let mut s = state();
            s.linger(t, Some(ms(10.0 * factor)), |_| false);
            check(&s, t + ms(10.0 * factor), Mood::Wait, Stage::Center);
        }
    }

    #[test]
    fn a_short_job_lingering_or_not_stays_a_bubble() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", done()), t + secs(5));
        s.linger(t + secs(5), BUSY, |_| true);
        s.linger(t + secs(125), BUSY, |_| true);
        assert!(!s.may_linger());
        check(&s, t + secs(3600), Mood::Done, Stage::Bubble);
    }

    #[test]
    fn an_alert_that_stays_a_bubble_never_hides_one_that_moves_on() {
        let t = Instant::now();
        let shown = |s: &mut State, second: u64| {
            s.linger(t + secs(second), None, |id| id == "late" || id == "a");
            let view = s.view(t + secs(second));
            (view.session.unwrap(), view.stage)
        };
        // A short job, older by its stage times than what has lingered.
        let mut s = State::new();
        s.apply(event("late", Kind::Failed), t);
        s.apply(event("short", Kind::Working), t);
        s.apply(event("short", done()), t + secs(1));
        assert_eq!(shown(&mut s, 1).1, Stage::Bubble);
        assert_eq!(shown(&mut s, 30), ("late".into(), Stage::Bubble));
        assert_eq!(shown(&mut s, 40), ("late".into(), Stage::Center));
        // Nor does a lingering request hide what is far in its stages, until it moves on itself.
        let mut s = State::new();
        s.apply(event("b", Kind::Failed), t);
        assert_eq!(shown(&mut s, 15), ("b".into(), Stage::Impatient));
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(16));
        assert_eq!(shown(&mut s, 16), ("b".into(), Stage::Impatient));
        assert_eq!(shown(&mut s, 45), ("b".into(), Stage::Sulk));
        assert_eq!(shown(&mut s, 46), ("a".into(), Stage::Bubble));
        assert_eq!(shown(&mut s, 56), ("a".into(), Stage::Center));
        // Among those that stay, a request still comes first.
        let mut s = State::new();
        s.apply(event("short", Kind::Working), t);
        s.apply(event("short", done()), t + secs(1));
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(2));
        assert_eq!(shown(&mut s, 2), ("a".into(), Stage::Bubble));
    }

    #[test]
    fn nothing_is_asked_for_a_short_job() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::Working), t);
        s.apply(event("a", done()), t + secs(5));
        assert!(!s.may_linger());
        s.linger(t + secs(5), None, |_| panic!("asked"));
        s.apply(event("b", done()), t + secs(5));
        assert!(s.may_linger());
    }

    #[test]
    fn a_restarted_alert_that_had_no_reason_to_linger_may_do_so() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t + secs(12), None, |_| false);
        assert!(!s.may_linger());
        s.restart_alerts(t + secs(50));
        s.linger(t + secs(50), BUSY, |_| false);
        check(&s, t + secs(100), Mood::Wait, Stage::Bubble);
        // Once only, also then.
        s.restart_alerts(t + secs(100));
        s.linger(t + secs(100), BUSY, |_| false);
        check(&s, t + secs(110), Mood::Wait, Stage::Center);
    }

    #[test]
    fn a_seen_alert_does_not_linger_and_the_next_one_may() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, BUSY, |_| false);
        s.seen("a");
        assert!(!s.may_linger());
        check(&s, t, Mood::Wait, Stage::Calm);
        s.linger(t + secs(200), BUSY, |_| false);
        s.apply(event("a", waiting("Bash", json!(2))), t + secs(200));
        s.linger(t + secs(200), BUSY, |_| false);
        check(&s, t + secs(300), Mood::Wait, Stage::Bubble);
    }

    #[test]
    fn a_restarted_alert_lingers_only_if_it_has_not() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, BUSY, |_| false);
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(1));
        s.restart_alerts(t + secs(50));
        s.linger(t + secs(50), BUSY, |_| false);
        // "a" goes on at once, "b" lingers for the first time.
        let view = s.view(t + secs(60));
        assert_eq!((view.session.as_deref(), view.stage), (Some("a"), Stage::Center));
        s.seen("a");
        check(&s, t + secs(60), Mood::Wait, Stage::Bubble);
        assert!(s.may_linger());
    }

    #[test]
    fn frozen_lingering_goes_on_where_it_was() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, None, |_| true);
        s.freeze(true, t + secs(20));
        s.linger(t + secs(500), None, |_| false); // nothing is in view on a locked screen
        check(&s, t + secs(500), Mood::Wait, Stage::Bubble);
        s.freeze(false, t + secs(1000));
        s.linger(t + secs(1009), None, |_| true);
        check(&s, t + secs(1009), Mood::Wait, Stage::Bubble);
        s.linger(t + secs(1010), None, |_| true);
        // Frozen after it: the stages keep the age they had.
        s.freeze(true, t + secs(1022));
        s.freeze(false, t + secs(2000));
        check(&s, t + secs(2002), Mood::Wait, Stage::Center);
        check(&s, t + secs(2003), Mood::Wait, Stage::Impatient);
    }

    #[test]
    fn a_lingering_alert_does_not_hide_one_that_moves_on() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(1));
        let shown = |s: &mut State, second: u64| {
            s.linger(t + secs(second), None, |id| id == "a");
            let view = s.view(t + secs(second));
            (view.session.unwrap(), view.stage)
        };
        assert_eq!(shown(&mut s, 1), ("b".into(), Stage::Bubble));
        assert_eq!(shown(&mut s, 11), ("b".into(), Stage::Center));
        // Once it is over it does not push in front either.
        assert_eq!(shown(&mut s, 31), ("b".into(), Stage::Pause));
        s.seen("b");
        assert_eq!(shown(&mut s, 40), ("a".into(), Stage::Bubble));
        assert_eq!(shown(&mut s, 41), ("a".into(), Stage::Center));
    }

    fn listed(state: &State, now: Instant) -> Vec<(String, Status, Option<u64>)> {
        state.list(now).into_iter().map(|row| (row.session, row.status, row.seconds)).collect()
    }

    #[test]
    fn the_list_puts_what_waits_first_then_the_unseen_the_working_and_the_rest() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("seen", done()), t);
        s.seen("seen");
        s.apply(event("idle", Kind::Interrupted), t + secs(1));
        s.apply(event("work", Kind::TurnStarted), t + secs(2));
        s.apply(event("failed", Kind::Failed), t + secs(3));
        s.apply(event("done", done()), t + secs(4));
        s.apply(event("question", waiting(QUESTION_TOOL, json!({}))), t + secs(5));
        s.apply(event("approval", waiting("Bash", json!({}))), t + secs(6));
        s.seen("approval"); // seen, but not answered
        let expected = [
            ("question", Status::Question, Some(95)),
            ("approval", Status::Approval, Some(94)),
            ("failed", Status::Failed, None),
            ("done", Status::Done, None),
            ("work", Status::Working, Some(98)),
            ("seen", Status::Done, None),
            ("idle", Status::Idle, None),
        ];
        let expected: Vec<_> = expected.map(|(id, status, seconds)| (id.to_owned(), status, seconds)).into();
        assert_eq!(listed(&s, t + secs(100)), expected);
        assert_eq!(s.list(t + secs(100))[0].project, "sbypass 6");
    }

    #[test]
    fn rows_of_the_same_age_keep_their_order() {
        let t = Instant::now();
        let mut s = State::new();
        for id in ["c", "a", "d", "b"] {
            s.apply(event(id, Kind::TurnStarted), t);
        }
        let order: Vec<_> = s.list(t).into_iter().map(|row| row.session).collect();
        assert_eq!(order, ["c", "a", "d", "b"]);
    }

    #[test]
    fn a_wait_is_counted_from_its_start_and_work_from_the_turn() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::TurnStarted), t);
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(10));
        s.apply(event("a", waiting("Bash", json!(2))), t + secs(20));
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(30));
        // Another prompt of the same wait does not start it again.
        assert_eq!(s.list(t + secs(70))[0].seconds, Some(60));
        s.apply(event("a", tool_done("Bash", json!(2))), t + secs(70));
        assert_eq!(listed(&s, t + secs(90)), [("a".to_owned(), Status::Working, Some(90))]);
        // agy says before every step that it goes on.
        s.apply(agy("b", Kind::Working), t + secs(100));
        s.apply(agy("b", Kind::Working), t + secs(160));
        assert_eq!(s.list(t + secs(170))[1].seconds, Some(70));
    }

    /// Clicks the bell until it is at that level.
    fn ring(state: &mut State, session: &str, bell: Bell, now: Instant) {
        for _ in 0..3 {
            if state.sessions[session].bell == bell {
                return;
            }
            state.bell(session, now);
        }
        panic!("no such level");
    }

    #[test]
    fn the_bell_goes_round() {
        let t = Instant::now();
        let mut s = alerting(t);
        let mut levels = vec![];
        for _ in 0..4 {
            levels.push(s.list(t)[0].bell);
            s.bell("a", t);
        }
        assert_eq!(levels, [Bell::All, Bell::Balloon, Bell::Silent, Bell::All]);
        assert_eq!(serde_json::to_string(&levels).unwrap(), r#"["all","balloon","silent","all"]"#);
        // It makes no session.
        s.bell("b", t);
        assert!(!s.knows("b"));
    }

    #[test]
    fn a_balloon_is_all_there_is_of_any_alert() {
        let t = Instant::now();
        for (kind, mood, text) in [
            (waiting("Bash", json!(1)), Mood::Wait, "sbypass: Bash onayı bekliyor"),
            (waiting(QUESTION_TOOL, json!(1)), Mood::Wait, "sbypass: sana soru sordu"),
            (done(), Mood::Done, "sbypass bitti"),
            (Kind::Failed, Mood::Failed, "sbypass hata verdi"),
        ] {
            let mut s = State::new();
            s.apply(event("a", kind), t);
            ring(&mut s, "a", Bell::Balloon, t);
            for second in [0, 10, 40, 3600] {
                check(&s, t + secs(second), mood, Stage::Bubble);
                assert_eq!(s.view(t + secs(second)).text, text);
            }
            // There is nothing to hold it at.
            assert!(!s.may_linger());
        }
    }

    #[test]
    fn a_silent_session_raises_nothing_but_is_followed() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", Kind::TurnStarted), t);
        ring(&mut s, "a", Bell::Silent, t);
        check(&s, t, Mood::Work, Stage::Calm);
        for (kind, status, mood) in [
            (waiting("Bash", json!(1)), Status::Approval, Mood::Wait),
            (tool_done("Bash", json!(1)), Status::Working, Mood::Work),
            (waiting(QUESTION_TOOL, json!(1)), Status::Question, Mood::Wait),
            (done(), Status::Done, Mood::Sleep),
            (Kind::Failed, Status::Failed, Mood::Sleep),
            (Kind::TurnStarted, Status::Working, Mood::Work),
        ] {
            s.apply(event("a", kind), t);
            assert_eq!(s.list(t)[0].status, status);
            assert!(!s.alerting("a") && !s.untold("a") && !s.may_linger());
            for second in [0, 40, 3600] {
                let view = s.view(t + secs(second));
                assert_eq!((view.mood, view.stage, view.alert), (mood, Stage::Calm, 0), "{status:?}");
                assert!(view.text.is_empty() && !view.question);
            }
        }
    }

    #[test]
    fn a_balloon_never_comes_before_an_alert_with_its_bell() {
        let t = Instant::now();
        let mut muted = alerting(t);
        ring(&mut muted, "a", Bell::Balloon, t);
        let shown = |s: &State, second: u64| {
            let view = s.view(t + secs(second));
            (view.session.unwrap(), view.stage)
        };
        // An end, though "a" is older and waits for an answer.
        muted.apply(event("b", Kind::Failed), t + secs(5));
        assert_eq!(shown(&muted, 5), ("b".into(), Stage::Bubble));
        assert_eq!(shown(&muted, 45), ("b".into(), Stage::Sulk));
        assert!(muted.view(t + secs(45)).text.ends_with(" (+1)"));
        muted.seen("b");
        assert_eq!(shown(&muted, 45), ("a".into(), Stage::Bubble));
        // One that lingers, and a short job.
        muted.apply(event("b", waiting("Bash", json!(1))), t + secs(50));
        muted.linger(t + secs(50), BUSY, |_| false);
        assert!(muted.sessions["b"].lingering());
        assert_eq!(shown(&muted, 60), ("b".into(), Stage::Bubble));
        muted.apply(event("b", Kind::TurnStarted), t + secs(60));
        assert_eq!(shown(&muted, 60), ("a".into(), Stage::Bubble));
        muted.apply(event("b", done()), t + secs(61));
        assert_eq!(shown(&muted, 61), ("b".into(), Stage::Bubble));
    }

    #[test]
    fn a_silent_session_hides_nothing_and_is_not_counted() {
        let t = Instant::now();
        let mut s = alerting(t);
        ring(&mut s, "a", Bell::Silent, t);
        s.apply(event("b", Kind::TurnStarted), t);
        // Not even the work of another one.
        let view = s.view(t);
        assert_eq!((view.session.as_deref(), view.mood), (Some("b"), Mood::Work));
        s.apply(event("b", waiting("Bash", json!(1))), t);
        check_every_stage(&s, t, Mood::Wait);
        let view = s.view(t);
        assert_eq!((view.session.as_deref(), view.text.as_str()), (Some("b"), "sbypass 2: Bash onayı bekliyor"));
    }

    #[test]
    fn an_alert_follows_the_bell_at_once() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.linger(t, BUSY, |_| false);
        s.linger(t + secs(5), None, |_| false);
        let late = t + secs(60);
        let before = s.view(late);
        assert_eq!(before.stage, Stage::Sulk);
        s.bell("a", late);
        check(&s, late, Mood::Wait, Stage::Bubble);
        assert_eq!(s.view(late).alert, before.alert);
        s.bell("a", late);
        check(&s, late, Mood::Wait, Stage::Calm);
        // Told anew, as after a mute, and it still lingers only once.
        s.bell("a", late);
        s.linger(late, BUSY, |_| true);
        assert!(s.view(late).alert > before.alert);
        check_every_stage(&s, late, Mood::Wait);
    }

    #[test]
    fn the_bell_does_not_bring_back_what_was_seen() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.seen("a");
        for _ in 0..3 {
            s.bell("a", t);
            check(&s, t, Mood::Wait, Stage::Calm);
        }
    }

    #[test]
    fn the_end_of_a_mute_leaves_the_bell_alone() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.apply(event("b", waiting("Bash", json!(1))), t);
        ring(&mut s, "a", Bell::Balloon, t);
        ring(&mut s, "b", Bell::Silent, t);
        s.restart_alerts(t + secs(10));
        let view = s.view(t + secs(100));
        assert_eq!((view.session.as_deref(), view.stage), (Some("a"), Stage::Bubble));
        assert!(!view.text.contains("(+"));
    }

    #[test]
    fn the_bell_ends_with_the_session() {
        let t = Instant::now();
        let ends: [fn(&mut State, Instant); 3] = [
            |s, t| s.apply(event("a", Kind::Closed), t),
            |s, _| s.remove("a"),
            |s, t| s.drop_silent(t + SILENCE, |_| false),
        ];
        for end in ends {
            let mut s = State::new();
            s.apply(agy("a", Kind::Working), t);
            ring(&mut s, "a", Bell::Silent, t);
            end(&mut s, t);
            assert!(!s.knows("a"));
            s.apply(event("a", waiting("Bash", json!(1))), t);
            assert_eq!(s.list(t)[0].bell, Bell::All);
            check(&s, t, Mood::Wait, Stage::Bubble);
        }
    }

    #[test]
    fn the_bell_outlives_a_forgotten_turn_while_the_session_lives() {
        let t = Instant::now();
        for bell in [Bell::Balloon, Bell::Silent] {
            let mut s = State::new();
            s.apply(agy("a", Kind::Working), t);
            ring(&mut s, "a", bell, t);
            s.drop_silent(t + SILENCE, |_| true);
            assert!(!s.knows("a") && s.remembers("a") && !s.quiet() && s.list(t).is_empty());
            // Nothing that creates no session uses it up.
            s.apply(agy("a", Kind::Approval { pending: false, idle: true, at: 5 }), t + SILENCE);
            s.apply(agy("a", waiting("Bash", json!(1))), t + SILENCE);
            assert_eq!(s.list(t + SILENCE)[0].bell, bell);
            assert!(s.bells.is_empty());
        }
        // Nothing is kept for one on "all", nor after the end.
        let ends: [fn(&mut State); 2] = [|s| s.remove("a"), |s| s.apply(agy("a", Kind::Closed), Instant::now())];
        for end in ends {
            let mut s = State::new();
            s.apply(agy("a", Kind::Working), t);
            s.apply(agy("b", Kind::Working), t);
            ring(&mut s, "a", Bell::Silent, t);
            s.drop_silent(t + SILENCE, |_| true);
            assert_eq!(s.bells.len(), 1);
            end(&mut s);
            assert!(!s.remembers("a") && s.quiet());
        }
    }

    #[test]
    fn a_silent_session_that_waits_is_still_at_the_top() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("work", Kind::TurnStarted), t);
        s.apply(event("done", done()), t);
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(5));
        ring(&mut s, "a", Bell::Silent, t + secs(5));
        let rows = s.list(t + secs(65));
        let expected = Listed {
            session: "a".into(),
            project: "sbypass 3".into(),
            status: Status::Approval,
            seconds: Some(60),
            bell: Bell::Silent,
        };
        assert_eq!((rows.len(), &rows[0]), (3, &expected));
        assert!(rows[1..].iter().all(|row| row.bell == Bell::All));
    }

    #[test]
    fn an_alert_told_anew_keeps_its_cause() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(1));
        let first = s.view(t + secs(20));
        assert_eq!((first.session.as_deref(), first.cause), (Some("a"), s.cause("a")));
        let newest = s.cause("a").max(s.cause("b"));
        // The bell all the way round, and the end of a mute.
        s.bell("a", t + secs(20));
        assert_eq!(s.view(t + secs(20)).cause, s.cause("b"));
        s.bell("a", t + secs(20));
        s.bell("a", t + secs(20));
        s.restart_alerts(t + secs(21));
        s.seen("b");
        let again = s.view(t + secs(21));
        assert!(again.alert > newest && again.cause == first.cause);
        // Another prompt of the same wait is an alert of its own.
        s.seen("a");
        assert_eq!((s.view(t + secs(21)).cause, s.cause("a")), (0, first.cause));
        s.apply(event("a", waiting("Bash", json!(2))), t + secs(22));
        assert!(s.view(t + secs(22)).cause > newest);
        assert_eq!(s.cause("nobody"), 0);
    }

    #[test]
    fn news_is_what_nobody_has_seen_and_keeps_its_number() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("done", done()), t);
        s.apply(event("work", Kind::TurnStarted), t);
        s.apply(event("seen", done()), t);
        s.seen("seen");
        s.apply(event("silent", waiting("Bash", json!(1))), t);
        ring(&mut s, "silent", Bell::Silent, t);
        s.apply(event("balloon", waiting("Bash", json!(1))), t);
        ring(&mut s, "balloon", Bell::Balloon, t);
        s.apply(event("a", waiting("Bash", json!(1))), t + secs(5));
        let told = |s: &State, now| s.news(now).into_iter().map(|n| (n.listed.session, n.number)).collect::<Vec<_>>();
        let before = told(&s, t + secs(65));
        let sessions: Vec<_> = before.iter().map(|(session, _)| session.as_str()).collect();
        assert_eq!(sessions, ["balloon", "a", "done"]);
        assert_eq!(s.news(t + secs(65))[1].listed.seconds, Some(60));
        // Told anew, or with another prompt, it is the same news. Another wait is not.
        s.restart_alerts(t + secs(70));
        s.apply(event("a", waiting("Bash", json!(2))), t + secs(71));
        s.apply(event("a", tool_done("Bash", json!(1))), t + secs(72));
        assert_eq!(told(&s, t + secs(72)), before);
        assert!(s.news(t + secs(72)).iter().all(|n| n.alert > n.number));
        s.apply(event("a", tool_done("Bash", json!(2))), t + secs(73));
        s.apply(event("a", waiting("Bash", json!(3))), t + secs(74));
        assert_ne!(told(&s, t + secs(74))[1], before[1]);
    }

    #[test]
    fn statuses_are_told_in_lowercase() {
        let all = [Status::Approval, Status::Question, Status::Done, Status::Failed, Status::Working, Status::Idle];
        let told = serde_json::to_string(&all).unwrap();
        assert_eq!(told, r#"["approval","question","done","failed","working","idle"]"#);
    }

    /// Ticks as the engine does, and gives what is shown then.
    fn later(state: &mut State, now: Instant) -> View {
        state.remind(now);
        state.view(now)
    }

    #[test]
    fn a_snoozed_alert_is_hidden_for_three_minutes_whatever_the_patience() {
        for patience in [Patience::Normal, Patience::Hasty, Patience::Calm] {
            let t = Instant::now();
            let mut s = alerting(t);
            s.patience = patience;
            let first = s.view(t + secs(60));
            // As often as one likes.
            for round in 0..3 {
                let t = t + secs(60 + round * 200);
                s.snooze("a", t);
                for passed in [ms(0), secs(60), ms(179_999)] {
                    let view = later(&mut s, t + passed);
                    assert_eq!((view.mood, view.stage, view.alert), (Mood::Wait, Stage::Calm, 0));
                    assert!(view.text.is_empty() && !s.alerting("a") && !s.may_linger());
                }
                let last = later(&mut s, t + secs(180));
                assert_eq!((last.stage, &last.text), (Stage::Bubble, &first.text));
                assert!(last.alert > first.alert && last.cause == first.cause);
                // Told once.
                assert_eq!(later(&mut s, t + secs(181)), last);
            }
        }
    }

    #[test]
    fn after_a_snooze_every_stage_comes_again() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.snooze("a", t + secs(40));
        s.remind(t + secs(220));
        check_every_stage(&s, t + secs(220), Mood::Wait);
    }

    #[test]
    fn only_an_open_and_unseen_alert_can_be_snoozed() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("work", Kind::TurnStarted), t);
        s.apply(event("seen", done()), t);
        s.seen("seen");
        s.apply(event("silent", done()), t);
        ring(&mut s, "silent", Bell::Silent, t);
        for session in ["work", "seen", "silent", "nobody"] {
            s.snooze(session, t);
            assert!(!s.snoozed(session), "{session}");
        }
        assert!(!s.knows("nobody"));
        // One more click does not put it off again.
        s.apply(event("a", waiting("Bash", json!(1))), t);
        s.snooze("a", t);
        s.snooze("a", t + secs(100));
        assert_eq!(later(&mut s, t + secs(180)).stage, Stage::Bubble);
    }

    #[test]
    fn whatever_ends_the_alert_or_takes_its_place_ends_the_snooze() {
        let t = Instant::now();
        let now = t + secs(20);
        for (kind, stage) in [
            (tool_done("Bash", json!(1)), Stage::Calm),
            (Kind::TurnStarted, Stage::Calm),
            (Kind::Working, Stage::Calm),
            (Kind::Interrupted, Stage::Calm),
            (Kind::Closed, Stage::Calm),
            (done(), Stage::Bubble),
            (Kind::Failed, Stage::Bubble),
            (waiting("Write", json!(2)), Stage::Bubble),
            (waiting("Bash", json!(1)), Stage::Bubble),
        ] {
            let mut s = alerting(t);
            s.snooze("a", t + secs(10));
            s.apply(event("a", kind.clone()), now);
            assert!(!s.snoozed("a"));
            let view = later(&mut s, now);
            assert_eq!(view.stage, stage, "{kind:?}");
            // Nothing is left to come of it.
            assert_eq!(later(&mut s, t + secs(191)).alert, view.alert, "{kind:?}");
        }
        let mut s = alerting(t);
        s.snooze("a", t);
        s.seen("a");
        assert!(!s.snoozed("a") && later(&mut s, t + secs(180)).stage == Stage::Calm);
    }

    #[test]
    fn what_says_nothing_new_leaves_the_snooze_alone() {
        let t = Instant::now();
        let mut s = State::new();
        replay(&mut s, t, PRE_QUESTION);
        let session = s.view(t).session.unwrap();
        s.snooze(&session, t);
        replay(&mut s, t + secs(1), PERMISSION_QUESTION);
        assert!(s.snoozed(&session));
        let mut s = State::new();
        s.apply(event("a", done()), t);
        s.snooze("a", t);
        s.apply(event("a", done()), t + secs(1));
        s.apply(event("a", starts("Bash", "1")), t + secs(2));
        assert!(s.snoozed("a"));
    }

    #[test]
    fn a_snoozed_alert_neither_hides_nor_counts() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.apply(event("b", waiting("Bash", json!(1))), t + secs(1));
        s.apply(event("c", done()), t + secs(2));
        assert!(s.view(t + secs(5)).text.ends_with("(+2)"));
        let b = s.cause("b");
        s.snooze("a", t + secs(5));
        let view = later(&mut s, t + secs(11));
        assert_eq!((view.session.as_deref(), view.stage, view.cause), (Some("b"), Stage::Center, b));
        assert!(view.text.ends_with("(+1)"));
        // Back again, it counts, but the one that is further on stays.
        let view = later(&mut s, t + secs(185));
        assert_eq!((view.session.as_deref(), view.stage), (Some("b"), Stage::Sulk));
        assert!(view.text.ends_with("(+2)"));
    }

    #[test]
    fn a_snoozed_alert_is_still_there() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(event("a", done()), t);
        let before = s.news(t);
        s.snooze("a", t);
        assert!(!s.quiet() && s.untold("a"));
        assert_eq!(s.news(t), before);
        s.remind(t + secs(180));
        assert!(!s.quiet() && s.untold("a"));
        assert_eq!(s.news(t)[0].number, before[0].number);
        s.snooze("a", t + secs(180));
        s.seen("a");
        assert!(s.quiet() && !s.untold("a") && s.news(t).is_empty());
    }

    #[test]
    fn a_snooze_stands_still_while_frozen() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.snooze("a", t + secs(10));
        s.freeze(true, t + secs(70));
        assert_eq!(later(&mut s, t + secs(5000)).stage, Stage::Calm);
        s.freeze(false, t + secs(10_000));
        assert_eq!(later(&mut s, t + secs(10_119)).stage, Stage::Calm);
        assert_eq!(later(&mut s, t + secs(10_120)).stage, Stage::Bubble);
        // Begun while frozen, all of it is still to come.
        s.freeze(true, t + secs(11_000));
        s.snooze("a", t + secs(11_100));
        s.freeze(false, t + secs(12_000));
        assert_eq!(later(&mut s, t + secs(12_179)).stage, Stage::Calm);
        assert_eq!(later(&mut s, t + secs(12_180)).stage, Stage::Bubble);
    }

    #[test]
    fn neither_the_end_of_a_mute_nor_the_bell_ends_a_snooze() {
        let t = Instant::now();
        let mut s = alerting(t);
        s.snooze("a", t);
        s.restart_alerts(t + secs(10));
        for _ in 0..3 {
            s.bell("a", t + secs(20));
            assert_eq!(later(&mut s, t + secs(20)).stage, Stage::Calm);
        }
        assert_eq!(later(&mut s, t + secs(179)).stage, Stage::Calm);
        assert_eq!(later(&mut s, t + secs(180)).stage, Stage::Bubble);
        // Over while silent: it is told once it rings again.
        s.snooze("a", t + secs(200));
        ring(&mut s, "a", Bell::Silent, t + secs(200));
        assert_eq!(later(&mut s, t + secs(380)).stage, Stage::Calm);
        ring(&mut s, "a", Bell::All, t + secs(400));
        assert_eq!(later(&mut s, t + secs(400)).stage, Stage::Bubble);
        // With only its balloon it stays one.
        ring(&mut s, "a", Bell::Balloon, t + secs(400));
        s.snooze("a", t + secs(400));
        assert_eq!(later(&mut s, t + secs(580)).stage, Stage::Bubble);
        assert_eq!(later(&mut s, t + secs(700)).stage, Stage::Bubble);
    }

    #[test]
    fn an_alert_that_has_lingered_does_not_do_so_after_a_snooze() {
        let t = Instant::now();
        for lingered in [true, false] {
            let mut s = alerting(t);
            s.linger(t, BUSY.filter(|_| lingered), |_| false);
            s.snooze("a", t);
            s.linger(t + secs(60), BUSY, |_| true); // hidden, it does not begin to
            s.remind(t + secs(180));
            assert_eq!(s.may_linger(), !lingered);
            s.linger(t + secs(180), BUSY, |_| false);
            s.linger(t + secs(190), BUSY, |_| false);
            let stage = if lingered { Stage::Center } else { Stage::Bubble };
            check(&s, t + secs(190), Mood::Wait, stage);
        }
    }

    #[test]
    fn a_flood_of_sessions_only_pushes_itself_out() {
        let t = Instant::now();
        for flood in [Kind::Working, waiting("Bash", json!(1)), done(), Kind::Interrupted] {
            let mut s = State::new();
            s.apply_from(Some(1), event("real", waiting("Bash", json!(1))), t);
            s.apply_from(Some(2), event("idle", Kind::Interrupted), t);
            for n in 0..3 * SESSIONS {
                s.apply_from(Some(3), event(&format!("x{n}"), flood.clone()), t + ms(n as u64));
            }
            assert_eq!(s.sessions.len(), SESSIONS);
            // One that has nothing to say goes before any that waits, whoever that is.
            let waits = matches!(flood, Kind::Waiting { .. });
            assert!(s.alerting("real") && s.knows("idle") != waits, "{flood:?}");
            // A real one that comes later gets in as well.
            s.apply_from(Some(4), event("late", waiting("Write", json!(1))), t + secs(9));
            assert!(s.alerting("late") && s.alerting("real") && s.sessions.len() == SESSIONS, "{flood:?}");
        }
    }

    #[test]
    fn what_the_user_would_miss_goes_last() {
        let t = Instant::now();
        let after = |n| t + ms(n);
        let mut s = State::new();
        for (n, id) in ["seen", "idle", "bell", "work", "end", "wait"].into_iter().enumerate() {
            s.apply(event(id, Kind::Working), after(n as u64));
        }
        for id in ["seen", "end"] {
            s.apply(event(id, done()), after(10));
        }
        s.seen("seen");
        for id in ["idle", "bell"] {
            s.apply(event(id, Kind::Interrupted), after(20));
        }
        s.bell("bell", after(20));
        s.apply(event("wait", waiting("Bash", json!(1))), after(30));
        // All others wait, so they stay.
        for n in s.sessions.len()..SESSIONS {
            s.apply(event(&format!("x{n}"), waiting("Bash", json!(1))), after(40));
        }
        for (n, gone) in ["seen", "idle", "bell", "work", "end"].into_iter().enumerate() {
            assert!(s.knows(gone), "{gone}");
            s.apply(event(&format!("y{n}"), waiting("Bash", json!(1))), after(50 + n as u64));
            assert!(!s.remembers(gone) && s.alerting(&format!("y{n}")), "{gone}");
        }
        // Then the newest of those that wait.
        s.apply(event("z", waiting("Bash", json!(1))), after(60));
        assert!(s.alerting("z") && !s.knows("y4") && s.alerting("y3") && s.alerting("wait"));
        assert_eq!(s.sessions.len(), SESSIONS);
    }

    #[test]
    fn a_session_that_waits_makes_room_for_none_if_it_is_the_only_one_of_its_process() {
        let t = Instant::now();
        let mut s = State::new();
        for n in 0..SESSIONS {
            s.apply_from(Some(n as u32 + 1), event(&format!("x{n}"), waiting("Bash", json!(1))), t);
        }
        s.apply_from(Some(9999), event("late", waiting("Bash", json!(1))), t);
        assert!(!s.knows("late") && s.sessions.len() == SESSIONS);
        // What is known goes on as before.
        s.apply_from(Some(1), event("x0", tool_done("Bash", json!(1))), t);
        assert!(!s.alerting("x0"));
        s.apply_from(Some(9999), event("late", waiting("Bash", json!(1))), t);
        assert!(s.alerting("late") && !s.knows("x0"));
    }

    #[test]
    fn what_a_session_remembers_has_an_end() {
        let t = Instant::now();
        let mut s = State::new();
        s.apply(prompt("a", "is", "web", ""), t);
        for n in 0..3 * HELPERS {
            s.apply(event("a", Kind::AgentStarted { id: n.to_string() }), t + ms(n as u64));
        }
        assert_eq!(s.helpers(t + secs(1)), HELPERS as u32);
        // The last ones are known.
        s.apply(event("a", Kind::AgentStopped { id: (3 * HELPERS - 1).to_string() }), t + secs(1));
        assert_eq!(s.helpers(t + secs(1)), HELPERS as u32 - 1);
        for n in 0..3 * FOLDERS {
            s.apply(prompt("a", "is", &n.to_string(), ""), t);
            s.apply(prompt("b", "is", &n.to_string(), ""), t);
            assert_eq!(names(&s), [format!("{n} 1"), format!("{n} 2")]);
        }
        assert!(s.sessions.values().all(|s| s.numbers.len() <= FOLDERS));
        // However many prompts there are, the oldest is shown and the last answer ends the wait.
        for n in 0..3 * REQUESTS {
            s.apply(event("a", waiting("Bash", json!(n))), t);
        }
        for n in 0..REQUESTS {
            assert!(s.alerting("a"), "{n}");
            s.apply(event("a", tool_done("Bash", json!(n))), t);
        }
        check(&s, t, Mood::Work, Stage::Calm);
    }

    #[test]
    fn forgotten_sessions_have_an_end_too() {
        let t = Instant::now();
        let mut s = State::new();
        let agy = |id: &str| Event { agent: Agent::Agy, ..event(id, Kind::Working) };
        for round in 0..3u32 {
            let now = t + round * 2 * SILENCE;
            for n in 0..SESSIONS {
                s.apply(agy(&format!("{round}.{n}")), now + ms(n as u64));
            }
            if round == 0 {
                s.bell("0.0", now);
            }
            s.drop_silent(now + SILENCE + secs(1), |_| true);
            assert!(s.sessions.is_empty() && s.forgotten.len() == SESSIONS);
        }
        // The user's choice is kept the longest.
        assert!(s.remembers("0.0") && !s.forgot("0.1") && !s.forgot("2.0") && s.forgot("2.1"));
        assert_eq!(s.bells.len(), 1);
    }

    #[test]
    fn the_name_of_a_tool_shows_all_it_has() {
        assert_eq!(tool_label("mcp__x__\u{202e}a\u{61c}b\u{200b}\n\u{1b}c\u{2066}"), "ab c");
        assert_eq!(tool_label(&"ş".repeat(99)), "ş".repeat(40));
        assert_eq!(tool_label("\u{200b}"), "");
    }

    #[test]
    fn one_that_waits_outlasts_what_nobody_would_miss() {
        let t = Instant::now();
        // All conversations of agy run in one process, and every other session has its own.
        for others in [Kind::Interrupted, Kind::Working, done()] {
            let mut s = State::new();
            for id in ["a", "b", "c"] {
                s.apply_from(Some(1), event(id, waiting("Bash", json!(1))), t);
            }
            for n in s.sessions.len()..SESSIONS {
                s.apply_from(Some(n as u32 + 10), event(&format!("x{n}"), others.clone()), t);
            }
            for n in 0..9 {
                s.apply_from(Some(n + 1000), event(&format!("y{n}"), others.clone()), t + ms(1));
                assert!(s.knows(&format!("y{n}")), "{others:?}");
            }
            assert!(["a", "b", "c"].iter().all(|id| s.alerting(id)), "{others:?}");
            assert_eq!(s.sessions.len(), SESSIONS);
        }
        // Not even for a process with a crowd of them, as long as there is one the user has seen.
        let mut s = State::new();
        s.apply_from(Some(2), event("seen", Kind::Interrupted), t);
        for n in 1..SESSIONS {
            s.apply_from(Some(1), event(&format!("x{n}"), waiting("Bash", json!(1))), t);
        }
        s.apply_from(Some(3), event("late", waiting("Bash", json!(1))), t);
        assert!(!s.knows("seen") && s.sessions.values().filter(|s| s.phase.open()).count() == SESSIONS);
    }
}
