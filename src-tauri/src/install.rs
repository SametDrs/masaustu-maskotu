//! Adds the app's hooks to Claude Code's `settings.json` and takes them out again. Everything else
//! in the file is kept, and the file is backed up before it changes.

use crate::relay::CLAUDE_ARG;
use crate::server;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{
    GetKernelObjectSecurity, SetKernelObjectSecurity, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows::Win32::Storage::FileSystem::{READ_CONTROL, WRITE_DAC};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// The events the app listens to, each with its matcher and whether it is told in the background, so
/// that Claude Code does not wait for us. Of the tools that start, only a question is waited for: all
/// others have a hook of their own under the same event. Claude Code reads a matcher with such
/// characters as a JavaScript expression.
const EVENTS: [(&str, Option<&str>, bool); 13] = [
    ("UserPromptSubmit", None, false),
    ("PermissionRequest", None, false),
    (TOOL_STARTS, Some(QUESTION), false),
    (TOOL_STARTS, Some("^(?!AskUserQuestion$).*"), true),
    ("PostToolUse", None, false),
    ("PostToolUseFailure", None, false),
    ("PermissionDenied", None, true),
    ("Stop", None, false),
    ("StopFailure", None, false),
    ("Interrupt", None, false),
    ("SessionEnd", None, false),
    ("SubagentStart", None, false),
    ("SubagentStop", None, false),
];
const TOOL_STARTS: &str = "PreToolUse";
const QUESTION: &str = "AskUserQuestion";

/// A command of its own for this event starts the app.
const START: &str = "SessionStart";
/// What that command passes to the app.
pub const START_ARG: &str = "--baslat";

/// `exe`: where the app is. Returns `json` unchanged if every hook is already there.
pub fn add_hooks(json: &str, exe: &Path) -> Result<String, String> {
    rewrite(json, |root| add(root, exe))
}

/// Returns `json` unchanged if none of our hooks is there.
pub fn remove_hooks(json: &str, exe: &Path) -> Result<String, String> {
    rewrite(json, |root| remove(root, exe))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Hooks {
    Installed,
    Missing,
    /// Some are missing, name another path, or are the `http` hooks of older versions.
    Partial,
}

/// How much of what `add_hooks` would add is already in `json`.
pub fn status(json: &str, exe: &Path) -> Result<Hooks, String> {
    Ok(if add_hooks(json, exe)? == json {
        Hooks::Installed
    } else if remove_hooks(json, exe)? == json {
        Hooks::Missing
    } else {
        Hooks::Partial
    })
}

/// A setting of the user's that keeps Claude Code from calling us. Only read, never changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Blocker {
    /// `disableAllHooks` is on.
    Disabled,
}

/// What in `json` stops our hooks.
pub fn blocker(json: &str) -> Result<Option<Blocker>, String> {
    let mut found = None;
    rewrite(json, |root| {
        if root.get("disableAllHooks") == Some(&Value::Bool(true)) {
            found = Some(Blocker::Disabled);
        }
        Ok(())
    })?;
    Ok(found)
}

/// Versions before 0.4.0 let Claude Code call the app itself. While the app was closed, every one of
/// those hooks showed an error. Worse, any other user of the computer can then take the port, read what
/// Claude Code sends and answer it, even with a permission.
fn url() -> String {
    format!("http://127.0.0.1:{}/claude", server::PORT)
}

fn is_old(hook: &Value) -> bool {
    hook.get("url").and_then(Value::as_str) == Some(url().as_str())
}

/// Our command hook with this argument, wherever the app was when the hook was added.
fn is_command(hook: &Value, exe: &Path, arg: &str) -> bool {
    let name = |path: &Path| path.file_name().map(|name| name.to_ascii_lowercase());
    let command = hook.get("command").and_then(Value::as_str);
    let args = hook.get("args").and_then(Value::as_array);
    command.is_some_and(|command| name(Path::new(command)) == name(exe))
        && args.is_some_and(|args| args.iter().any(|one| one == arg))
}

/// Whether a hook with this matcher hears of questions, as far as that can be told without running the
/// expression: it names them other than to leave them out, or takes everything.
fn asks(matcher: Option<&str>) -> bool {
    matcher.is_none_or(|matcher| {
        matches!(matcher, "" | "*" | ".*") || matcher.contains(QUESTION) && !matcher.contains("(?!")
    })
}

fn is_ours(hook: &Value, exe: &Path) -> bool {
    is_old(hook) || is_command(hook, exe, CLAUDE_ARG) || is_command(hook, exe, START_ARG)
}

pub(crate) fn rewrite(
    json: &str,
    edit: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<String, String> {
    let text = json.strip_prefix('\u{feff}').unwrap_or(json);
    let before: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(text).map_err(|e| format!("Dosya geçerli bir JSON değil ({e})."))?
    };
    let mut after = before.clone();
    edit(after.as_object_mut().ok_or("Dosyanın kökü bir nesne değil.")?)?;
    if after == before {
        return Ok(json.to_string());
    }
    let mut out = serde_json::to_string_pretty(&after).map_err(|e| e.to_string())?;
    if text.len() < json.len() {
        out.insert(0, '\u{feff}');
    }
    if text.is_empty() || text.ends_with('\n') {
        out.push('\n');
    }
    if text.contains("\r\n") {
        out = out.replace('\n', "\r\n");
    }
    Ok(out)
}

/// Refuses a file whose hooks are not shaped as expected, rather than overwriting them.
fn check(root: &Map<String, Value>) -> Result<(), String> {
    let Some(hooks) = root.get("hooks") else { return Ok(()) };
    let hooks = hooks.as_object().ok_or("\"hooks\" bir nesne değil.")?;
    let mut events = EVENTS.iter().map(|(event, ..)| *event).chain([START]);
    match events.find(|event| hooks.get(*event).is_some_and(|v| !v.is_array())) {
        Some(event) => Err(format!("\"hooks.{event}\" bir liste değil.")),
        None => Ok(()),
    }
}

fn add(root: &mut Map<String, Value>, exe: &Path) -> Result<(), String> {
    check(root)?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("\"hooks\" bir nesne değil.")?;
    let command = exe.to_str().ok_or("Uygulamanın yolu okunamadı.")?;
    let ours = |arg: &str| json!({ "type": "command", "command": command, "args": [arg], "timeout": 5 });
    for (event, matcher, background) in EVENTS {
        let mut hook = ours(CLAUDE_ARG);
        if background {
            hook["async"] = true.into();
        }
        put(hooks, event, matcher, hook, |at, hook| {
            // Two of ours are under that event, and one does not stand for the other.
            let same = event != TOOL_STARTS || asks(at) == asks(matcher);
            same && (is_old(hook) || is_command(hook, exe, CLAUDE_ARG))
        })?;
    }
    put(hooks, START, Some("startup|resume"), ours(START_ARG), |_, hook| is_command(hook, exe, START_ARG))?;
    // One under an event we do not listen to has nothing to take its place.
    take_out(hooks, is_old);
    Ok(())
}

/// Adds `ours` in a group of its own, unless there is a hook that is `known` to be it, by the matcher
/// it is under and by itself. That one is replaced where it is if it is an `http` one. Otherwise it only
/// gets the path of the app, and is put in the background if `ours` is.
fn put(
    hooks: &mut Map<String, Value>,
    event: &str,
    matcher: Option<&str>,
    ours: Value,
    known: impl Fn(Option<&str>, &Value) -> bool,
) -> Result<(), String> {
    let groups = hooks.entry(event).or_insert_with(|| json!([]));
    let groups = groups.as_array_mut().ok_or("Hook listesi bir liste değil.")?;
    let mut present = false;
    for group in groups.iter_mut() {
        let at = group.get("matcher").and_then(Value::as_str).map(str::to_owned);
        let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else { continue };
        for hook in list.iter_mut().filter(|hook| known(at.as_deref(), hook)) {
            if is_old(hook) {
                *hook = ours.clone();
            } else {
                hook["command"] = ours["command"].clone();
                if let Some(background) = ours.get("async") {
                    hook["async"] = background.clone();
                }
            }
            present = true;
        }
    }
    if !present {
        let mut group = Map::new();
        if let Some(matcher) = matcher {
            group.insert("matcher".into(), matcher.into());
        }
        group.insert("hooks".into(), json!([ours]));
        groups.push(group.into());
    }
    Ok(())
}

fn remove(root: &mut Map<String, Value>, exe: &Path) -> Result<(), String> {
    check(root)?;
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else { return Ok(()) };
    if take_out(hooks, |hook| is_ours(hook, exe)) && hooks.is_empty() {
        root.retain(|key, _| key != "hooks");
    }
    Ok(())
}

/// Takes out the hooks that are `ours`, and whatever is left empty by that. Returns whether there were
/// any. `retain` keeps the key order.
fn take_out(hooks: &mut Map<String, Value>, ours: impl Fn(&Value) -> bool) -> bool {
    let mut removed_any = false;
    hooks.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else { return true };
        let mut removed = false;
        groups.retain_mut(|group| {
            let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let count = list.len();
            list.retain(|hook| !ours(hook));
            let cut = list.len() < count;
            removed |= cut;
            !(cut && list.is_empty())
        });
        removed_any |= removed;
        !(removed && groups.is_empty())
    });
    removed_any
}

