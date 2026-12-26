//! Brings the tab of a session forward, not only the window of its terminal. Only on a click or the
//! shortcut, and only if there is no doubt about the tab: otherwise none is touched.
//!
//! Windows Terminal does not say which tab a process runs in. So a helper, this program with
//! `--sekme`, joins the console of the session, gives it a title that nobody else has and looks for the
//! tab that shows it. The old title is back within a moment. That is work for a process of its own,
//! because Ctrl+C and the closing of a console end every process that has joined it. It is never killed,
//! or the title could stay: it ends by itself, and touches nothing once nobody waits for it. Warp tells each of
//! its shells an address for it, which `relay.rs` passes on.

use crate::relay;
use crate::window::{self, Life};
use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{w, BOOL, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, ERROR_SUCCESS, HANDLE, HWND, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
};
use windows::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleTitleW, GetStdHandle, SetConsoleCtrlHandler,
    SetConsoleTitleW, STD_INPUT_HANDLE,
};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, TerminateProcess, WaitForSingleObject,
    CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationSelectionItemPattern, TreeScope_Descendants,
    UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_SelectionItemPatternId, UIA_TabItemControlTypeId,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// What the helper is started with, before the process of the session, its creation time and the process
/// of Windows Terminal.
pub const HELPER_ARG: &str = "--sekme";

/// How long the tab may take to show the new title, and how often to look.
const SHOWN: Duration = Duration::from_millis(300);
const LOOK_AGAIN: Duration = Duration::from_millis(10);
/// The helper does not begin with the title after this, and gives up looking after `WORK` more. Then
/// the title is put back, whatever Windows Terminal is doing.
const PREPARE: Duration = Duration::from_millis(500);
const WORK: Duration = Duration::from_millis(700);
/// The helper ends then, even if the console does not answer.
const LIFETIME: Duration = Duration::from_millis(1500);
/// How long the app waits for it. It may only just be starting then.
const PATIENCE: Duration = Duration::from_millis(1700);
/// Held by the one helper at work, whoever started it.
const ALONE: PCWSTR = w!("Local\\masaustu-yaratigi-sekme");
/// How the title begins that the helper gives. A GUID of `GUID_CHARS` follows.
const TITLE: &str = "yaratik-";
const GUID_CHARS: usize = 36;
/// The longest title a console can have.
const TITLE_LIMIT: usize = 32 * 1024;

const WINDOWS_TERMINAL: &str = "WindowsTerminal.exe";
const WINDOWS_TERMINAL_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
const WARP: &str = "warp.exe";
/// Terminals with tabs that cannot be chosen from outside. Not the editors: their window is that of the
/// project, which is answer enough.
const TABBED: [&str; 3] = ["wezterm-gui.exe", "Tabby.exe", "Hyper.exe"];

const PANE_VARIABLE: &str = "WARP_FOCUS_URL";
const PANE_START: &str = "warp://session/";

/// Where Warp shows a session. Only an address of exactly this form, so opening one can do nothing but
/// bring a pane of Warp forward. Never written anywhere, not even by a panic.
#[derive(Clone, PartialEq, Eq)]
pub struct Pane(String);

impl std::fmt::Debug for Pane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pane")
    }
}

impl Pane {
    pub fn parse(text: &str) -> Option<Self> {
        let id = text.strip_prefix(PANE_START)?;
        let valid = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        valid.then(|| Self(text.to_owned()))
    }

    /// That of the shell this process was started from. It may have come through another terminal.
    pub fn inherited() -> Option<Self> {
        Self::parse(std::env::var_os(PANE_VARIABLE)?.to_str()?)
    }

    pub fn address(&self) -> &str {
        &self.0
    }
}

/// The session whose tab is wanted.
pub struct Goal {
    pub session: String,
    pub pid: u32,
    /// Creation time of the process, if known.
    pub created: Option<u64>,
    pub pane: Option<Pane>,
}

/// What to do about the tab.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// The helper looks for it.
    Helper,
    /// Warp is asked for the pane.
    Pane,
    /// The user has to.
    Look,
    /// There are no tabs.
    None,
}

/// `owner`: the process of the session's window, and `exe` its program. `above`: the processes that the
/// session was started by, as far as that is certain. An address of Warp alone means nothing: a terminal
/// opened from Warp hands it down too.
fn route(owner: u32, exe: &str, above: &[(u32, String)], pane: bool) -> Route {
    let is = |name: &str| exe.eq_ignore_ascii_case(name);
    let certain = above.iter().any(|(pid, name)| *pid == owner && is(name));
    if is(WINDOWS_TERMINAL) && certain {
        Route::Helper
    } else if is(WARP) && certain && pane {
        Route::Pane
    } else if is(WINDOWS_TERMINAL) || is(WARP) || TABBED.into_iter().any(is) {
        Route::Look
    } else {
        Route::None
    }
}

