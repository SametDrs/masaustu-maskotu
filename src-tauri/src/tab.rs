//! Brings the tab of a session forward, not only the window of its terminal. Only on a click or the
//! shortcut, and only if there is no doubt about the tab: otherwise none is touched.
//!
//! Windows Terminal does not say which tab a process runs in. So a helper, this program with
//! `--sekme`, joins the console of the session, gives it a title that nobody else has and looks for the
//! tab that shows it. The old title is back within a moment. That is work for a process of its own,
//! because Ctrl+C and the closing of a console end every process that has joined it. Warp tells each of
//! its shells an address for it, which `relay.rs` passes on.

use crate::relay;
use crate::window::{self, Life};
use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{w, BOOL, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, SetLastError, ERROR_SUCCESS, HWND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
};
use windows::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleTitleW, SetConsoleCtrlHandler, SetConsoleTitleW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, TerminateProcess, CREATE_NO_WINDOW,
    PROCESS_QUERY_LIMITED_INFORMATION,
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
/// How long the app waits for it.
const PATIENCE: Duration = Duration::from_millis(1700);
/// How the title begins that the helper gives.
const TITLE: &str = "yaratik-";
/// The longest title a console can have.
const TITLE_LIMIT: usize = 32 * 1024;

const WINDOWS_TERMINAL: &str = "WindowsTerminal.exe";
const WARP: &str = "warp.exe";
/// Terminals with tabs that cannot be chosen from outside.
const TABBED: [&str; 6] =
    ["Code.exe", "Code - Insiders.exe", "Cursor.exe", "wezterm-gui.exe", "Tabby.exe", "Hyper.exe"];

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

fn latest(turn: u64) -> bool {
    TURN.load(SeqCst) == turn
}