/// Whether an `http` hook of ours is in `json`. What cannot be read has none.
fn has_old(json: &str) -> bool {
    let mut found = false;
    let _ = rewrite(json, |root| {
        let hooks = root.get_mut("hooks").and_then(Value::as_object_mut);
        found = hooks.is_some_and(|hooks| take_out(hooks, is_old));
        Ok(())
    });
    found
}

/// The user's Claude Code settings.
#[derive(Debug, PartialEq)]
struct Files {
    /// The file Claude Code reads.
    used: PathBuf,
    /// The one it reads without `CLAUDE_CONFIG_DIR`. Often the same.
    default: PathBuf,
}

/// `config`: `CLAUDE_CONFIG_DIR`. `home`: the user's folder. A relative `config` would depend on where
/// each program was started, so it counts as not set, like an empty one.
fn files(config: Option<OsString>, home: Option<OsString>) -> Result<Files, String> {
    let home = home.ok_or("Kullanıcı klasörü bulunamadı.")?;
    let default = Path::new(&home).join(".claude").join("settings.json");
    let config = config.map(PathBuf::from).filter(|folder| folder.is_absolute());
    let used = config.map_or_else(|| default.clone(), |folder| folder.join("settings.json"));
    Ok(Files { used, default })
}

/// The user's Claude Code settings and the path of this app.
fn places() -> Result<(Files, PathBuf), String> {
    let files = files(std::env::var_os("CLAUDE_CONFIG_DIR"), std::env::var_os("USERPROFILE"))?;
    let exe = std::env::current_exe().map_err(|e| format!("Uygulamanın yolu bulunamadı ({e})."))?;
    Ok((files, exe))
}

/// What went wrong while the hooks were added or taken out.
#[derive(Debug, PartialEq)]
pub struct Trouble {
    /// For the user, naming what was changed and what was not.
    pub text: String,
    pub left: Left,
}

/// How the files were left. The number is the exit code of the command line, which `kurulum.nsh` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// Nothing was added.
    Unchanged = 1,
    /// The same, and the default file, which is another one, has old `http` hooks.
    UnchangedWithOld = 2,
    /// The hooks are in the file that is used, but the default file still has the old ones.
    OnlyDefault = 3,
}

/// What the settings window and the command line do: adds our hooks to the user's Claude Code
/// settings, or takes them out.
pub fn update_settings(add: bool) -> Result<(), Trouble> {
    let trouble = |text| Trouble { text, left: Left::Unchanged };
    let (files, exe) = places().map_err(unchanged).map_err(trouble)?;
    if add { add_in(&files, &exe) } else { remove_in(&files, &exe).map_err(trouble) }
}

fn unchanged(reason: String) -> String {
    format!("settings.json değiştirilmedi. {reason}")
}

/// Also replaces the `http` hooks in the default file, if there are any: Claude Code still reads them
/// where it is started without `CLAUDE_CONFIG_DIR`. That comes second, and not if the first fails.
fn add_in(files: &Files, exe: &Path) -> Result<(), Trouble> {
    let add = |path: &Path| update_file(path, |json| add_hooks(json, exe));
    let (used, default) = (files.used.display(), files.default.display());
    let written = add(&files.used).map_err(|reason| {
        if same(&files.used, &files.default) {
            return Trouble { text: unchanged(reason), left: Left::Unchanged };
        }
        let text = format!("{used} değiştirilmedi. {reason}");
        if !old_in_default(files) {
            return Trouble { text, left: Left::Unchanged };
        }
        let text = format!("{text} {default} de değiştirilmedi, içinde eski http hook'ları duruyor.");
        Trouble { text, left: Left::UnchangedWithOld }
    })?;
    if old_in_default(files) {
        add(&files.default).map_err(|reason| {
            let first = if written { "güncellendi" } else { "zaten günceldi" };
            Trouble {
                text: format!(
                    "{used} {first}. {default} değiştirilmedi, içinde eski http hook'ları duruyor. {reason}"
                ),
                left: Left::OnlyDefault,
            }
        })?;
    }
    Ok(())
}

/// Whether the default file is another one and has `http` hooks of ours. Only reads.
fn old_in_default(files: &Files) -> bool {
    !same(&files.used, &files.default)
        && read(&files.default).is_ok_and(|json| json.is_some_and(|json| has_old(&json)))
}

/// Also cleans the default file: the hooks may be older than `CLAUDE_CONFIG_DIR`. An error in one
/// file does not keep the other, and tells what became of both.
fn remove_in(files: &Files, exe: &Path) -> Result<(), String> {
    let remove = |path: &Path| update_file(path, |json| remove_hooks(json, exe));
    if same(&files.used, &files.default) {
        return remove(&files.used).map(|_| ()).map_err(unchanged);
    }
    let results = [&files.used, &files.default].map(|path| (path.display(), remove(path)));
    if results.iter().all(|(_, result)| result.is_ok()) {
        return Ok(());
    }
    let told = results.iter().filter_map(|(path, result)| match result {
        Ok(true) => Some(format!("{path} temizlendi.")),
        Ok(false) => None,
        Err(reason) => Some(format!("{path} değiştirilmedi. {reason}")),
    });
    Err(told.collect::<Vec<_>>().join(" "))
}

/// Whether both name one file, however they are written and through whatever links.
fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// What the settings window tells about the link.
#[derive(Debug, PartialEq, Serialize)]
pub struct Health {
    pub hooks: Hooks,
    blocker: Option<Blocker>,
    /// Some are `http` hooks, in either file. Never replaced without the user's click.
    http: bool,
}

/// The state of our hooks in the user's Claude Code settings.
pub fn settings_status() -> Result<Health, String> {
    let (files, exe) = places()?;
    status_in(&files, &exe)
}

fn status_in(files: &Files, exe: &Path) -> Result<Health, String> {
    let json = read(&files.used)?.unwrap_or_default();
    let (hooks, elsewhere) = (status(&json, exe)?, old_in_default(files));
    Ok(Health {
        // Then there is something to install again, whatever is in the file that is used.
        hooks: if elsewhere { Hooks::Partial } else { hooks },
        blocker: blocker(&json)?,
        http: elsewhere || has_old(&json),
    })
}

/// `None` if there is no such file.
pub(crate) fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Dosya okunamadı ({error}).")),
    }
}

/// Applies `change` to the file at `path`; a missing file counts as empty. Returns whether the file
/// was written. An existing file is first copied next to itself, and on any error it stays as it was.
/// So does one that another program changed meanwhile. Of the copies the newest `BACKUPS` are kept.
pub fn update_file(
    path: &Path,
    change: impl Fn(&str) -> Result<String, String>,
) -> Result<bool, String> {
    // One change at a time: a button can be clicked again while one is running.
    static BUSY: Mutex<()> = Mutex::new(());
    let _busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);

    // Replacing a link would turn it into a plain file, so write to what it points at.
    let path = if path.is_symlink() {
        match fs::canonicalize(path) {
            Ok(target) => target,
            // It leads nowhere, so there is nothing to take out.
            Err(e) if e.kind() == ErrorKind::NotFound && change("")?.is_empty() => return Ok(false),
            Err(e) => return Err(format!("Bağlantı çözülemedi ({e}).")),
        }
    } else {
        path.to_path_buf()
    };
    let old = read(&path)?;
    let new = change(old.as_deref().unwrap_or(""))?;
    if new == old.as_deref().unwrap_or("") {
        return Ok(false);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| format!("Klasör oluşturulamadı ({e})."))?;
    }
    let copy = match &old {
        Some(old) => Some(backup(&path, old, &stamp()).map_err(|e| format!("Yedek alınamadı ({e})."))?),
        None => None,
    };
    let unchanged = || read(&path).is_ok_and(|now| now == old);
    let replaced = replace_if(&path, &new, unchanged);
    if !replaced.map_err(|e| format!("Dosya yazılamadı ({e})."))? {
        return Err("Dosya bu sırada başka bir program tarafından değiştirildi, üzerine \
                    yazılmadı. Yeniden dene."
            .into());
    }
    if let Some(copy) = copy {
        prune(&path, &copy);
    }
    Ok(true)
}