/// Numbers the windows brought forward, so that a late helper does not undo a newer choice.
static TURN: AtomicU64 = AtomicU64::new(0);

/// To be taken when the user chooses, in that order.
pub fn turn() -> u64 {
    TURN.fetch_add(1, SeqCst) + 1
}

/// Whether nothing was chosen since.
pub fn latest(turn: u64) -> bool {
    TURN.load(SeqCst) == turn
}

/// How it went with the tab.
#[derive(Debug, PartialEq, Eq)]
pub struct Brought {
    /// The user still has to look for it.
    pub look: bool,
    /// The window it is in, if that is certain now.
    pub window: Option<isize>,
}

/// Brings the window of a session forward and its tab with it. `None` if the user has chosen something
/// else meanwhile. Can take more than a second, but the window only waits for that if it is not the only one
/// of Windows Terminal that can be seen: then it is not certain before which one it is.
pub fn bring(window: isize, goal: &Goal, turn: u64) -> Option<Brought> {
    let owner = window::owner(window);
    let exe = window::exe(owner).unwrap_or_default();
    // A window left over from before can be hidden.
    let certain = !exe.eq_ignore_ascii_case(WINDOWS_TERMINAL) || window::windows_of(owner) == [window];
    if certain {
        window::focus(window);
    }
    let created = goal.created.filter(|time| window::life(goal.pid) == Life::Running(*time));
    let above = created.map(|_| relay::ancestry(goal.pid)).unwrap_or_default();
    let (look, found) = match (route(owner, &exe, &above, goal.pane.is_some()), created, &goal.pane) {
        (Route::Helper, Some(created), _) => {
            let found = ask_helper(Job { pid: goal.pid, created, terminal: owner }, turn);
            (found.is_none(), found)
        }
        // After the window, as Warp may know better which one it is.
        (Route::Pane, _, Some(pane)) => (latest(turn) && !open(pane), None),
        (Route::None, ..) => (false, None),
        _ => (true, None),
    };
    if !latest(turn) {
        return None;
    }
    if let Some(next) = still_to_focus(certain, window, found) {
        window::focus(next);
    }
    Some(Brought { look, window: found })
}

/// The window to bring forward after the search for the tab. If the guess was `certain`, that one has
/// come forward already, but the tab may have turned up in another one all the same.
fn still_to_focus(certain: bool, guess: isize, found: Option<isize>) -> Option<isize> {
    let window = found.unwrap_or(guess);
    (!certain || window != guess).then_some(window)
}

/// Opens the address. Only for one from a session that runs in Warp.
fn open(pane: &Pane) -> bool {
    let address = HSTRING::from(pane.address());
    let mut what = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The thread ends right after, and nobody wants to hear of a failure.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(address.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the size is right, and the terminated strings outlive the call. COM is only left if it was
    // entered.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let opened = ShellExecuteExW(&mut what).is_ok();
        if com.is_ok() {
            CoUninitialize();
        }
        opened
    }
}

/// The window whose tab is the right one now. Does not wait on once something else was chosen.
fn ask_helper(job: Job, turn: u64) -> Option<isize> {
    if !latest(turn) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let mut helper = Command::new(&exe)
        .args(job.args())
        .current_dir(exe.parent()?)
        .stdin(Stdio::piped()) // closed as soon as nobody waits any more, see `awaited`
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .ok()?;
    // A crash has a code too, but that is no window of the terminal.
    let window = answer(&mut helper, PATIENCE, || latest(turn))? as isize;
    (window != 0 && window::owner(window) == job.terminal).then_some(window)
}

/// The code the helper ends with, if it does in time and for as long as it is `wanted`. Otherwise it goes
/// on, as it may have to put a title back.
fn answer(helper: &mut Child, time: Duration, wanted: impl Fn() -> bool) -> Option<i32> {
    let start = Instant::now();
    loop {
        match helper.try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) if wanted() && start.elapsed() < time => std::thread::sleep(LOOK_AGAIN / 2),
            _ => return None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Job {
    pid: u32,
    created: u64,
    terminal: u32,
}

impl Job {
    fn args(self) -> [String; 4] {
        [HELPER_ARG.into(), self.pid.to_string(), self.created.to_string(), self.terminal.to_string()]
    }

    /// `args`: those after `HELPER_ARG`. Exactly the three, or nothing is done.
    fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Self> {
        let mut args = args.into_iter();
        let mut number = || digits(&args.next()?);
        let job = Self {
            pid: number()?.try_into().ok()?,
            created: number()?,
            terminal: number()?.try_into().ok()?,
        };
        (args.next().is_none() && job.pid != 0 && job.created != 0 && job.terminal != 0).then_some(job)
    }
}

fn digits(text: &OsStr) -> Option<u64> {
    let text = text.to_str()?;
    text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok())?
}

