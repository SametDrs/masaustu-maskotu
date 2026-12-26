//! What the user chose in the settings window, kept as JSON in the app's data folder.

use crate::install;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// How long an unanswered alert takes from stage to stage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Patience {
    Calm,
    #[default]
    Normal,
    Hasty,
}

impl Patience {
    /// Every stage time is multiplied by this.
    pub fn factor(self) -> f64 {
        match self {
            Patience::Calm => 2.0,
            Patience::Normal => 1.0,
            Patience::Hasty => 0.5,
        }
    }
}

/// Where the feet of the resting creature are, as a share of the work area.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Home {
    pub x: f64,
    pub y: f64,
}

impl Home {
    pub fn valid(&self) -> bool {
        // Never true for NaN.
        (0.0..=1.0).contains(&self.x) && (0.0..=1.0).contains(&self.y)
    }
}

/// Whether it can be the name of a monitor. An unknown one is fine: it may only be unplugged.
pub fn screen_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 64 && !name.contains(char::is_control)
}

/// Where on the width of the work area it may stroll, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Range {
    pub start: u8,
    pub end: u8,
}

impl Range {
    pub fn valid(&self) -> bool {
        self.end <= 100 && self.end.checked_sub(self.start).is_some_and(|width| width >= 10)
    }
}

/// The most phrases of the user for one occasion, and the most characters of each. As in lines.ts.
const MOST_LINES: usize = 20;
const LONGEST_LINE: usize = 80;

/// The user's own phrases, said besides the built-in ones.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lines {
    pub wake: Vec<String>,
    pub hit: Vec<String>,
    pub shake: Vec<String>,
    pub throw: Vec<String>,
    pub land: Vec<String>,
}

/// New phrases for some occasions. Those of the others stay.
#[derive(Debug, Default, Deserialize)]
pub struct LinesChange {
    wake: Option<Vec<String>>,
    hit: Option<Vec<String>>,
    shake: Option<Vec<String>>,
    throw: Option<Vec<String>>,
    land: Option<Vec<String>>,
}

impl LinesChange {
    pub fn apply(self, to: Lines) -> Lines {
        Lines {
            wake: self.wake.unwrap_or(to.wake),
            hit: self.hit.unwrap_or(to.hit),
            shake: self.shake.unwrap_or(to.shake),
            throw: self.throw.unwrap_or(to.throw),
            land: self.land.unwrap_or(to.land),
        }
        .cleaned()
    }
}

impl Lines {
    /// Trimmed, without the blank ones, and within the limits.
    pub fn cleaned(self) -> Self {
        fn clean(lines: Vec<String>) -> Vec<String> {
            lines
                .iter()
                .map(|line| {
                    let line = line.replace(char::is_control, " ");
                    let cut: String = line.trim().chars().take(LONGEST_LINE).collect();
                    cut.trim_end().to_owned()
                })
                .filter(|line| !line.is_empty())
                .take(MOST_LINES)
                .collect()
        }
        Self {
            wake: clean(self.wake),
            hit: clean(self.hit),
            shake: clean(self.shake),
            throw: clean(self.throw),
            land: clean(self.land),
        }
    }

    /// Whatever is no phrase is left out.
    fn parse(value: Option<&Value>) -> Self {
        let list = |key: &str| {
            let entries = value.and_then(|value| value.get(key)).and_then(Value::as_array);
            let texts = entries.into_iter().flatten().filter_map(Value::as_str);
            texts.map(str::to_owned).collect()
        };
        Self {
            wake: list("wake"),
            hit: list("hit"),
            shake: list("shake"),
            throw: list("throw"),
            land: list("land"),
        }
        .cleaned()
    }
}