fn stamp() -> String {
    // SAFETY: takes no arguments and cannot fail.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

pub(crate) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Who may do what with a file, as Windows keeps it. Asks the file itself, so its path does not matter.
/// `None` if it does not tell.
fn rights(file: &File) -> Option<Vec<u8>> {
    let (file, what) = (HANDLE(file.as_raw_handle()), DACL_SECURITY_INFORMATION.0);
    let mut size = 0;
    // SAFETY: the handle is open, and nothing is written but the size.
    let _ = unsafe { GetKernelObjectSecurity(file, what, None, 0, &mut size) };
    let mut found = vec![0; size as usize];
    let to = PSECURITY_DESCRIPTOR(found.as_mut_ptr().cast());
    // SAFETY: as above, and the buffer is as large as it says.
    let told = unsafe { GetKernelObjectSecurity(file, what, Some(to), size, &mut size) };
    (size > 0 && told.is_ok()).then_some(found)
}

/// What counts of `rights`: whether the folder has a say, and the list itself without the notes on which
/// entries came from there. `None` for the list means that everyone may do everything.
fn rules(rights: &[u8]) -> Option<(bool, Option<Vec<u8>>)> {
    let short = |bytes: &[u8], at: usize| Some(usize::from(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?])));
    // The layout of `SECURITY_DESCRIPTOR_RELATIVE`, `ACL` and `ACE_HEADER`.
    let own = rights.get(3)? & 0x10 != 0; // SE_DACL_PROTECTED
    let start = short(rights, 16)? | short(rights, 18)? << 16;
    if start == 0 {
        return Some((own, None));
    }
    let list = rights.get(start..)?;
    let mut entries = list.get(..short(list, 2)?)?.to_vec();
    let mut at = 8;
    for _ in 0..short(list, 4)? {
        *entries.get_mut(at + 1)? &= !0x10; // INHERITED_ACE
        at += short(&entries, at + 2)?;
    }
    entries.truncate(at);
    // Unused room behind the last entry says nothing.
    entries.drain(2..4);
    Some((own, Some(entries)))
}

/// Gives `new`, still empty, the access rights of `like`. By itself it has those of the folder, which may
/// let more people read it. Fails only if they differ and cannot be carried over; where there is no
/// `like`, or no rights at all, there is nothing to do.
fn share_like(new: &File, path: &Path, like: &Path) -> std::io::Result<()> {
    let like = match File::options().access_mode(READ_CONTROL.0).open(like) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        like => like.ok().and_then(|like| rights(&like)),
    };
    let given = rights(new);
    if like == given {
        return Ok(());
    }
    if let Some(mut wanted) = like.clone() {
        // `SE_DACL_AUTO_INHERITED` in the control bits only gets there if `SE_DACL_AUTO_INHERIT_REQ` asks.
        wanted[3] |= (wanted[3] & 0x04) >> 2;
        let from = PSECURITY_DESCRIPTOR(wanted.as_mut_ptr().cast());
        if let Ok(file) = File::options().access_mode(WRITE_DAC.0).open(path) {
            // SAFETY: the handle is open and the rights are as Windows gave them. Whether it worked is
            // seen below.
            let _ = unsafe { SetKernelObjectSecurity(HANDLE(file.as_raw_handle()), DACL_SECURITY_INFORMATION, from) };
        }
    }
    match (like, rights(new)) {
        (Some(like), Some(now)) if rules(&like).is_some() && rules(&like) == rules(&now) => Ok(()),
        _ => Err(std::io::Error::other("dosyanın erişim izinleri korunamadı, başkaları da okuyabilirdi")),
    }
}

/// Writes a new file with the access rights of `like`, if that is there; removes it again if that fails
/// halfway. Never overwrites. Until it is closed nobody else can open it.
fn create(path: &Path, text: &str, like: &Path) -> std::io::Result<()> {
    let mut file = File::options().write(true).create_new(true).share_mode(0).open(path)?;
    let written = share_like(&file, path, like)
        .and_then(|()| file.write_all(text.as_bytes()))
        .and_then(|()| file.sync_all());
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

/// Returns where the backup is. Two in the same second get a number, so neither is lost.
fn backup(path: &Path, text: &str, stamp: &str) -> std::io::Result<PathBuf> {
    let mut number = 1;
    loop {
        let suffix = match number {
            1 => format!(".yedek-{stamp}"),
            n => format!(".yedek-{stamp}-{n}"),
        };
        let copy = sibling(path, &suffix);
        match create(&copy, text, path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < LAST => number += 1,
            result => return result.map(|()| copy),
        }
    }
}

/// The highest number of a backup.
const LAST: u32 = 100;
/// How many backups of a file are kept. Each may hold what the user has secret in it.
const BACKUPS: usize = 5;

/// The time and the number in `name`, if `backup` can have made it for `file`.
fn backup_of(name: &str, file: &str) -> Option<(String, u32)> {
    let rest = name.strip_prefix(file)?.strip_prefix(".yedek-")?;
    let (stamp, number) = rest.split_at_checked("YYYYMMDD-hhmmss".len())?;
    let written = stamp.bytes().enumerate().all(|(i, b)| if i == 8 { b == b'-' } else { b.is_ascii_digit() });
    let number = match number {
        "" => 1,
        _ => number
            .strip_prefix('-')?
            .parse()
            .ok()
            .filter(|n| (2..=LAST).contains(n) && number == format!("-{n}"))?,
    };
    written.then(|| (stamp.into(), number))
}

/// Deletes the oldest backups of the file at `path`. `newest` was just made and stays, whatever the
/// clock said. What cannot be deleted is left for the next time.
fn prune(path: &Path, newest: &Path) {
    let (Some(folder), Some(file)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return;
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut old: Vec<_> = entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| Some(entry.file_name().as_os_str()) != newest.file_name())
        .filter_map(|entry| Some((backup_of(entry.file_name().to_str()?, file)?, entry.path())))
        .collect();
    old.sort();
    old.truncate((old.len() + 1).saturating_sub(BACKUPS));
    for (_, path) in old {
        let _ = fs::remove_file(path);
    }
}

/// Through a temporary file, so the old content stays until the new one is complete.
pub fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    replace_if(path, text, || true).map(|_| ())
}