/// The helper. Ends with the handle of the window whose tab is the right one now, or 0. Says nothing.
pub fn help(args: impl IntoIterator<Item = OsString>) -> ! {
    let start = Instant::now();
    // SAFETY: no preconditions. Asked before joining a console, which can change it.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.map_or(0, |handle| handle.0 as isize);
    // It would print into the console of the session.
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::spawn(|| {
        std::thread::sleep(LIFETIME);
        end(0);
    });
    let window = Job::parse(args).and_then(|job| find_tab(job, start, move || awaited(input)));
    // A handle has 32 bits that count.
    end(window.unwrap_or(0) as u32)
}

/// Without the farewells of `exit`, which could wait for a thread that hangs.
fn end(code: u32) -> ! {
    // SAFETY: only ends this very process.
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), code);
    }
    std::process::exit(0)
}

/// Whether the app still waits for the answer: it holds the other end of our input, and never writes.
fn awaited(input: isize) -> bool {
    // SAFETY: only asks. Anything but an open pipe gives an error.
    unsafe { PeekNamedPipe(HANDLE(input as *mut c_void), None, 0, None, None, None) }.is_ok()
}

/// Waits until no other helper is at work. Then this one is, until it ends: the handle stays open.
/// Whoever waits for its end can be sure that nothing of it comes later.
fn alone(time: Duration) -> bool {
    // SAFETY: the name is a terminated constant, and the handle is valid.
    unsafe {
        CreateMutexW(None, false, ALONE).is_ok_and(|mutex| {
            matches!(WaitForSingleObject(mutex, time.as_millis() as u32), WAIT_OBJECT_0 | WAIT_ABANDONED)
        })
    }
}

fn find_tab(job: Job, start: Instant, wanted: impl Fn() -> bool + Send + 'static) -> Option<isize> {
    // SAFETY: the handle is never used. While it is open, and that is as long as the helper runs, the id
    // cannot go to another process.
    let _same = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, job.pid) }.ok()?;
    if window::life(job.pid) != Life::Running(job.created) {
        return None;
    }
    let above = relay::ancestry(job.pid);
    if route(job.terminal, WINDOWS_TERMINAL, &above, false) != Route::Helper {
        return None;
    }
    if !wanted() || !alone(PREPARE.saturating_sub(start.elapsed())) {
        return None;
    }
    join(job.pid)?;
    if start.elapsed() > PREPARE {
        return None;
    }
    let title = Arc::new(Title::new(Joined, format!("{TITLE}{:?}", GUID::new().ok()?)));
    within(WORK, &title, move |title| {
        choose(&Terminal::open(job.terminal)?, title, &wanted)
    })
}

/// Joins the console of that process. Ctrl+C in there no longer ends us, or the title would stay.
fn join(pid: u32) -> Option<()> {
    unsafe extern "system" fn ignore(_: u32) -> BOOL {
        true.into()
    }
    // SAFETY: the handler lives as long as the program. Joining a console forgets the handlers from
    // before, so it is set afterwards.
    unsafe {
        let _ = FreeConsole(); // there may be none
        AttachConsole(pid).ok()?;
        SetConsoleCtrlHandler(Some(ignore), true).ok()
    }
}

trait Console {
    fn title(&self) -> Option<String>;
    fn set_title(&self, title: &str) -> bool;
}

/// The console this process has joined.
struct Joined;

impl Console for Joined {
    fn title(&self) -> Option<String> {
        let mut text = vec![0; TITLE_LIMIT];
        // SAFETY: the buffer is valid. An empty title is told from a failure only by the error.
        let (length, error) = unsafe {
            SetLastError(ERROR_SUCCESS);
            (GetConsoleTitleW(&mut text) as usize, GetLastError())
        };
        let whole = if length == 0 { error == ERROR_SUCCESS } else { length + 1 < text.len() };
        let end = text.iter().position(|c| *c == 0)?;
        whole.then(|| String::from_utf16(&text[..end]).ok())?
    }

    fn set_title(&self, title: &str) -> bool {
        // SAFETY: the string is terminated and outlives the call.
        unsafe { SetConsoleTitleW(&HSTRING::from(title)) }.is_ok()
    }
}

/// What to put back for that title. One of ours was left behind by a helper that Windows ended: no other
/// is at work, see `alone`. Then the terminal shows its own again.
fn worth_keeping(title: String) -> String {
    let id = title.strip_prefix(TITLE).filter(|id| id.len() == GUID_CHARS);
    let ours = id.is_some_and(|id| id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()));
    if ours { String::new() } else { title }
}

enum Old {
    Untouched,
    Replaced(String),
    Over,
}

/// A title of our own for a while. Whoever is first puts the old one back, and from then on nothing
/// changes any more.
struct Title<C> {
    console: C,
    name: String,
    old: Mutex<Old>,
}

impl<C: Console> Title<C> {
    fn new(console: C, name: String) -> Self {
        Self { console, name, old: Mutex::new(Old::Untouched) }
    }