/// The last version that was about to be installed over this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tried {
    pub version: String,
    /// In seconds since 1970.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Settings {
    /// `None`: the user's own mascot if there is one, otherwise the built-in.
    pub mascot: Option<String>,
    pub sound: bool,
    /// 0 to 100.
    pub volume: u8,
    /// Whether an unanswered request pauses the video.
    pub pause: bool,
    pub patience: Patience,
    /// `None` until the creature is dragged.
    pub home: Option<Home>,
    /// Windows' name of the monitor `home` is on; `None` for the primary. It may be unplugged.
    pub screen: Option<String>,
    /// `None`: it strolls only near its home.
    pub range: Option<Range>,
    /// The most little ones shown for subagents: one of `HELPER_LIMITS`.
    pub helpers: u8,
    /// Whether Ctrl+Alt+Y answers the shown alert.
    pub shortcut: bool,
    /// Whether an alert lingers at its bubble while the user is not absorbed.
    pub linger: bool,
    /// Whether new versions are looked for and installed. Without it nothing goes to the internet.
    pub update: bool,
    /// Whether recordings and shared screens show neither the creature nor the settings window.
    pub hide_from_capture: bool,
    /// The longest throw, in CSS pixels; 0 without one.
    pub throw_record: u32,
    pub lines: Lines,
    /// The version of the app that last told that nothing is linked. Not for the pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub met: Option<String>,
    /// Not for the pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tried: Option<Tried>,
}

/// Off, a few, or (255) all of them.
pub const HELPER_LIMITS: [u8; 5] = [0, 2, 4, 8, u8::MAX];

/// No throw gets this far.
const MOST_THROWN: u32 = 1_000_000;

impl Default for Settings {
    fn default() -> Self {
        Self {
            mascot: None,
            sound: true,
            volume: 50,
            pause: true,
            patience: Patience::Normal,
            home: None,
            screen: None,
            range: None,
            helpers: 4,
            shortcut: true,
            linger: true,
            update: true,
            hide_from_capture: false,
            throw_record: 0,
            lines: Lines::default(),
            met: None,
            tried: None,
        }
    }
}

impl Settings {
    /// Whether a throw this long is a new record.
    pub fn beaten_by(&self, throw: u32) -> bool {
        throw > self.throw_record && throw <= MOST_THROWN
    }

    /// Whatever cannot be used, up to the whole text, is replaced by its default.
    fn parse(text: &str) -> Self {
        fn field<T: DeserializeOwned>(value: &Value, key: &str) -> Option<T> {
            T::deserialize(value.get(key)?).ok()
        }
        let value = value(text).unwrap_or_default();
        let default = Self::default();
        Self {
            mascot: field(&value, "mascot"),
            sound: field(&value, "sound").unwrap_or(default.sound),
            volume: field(&value, "volume").filter(|v| *v <= 100).unwrap_or(default.volume),
            pause: field(&value, "pause").unwrap_or(default.pause),
            patience: field(&value, "patience").unwrap_or(default.patience),
            home: field(&value, "home").filter(Home::valid),
            screen: field(&value, "screen").filter(|name: &String| screen_name(name)),
            range: field(&value, "range").filter(Range::valid),
            helpers: field(&value, "helpers")
                .filter(|v| HELPER_LIMITS.contains(v))
                .unwrap_or(default.helpers),
            shortcut: field(&value, "shortcut").unwrap_or(default.shortcut),
            linger: field(&value, "linger").unwrap_or(default.linger),
            update: field(&value, "update").unwrap_or(default.update),
            hide_from_capture: field(&value, "hide_from_capture")
                .unwrap_or(default.hide_from_capture),
            throw_record: field(&value, "throw_record")
                .filter(|v| *v <= MOST_THROWN)
                .unwrap_or(default.throw_record),
            lines: Lines::parse(value.get("lines")),
            met: field(&value, "met"),
            tried: field(&value, "tried"),
        }
    }
}

fn value(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// What was found where the settings are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// Settings, or no file yet.
    Usable,
    /// A file that says nothing. It is copied before it is written over.
    Broken,
    /// A file that could not be read. It may well be in order, so it is never written over.
    Locked,
}

/// How often a file that cannot be read is tried again, and how long after: another program may be
/// looking at it just now.
const RETRIES: u32 = 10;
const RETRY: Duration = Duration::from_millis(50);