/// Brings the window of a session forward and its tab with it. `true` if the user still has to look for
/// the tab. Can take more than a second, but the window only waits for that if Windows Terminal has
/// several: then it is not certain before which one it is.
pub fn bring(window: isize, goal: &Goal, turn: u64) -> bool {
    let owner = window::owner(window);
    let exe = window::exe(owner).unwrap_or_default();
    let several = exe.eq_ignore_ascii_case(WINDOWS_TERMINAL) && window::windows_of(owner).len() != 1;
    if !several {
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
        return false;
    }
    if several {
        window::focus(found.unwrap_or(window));
    }
    look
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

/// Two helpers would take each other's title for the old one.
static HELPER: Mutex<()> = Mutex::new(());

/// The window whose tab is the right one now.
fn ask_helper(job: Job, turn: u64) -> Option<isize> {
    let _alone = HELPER.lock().unwrap_or_else(PoisonError::into_inner);
    if !latest(turn) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let mut helper = Command::new(&exe)
        .args(job.args())
        .current_dir(exe.parent()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .ok()?;
    let start = Instant::now();
    let status = loop {
        match helper.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < PATIENCE => std::thread::sleep(LOOK_AGAIN / 2),
            _ => {
                let _ = helper.kill();
                let _ = helper.wait();
                return None;
            }
        }
    };
    // A crash has a code too, but that is no window of the terminal.
    let window = status.code()? as isize;
    (window != 0 && window::owner(window) == job.terminal).then_some(window)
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
    // It would print into the console of the session.
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::spawn(|| {
        std::thread::sleep(LIFETIME);
        end(0);
    });
    let window = Job::parse(args).and_then(|job| find_tab(job, start));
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

fn find_tab(job: Job, start: Instant) -> Option<isize> {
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
    join(job.pid)?;
    if start.elapsed() > PREPARE {
        return None;
    }
    let title = Arc::new(Title::new(Joined, format!("{TITLE}{:?}", GUID::new().ok()?)));
    within(WORK, &title, move |title| choose(&Terminal::open(job.terminal)?, title))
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

    /// `false` if it could not be, or must not be any more.
    fn replace(&self) -> bool {
        let mut state = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, Old::Untouched) {
            return false;
        }
        // One of ours is no title to go back to: another helper is at work.
        let Some(old) = self.console.title().filter(|old| !old.starts_with(TITLE)) else {
            return false;
        };
        *state = Old::Replaced(old);
        self.console.set_title(&self.name)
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
    fn windows(&self) -> usize;
    /// Every tab of every window with its name. `None` if one of them would not say.
    fn list(&self) -> Option<Vec<(String, Self::Tab)>>;
    /// The window of that tab.
    fn window(&self, tab: &Self::Tab) -> isize;
    fn select(&self, tab: &Self::Tab) -> bool;
}

/// Selects the tab that shows the title. The window it is in, or `None` if that is not certain.
fn choose<T: Tabs>(tabs: &T, title: &Title<impl Console>) -> Option<isize> {
    // Asked before the title changes: a terminal that hangs leaves it alone.
    if let ([(_, only)], 1) = (tabs.list()?.as_slice(), tabs.windows()) {
        return Some(tabs.window(only));
    }
    let tab = if title.replace() { shown(tabs, &title.name) } else { None };
    let in_time = title.restore();
    let tab = tab.filter(|_| in_time)?;
    tabs.select(&tab).then(|| tabs.window(&tab))
}

/// Waits for the one tab with that name.
fn shown<T: Tabs>(tabs: &T, name: &str) -> Option<T::Tab> {
    let start = Instant::now();
    loop {
        let mut same = tabs.list()?.into_iter().filter(|(shown, _)| shown == name);
        match (same.next(), same.next()) {
            (Some((_, tab)), None) => return Some(tab),
            (Some(_), Some(_)) => return None,
            (None, _) if start.elapsed() >= SHOWN => return None,
            (None, _) => std::thread::sleep(LOOK_AGAIN),
        }
    }
}

/// Windows Terminal, as screen readers see it.
struct Terminal {
    windows: Vec<(isize, IUIAutomationElement)>,
    tab: IUIAutomationCondition,
    with_name: IUIAutomationCacheRequest,
}

impl Terminal {
    fn open(pid: u32) -> Option<Self> {
        let windows = window::windows_of(pid);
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
            Some(Self { windows, tab, with_name })
        }
    }
}

impl Tabs for Terminal {
    type Tab = (isize, IUIAutomationElement);

    fn windows(&self) -> usize {
        self.windows.len()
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
        let code = above(&[(5, "cmd.exe"), (4, "Code.exe"), (2, WARP)]);
        assert_eq!(route(4, "Code.exe", &code, true), Route::Look);
    }

    #[test]
    fn a_terminal_that_did_not_certainly_start_the_session_is_not_steered() {
        for list in [above(&[]), above(&[(3, WINDOWS_TERMINAL), (4, WARP)]), above(&[(2, "x.exe")])] {
            assert_eq!(route(2, WINDOWS_TERMINAL, &list, true), Route::Look);
            assert_eq!(route(2, WARP, &list, true), Route::Look);
        }
    }

    #[test]
    fn without_tabs_there_is_nothing_to_look_for() {
        for exe in ["claude.exe", "conhost.exe", "cmd.exe", "chrome.exe", ""] {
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
            assert_eq!(find_tab(job, start), None, "{job:?}");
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
        assert_eq!(choose(&bar, &title(&console)), Some(20));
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
            assert_eq!(choose(&bar, &title(&console)), None);
            assert!(bar.selected.borrow().is_empty());
            assert_eq!((console.now().as_str(), console.changes()), ("same", 2));
        }
    }

    #[test]
    fn the_only_tab_needs_no_title() {
        let console = Fake::new("same");
        let bar = Bar::new(&console, 1, &[(10, Some("x"))]);
        assert_eq!(choose(&bar, &title(&console)), Some(10));
        assert!(bar.selected.borrow().is_empty());
        assert_eq!(console.changes(), 0);
        // The tabs of the other window are hidden.
        assert_eq!(choose(&Bar::new(&console, 2, &[(10, Some("x"))]), &title(&console)), None);
        assert_eq!(console.now(), "same");
    }

    #[test]
    fn a_title_that_cannot_be_put_back_is_not_replaced() {
        for console in [Fake { mute: true, ..Fake::new("a") }, Fake::new("yaratik-2")] {
            let title = title(&console);
            assert!(!title.replace());
            assert!(!title.restore());
            assert_eq!(console.changes(), 0);
        }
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