    /// Clears a title that a helper left behind. Any other one stays. Nothing changes after that.
    fn clean(&self) {
        let mut state = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, Old::Untouched) {
            return;
        }
        *state = Old::Over;
        if self.console.title().is_some_and(|title| !title.is_empty() && worth_keeping(title).is_empty()) {
            self.console.set_title("");
        }
    }

    /// `false` if it could not be, or must not be any more.
    fn replace(&self) -> bool {
        let mut state = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, Old::Untouched) {
            return false;
        }
        let Some(old) = self.console.title() else { return false };
        *state = Old::Replaced(worth_keeping(old));
        self.console.set_title(&self.name)
    }

    /// Replaces the title that the session has set meanwhile. `false` if it has not.
    fn replace_again(&self) -> bool {
        let mut state = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        let Old::Replaced(old) = &mut *state else { return false };
        let Some(newer) = self.console.title().filter(|title| *title != self.name) else {
            return false;
        };
        *old = newer;
        self.console.set_title(&self.name);
        true
    }

    /// Leaves a title alone that the session has set meanwhile. `true` for the one call that ends it.
    fn restore(&self) -> bool {
        let mut state = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        let Old::Replaced(old) = std::mem::replace(&mut *state, Old::Over) else { return false };
        if self.console.title().as_ref() == Some(&self.name) {
            self.console.set_title(&old);
        }
        true
    }
}

/// The answer of `work`, if it comes in time. The title is back then in any case, also if `work` panics
/// or hangs.
fn within<C: Console + Send + Sync + 'static>(
    time: Duration,
    title: &Arc<Title<C>>,
    work: impl FnOnce(&Title<C>) -> Option<isize> + Send + 'static,
) -> Option<isize> {
    let (answer, answered) = mpsc::channel();
    let own = title.clone();
    std::thread::spawn(move || {
        let _ = answer.send(work(&own));
    });
    let found = answered.recv_timeout(time);
    title.restore();
    found.ok().flatten()
}

/// The tabs of one terminal.
trait Tabs {
    type Tab;
    /// How many windows there are, hidden ones too.
    fn windows(&self) -> usize;
    /// Every tab of every window that can be seen, with its name. `None` if one of them would not say.
    fn list(&self) -> Option<Vec<(String, Self::Tab)>>;
    /// The window of that tab.
    fn window(&self, tab: &Self::Tab) -> isize;
    fn select(&self, tab: &Self::Tab) -> bool;
}

/// Selects the tab that shows the title. The window it is in, or `None` if that is not certain or not
/// `wanted` any more.
fn choose<T: Tabs>(tabs: &T, title: &Title<impl Console>, wanted: &impl Fn() -> bool) -> Option<isize> {
    // Asked before the title changes: a terminal that hangs leaves it alone.
    if let ([(_, only)], 1) = (tabs.list()?.as_slice(), tabs.windows()) {
        if wanted() {
            title.clean();
        }
        return Some(tabs.window(only));
    }
    let tab = if wanted() && title.replace() { shown(tabs, title, wanted) } else { None };
    let in_time = title.restore();
    let tab = tab.filter(|_| in_time && wanted())?;
    tabs.select(&tab).then(|| tabs.window(&tab))
}

/// Waits for the one tab with the title. A session at work changes its own again and again, so that may
/// hide ours once.
fn shown<T: Tabs>(tabs: &T, title: &Title<impl Console>, wanted: &impl Fn() -> bool) -> Option<T::Tab> {
    let start = Instant::now();
    let mut again = false;
    loop {
        let mut same = tabs.list()?.into_iter().filter(|(shown, _)| *shown == title.name);
        match (same.next(), same.next()) {
            (Some((_, tab)), None) => return Some(tab),
            (Some(_), Some(_)) => return None,
            (None, _) if start.elapsed() >= SHOWN || !wanted() => return None,
            (None, _) => {
                again = again || title.replace_again();
                std::thread::sleep(LOOK_AGAIN);
            }
        }
    }
}

/// Windows Terminal, as screen readers see it.
struct Terminal {
    /// Those that can be seen.
    windows: Vec<(isize, IUIAutomationElement)>,
    count: usize,
    tab: IUIAutomationCondition,
    with_name: IUIAutomationCacheRequest,
}

impl Terminal {
    fn open(pid: u32) -> Option<Self> {
        let windows = window::windows_of(pid);
        let count = window::count_windows(pid, WINDOWS_TERMINAL_CLASS)?;
        // SAFETY: COM stays entered on this thread, which ends with the helper. A closed window gives an
        // error.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let reader: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let kind = UIA_TabItemControlTypeId.0.into();
            let tab = reader.CreatePropertyCondition(UIA_ControlTypePropertyId, &kind).ok()?;
            let with_name = reader.CreateCacheRequest().ok()?;
            with_name.AddProperty(UIA_NamePropertyId).ok()?;
            let element = |window: isize| Some((window, reader.ElementFromHandle(HWND(window as *mut c_void)).ok()?));
            let windows = windows.into_iter().map(element).collect::<Option<_>>()?;
            Some(Self { windows, count, tab, with_name })
        }
    }
}