/// Only without a file are the settings those of a new user. Whoever has one may have switched
/// updating off in it, so as long as that is not known nothing goes to the internet.
fn read(path: &Path) -> (Settings, Found) {
    let unknown = Settings { update: false, ..Settings::default() };
    let mut bytes = std::fs::read(path);
    for _ in 0..RETRIES {
        if !bytes.as_ref().is_err_and(|error| error.kind() != ErrorKind::NotFound) {
            break;
        }
        std::thread::sleep(RETRY);
        bytes = std::fs::read(path);
    }
    match bytes {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) if value(text).is_some_and(|value| value.is_object()) => {
                (Settings::parse(text), Found::Usable)
            }
            _ => (unknown, Found::Broken),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => (Settings::default(), Found::Usable),
        Err(error) => {
            eprintln!("settings: {error}");
            (unknown, Found::Locked)
        }
    }
}

pub struct Store {
    /// `None` if Windows names no folder for it: then nothing outlives the app.
    path: Option<PathBuf>,
    settings: Mutex<(Settings, Found)>,
}

impl Store {
    pub fn load(path: Option<PathBuf>) -> Self {
        let found = path.as_deref().map(read);
        Self { path, settings: Mutex::new(found.unwrap_or((Settings::default(), Found::Usable))) }
    }

    pub fn get(&self) -> Settings {
        self.with(Settings::clone)
    }

    /// Uses the settings while nobody can change them, so that what is done with them never
    /// overtakes a change.
    pub fn with<T>(&self, act: impl FnOnce(&Settings) -> T) -> T {
        act(&self.settings.lock().unwrap_or_else(PoisonError::into_inner).0)
    }

    /// Changes one after the other are told in that order. A change that could not be saved still
    /// counts until the app ends.
    pub fn change(
        &self,
        edit: impl FnOnce(&mut Settings),
        tell: impl FnOnce(&Settings),
    ) -> Result<(), String> {
        let mut kept = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        let (settings, found) = &mut *kept;
        edit(settings);
        tell(settings);
        self.save(settings, found).map_err(|e| format!("Ayar kaydedilemedi ({e})."))
    }