/// Like `replace`, but asks `ready` right before. Returns false, with nothing changed, if it says no.
fn replace_if(path: &Path, text: &str, ready: impl FnOnce() -> bool) -> std::io::Result<bool> {
    let temporary = sibling(path, &format!(".gecici-{}", std::process::id()));
    // Writers take turns, so one that is already there was left behind.
    let _ = fs::remove_file(&temporary);
    create(&temporary, text, path)?;
    let renamed = if ready() { fs::rename(&temporary, path).map(|()| true) } else { Ok(false) };
    if !matches!(renamed, Ok(true)) {
        let _ = fs::remove_file(&temporary);
    }
    renamed
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPIKE: &str = include_str!("../../spikes/hook-settings.json");

    /// Settings with other keys and hooks, in an order that is not alphabetical.
    const USER: &str = r#"{
  "zeta": true,
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "echo bitti"
          }
        ]
      }
    ],
    "Notification": [
      {
        "matcher": "x",
        "hooks": [
          {
            "type": "http",
            "url": "http://127.0.0.1:9/baska"
          }
        ]
      }
    ]
  },
  "alfa": {
    "b": 1,
    "a": null
  }
}
"#;

    fn parse(text: &str) -> Value {
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap()
    }

    const EXE: &str = r"C:\Uygulama\masaustu-yaratigi.exe";
    const MOVED: &str = r"D:\Yeni yer\Masaustu-Yaratigi.exe";

    fn add_ours(json: &str) -> Result<String, String> {
        add_hooks(json, Path::new(EXE))
    }

    fn remove_ours(json: &str) -> Result<String, String> {
        remove_hooks(json, Path::new(EXE))
    }

    fn start_group(command: &str) -> Value {
        json!({ "matcher": "startup|resume", "hooks": [
            { "type": "command", "command": command, "args": ["--baslat"], "timeout": 5 }
        ] })
    }

    fn event_hook(command: &str) -> Value {
        json!({ "type": "command", "command": command, "args": ["--claude-olay"], "timeout": 5 })
    }

    fn tools_group(command: &str) -> Value {
        json!({ "matcher": "^(?!AskUserQuestion$).*", "hooks": [
            { "type": "command", "command": command, "args": ["--claude-olay"], "timeout": 5, "async": true }
        ] })
    }

    /// The events tried in the spike and the later ones, plus the hook that starts the app.
    fn working_at(command: &str) -> Value {
        let mut settings = parse(SPIKE);
        let hooks = settings["hooks"].as_object_mut().unwrap();
        for event in SUBAGENT {
            hooks.insert(event.into(), json!([{}]));
        }
        hooks.insert("PermissionDenied".into(), json!([{}]));
        for groups in hooks.values_mut() {
            groups[0]["hooks"] = json!([event_hook(command)]);
        }
        hooks["PreToolUse"].as_array_mut().unwrap().push(tools_group(command));
        hooks["PermissionDenied"][0]["hooks"][0]["async"] = true.into();
        hooks.insert("SessionStart".into(), json!([start_group(command)]));
        settings
    }

    fn working() -> Value {
        working_at(EXE)
    }

    const SUBAGENT: [&str; 2] = ["SubagentStart", "SubagentStop"];

    #[test]
    fn empty_file_gets_the_working_hook_set() {
        for empty in ["", "  \r\n", "{}", "\u{feff}", "\u{feff}{}"] {
            assert_eq!(parse(&add_ours(empty).unwrap()), working());
            assert_eq!(remove_ours(empty).unwrap(), empty);
        }
    }

    #[test]
    fn keeps_existing_hooks() {
        let (before, after) = (parse(USER), parse(&add_ours(USER).unwrap()));
        assert_eq!(after["zeta"], before["zeta"]);
        assert_eq!(after["alfa"], before["alfa"]);
        assert_eq!(after["hooks"]["Notification"], before["hooks"]["Notification"]);
        assert_eq!(after["hooks"]["Stop"][0], before["hooks"]["Stop"][0]);
        assert_eq!(after["hooks"]["Stop"][1], working()["hooks"]["Stop"][0]);
    }

    #[test]
    fn adding_twice_changes_nothing() {
        let once = add_ours(USER).unwrap();
        assert_eq!(add_ours(&once).unwrap(), once);
        // Recognised by the command, whatever else the user changed.
        let edited = once.replace("\"timeout\": 5", "\"timeout\": 9");
        assert_ne!(edited, once);
        assert_eq!(add_ours(&edited).unwrap(), edited);
    }

    #[test]
    fn remove_restores_original() {
        assert_eq!(remove_ours(&add_ours(USER).unwrap()).unwrap(), USER);
        assert_eq!(remove_ours(&add_ours("{}").unwrap()).unwrap(), "{}");
        assert_eq!(remove_ours(USER).unwrap(), USER);
        let crlf = USER.replace('\n', "\r\n");
        assert_eq!(remove_ours(&add_ours(&crlf).unwrap()).unwrap(), crlf);
    }

    #[test]
    fn removing_keeps_a_hook_sharing_our_group() {
        let text = json!({ "hooks": { "Stop": [{ "hooks": [
            { "type": "http", "url": url() },
            { "type": "command", "command": "echo" },
        ] }] } });
        let after = parse(&remove_ours(&text.to_string()).unwrap());
        let kept = json!([{ "type": "command", "command": "echo" }]);
        assert_eq!(after["hooks"]["Stop"][0]["hooks"], kept);
    }

    #[test]
    fn new_path_replaces_the_old_one() {
        let old = add_ours(USER).unwrap();
        let new = add_hooks(&old, Path::new(MOVED)).unwrap();
        assert_eq!(parse(&new), parse(&add_hooks(USER, Path::new(MOVED)).unwrap()));
        assert_eq!(parse(&new)["hooks"]["SessionEnd"], working_at(MOVED)["hooks"]["SessionEnd"]);
        assert_eq!(add_hooks(&new, Path::new(MOVED)).unwrap(), new);
        // Removing works from either place.
        assert_eq!(remove_ours(&new).unwrap(), USER);
        assert_eq!(remove_hooks(&old, Path::new(MOVED)).unwrap(), USER);
    }

    #[test]
    fn old_http_hooks_are_replaced_where_they_are() {
        assert_eq!(status(SPIKE, Path::new(EXE)), Ok(Hooks::Partial));
        let new = add_ours(SPIKE).unwrap();
        assert_eq!(parse(&new), working());
        assert_eq!(status(&new, Path::new(EXE)), Ok(Hooks::Installed));
        // One in a group with a hook of the user's.
        let echo = json!({ "type": "command", "command": "echo" });
        let shared = json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "http", "url": url() }, echo] }] } });
        let after = parse(&add_ours(&shared.to_string()).unwrap());
        assert_eq!(after["hooks"]["Stop"], json!([{ "hooks": [event_hook(EXE), echo] }]));
        // Taking them out works without replacing them first.
        assert_eq!(parse(&remove_ours(SPIKE).unwrap()), json!({}));
    }

    #[test]
    fn an_old_http_hook_is_found_and_replaced_wherever_it_is() {
        assert!(has_old(SPIKE) && has_old(&format!("\u{feff}{SPIKE}")));
        for none in ["", "{}", "[]", "{ bozuk", USER, "{\"hooks\": []}", &working().to_string()] {
            assert!(!has_old(none), "{none}");
        }
        // Under events that we have no hook for, or another kind of hook.
        let old = json!({ "type": "http", "url": url(), "timeout": 2 });
        let echo = json!({ "type": "command", "command": "echo" });
        for event in ["Notification", "SessionStart"] {
            let settings = json!({ "hooks": { event: [{ "hooks": [old] }, { "hooks": [old, echo] }] } }).to_string();
            assert!(has_old(&settings));
            assert_eq!(status(&settings, Path::new(EXE)), Ok(Hooks::Partial));
            let new = add_ours(&settings).unwrap();
            assert!(!has_old(&new), "{event}");
            assert_eq!(parse(&new)["hooks"][event][0], json!({ "hooks": [echo] }));
            assert_eq!(status(&new, Path::new(EXE)), Ok(Hooks::Installed));
        }
    }

    #[test]
    fn old_http_hooks_are_told_in_both_files_and_only_replaced_when_asked() {
        let exe = Path::new(EXE);
        let ours = add_ours(USER).unwrap();
        for (used, default) in [(SPIKE, None), (&ours, Some(SPIKE)), ("{}", Some(SPIKE)), (SPIKE, Some(SPIKE))] {
            let folder = Folder::new("http");
            let files = two_files(&folder);
            write(&files.used, used);
            if let Some(default) = default {
                write(&files.default, default);
            }
            let warned = Health { hooks: Hooks::Partial, blocker: None, http: true };
            assert_eq!(status_in(&files, exe), Ok(warned));
            // Looking has changed nothing and left nothing behind.
            assert_eq!(fs::read_to_string(&files.used).unwrap(), used);
            assert_eq!(read(&files.default).unwrap().as_deref(), default);
            assert_eq!(fs::read_dir(files.used.parent().unwrap()).unwrap().count(), 1);

            assert_eq!(add_in(&files, exe), Ok(()));
            assert_eq!(status_in(&files, exe), Ok(Health { hooks: Hooks::Installed, blocker: None, http: false }));
            match default {
                Some(_) => assert_eq!(parse(&fs::read_to_string(&files.default).unwrap()), working()),
                None => assert!(!files.default.exists()),
            }
        }
    }

    #[test]
    fn it_is_told_which_file_was_changed_and_which_keeps_old_hooks() {
        let exe = Path::new(EXE);
        // The hooks are found, but a list that is none keeps them from being replaced.
        let stuck = json!({ "hooks": {
            "PostToolUse": [{ "hooks": [{ "type": "http", "url": url() }] }], "Stop": {},
        } });
        let stuck = stuck.to_string();
        let ours = add_ours("{}").unwrap();
        for (used, default, left, told) in [
            ("{}", &*stuck, Left::OnlyDefault, ["güncellendi. ", "değiştirilmedi, içinde eski http hook'ları duruyor. "]),
            (&ours, &stuck, Left::OnlyDefault, ["zaten günceldi. ", "değiştirilmedi, içinde eski http hook'ları duruyor. "]),
            ("{ bozuk", SPIKE, Left::UnchangedWithOld, ["değiştirilmedi. ", "de değiştirilmedi, içinde eski http hook'ları duruyor."]),
        ] {
            let folder = Folder::new("two");
            let files = two_files(&folder);
            write(&files.used, used);
            write(&files.default, default);
            let trouble = add_in(&files, exe).unwrap_err();
            assert_eq!(trouble.left, left);
            for (path, told) in [&files.used, &files.default].iter().zip(told) {
                assert!(trouble.text.contains(&format!("{} {told}", path.display())), "{}", trouble.text);
            }
            assert_eq!(fs::read_to_string(&files.default).unwrap(), default);
            assert_eq!(fs::read_to_string(&files.used).unwrap() == used, used != "{}");
        }
        // Without old hooks elsewhere only one file is spoken of.
        for (default, name) in [(Some("{}"), "ayar"), (None, "ayar")] {
            let folder = Folder::new("two-one");
            let files = two_files(&folder);
            write(&files.used, "{ bozuk");
            if let Some(default) = default {
                write(&files.default, default);
            }
            let trouble = add_in(&files, exe).unwrap_err();
            assert_eq!(trouble.left, Left::Unchanged);
            assert!(trouble.text.contains(name) && !trouble.text.contains(".claude"), "{}", trouble.text);
        }
    }

    #[test]
    fn the_installer_knows_every_way_the_files_can_be_left() {
        let script = include_str!("../kurulum.nsh");
        let (_, adding) = script.split_once("--hook-kur'").unwrap();
        let adding = &adding[..adding.find("hook_bitti:").unwrap()];
        let of = |left: Left| {
            let (_, text) = adding.split_once(&format!("$0 == {}", left as i32)).unwrap();
            text.lines().nth(1).unwrap()
        };
        assert!(of(Left::Unchanged).contains("ayar dosyana dokunulmadı"));
        assert!(!of(Left::Unchanged).contains("eski"));
        for left in [Left::UnchangedWithOld, Left::OnlyDefault] {
            let text = of(left);
            assert!(text.contains(r".claude\settings.json") && text.contains("eski"), "{text}");
        }
        assert!(of(Left::UnchangedWithOld).contains("eklenemedi"));
        assert!(of(Left::OnlyDefault).contains("CLAUDE_CONFIG_DIR") && of(Left::OnlyDefault).contains("eklendi"));
    }

    #[test]
    fn a_default_file_without_http_hooks_is_left_alone() {
        let exe = Path::new(EXE);
        for default in [USER, "{ bozuk", &before_tools(USER)] {
            let folder = Folder::new("http-none");
            let files = two_files(&folder);
            write(&files.default, default);
            assert_eq!(status_in(&files, exe), Ok(Health { hooks: Hooks::Missing, blocker: None, http: false }));
            assert_eq!(add_in(&files, exe), Ok(()));
            assert_eq!(fs::read_to_string(&files.default).unwrap(), default);
        }
    }

    #[test]
    fn status_tells_installed_missing_and_partial() {
        let ours = |json: &str| status(json, Path::new(EXE));
        for none in ["", "{}", USER] {
            assert_eq!(ours(none), Ok(Hooks::Missing));
        }
        let all = add_ours(USER).unwrap();
        assert_eq!(ours(&all), Ok(Hooks::Installed));
        // The app was moved.
        assert_eq!(status(&all, Path::new(MOVED)), Ok(Hooks::Partial));
        // Any one of the hooks is gone, or only one is there.
        for event in EVENTS.iter().map(|(event, ..)| *event).chain([START]) {
            let mut some = working();
            let one = some["hooks"].as_object_mut().unwrap().shift_remove(event).unwrap();
            assert_eq!(ours(&some.to_string()), Ok(Hooks::Partial), "{event}");
            let mut hooks = Map::new();
            hooks.insert(event.into(), one);
            assert_eq!(ours(&json!({ "hooks": hooks }).to_string()), Ok(Hooks::Partial), "{event}");
        }
        assert!(ours("{ bozuk").is_err());
    }

    #[test]
    fn an_install_without_the_subagent_hooks_is_completed() {
        let mut old = working();
        for event in SUBAGENT {
            old["hooks"].as_object_mut().unwrap().shift_remove(event).unwrap();
        }
        let text = old.to_string();
        assert_eq!(status(&text, Path::new(EXE)), Ok(Hooks::Partial));
        let new = add_ours(&text).unwrap();
        assert_eq!(parse(&new), working());
        assert_eq!(status(&new, Path::new(EXE)), Ok(Hooks::Installed));
        assert_eq!(remove_ours(&new).unwrap(), "{}");
    }

    fn question_group(command: &str) -> Value {
        json!({ "matcher": "AskUserQuestion", "hooks": [event_hook(command)] })
    }

    /// Everything is there but the hook for the tools, as after an update from 0.6.0.
    fn before_tools(json: &str) -> String {
        let mut old = parse(&add_ours(json).unwrap());
        assert_eq!(old["hooks"]["PreToolUse"].as_array_mut().unwrap().pop(), Some(tools_group(EXE)));
        serde_json::to_string_pretty(&old).unwrap() + if json.ends_with('\n') { "\n" } else { "" }
    }

    #[test]
    fn an_install_without_the_tools_hook_is_completed() {
        for user in [USER, "{}"] {
            let old = before_tools(user);
            assert_eq!(status(&old, Path::new(EXE)), Ok(Hooks::Partial));
            let new = add_ours(&old).unwrap();
            let groups = json!([question_group(EXE), tools_group(EXE)]);
            assert_eq!(parse(&new)["hooks"]["PreToolUse"], groups);
            assert_eq!(parse(&new), parse(&add_ours(user).unwrap()));
            assert_eq!(status(&new, Path::new(EXE)), Ok(Hooks::Installed));
            assert_eq!(add_ours(&new).unwrap(), new);
            // Both go, and so does the old one alone.
            for installed in [&new, &old] {
                assert_eq!(remove_ours(installed).unwrap(), user);
            }
            // The app was moved: both follow.
            let moved = parse(&add_hooks(&new, Path::new(MOVED)).unwrap());
            assert_eq!(moved["hooks"]["PreToolUse"], json!([question_group(MOVED), tools_group(MOVED)]));
        }
    }

    #[test]
    fn neither_hook_of_the_tools_stands_for_the_other() {
        for (kept, lost) in [(tools_group(EXE), question_group(EXE)), (question_group(EXE), tools_group(EXE))] {
            let mut some = working();
            some["hooks"]["PreToolUse"] = json!([kept]);
            let some = some.to_string();
            assert_eq!(status(&some, Path::new(EXE)), Ok(Hooks::Partial));
            assert_eq!(parse(&add_ours(&some).unwrap())["hooks"]["PreToolUse"], json!([kept, lost]));
        }
        // The question's is of the oldest kind.
        let old = json!([{ "matcher": "AskUserQuestion", "hooks": [{ "type": "http", "url": url() }] }]);
        let new = add_ours(&json!({ "hooks": { "PreToolUse": old } }).to_string()).unwrap();
        assert_eq!(parse(&new)["hooks"]["PreToolUse"], json!([question_group(EXE), tools_group(EXE)]));
        // On any other event it does not matter how the user has it called.
        let mut all = working();
        all["hooks"]["Stop"][0]["hooks"][0]["async"] = true.into();
        assert_eq!(status(&all.to_string(), Path::new(EXE)), Ok(Hooks::Installed));
    }

    #[test]
    fn the_two_hooks_are_told_apart_by_what_they_match() {
        let group = |matcher: Value, background: Value| {
            let mut hook = event_hook(EXE);
            hook["async"] = background;
            json!({ "matcher": matcher, "hooks": [hook] })
        };
        let added = |groups: Value| {
            let mut settings = working();
            settings["hooks"]["PreToolUse"] = groups;
            let after = add_ours(&settings.to_string()).unwrap();
            assert_eq!(status(&after, Path::new(EXE)), Ok(Hooks::Installed));
            assert_eq!(add_ours(&after).unwrap(), after);
            assert_eq!(remove_ours(&after).unwrap(), "{}");
            parse(&after)["hooks"]["PreToolUse"].clone()
        };
        let (question, tools) = (question_group(EXE), tools_group(EXE));
        // A question's hook that the user has put in the background is not that of the tools.
        for matcher in ["AskUserQuestion", "ExitPlanMode|AskUserQuestion", "^AskUserQuestion$", "*", ""] {
            let edited = group(json!(matcher), json!(true));
            assert_eq!(added(json!([edited])), json!([edited, tools]));
            assert_eq!(added(json!([edited, tools])), json!([edited, tools]));
        }
        // Without a matcher it hears of everything.
        let mut all = group(json!(null), json!(false));
        all.as_object_mut().unwrap().shift_remove("matcher");
        assert_eq!(added(json!([all])), json!([all, tools]));
        // That of the tools no longer in the background is no question's, and must not make Claude wait.
        for matcher in ["^(?!AskUserQuestion$).*", "^(?!(AskUserQuestion|Read)$).*", "Bash|Edit"] {
            let (sync, right) = (group(json!(matcher), json!(false)), group(json!(matcher), json!(true)));
            let mut settings = working();
            settings["hooks"]["PreToolUse"] = json!([question, sync]);
            assert_eq!(status(&settings.to_string(), Path::new(EXE)), Ok(Hooks::Partial));
            assert_eq!(added(json!([question, sync])), json!([question, right]));
            assert_eq!(added(json!([sync])), json!([right, question]));
        }
    }

    #[test]
    fn a_denial_is_heard_of_in_the_background() {
        let new = working()["hooks"]["PermissionDenied"].clone();
        let mut hook = event_hook(EXE);
        hook["async"] = true.into();
        assert_eq!(new, json!([{ "hooks": [hook] }]));
        let foreign = json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "echo" }] });
        let before = json!({ "hooks": { "PermissionDenied": [foreign] } });
        let before = serde_json::to_string_pretty(&before).unwrap();
        let after = add_ours(&before).unwrap();
        assert_eq!(parse(&after)["hooks"]["PermissionDenied"], json!([foreign, new[0]]));
        assert_eq!(remove_ours(&after).unwrap(), before);
        // One that Claude waits for is put right.
        let mut slow = working();
        slow["hooks"]["PermissionDenied"][0]["hooks"][0].as_object_mut().unwrap().shift_remove("async");
        assert_eq!(status(&slow.to_string(), Path::new(EXE)), Ok(Hooks::Partial));
        assert_eq!(parse(&add_ours(&slow.to_string()).unwrap()), working());
    }

    #[test]
    fn other_hooks_for_tools_are_kept() {
        let echo = json!({ "type": "command", "command": "echo", "async": true });
        let foreign = json!([
            { "matcher": "^(?!AskUserQuestion$).*", "hooks": [echo] },
            { "matcher": "Bash", "hooks": [echo, { "type": "command", "command": EXE, "args": ["--baska"], "async": true }] },
        ]);
        let settings = json!({ "hooks": { "PreToolUse": foreign } });
        let before = serde_json::to_string_pretty(&settings).unwrap();
        assert_eq!(status(&before, Path::new(EXE)), Ok(Hooks::Missing));
        let after = add_ours(&before).unwrap();
        let mut expected = foreign.clone();
        expected.as_array_mut().unwrap().extend([question_group(EXE), tools_group(EXE)]);
        assert_eq!(parse(&after)["hooks"]["PreToolUse"], expected);
        assert_eq!(add_ours(&after).unwrap(), after);
        assert_eq!(remove_ours(&after).unwrap(), before);
        // One that shares our group stays in it.
        let mut shared = parse(&after);
        shared["hooks"]["PreToolUse"][3]["hooks"].as_array_mut().unwrap().push(echo.clone());
        let left = parse(&remove_ours(&shared.to_string()).unwrap());
        let mut expected = foreign;
        expected.as_array_mut().unwrap().push(json!({ "matcher": "^(?!AskUserQuestion$).*", "hooks": [echo] }));
        assert_eq!(left["hooks"]["PreToolUse"], expected);
    }

    #[test]
    fn an_old_install_is_told_but_only_changed_when_asked() {
        let folder = Folder::new("update");
        let (files, exe) = (two_files(&folder), Path::new(EXE));
        let old = before_tools(USER);
        write(&files.used, &old);
        assert_eq!(status_in(&files, exe), Ok(Health { hooks: Hooks::Partial, blocker: None, http: false }));
        assert_eq!(fs::read_to_string(&files.used).unwrap(), old);
        assert_eq!(add_in(&files, exe), Ok(()));
        assert_eq!(status_in(&files, exe), Ok(Health { hooks: Hooks::Installed, blocker: None, http: false }));
        let once = fs::read_to_string(&files.used).unwrap();
        assert_eq!(add_in(&files, exe), Ok(()));
        assert_eq!(fs::read_to_string(&files.used).unwrap(), once);
        // One backup, of what was there before.
        assert_eq!(fs::read_dir(files.used.parent().unwrap()).unwrap().count(), 2);
        assert_eq!(remove_in(&files, exe), Ok(()));
        assert_eq!(fs::read_to_string(&files.used).unwrap(), USER);
    }

    #[test]
    fn blockers_are_named() {
        let of = |settings: Value| blocker(&settings.to_string()).unwrap();
        assert_eq!(blocker(""), Ok(None));
        assert_eq!(blocker(&add_ours(USER).unwrap()), Ok(None));
        assert_eq!(of(json!({ "disableAllHooks": true })), Some(Blocker::Disabled));
        assert_eq!(blocker("\u{feff}{\"disableAllHooks\": true}"), Ok(Some(Blocker::Disabled)));
        for other in [json!(false), json!("true"), json!(null)] {
            assert_eq!(of(json!({ "disableAllHooks": other })), None);
        }
        // Ours are commands, which this one says nothing about.
        assert_eq!(of(json!({ "allowedHttpHookUrls": [] })), None);
        for bad in ["{ bozuk", "[]"] {
            assert!(blocker(bad).is_err());
        }
    }

    #[test]
    fn foreign_session_start_hooks_are_kept() {
        let foreign = json!([
            { "matcher": "startup", "hooks": [{ "type": "command", "command": "echo" }] },
            { "hooks": [{ "type": "command", "command": r"C:\Baska\baska.exe", "args": ["--baslat"] }] },
            { "hooks": [{ "type": "command", "command": EXE, "args": ["--baska"] }] },
        ]);
        let settings = json!({ "hooks": { "SessionStart": foreign } });
        let before = serde_json::to_string_pretty(&settings).unwrap();
        let after = add_ours(&before).unwrap();
        let mut expected = foreign.clone();
        expected.as_array_mut().unwrap().push(start_group(EXE));
        assert_eq!(parse(&after)["hooks"]["SessionStart"], expected);
        assert_eq!(remove_ours(&after).unwrap(), before);
    }

    #[test]
    fn a_bom_is_kept() {
        let text = format!("\u{feff}{USER}");
        let added = add_ours(&text).unwrap();
        assert!(added.starts_with('\u{feff}') && !added[3..].contains('\u{feff}'));
        assert_eq!(remove_ours(&added).unwrap(), text);
    }

    #[test]
    fn invalid_json_is_error() {
        for bad in [
            "{",
            "// yorum\n{}",
            "{\"a\": 1,}",
            "[]",
            "{\"hooks\": []}",
            "{\"hooks\": null}",
            "{\"hooks\": {\"Stop\": {}}}",
            "{\"hooks\": {\"SessionStart\": {}}}",
        ] {
            assert!(add_ours(bad).is_err(), "{bad}");
            assert!(remove_ours(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keeps_key_order() {
        let after = add_ours(&format!("\u{feff}{USER}")).unwrap();
        assert!(after.starts_with('\u{feff}'));
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        for text in [after.clone(), remove_ours(&after).unwrap()] {
            let value = parse(&text);
            assert_eq!(keys(&value), ["zeta", "hooks", "alfa"]);
            assert_eq!(keys(&value["alfa"]), ["b", "a"]);
            assert_eq!(keys(&value["hooks"])[..2], ["Stop", "Notification"]);
        }
    }

    /// A fresh temporary folder, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("install-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn file_is_backed_up_and_replaced() {
        let folder = Folder::new("replace");
        let path = folder.0.join("settings.json");
        fs::write(&path, USER).unwrap();
        assert_eq!(update_file(&path, add_ours), Ok(true));
        assert_eq!(fs::read_to_string(&path).unwrap(), add_ours(USER).unwrap());
        let names = folder.names();
        assert_eq!((names.len(), names[0].as_str()), (2, "settings.json"));
        assert!(names[1].starts_with("settings.json.yedek-"));
        assert_eq!(fs::read_to_string(folder.0.join(&names[1])).unwrap(), USER);

        // Nothing to change: no new backup.
        assert_eq!(update_file(&path, add_ours), Ok(false));
        assert_eq!(folder.names(), names);
    }

    #[test]
    fn missing_file_is_created_only_when_adding() {
        let folder = Folder::new("missing");
        let path = folder.0.join(".claude").join("settings.json");
        assert_eq!(update_file(&path, remove_ours), Ok(false));
        assert!(folder.names().is_empty());
        assert_eq!(update_file(&path, add_ours), Ok(true));
        assert_eq!(parse(&fs::read_to_string(&path).unwrap()), working());
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn the_config_folder_wins_only_if_absolute() {
        let files = |config: Option<&str>| files(config.map(Into::into), Some(r"C:\Ev".into())).unwrap();
        let default = PathBuf::from(r"C:\Ev\.claude\settings.json");
        for unset in [None, Some(""), Some("ayar"), Some(r".\ayar"), Some(r"\ayar"), Some("D:ayar")] {
            let expected = Files { used: default.clone(), default: default.clone() };
            assert_eq!(files(unset), expected, "{unset:?}");
        }
        let used = PathBuf::from(r"D:\ayar\settings.json");
        assert_eq!(files(Some(r"D:\ayar")), Files { used, default });
        assert!(super::files(Some(r"D:\ayar".into()), None).is_err());
    }

    /// Settings in a config folder and in the default one, neither there yet.
    fn two_files(folder: &Folder) -> Files {
        let config = folder.0.join("ayar").into_os_string();
        files(Some(config), Some(folder.0.clone().into())).unwrap()
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn hooks_go_to_the_config_folder_and_leave_both() {
        let folder = Folder::new("config");
        let (files, exe) = (two_files(&folder), Path::new(EXE));
        // Nothing to clean, so nothing is made.
        assert_eq!(remove_in(&files, exe), Ok(()));
        assert!(folder.names().is_empty());

        let health = |hooks| Ok(Health { hooks, blocker: None, http: false });
        assert_eq!(status_in(&files, exe), health(Hooks::Missing));
        assert_eq!(add_in(&files, exe), Ok(()));
        assert_eq!(folder.names(), ["ayar"]);
        assert_eq!(status_in(&files, exe), health(Hooks::Installed));

        write(&files.default, &add_ours(USER).unwrap());
        assert_eq!(remove_in(&files, exe), Ok(()));
        assert_eq!(parse(&fs::read_to_string(&files.used).unwrap()), json!({}));
        assert_eq!(fs::read_to_string(&files.default).unwrap(), USER);
        assert_eq!(status_in(&files, exe), health(Hooks::Missing));
    }

    #[test]
    fn a_bad_file_does_not_keep_the_other_from_being_cleaned() {
        let folder = Folder::new("bad-one");
        let files = two_files(&folder);
        for (bad, good) in [(&files.used, &files.default), (&files.default, &files.used)] {
            write(bad, "{ bozuk");
            write(good, &add_ours(USER).unwrap());
            let error = remove_in(&files, Path::new(EXE)).unwrap_err();
            assert!(error.contains(&format!("{} değiştirilmedi. ", bad.display())), "{error}");
            assert!(error.contains(&format!("{} temizlendi.", good.display())), "{error}");
            assert_eq!(fs::read_to_string(bad).unwrap(), "{ bozuk");
            assert_eq!(fs::read_to_string(good).unwrap(), USER);
            // Nothing was taken out of the good one this time.
            let error = remove_in(&files, Path::new(EXE)).unwrap_err();
            assert!(!error.contains(&good.display().to_string()), "{error}");
        }
    }

    #[test]
    fn a_link_that_leads_nowhere_counts_as_missing_only_when_removing() {
        let folder = Folder::new("dangling");
        let files = two_files(&folder);
        write(&files.default, &add_ours(USER).unwrap());
        fs::create_dir_all(files.used.parent().unwrap()).unwrap();
        // A junction, because a link to a file takes rights that not every user has.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&files.used, &folder.0.join("yok")])
            .output();
        assert!(made.unwrap().status.success());
        assert!(files.used.is_symlink() && !files.used.exists());

        assert_eq!(remove_in(&files, Path::new(EXE)), Ok(()));
        assert_eq!(fs::read_to_string(&files.default).unwrap(), USER);
        assert!(add_in(&files, Path::new(EXE)).unwrap_err().text.contains("Bağlantı çözülemedi"));
        assert!(files.used.is_symlink() && !folder.0.join("yok").exists());
    }

    #[test]
    fn one_file_under_two_names_is_cleaned_once() {
        let folder = Folder::new("same");
        let config = folder.0.join(".CLAUDE").into_os_string();
        let files = files(Some(config), Some(folder.0.clone().into())).unwrap();
        assert_ne!(files.used, files.default);
        write(&files.default, "{ bozuk");
        let error = remove_in(&files, Path::new(EXE)).unwrap_err();
        assert_eq!(error.matches("JSON").count(), 1, "{error}");
        write(&files.default, &add_ours(USER).unwrap());
        assert_eq!(remove_in(&files, Path::new(EXE)), Ok(()));
        assert_eq!(fs::read_to_string(&files.default).unwrap(), USER);
        assert_eq!(fs::read_dir(files.default.parent().unwrap()).unwrap().count(), 2);
    }

    #[test]
    fn older_backups_are_never_overwritten() {
        let folder = Folder::new("backup");
        let path = folder.0.join("settings.json");
        backup(&path, "1", "t").unwrap();
        backup(&path, "2", "t").unwrap();
        assert_eq!(folder.names(), ["settings.json.yedek-t", "settings.json.yedek-t-2"]);
        assert_eq!(fs::read_to_string(folder.0.join("settings.json.yedek-t")).unwrap(), "1");
    }

    #[test]
    fn a_file_changed_meanwhile_is_left_alone() {
        for before in [Some(USER), None] {
            let folder = Folder::new("meanwhile");
            let path = folder.0.join("settings.json");
            if let Some(before) = before {
                fs::write(&path, before).unwrap();
            }
            let result = update_file(&path, |json| {
                fs::write(&path, "{}").unwrap();
                add_ours(json)
            });
            assert!(result.unwrap_err().contains("başka bir program"));
            assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
            assert!(!folder.names().iter().any(|name| name.contains(".gecici-")));
        }
    }

    #[test]
    fn errors_leave_the_file_alone() {
        let folder = Folder::new("error");
        let path = folder.0.join("settings.json");
        fs::write(&path, "{ bozuk").unwrap();
        assert!(update_file(&path, add_ours).is_err());
        assert_eq!(folder.names(), ["settings.json"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ bozuk");

        // The temporary file cannot be written.
        fs::write(&path, USER).unwrap();
        fs::create_dir(sibling(&path, &format!(".gecici-{}", std::process::id()))).unwrap();
        assert!(update_file(&path, add_ours).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), USER);
    }

    #[test]
    fn only_names_that_a_backup_can_have_are_taken_for_one() {
        let of = |name: &str| backup_of(name, "settings.json");
        assert_eq!(of("settings.json.yedek-20260102-030405"), Some(("20260102-030405".into(), 1)));
        assert_eq!(of("settings.json.yedek-20260102-030405-12"), Some(("20260102-030405".into(), 12)));
        assert_eq!(of("settings.json.yedek-20260102-030405-100"), Some(("20260102-030405".into(), 100)));
        assert!(backup_of(&format!("a.yedek-{}", stamp()), "a").is_some());
        for name in [
            "settings.json", "settings.json.yedek-", "settings.json.yedek-20260102", "settings.json.yedek",
            "settings.json.yedek-20260102-03040", "settings.json.yedek-20260102-0304056",
            "settings.json.yedek-20260102_030405", "settings.json.yedek-2026010a-030405",
            "settings.json.yedek-20260102-030405-", "settings.json.yedek-20260102-030405-1",
            "settings.json.yedek-20260102-030405-02", "settings.json.yedek-20260102-030405-+2",
            "settings.json.yedek-20260102-030405-101", "settings.json.yedek-20260102-030405-2-3",
            "settings.json.yedek-20260102-030405.txt", "settings.json.yedek-20260102-030405 (1)",
            "settings.local.json.yedek-20260102-030405", "a.settings.json.yedek-20260102-030405",
            "settings.json.yedek-20260102-03040ğ", "settings.json.bak-20260102-030405",
        ] {
            assert_eq!(of(name), None, "{name}");
        }
    }

    #[test]
    fn only_the_newest_of_our_backups_are_kept() {
        let folder = Folder::new("prune");
        let path = folder.0.join("settings.json");
        let put = |name: &str| fs::write(folder.0.join(name), name).unwrap();
        put("settings.json");
        let day = |day: u32| format!("settings.json.yedek-202001{day:02}-000000");
        (1..=6).for_each(|n| put(&day(n)));
        // By number and not by letter.
        let numbered = |n: u32| format!("{}-{n}", day(6));
        [2, 9, 10].iter().for_each(|n| put(&numbered(*n)));
        let mut foreign = vec![
            "hooks.json.yedek-20200101-000000", "settings.json.yedek-20200101-000000.txt",
            "settings.json.yedek-20200101-000000-son", "settings.json.yedek-eski",
        ];
        foreign.iter().for_each(|name| put(name));
        foreign.push("settings.json.yedek-20190101-000000");
        fs::create_dir(folder.0.join(foreign[4])).unwrap();

        // Made now, by a clock that is far behind.
        let newest = backup(&path, "x", "20010101-000000").unwrap();
        prune(&path, &newest);
        let mut kept: Vec<String> = foreign.iter().map(|name| name.to_string()).collect();
        kept.extend(["settings.json".into(), "settings.json.yedek-20010101-000000".into(), day(6)]);
        kept.extend([2, 9, 10].map(numbered));
        kept.sort();
        assert_eq!(folder.names(), kept);
    }

    #[test]
    fn changing_a_file_again_and_again_leaves_five_backups() {
        let folder = Folder::new("many");
        let path = folder.0.join("settings.json");
        fs::write(&path, "0").unwrap();
        for i in 1..=8 {
            assert_eq!(update_file(&path, |_| Ok(i.to_string())), Ok(true));
            assert_eq!(folder.names().len(), 1 + BACKUPS.min(i));
        }
        // What was there right before the last change is among them.
        let texts = folder.names().into_iter().map(|name| fs::read_to_string(folder.0.join(name)).unwrap());
        assert!(texts.into_iter().any(|text| text == "7"));
    }

    #[test]
    fn a_change_that_fails_deletes_no_backup() {
        let folder = Folder::new("prune-fail");
        let path = folder.0.join("settings.json");
        fs::write(&path, USER).unwrap();
        (1..=7).for_each(|n| fs::write(sibling(&path, &format!(".yedek-2020010{n}-000000")), "").unwrap());
        let result = update_file(&path, |json| {
            fs::write(&path, "{}").unwrap();
            add_ours(json)
        });
        assert!(result.is_err());
        assert_eq!(folder.names().len(), 9);
    }

    #[test]
    fn the_file_and_its_backup_keep_who_may_open_it() {
        let folder = Folder::new("rights");
        let path = folder.0.join("settings.json");
        let rights = |path: &Path| rights(&File::open(path).unwrap()).unwrap();
        fs::write(&path, USER).unwrap();
        let inherited = rights(&path);
        // One more beside those of the folder, and then only its owner.
        for (change, times) in [(&["/deny", "*S-1-5-32-546:W"][..], 1), (&["/inheritance:r", "/grant:r", "*S-1-3-4:F"], 2)] {
            let set = std::process::Command::new("icacls").arg(&path).args(change).output();
            assert!(set.unwrap().status.success());
            let own = rights(&path);
            assert_ne!(own, inherited);
            let edit = |json: &str| Ok(format!("{json} "));
            assert_eq!(update_file(&path, edit), Ok(true));
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{USER}{}", " ".repeat(times)));
            assert_eq!(rights(&path), own);
            let backups: Vec<_> = folder.names().into_iter().filter(|name| name.contains(".yedek-")).collect();
            assert_eq!(backups.len(), times);
            assert!(backups.iter().any(|name| rights(&folder.0.join(name)) == own));
        }
        // A new file has those of the folder, as ever.
        let new = folder.0.join("yeni.json");
        assert_eq!(update_file(&new, add_ours), Ok(true));
        assert_eq!(rights(&new), inherited);
    }

    fn icacls(path: &Path, args: &[&str]) {
        let set = std::process::Command::new("icacls").arg(path).args(args).output();
        assert!(set.unwrap().status.success());
    }

    #[test]
    fn without_the_rights_of_the_original_nothing_is_written() {
        let folder = Folder::new("refuse");
        let path = folder.0.join("settings.json");
        fs::write(&path, USER).unwrap();
        icacls(&path, &["/inheritance:r", "/grant:r", "*S-1-3-4:F"]);
        // New files here may be used by their owner, but not given other rights.
        icacls(&folder.0, &["/inheritance:r", "/grant:r", "*S-1-3-4:(OI)(CI)M"]);
        let error = update_file(&path, add_ours).unwrap_err();
        assert!(error.contains("Yedek alınamadı") && error.contains("erişim izinleri"), "{error}");
        assert_eq!(folder.names(), ["settings.json"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), USER);
        assert!(replace(&path, "x").is_err());
        assert_eq!(folder.names(), ["settings.json"]);

        // One that has just what the folder gives goes through, as does a new one.
        let plain = folder.0.join("yeni.json");
        assert_eq!(update_file(&plain, add_ours), Ok(true));
        assert_eq!(update_file(&plain, remove_ours), Ok(true));
        assert_eq!(folder.names().len(), 3);
    }

    #[test]
    fn a_long_path_keeps_its_rights_too() {
        let folder = Folder::new("long");
        let deep = folder.0.join("a".repeat(120)).join("b".repeat(120));
        fs::create_dir_all(&deep).unwrap();
        let path = deep.join("settings.json");
        assert!(path.as_os_str().len() > 260);
        fs::write(&path, USER).unwrap();
        icacls(&fs::canonicalize(&path).unwrap(), &["/inheritance:r", "/grant:r", "*S-1-3-4:F"]);
        let of = |path: &Path| rules(&rights(&File::open(path).unwrap()).unwrap()).unwrap();
        let own = of(&path);
        assert_eq!(update_file(&path, add_ours), Ok(true));
        assert_eq!(of(&path), own);
    }

    #[test]
    fn rights_count_as_equal_only_if_they_let_the_same_people_in() {
        // One entry; `control` has the bits, `flags` those of the entry, `who` the last number of it.
        let some = |control: u8, flags: u8, who: u8, room: u8| {
            let mut all = vec![1, 0, 4, 0x80 | control, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0];
            all.extend([2, 0, 28 + room, 0, 1, 0, 0, 0, 0, flags, 20, 0, 255, 1, 31, 0]);
            all.extend([1, 1, 0, 0, 0, 0, 0, 1, who, 0, 0, 0]);
            all.extend(vec![0; room.into()]);
            all
        };
        let plain = rules(&some(0, 0, 0, 0)).unwrap();
        for same in [some(4, 0, 0, 0), some(0, 0x10, 0, 0), some(0, 0, 0, 8)] {
            assert_eq!(rules(&same).unwrap(), plain);
        }
        let mut everyone = some(0, 0, 0, 0);
        everyone[16] = 0;
        for other in [some(0x10, 0, 0, 0), some(0, 0x08, 0, 0), some(0, 0, 1, 0), everyone] {
            assert_ne!(rules(&other).unwrap(), plain);
        }
        for cut in 0..48 {
            assert!(rules(&some(0, 0, 0, 0)[..cut]).is_none(), "{cut}");
        }
    }
}