impl Tabs for Terminal {
    type Tab = (isize, IUIAutomationElement);

    fn windows(&self) -> usize {
        self.count
    }

    fn list(&self) -> Option<Vec<(String, Self::Tab)>> {
        let mut list = Vec::new();
        for (window, element) in &self.windows {
            // SAFETY: the interfaces belong to this thread's apartment; what is gone gives an error.
            unsafe {
                let tabs = element.FindAllBuildCache(TreeScope_Descendants, &self.tab, &self.with_name).ok()?;
                for index in 0..tabs.Length().ok()? {
                    let tab = tabs.GetElement(index).ok()?;
                    list.push((tab.CachedName().ok()?.to_string(), (*window, tab)));
                }
            }
        }
        Some(list)
    }

    fn window(&self, tab: &Self::Tab) -> isize {
        tab.0
    }

    fn select(&self, tab: &Self::Tab) -> bool {
        // SAFETY: like above.
        unsafe {
            let item = tab.1.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId);
            item.is_ok_and(|item| item.Select().is_ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn only_the_address_of_a_pane_is_accepted() {
        let valid = format!("{PANE_START}{ID}");
        assert_eq!(Pane::parse(&valid).unwrap().address(), valid);
        for wrong in [
            String::new(),
            PANE_START.into(),
            ID.into(),
            format!(" {valid}"),
            format!("{valid} "),
            format!("{valid}\n"),
            format!("{valid}0"),
            format!("{valid}?a=b"),
            format!("{valid}\" --x"),
            valid[..valid.len() - 1].into(),
            valid.replace('a', "A"),
            valid.replace('a', "g"),
            valid.replace("0123", "../."),
            valid.replace("ab", "ş"), // as many bytes
            valid.replace("warp:", "WARP:"),
            valid.replace("warp:", "file:"),
            valid.replace("session", "action"),
            format!("https://example.com/{valid}"),
        ] {
            assert_eq!(Pane::parse(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_address_is_not_told_by_accident() {
        let pane = Pane::parse(&format!("{PANE_START}{ID}"));
        assert_eq!(format!("{pane:?}"), "Some(Pane)");
    }

    fn above(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter().map(|(pid, exe)| (*pid, (*exe).to_owned())).collect()
    }

    #[test]
    fn the_terminal_is_the_one_that_owns_the_window_and_started_the_session() {
        let windows = above(&[(3, "powershell.exe"), (2, "WindowsTerminal.exe")]);
        assert_eq!(route(2, "windowsterminal.EXE", &windows, false), Route::Helper);
        // An address of Warp came through it from before.
        assert_eq!(route(2, WINDOWS_TERMINAL, &windows, true), Route::Helper);
        let warp = above(&[(4, "pwsh.exe"), (3, "warp.exe"), (2, "warp.exe")]);
        assert_eq!(route(2, "Warp.exe", &warp, true), Route::Pane);
        assert_eq!(route(2, WARP, &warp, false), Route::Look);
        // Another terminal opened from Warp.
        let nested = above(&[(5, "cmd.exe"), (4, WINDOWS_TERMINAL), (3, "pwsh.exe"), (2, WARP)]);
        assert_eq!(route(4, WINDOWS_TERMINAL, &nested, true), Route::Helper);
        let tabby = above(&[(5, "cmd.exe"), (4, "Tabby.exe"), (2, WARP)]);
        assert_eq!(route(4, "Tabby.exe", &tabby, true), Route::Look);
    }

    #[test]
    fn a_terminal_that_did_not_certainly_start_the_session_is_not_steered() {
        for list in [above(&[]), above(&[(3, WINDOWS_TERMINAL), (4, WARP)]), above(&[(2, "x.exe")])] {
            assert_eq!(route(2, WINDOWS_TERMINAL, &list, true), Route::Look);
            assert_eq!(route(2, WARP, &list, true), Route::Look);
        }
    }

    #[test]
    fn without_tabs_and_in_an_editor_there_is_nothing_to_look_for() {
        for exe in ["claude.exe", "conhost.exe", "cmd.exe", "Code.exe", "Code - Insiders.exe", "Cursor.exe", ""] {
            assert_eq!(route(2, exe, &above(&[(3, "cmd.exe"), (2, exe)]), true), Route::None, "{exe}");
        }
    }

    fn parse(args: &[&str]) -> Option<Job> {
        Job::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn the_helper_understands_what_it_is_told_and_nothing_else() {
        let job = Job { pid: 7, created: u64::MAX, terminal: u32::MAX };
        let args = job.args();
        assert_eq!(args[0], HELPER_ARG);
        assert_eq!(parse(&[&args[1], &args[2], &args[3]]), Some(job));
        let junk: [&[&str]; 13] = [
            &[], &["7"], &["7", "8"], &["7", "8", "9", "10"], &["7", "8", ""], &["a", "b", "c"],
            &["0", "8", "9"], &["7", "0", "9"], &["7", "8", "0"], &["+7", "8", "9"], &["-7", "8", "9"],
            &["4294967296", "8", "9"], &["7", "18446744073709551616", "9"],
        ];
        for args in junk {
            assert_eq!(parse(args), None, "{args:?}");
        }
    }

    #[test]
    fn a_job_that_is_not_true_touches_nothing() {
        let pid = std::process::id();
        let Life::Running(created) = window::life(pid) else { panic!() };
        let start = Instant::now();
        // Another process with that id, one that is gone, and a terminal that did not start this one.
        for job in [
            Job { pid, created: created + 1, terminal: 4 },
            Job { pid: u32::MAX - 3, created, terminal: 4 },
            Job { pid, created, terminal: 4 },
            Job { pid, created, terminal: pid },
        ] {
            assert_eq!(find_tab(job, start, || true), None, "{job:?}");
        }
    }

    /// A console whose titles are shown by its tab, and what was done to it.
    #[derive(Clone, Default)]
    struct Fake {
        titles: Arc<Mutex<Vec<String>>>,
        /// It does not say its title.
        mute: bool,
        /// It says it took a title and did not.
        deaf: bool,
    }

    impl Fake {
        fn new(title: &str) -> Self {
            Self { titles: Arc::new(Mutex::new(vec![title.into()])), ..Self::default() }
        }
        fn now(&self) -> String {
            self.titles.lock().unwrap().last().unwrap().clone()
        }
        fn changes(&self) -> usize {
            self.titles.lock().unwrap().len() - 1
        }
    }

    impl Console for Fake {
        fn title(&self) -> Option<String> {
            (!self.mute).then(|| self.now())
        }
        fn set_title(&self, title: &str) -> bool {
            if !self.deaf {
                self.titles.lock().unwrap().push(title.into());
            }
            true
        }
    }

    fn title(console: &Fake) -> Arc<Title<Fake>> {
        Arc::new(Title::new(console.clone(), format!("{TITLE}1")))
    }

    /// Tabs as (window, name); `None` shows the title of the console.
    struct Bar {
        console: Fake,
        tabs: Vec<(isize, Option<&'static str>)>,
        windows: usize,
        selected: RefCell<Vec<usize>>,
        /// The title when a tab was selected.
        then: RefCell<String>,
    }

    impl Bar {
        fn new(console: &Fake, windows: usize, tabs: &[(isize, Option<&'static str>)]) -> Self {
            let (console, tabs) = (console.clone(), tabs.to_vec());
            Self { console, tabs, windows, selected: RefCell::default(), then: RefCell::default() }
        }
    }

    impl Tabs for Bar {
        type Tab = usize;
        fn windows(&self) -> usize {
            self.windows
        }
        fn list(&self) -> Option<Vec<(String, usize)>> {
            let name = |name: Option<&str>| name.map_or_else(|| self.console.now(), str::to_owned);
            Some(self.tabs.iter().enumerate().map(|(i, tab)| (name(tab.1), i)).collect())
        }
        fn window(&self, tab: &usize) -> isize {
            self.tabs[*tab].0
        }
        fn select(&self, tab: &usize) -> bool {
            self.selected.borrow_mut().push(*tab);
            *self.then.borrow_mut() = self.console.now();
            true
        }
    }

    #[test]
    fn the_one_tab_with_the_title_is_selected_and_the_title_is_back_by_then() {
        let console = Fake::new("same");
        let bar = Bar::new(&console, 2, &[(10, Some("same")), (20, Some("same")), (20, None)]);
        assert_eq!(choose(&bar, &title(&console), &|| true), Some(20));
        assert_eq!(*bar.selected.borrow(), [2]);
        assert_eq!((bar.then.borrow().as_str(), console.changes()), ("same", 2));
    }

    #[test]
    fn no_tab_and_several_tabs_select_nothing() {
        // The name is only part of the title of the last.
        let part = "yaratik-1 - cmd";
        let none = [(10, Some("a")), (10, Some("")), (10, Some(part))];
        let many = [(10, None), (20, None), (20, Some("a"))];
        for (windows, tabs) in [(1, none), (2, many)] {
            let console = Fake::new("same");
            let bar = Bar::new(&console, windows, &tabs);
            assert_eq!(choose(&bar, &title(&console), &|| true), None);
            assert!(bar.selected.borrow().is_empty());
            assert_eq!((console.now().as_str(), console.changes()), ("same", 2));
        }
    }

    #[test]
    fn the_only_tab_needs_no_title() {
        let console = Fake::new("same");
        let bar = Bar::new(&console, 1, &[(10, Some("x"))]);
        assert_eq!(choose(&bar, &title(&console), &|| true), Some(10));
        assert!(bar.selected.borrow().is_empty());
        assert_eq!(console.changes(), 0);
        // The other window or its tabs are hidden, and the session may be in there.
        assert_eq!(choose(&Bar::new(&console, 2, &[(10, Some("x"))]), &title(&console), &|| true), None);
        assert_eq!(console.now(), "same");
    }

    #[test]
    fn a_title_left_behind_is_cleared_in_the_only_tab_too() {
        let left = format!("{TITLE}{:?}", GUID::from_u128(0xab));
        for (old, wanted, now) in [(&left, true, ""), (&left, false, &left), (&"yaratik-2".into(), true, "yaratik-2")] {
            let console = Fake::new(old);
            let bar = Bar::new(&console, 1, &[(10, None)]);
            assert_eq!(choose(&bar, &title(&console), &|| wanted), Some(10));
            assert_eq!(console.now(), now);
            assert_eq!(console.changes(), usize::from(old != now));
        }
        // Too late: whoever waited has given up.
        let console = Fake::new(&left);
        let title = title(&console);
        assert!(title.replace() && title.restore());
        console.set_title(&left);
        title.clean();
        assert_eq!(console.now(), left);
    }

    #[test]
    fn the_window_with_the_tab_comes_forward_in_any_case() {
        assert_eq!(still_to_focus(true, 10, None), None); // it is in front already
        assert_eq!(still_to_focus(true, 10, Some(10)), None);
        assert_eq!(still_to_focus(true, 10, Some(20)), Some(20));
        assert_eq!(still_to_focus(false, 10, Some(20)), Some(20));
        assert_eq!(still_to_focus(false, 10, Some(10)), Some(10));
        assert_eq!(still_to_focus(false, 10, None), Some(10));
    }

    #[test]
    fn a_title_that_cannot_be_put_back_is_not_replaced() {
        let console = Fake { mute: true, ..Fake::new("a") };
        let title = title(&console);
        assert!(!title.replace());
        assert!(!title.restore());
        assert_eq!(console.changes(), 0);
    }

    #[test]
    fn a_title_left_behind_is_replaced_for_good() {
        let left = format!("{TITLE}{:?}", GUID::from_u128(0xab));
        assert_eq!(left.len(), TITLE.len() + GUID_CHARS);
        let kept = [format!("{left}0"), format!("a{left}"), left.replace("AB", "XY"), "yaratik-2".into()];
        for (old, back) in std::iter::once((left, String::new())).chain(kept.map(|title| (title.clone(), title))) {
            let console = Fake::new(&old);
            let title = title(&console);
            assert!(title.replace() && title.restore());
            assert_eq!(console.now(), back);
        }
    }

    #[test]
    fn a_title_that_hides_ours_is_replaced_once() {
        let console = Fake::new("old");
        // Sets a new title of its own each time before the tabs are read, `0` times more.
        struct Busy(Bar, std::cell::Cell<u32>);
        impl Tabs for Busy {
            type Tab = usize;
            fn windows(&self) -> usize {
                1
            }
            fn list(&self) -> Option<Vec<(String, usize)>> {
                if self.0.console.now().starts_with(TITLE) && self.1.get() > 0 {
                    self.1.set(self.1.get() - 1);
                    self.0.console.set_title(&format!("busy {}", self.1.get()));
                }
                self.0.list()
            }
            fn window(&self, tab: &usize) -> isize {
                self.0.window(tab)
            }
            fn select(&self, tab: &usize) -> bool {
                self.0.select(tab)
            }
        }
        let busy = |times: u32| Busy(Bar::new(&console, 1, &[(10, Some("a")), (10, None)]), times.into());
        assert_eq!(choose(&busy(1), &title(&console), &|| true), Some(10));
        assert_eq!(console.now(), "busy 0");
        assert_eq!(choose(&busy(3), &title(&console), &|| true), None);
        assert_eq!(console.now(), "busy 1");
        // Not before it was replaced at all, nor after it is back.
        let title = title(&console);
        assert!(!title.replace_again());
        assert!(title.replace() && !title.replace_again() && title.restore());
        assert!(!title.replace_again());
        assert_eq!(console.now(), "busy 1");
    }

    #[test]
    fn nothing_is_touched_once_nobody_waits() {
        let console = Fake::new("old");
        let bar = Bar::new(&console, 1, &[(10, Some("a")), (10, None)]);
        assert_eq!(choose(&bar, &title(&console), &|| false), None);
        assert_eq!(console.changes(), 0);
        // Given up while the title is shown: it comes back, and no tab is selected.
        assert_eq!(choose(&bar, &title(&console), &|| console.changes() == 0), None);
        assert_eq!((console.now().as_str(), console.changes()), ("old", 2));
        let hidden = Bar::new(&console, 1, &[(10, Some("a")), (10, Some("b"))]);
        let start = Instant::now();
        assert_eq!(choose(&hidden, &title(&console), &|| console.changes() == 2), None);
        assert!(start.elapsed() < SHOWN);
        assert_eq!((console.now().as_str(), console.changes()), ("old", 4));
        assert!(bar.selected.borrow().is_empty());
    }

    #[test]
    fn the_helper_hears_that_nobody_waits_any_more() {
        let (input, app) = std::io::pipe().unwrap();
        let handle = std::os::windows::io::AsRawHandle::as_raw_handle(&input) as isize;
        assert!(awaited(handle));
        drop(app);
        assert!(!awaited(handle));
        // Started by hand it has no such input.
        assert!(!awaited(0));
    }

    #[test]
    fn a_slow_helper_is_left_alone_and_not_waited_for() {
        // Ends once its input is closed.
        let start = || {
            let mut slow = Command::new("cmd");
            slow.args(["/d", "/c", "set /p x= & exit 7"]).stdin(Stdio::piped()).stdout(Stdio::null());
            slow.creation_flags(CREATE_NO_WINDOW.0).spawn().unwrap()
        };
        let long = Duration::from_secs(60);
        for (time, wanted) in [(Duration::from_millis(50), true), (long, false)] {
            let mut helper = start();
            let began = Instant::now();
            assert_eq!(answer(&mut helper, time, || wanted), None);
            assert!(began.elapsed() < Duration::from_secs(5));
            assert!(helper.try_wait().unwrap().is_none(), "it still runs");
            drop(helper.stdin.take());
            assert_eq!(answer(&mut helper, long, || true), Some(7));
        }
    }

    #[test]
    fn only_one_helper_is_at_work() {
        // Whoever has the mutex keeps it until its thread ends.
        let (tell, told) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let first = std::thread::spawn(move || {
            tell.send(alone(Duration::from_secs(5))).unwrap();
            let _ = released.recv();
        });
        assert!(told.recv().unwrap());
        assert!(!alone(Duration::ZERO));
        drop(release);
        first.join().unwrap();
        assert!(alone(Duration::from_secs(5)));
    }

    #[test]
    fn an_empty_title_comes_back_too() {
        let console = Fake::new("");
        let title = title(&console);
        assert!(title.replace());
        assert_eq!(console.now(), "yaratik-1");
        assert!(title.restore());
        assert_eq!(console.now(), "");
    }

    #[test]
    fn a_title_set_by_the_session_meanwhile_stays() {
        let console = Fake::new("old");
        let title = title(&console);
        assert!(title.replace());
        console.set_title("new");
        assert!(title.restore());
        assert_eq!((console.now().as_str(), console.changes()), ("new", 2));
    }

    #[test]
    fn the_title_is_replaced_and_put_back_once() {
        let console = Fake::new("old");
        let title = title(&console);
        assert!(title.replace() && !title.replace());
        assert!(title.restore() && !title.restore());
        assert!(!title.replace());
        assert_eq!((console.now().as_str(), console.changes()), ("old", 2));
        // Given up before it began.
        let late = self::title(&console);
        assert!(!late.restore() && !late.replace());
        assert_eq!(console.changes(), 2);
        // A title that was never taken leaves nothing to put back.
        let console = Fake { deaf: true, ..Fake::new("old") };
        let title = self::title(&console);
        assert!(title.replace() && title.restore());
        assert_eq!(console.changes(), 0);
    }

    #[test]
    fn the_title_is_back_however_the_search_ends() {
        let time = Duration::from_millis(100);
        let console = Fake::new("old");
        assert_eq!(within(time, &title(&console), |_| Some(7)), Some(7));
        assert_eq!(console.changes(), 0);
        let panics = within(time, &title(&console), |title| {
            assert!(title.replace());
            std::panic::resume_unwind(Box::new(()))
        });
        assert_eq!((panics, console.now().as_str(), console.changes()), (None, "old", 2));
        let (release, hung) = mpsc::channel::<()>();
        let (tell, told) = mpsc::channel();
        let hangs = within(time, &title(&console), move |title| {
            assert!(title.replace());
            let _ = hung.recv();
            // What comes too late changes nothing, and must not select a tab.
            let _ = tell.send(title.restore() || title.replace());
            Some(7)
        });
        assert_eq!((hangs, console.now().as_str(), console.changes()), (None, "old", 4));
        drop(release);
        assert!(!told.recv().unwrap());
        assert_eq!(console.changes(), 4);
    }

    #[test]
    fn a_newer_choice_ends_an_older_one() {
        let first = turn();
        assert!(latest(first));
        let second = turn();
        assert!(!latest(first) && latest(second));
        assert_eq!(ask_helper(Job { pid: 1, created: 1, terminal: 1 }, first), None);
    }
}