    fn save(&self, settings: &Settings, found: &mut Found) -> std::io::Result<()> {
        let path = self.path.as_ref().ok_or(ErrorKind::NotFound)?;
        match found {
            Found::Usable => {}
            Found::Broken => drop(std::fs::copy(path, install::sibling(path, ".bozuk"))?),
            Found::Locked => {
                return Err(Error::other("ayar dosyası açılışta okunamadı; uygulamayı yeniden başlat"));
            }
        }
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        install::replace(path, &serde_json::to_string_pretty(settings)?)?;
        *found = Found::Usable;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_broken_or_strange_files_give_the_defaults() {
        let path = std::env::temp_dir().join(format!("ayar-yok-{}.json", std::process::id()));
        assert_eq!(Store::load(None).get(), Settings::default());
        assert_eq!(Store::load(Some(path.clone())).get(), Settings::default());
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        // It may have said not to update.
        let unknown = Settings { update: false, ..Settings::default() };
        assert_eq!(Store::load(Some(path.clone())).get(), unknown);
        std::fs::remove_file(&path).unwrap();
        for text in ["", "{ bozuk", "[]", "null", "7", r#"{"baska": {"x": 1}}"#] {
            assert_eq!(Settings::parse(text), Settings::default(), "{text}");
        }
    }

    /// A folder of its own, gone at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("ayar-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        fn file(&self) -> PathBuf {
            self.0.join("ayarlar.json")
        }
        fn names(&self) -> Vec<String> {
            let entries = std::fs::read_dir(&self.0).unwrap();
            let mut names: Vec<_> =
                entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Opens the file so that nobody else can.
    fn seize(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    #[test]
    fn a_file_that_cannot_be_read_neither_allows_updates_nor_is_written_over() {
        let folder = Folder::new("kilitli");
        let text = r#"{"update": false, "volume": 7}"#;
        std::fs::write(folder.file(), text).unwrap();
        let other = seize(&folder.file());
        let store = Store::load(Some(folder.file()));
        assert!(!store.get().update);
        // The other program has let go, but what the file says is still not known here.
        drop(other);
        let result = store.change(|s| s.sound = false, |_| {});
        assert!(result.unwrap_err().contains("okunamadı"));
        assert!(!store.get().sound);
        assert_eq!(std::fs::read_to_string(folder.file()).unwrap(), text);
        assert_eq!(folder.names(), ["ayarlar.json"]);
    }

    #[test]
    fn a_file_that_is_only_busy_for_a_moment_is_read() {
        let folder = Folder::new("mesgul");
        std::fs::write(folder.file(), r#"{"update": false, "volume": 7}"#).unwrap();
        let other = seize(&folder.file());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(RETRY * 2);
                drop(other);
            });
            let store = Store::load(Some(folder.file()));
            assert_eq!((store.get().volume, store.get().update), (7, false));
            store.change(|s| s.volume = 8, |_| {}).unwrap();
        });
        assert_eq!(Store::load(Some(folder.file())).get().volume, 8);
    }

    #[test]
    fn a_broken_file_allows_no_updates_and_is_copied_before_it_is_written_over() {
        for text in ["", "{ bozuk", r#"{"update": false, "vol"#, "[]", "null"] {
            let folder = Folder::new("bozuk");
            std::fs::write(folder.file(), text).unwrap();
            let store = Store::load(Some(folder.file()));
            assert!(!store.get().update, "{text}");
            assert_eq!(folder.names(), ["ayarlar.json"], "nothing is written before a change");
            store.change(|s| s.volume = 8, |_| {}).unwrap();
            let copy = folder.0.join("ayarlar.json.bozuk");
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), text);
            // Not before the user says so, also after a restart.
            let next = Store::load(Some(folder.file()));
            assert_eq!((next.get().volume, next.get().update), (8, false));
            // The copy is of the broken file, not of the new one.
            store.change(|s| s.update = true, |_| {}).unwrap();
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), text);
            assert!(Store::load(Some(folder.file())).get().update);
        }
    }

    #[test]
    fn a_change_waits_for_what_is_done_with_the_settings() {
        let store = Store::load(None);
        let applied = Mutex::new(Vec::new());
        let apply = |settings: &Settings| applied.lock().unwrap().push(settings.shortcut);
        std::thread::scope(|scope| {
            store.with(|settings| {
                scope.spawn(|| store.change(|s| s.shortcut = false, apply));
                std::thread::sleep(std::time::Duration::from_millis(50));
                apply(settings);
            });
        });
        assert_eq!(*applied.lock().unwrap(), [true, false]);
    }

    #[test]
    fn a_bad_value_costs_only_itself() {
        let text = r#"{"mascot": 5, "sound": "evet", "volume": 101, "pause": false, "patience": "deli",
            "home": {"x": 1.2, "y": 0.5}, "yeni": true}"#;
        assert_eq!(Settings::parse(text), Settings { pause: false, ..Settings::default() });
        for volume in ["-1", "300", "1.5", "null"] {
            assert_eq!(Settings::parse(&format!(r#"{{"volume": {volume}}}"#)).volume, 50);
        }
        for home in [r#"{"x": 0.5}"#, r#"{"x": -0.1, "y": 1}"#, r#"{"x": 1e999, "y": 1}"#, "3"] {
            assert_eq!(Settings::parse(&format!(r#"{{"home": {home}}}"#)).home, None);
        }
        assert!(!Home { x: f64::NAN, y: 0.5 }.valid());
    }

    #[test]
    fn a_screen_is_taken_only_with_a_sane_name() {
        let screen = |text: &str| Settings::parse(&format!(r#"{{"volume": 7, "screen": {text}}}"#));
        assert_eq!(screen(r#""\\\\.\\DISPLAY2""#).screen.as_deref(), Some(r"\\.\DISPLAY2"));
        let long = format!("\"{}\"", "x".repeat(65));
        for text in ["null", "2", r#""""#, r#""  ""#, r#""a\u0000""#, "[]", &long] {
            assert_eq!(screen(text), Settings { volume: 7, ..Settings::default() }, "{text}");
        }
        assert!(screen_name(&"ü".repeat(64)) && !screen_name(&"ü".repeat(65)));
    }

    #[test]
    fn range_is_taken_only_when_usable() {
        let range = |text: &str| Settings::parse(&format!(r#"{{"range": {text}}}"#)).range;
        assert_eq!(range(r#"{"start": 0, "end": 100}"#), Some(Range { start: 0, end: 100 }));
        assert_eq!(range(r#"{"start": 40, "end": 50}"#), Some(Range { start: 40, end: 50 }));
        for text in [
            r#"{"start": 41, "end": 50}"#,
            r#"{"start": 60, "end": 20}"#,
            r#"{"start": 0, "end": 101}"#,
            r#"{"start": -5, "end": 50}"#,
            r#"{"start": 0.5, "end": 50}"#,
            r#"{"start": 10}"#,
            "null",
            "7",
        ] {
            assert_eq!(range(text), None, "{text}");
        }
        assert_eq!(Settings::default().range, None);
    }

    #[test]
    fn helpers_takes_only_the_offered_limits() {
        let helpers = |text: &str| Settings::parse(&format!(r#"{{"helpers": {text}}}"#)).helpers;
        for limit in [0, 2, 4, 8, 255] {
            assert_eq!(helpers(&limit.to_string()), limit);
        }
        for text in ["1", "3", "16", "254", "256", "-1", "2.5", r#""8""#, "null"] {
            assert_eq!(helpers(text), 4, "{text}");
        }
        assert_eq!(Settings::default().helpers, 4);
    }

    #[test]
    fn the_shortcut_is_on_unless_switched_off() {
        for text in ["{}", r#"{"shortcut": "hayır"}"#, r#"{"shortcut": null}"#] {
            assert!(Settings::parse(text).shortcut, "{text}");
        }
        assert!(!Settings::parse(r#"{"shortcut": false}"#).shortcut);
    }

    #[test]
    fn lingering_is_on_unless_switched_off() {
        // The first is a file from before there was such a setting.
        let old = r#"{"mascot": null, "sound": true, "volume": 50, "pause": true, "patience": "normal",
            "home": null, "range": null, "helpers": 4, "shortcut": true}"#;
        for text in [old, "{}", r#"{"linger": 1}"#, r#"{"linger": null}"#] {
            assert_eq!(Settings::parse(text), Settings::default(), "{text}");
        }
        assert!(Settings::default().linger);
        assert_eq!(Settings::parse(r#"{"met": 4, "linger": true}"#), Settings::default());
        assert!(!Settings::parse(r#"{"linger": false}"#).linger);
    }

    #[test]
    fn updating_is_on_unless_switched_off() {
        // The first is a file from before there was such a setting.
        let old = r#"{"mascot": null, "sound": true, "volume": 50, "pause": true, "patience": "normal",
            "home": null, "range": null, "helpers": 4, "shortcut": true, "linger": true}"#;
        for text in [old, "{}", r#"{"update": 0}"#, r#"{"update": null}"#] {
            assert_eq!(Settings::parse(text), Settings::default(), "{text}");
        }
        assert!(Settings::default().update);
        assert!(!Settings::parse(r#"{"update": false}"#).update);
        // A note that makes no sense is none.
        for tried in [r#""0.5.0""#, r#"{"version": "0.5.0"}"#, r#"{"version": "0.5.0", "at": -1}"#] {
            assert_eq!(Settings::parse(&format!(r#"{{"tried": {tried}}}"#)), Settings::default());
        }
    }

    #[test]
    fn hiding_from_captures_is_off_unless_switched_on() {
        for text in ["{}", r#"{"hide_from_capture": 1}"#, r#"{"hide_from_capture": "true"}"#] {
            assert_eq!(Settings::parse(text), Settings::default(), "{text}");
        }
        assert!(!Settings::default().hide_from_capture);
        assert!(Settings::parse(r#"{"hide_from_capture": true}"#).hide_from_capture);
    }

    #[test]
    fn a_strange_record_is_none_and_costs_only_itself() {
        for record in ["-1", "1000001", "1e30", "99999999999", "3240.5", r#""3240""#, "null", "[]", "{}"] {
            let text = format!(r#"{{"volume": 7, "throw_record": {record}}}"#);
            assert_eq!(Settings::parse(&text), Settings { volume: 7, ..Settings::default() }, "{text}");
        }
        assert_eq!(Settings::parse("{}").throw_record, 0);
        assert_eq!(Settings::parse(r#"{"throw_record": 3240}"#).throw_record, 3240);
    }

    #[test]
    fn only_a_longer_throw_beats_the_record() {
        let settings = Settings { throw_record: 900, ..Settings::default() };
        assert!(settings.beaten_by(901) && settings.beaten_by(MOST_THROWN));
        for throw in [0, 899, 900, MOST_THROWN + 1, u32::MAX] {
            assert!(!settings.beaten_by(throw), "{throw}");
        }
    }

    #[test]
    fn own_lines_are_trimmed_and_limited() {
        let long = "🐢".repeat(81);
        let many: Vec<String> = (0..25).map(|i| i.to_string()).collect();
        let lines = Lines {
            wake: vec!["  bir ".into(), "".into(), " \t".into(), "a\nb".into()],
            hit: vec![long, "ş".repeat(80)],
            shake: many,
            ..Lines::default()
        }
        .cleaned();
        assert_eq!(lines.wake, ["bir", "a b"]);
        assert_eq!(lines.hit, ["🐢".repeat(80), "ş".repeat(80)]);
        assert_eq!((lines.shake.len(), lines.shake[19].as_str()), (20, "19"));
    }

    #[test]
    fn a_change_of_one_list_leaves_the_others() {
        let kept = Lines { wake: vec!["bir".into()], hit: vec!["iki".into()], ..Lines::default() };
        let change: LinesChange = serde_json::from_str(r#"{"hit": [" üç "], "land": []}"#).unwrap();
        let changed = Lines { hit: vec!["üç".into()], ..kept.clone() };
        assert_eq!(change.apply(kept), changed);
    }

    #[test]
    fn bad_lines_cost_only_themselves() {
        for text in ["null", "7", r#""bir""#, "[]", "{}", r#"{"wake": "bir", "hit": 3}"#] {
            let text = format!(r#"{{"volume": 7, "lines": {text}}}"#);
            assert_eq!(Settings::parse(&text), Settings { volume: 7, ..Settings::default() }, "{text}");
        }
        let text = r#"{"lines": {"wake": [1, " bir ", null, ""], "throw": ["uç"], "land": {}}}"#;
        let lines = Lines { wake: vec!["bir".into()], throw: vec!["uç".into()], ..Lines::default() };
        assert_eq!(Settings::parse(text), Settings { lines, ..Settings::default() });
    }

    #[test]
    fn changes_survive_a_restart() {
        let folder = std::env::temp_dir().join(format!("ayar-{}", std::process::id()));
        let path = folder.join("alt").join("ayarlar.json");
        let expected = Settings {
            mascot: Some("havai".into()),
            sound: false,
            volume: 0,
            pause: false,
            patience: Patience::Calm,
            home: Some(Home { x: 0.123456789, y: 1.0 }),
            screen: Some(r"\\.\DISPLAY2".into()),
            range: Some(Range { start: 5, end: 60 }),
            helpers: 255,
            shortcut: false,
            linger: false,
            update: false,
            hide_from_capture: true,
            throw_record: 3240,
            lines: Lines { land: vec!["Yine!".into()], ..Lines::default() },
            met: Some("0.0.1".into()),
            tried: Some(Tried { version: "0.0.2".into(), at: 1_800_000_000 }),
        };
        let store = Store::load(Some(path.clone()));
        let mut told = None;
        store.change(|s| *s = expected.clone(), |s| told = Some(s.clone())).unwrap();
        assert_eq!(told.as_ref(), Some(&expected));
        assert_eq!(Store::load(Some(path.clone())).get(), expected);
        store.change(|s| s.home = None, |_| {}).unwrap();
        assert_eq!(Store::load(Some(path.clone())).get(), Settings { home: None, ..expected });
        // Nothing but the file itself is left behind.
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_change_that_cannot_be_saved_still_counts() {
        let path = std::env::temp_dir().join(format!("ayar-klasor-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        for path in [Some(path.clone()), None] {
            let store = Store::load(path);
            assert!(store.change(|s| s.sound = false, |_| {}).is_err());
            assert!(!store.get().sound);
        }
        std::fs::remove_dir_all(&path).unwrap();
    }
}
