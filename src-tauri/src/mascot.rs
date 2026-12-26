//! The mascots: the Claude one, in the user's own folder or installed with the app, the built-in ones
//! and those added in the settings window.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};

/// The Claude mascot from a folder, the user's own or the installed one. Settings files hold this id.
pub const OWN: &str = "benim";
const BUILT_IN: [&str; 2] = ["pitir", "havai"];
const MOODS: [&str; 6] = ["work", "wait", "done", "sleep", "angry", "sulk"];
/// What it does at work. There is no slot for these: a mascot without such a picture shows `work`.
const JOBS: [&str; 4] = ["read", "edit", "run", "web"];
/// In a draft, the picture for every mood without one of its own.
const MAIN: &str = "main";
/// Written last, so a folder without it was never finished.
const ABOUT: &str = "maskot.json";
const LIMIT: u64 = 5 * 1024 * 1024;
/// For `ABOUT`, which only holds a name.
const ABOUT_LIMIT: u64 = 4 * 1024;
/// The longest side of a PNG or WebP. A small file can unpack to gigabytes.
const SIDE: u32 = 4096;
/// How many elements the `<use>` of an SVG may add in all, and how deep they may lead to each other:
/// a few lines can otherwise ask for billions.
const COPIES: usize = 100_000;
const NESTING: usize = 8;
/// So many different links on one element of an SVG are not taken apart any more.
const LINKS: usize = 4;
const TYPES: [&str; 3] = ["svg", "png", "webp"];

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Index into `TYPES`.
    kind: usize,
    bytes: Vec<u8>,
}

impl Picture {
    /// What the page gets: one byte for the type, then the file. Nothing at all for `None`.
    pub fn pack(picture: Option<Picture>) -> Vec<u8> {
        picture.map_or_else(Vec::new, |p| [vec![p.kind as u8], p.bytes].concat())
    }
}

/// Whether the first element is `<svg`, after any declaration, comments and doctype.
fn is_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        let end = if rest.starts_with("<?") {
            rest.find("?>").map(|i| i + 2)
        } else if rest.starts_with("<!--") {
            rest.find("-->").map(|i| i + 3)
        } else if rest.starts_with("<!DOCTYPE") {
            // Editors put entities between brackets, each with its own `>`. Looks no further than that:
            // many of these in a row would otherwise each be followed to the end of the file.
            let inside = rest.find('>').and_then(|close| rest[..close].find('['));
            let from = inside.map_or(Some(0), |open| rest[open..].find(']').map(|i| open + i));
            from.and_then(|from| rest[from..].find('>').map(|i| from + i + 1))
        } else {
            let name = rest.strip_prefix("<svg");
            return name.is_some_and(|n| n.starts_with(|c: char| c.is_whitespace() || c == '>'));
        };
        let Some(end) = end else { return false };
        rest = rest[end..].trim_start();
    }
}

/// Width and height as the header of a PNG tells them.
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    Some((number(16)?, number(20)?))
}

/// The same for the three kinds of WebP: with extras such as an animation, lossless and lossy.
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return None;
    }
    let (kind, body) = (bytes.get(12..16)?, bytes.get(20..)?);
    // A number of so many bytes. The lossless kind may end before the others have told their size.
    let number = |at: usize, length: usize| {
        let bytes = body.get(at..at + length)?;
        Some(bytes.iter().rev().fold(0, |all, byte| all << 8 | u32::from(*byte)))
    };
    match kind {
        b"VP8X" => Some((number(4, 3)? + 1, number(7, 3)? + 1)),
        b"VP8L" if body.first() == Some(&0x2f) => {
            let bits = number(1, 4)?;
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8 " if body.get(3..6) == Some(&[0x9d, 0x01, 0x2a]) => {
            Some((number(6, 2)? & 0x3fff, number(8, 2)? & 0x3fff))
        }
        _ => None,
    }
}

/// What an attribute says, with its escapes resolved. `None` if one is not of XML itself.
fn unescape(value: &str) -> Option<Cow<'_, str>> {
    if !value.contains('&') {
        return Some(value.into());
    }
    let mut parts = value.split('&');
    let mut plain = parts.next()?.to_string();
    for part in parts {
        let (name, rest) = part.split_once(';')?;
        plain.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = name.strip_prefix('#')?;
                let hex = number.strip_prefix('x').map(|hex| u32::from_str_radix(hex, 16));
                char::from_u32(hex.unwrap_or_else(|| number.parse()).ok()?)?
            }
        });
        plain.push_str(rest);
    }
    Some(plain.into())
}

/// Goes through the tag after a `<`, telling `each` attribute. Returns its name, whether it is also the
/// end of the element, and what follows it. `None` where a browser gives up on the file, too.
fn tag<'a>(text: &'a str, mut each: impl FnMut(&'a str, &'a str)) -> Option<(&'a str, bool, &'a str)> {
    let end = text.find(|c: char| c.is_whitespace() || c == '/' || c == '>')?;
    let (name, mut rest) = text.split_at(end);
    loop {
        rest = rest.trim_start();
        if let Some(rest) = rest.strip_prefix('>') {
            return Some((name, false, rest));
        }
        if let Some(rest) = rest.strip_prefix("/>") {
            return Some((name, true, rest));
        }
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = after[1..].split_once(quote)?;
        each(key.trim_end(), value);
        rest = after;
    }
}

/// What a name with a prefix ends in. Which prefix stands for what is not looked up: any may be the one.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// What follows a doctype. `None` if it has definitions of its own, between brackets.
fn past_doctype(mut text: &str) -> Option<&str> {
    loop {
        let at = text.find(['[', '>', '"', '\''])?;
        let rest = &text[at + 1..];
        text = match text.as_bytes()[at] {
            b'[' => return None,
            b'>' => return Some(rest),
            quote => rest.split_once(char::from(quote))?.1,
        };
    }
}

const TOO_MANY: &str = "SVG dosyasındaki <use> öğeleri çok fazla ya da çok iç içe.";
const DEFINES: &str = "SVG dosyası DOCTYPE içinde kendi tanımlarını (ENTITY) taşıyor. O bölümü silip yeniden dene.";

const ENCODING: &str = "SVG dosyasının kodlaması desteklenmiyor. UTF-8 olarak kaydedip yeniden dene.";

/// What the start of an SVG says about its encoding: a browser reads the file in that one, so markup
/// could be hidden from this check. Only those are taken which have every ASCII byte where UTF-8 has
/// it: `false` for UTF-8 or none at all, `true` for one with a byte for each letter. `None` for any
/// other, and where it cannot be told what the browser makes of it.
fn single_byte(text: &str) -> Option<bool> {
    let space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let text = text.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
    // A browser looks for it in whatever begins like this, also `<?xml-stylesheet`.
    let Some((mut rest, _)) = text.strip_prefix("<?xml").and_then(|rest| rest.split_once("?>")) else {
        return Some(false);
    };
    if !rest.to_ascii_lowercase().contains("encoding") {
        return Some(false);
    }
    let mut encoding = None;
    loop {
        let next = rest.trim_start_matches(space);
        if next.is_empty() {
            break;
        }
        // Each one stands behind a space.
        if next.len() == rest.len() {
            return None;
        }
        let (name, value) = next.split_once('=')?;
        let value = value.trim_start_matches(space);
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = value[1..].split_once(quote)?;
        // A browser may stop at a `>` even inside quotes.
        if value.contains(['<', '>', '&']) {
            return None;
        }
        match name.trim_end_matches(space) {
            "version" | "standalone" => {}
            "encoding" if encoding.is_none() => encoding = Some(value.to_ascii_lowercase()),
            _ => return None,
        }
        rest = after;
    }
    match encoding?.as_str() {
        "utf-8" => Some(false),
        "us-ascii" | "iso-8859-1" | "windows-1252" => Some(true),
        _ => None,
    }
}

/// Whether an SVG is safe to show: it defines nothing of its own, and its `<use>` elements keep to
/// `COPIES` and `NESTING`. One that leads back to itself does not. Where it cannot be told what a
/// `<use>` copies, it counts as too much.
fn check_svg(text: &str) -> Result<(), &'static str> {
    if text.contains("<!ENTITY") {
        return Err(DEFINES);
    }
    // Elements in the order of their opening tags, so those inside one are a range behind it.
    let (mut count, mut open) = (0, Vec::new());
    // Of two with the same name a browser takes the first.
    let mut ids: HashMap<Cow<str>, usize> = HashMap::new();
    // For each element, how many there are up to the end of it.
    let mut ends = Vec::new();
    // Where each `<use>` is, and what it names: once for each of its links, if they differ.
    let mut uses: Vec<(usize, Cow<str>)> = Vec::new();
    let (mut any, mut unsure) = (false, false);
    // In another encoding the same letters may be written in two ways.
    let foreign = single_byte(text).ok_or(ENCODING)?;
    let mut rest = text;
    while let Some((_, next)) = rest.split_once('<') {
        let past = |start: &str, end: &str| Some(next.strip_prefix(start)?.split_once(end)?.1);
        let skipped = if next.starts_with("!--") {
            past("!--", "-->")
        } else if next.starts_with("![CDATA[") {
            past("![CDATA[", "]]>")
        } else if next.starts_with("!DOCTYPE") {
            Some(past_doctype(next).ok_or(DEFINES)?)
        } else if next.starts_with('?') {
            past("?", "?>")
        } else if next.starts_with('/') {
            if let Some(element) = open.pop() {
                ends[element] = count;
            }
            past("/", ">")
        } else {
            let mut links: Vec<&str> = Vec::new();
            let read = tag(next, |key, value| {
                if key == "id" {
                    match unescape(value) {
                        Some(id) => drop(ids.entry(id).or_insert(count)),
                        None => unsure = true,
                    }
                } else if local(key) == "href" {
                    // More than a few are no accident, and one too many is noticed below.
                    if links.len() < LINKS && !links.contains(&value) {
                        links.push(value);
                    }
                } else if key == "attributeName" {
                    // An animation may lead a `<use>` anywhere.
                    unsure |= unescape(value).is_none_or(|name| local(name.trim()) == "href");
                }
            });
            read.map(|(name, closed, rest)| {
                if local(name) == "use" {
                    any = true;
                    unsure |= links.len() == LINKS;
                    for link in links {
                        match unescape(link.trim()) {
                            // An address has escapes of its own.
                            Some(link)
                                if !link.contains(|c: char| c == '%' || c.is_whitespace())
                                    && (link.is_ascii() || !foreign) =>
                            {
                                let name = link.split_once('#').map(|(_, name)| name.to_string());
                                uses.push((count, name.unwrap_or_default().into()));
                            }
                            _ => unsure = true,
                        }
                    }
                }
                if !closed {
                    open.push(count);
                }
                count += 1;
                ends.push(count);
                rest
            })
        };
        let Some(skipped) = skipped else { break };
        rest = skipped;
    }
    for element in open {
        ends[element] = count;
    }
    if !any {
        return Ok(());
    }
    if unsure {
        return Err(TOO_MANY);
    }
    // For each `<use>`, the elements it copies and which others are among them.
    let copied: Vec<(usize, usize, usize)> = uses
        .iter()
        .map(|(_, name)| {
            let Some(&from) = ids.get(name) else { return (0, 0, 0) };
            let before = |element| uses.partition_point(|(at, _)| *at < element);
            (ends[from] - from, before(from), before(ends[from]))
        })
        .collect();
    // Each round follows them one step further, until that adds nothing.
    let mut costs = vec![0; uses.len()];
    for _ in 0..=NESTING {
        let mut sums = vec![0];
        for cost in &costs {
            sums.push(sums[sums.len() - 1] + cost);
        }
        let next: Vec<usize> = copied.iter().map(|(own, from, to)| own + sums[*to] - sums[*from]).collect();
        if next.iter().sum::<usize>() > COPIES {
            return Err(TOO_MANY);
        }
        if next == costs {
            return Ok(());
        }
        costs = next;
    }
    Err(TOO_MANY)
}

/// The picture in `bytes`, if the content is what the extension says and it is safe to show.
fn check(extension: &str, bytes: Vec<u8>) -> Result<Picture, String> {
    let extension = extension.to_ascii_lowercase();
    let kind = TYPES.iter().position(|t| *t == extension);
    let kind = kind.ok_or("Yalnızca SVG, PNG ya da WebP seçilebilir.")?;
    let size = match TYPES[kind] {
        // It has no pixels of its own.
        "svg" => is_svg(&bytes).then_some((1, 1)).filter(|_| {
            // Of the control characters XML has only these. Another one may hide what is written: some
            // encodings leave it out.
            !bytes.iter().any(|byte| *byte < b' ' && !b"\t\r\n".contains(byte))
        }),
        "png" => png_size(&bytes),
        _ => webp_size(&bytes),
    };
    let Some((width, height)) = size.filter(|(width, height)| *width > 0 && *height > 0) else {
        return Err(format!("Dosyanın içeriği {} değil.", extension.to_uppercase()));
    };
    if width.max(height) > SIDE {
        return Err(format!("Görsel {SIDE} × {SIDE} piksel sınırını aşıyor."));
    }
    if let ("svg", Ok(text)) = (TYPES[kind], std::str::from_utf8(&bytes)) {
        check_svg(text)?;
    }
    Ok(Picture { kind, bytes })
}

const TOO_LONG: &str = "Dosya 5 MB sınırını aşıyor.";

/// Reads a file the user picked.
pub fn read(path: &Path) -> Result<Picture, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Dosya okunamadı ({e})."))?;
    if bytes.len() as u64 > LIMIT {
        return Err(TOO_LONG.into());
    }
    check(path.extension().and_then(|e| e.to_str()).unwrap_or(""), bytes)
}

/// A file in the folder of a mascot, or why it is not taken: it is longer than `limit`, or a link, which
/// could lead anywhere. Looked at once it is open, so it cannot be exchanged in between.
fn stored(path: &Path, limit: u64) -> std::io::Result<Result<Vec<u8>, String>> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Ok(Err("Dosya bir bağlantı.".into()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(if bytes.len() as u64 > limit { Err(TOO_LONG.into()) } else { Ok(bytes) })
}

/// Pictures picked for a mascot that is not added yet, by mood or `main`.
#[derive(Default)]
pub struct Draft(HashMap<&'static str, Picture>);

impl Draft {
    pub fn slot(name: &str) -> Result<&'static str, String> {
        let slot = MOODS.into_iter().chain([MAIN]).find(|slot| *slot == name);
        slot.ok_or_else(|| "Bilinmeyen durum.".into())
    }

    pub fn put(&mut self, slot: &'static str, picture: Option<Picture>) {
        match picture {
            Some(picture) => self.0.insert(slot, picture),
            None => self.0.remove(slot),
        };
    }

    pub fn get(&self, slot: &str) -> Option<Picture> {
        self.0.get(slot).cloned()
    }

    /// The files to write. `work` is always among them, because every mood falls back to it.
    fn files(&self) -> Result<Vec<(&'static str, &Picture)>, String> {
        let any = MOODS.iter().find_map(|mood| self.0.get(mood));
        let main = self.0.get(MAIN);
        let work = self.0.get("work").or(main).or(any).ok_or("Önce bir görsel seç.")?;
        let mut files = vec![("work", work)];
        for mood in &MOODS[1..] {
            // The main picture only needs copies when `work` is another one.
            let shared = main.filter(|main| *main != work && ["wait", "done", "sleep"].contains(mood));
            files.extend(self.0.get(mood).or(shared).map(|picture| (*mood, picture)));
        }
        Ok(files)
    }
}

#[derive(Serialize, Deserialize)]
struct About {
    name: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Added {
    pub id: String,
    pub name: String,
    /// Why it cannot be shown, for the user. It stays in the list, to be removed there.
    pub unusable: Option<String>,
}

/// Only ids made by `add` ever become part of a path.
fn is_added(id: &str) -> bool {
    id.strip_prefix("m-").is_some_and(|n| {
        n.len() == 16 && n.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    match name.trim() {
        "" => "Maskotum".into(),
        name => name.into(),
    }
}

/// Copies the pictures into a new folder in `root` and returns its id.
pub fn add(root: &Path, name: &str, draft: &Draft) -> Result<String, String> {
    let files = draft.files()?;
    let failed = |e: std::io::Error| format!("Maskot kaydedilemedi ({e}).");
    std::fs::create_dir_all(root).map_err(failed)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    // Counts up in time, so sorting by id keeps the order of adding.
    let mut number = now.as_micros() as u64;
    let (id, folder) = loop {
        let id = format!("m-{number:016x}");
        let folder = root.join(&id);
        match std::fs::create_dir(&folder) {
            Ok(()) => break (id, folder),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(failed(e)),
        }
    };
    let write = || {
        for (mood, picture) in files {
            std::fs::write(folder.join(format!("{mood}.{}", TYPES[picture.kind])), &picture.bytes)?;
        }
        std::fs::write(folder.join(ABOUT), serde_json::to_string(&About { name: clean(name) })?)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_dir_all(&folder);
        failed(e)
    })?;
    Ok(id)
}

/// What an added mascot is called. `None` if there is none with this id, or it was never finished.
fn name(root: &Path, id: &str) -> Option<String> {
    if !is_added(id) {
        return None;
    }
    let about = stored(&root.join(id).join(ABOUT), ABOUT_LIMIT).ok()?.ok()?;
    Some(clean(&serde_json::from_slice::<About>(&about).ok()?.name))
}

/// Whether an added mascot is there and can be shown.
fn usable(root: &Path, id: &str) -> bool {
    name(root, id).is_some() && has_picture(&root.join(id), "work")
}

/// Also those that 0.8.0 took and that are refused by now.
pub fn list(root: &Path) -> Vec<Added> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    let mut list: Vec<Added> = entries
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            let name = name(root, &id)?;
            let folder = root.join(&id);
            let unusable = if has_picture(&folder, "work") { None } else { Some(refusal(&folder, "work")?) };
            Some(Added { id, name, unusable })
        })
        .collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    list
}

pub fn remove(root: &Path, id: &str) -> Result<(), String> {
    if !is_added(id) {
        return Err("Bu maskot kaldırılamaz.".into());
    }
    std::fs::remove_dir_all(root.join(id)).map_err(|e| format!("Maskot kaldırılamadı ({e})."))
}

/// The picture files with this name in `folder`, the one to show first.
fn files<'a>(folder: &'a Path, name: &'a str) -> impl Iterator<Item = (&'static str, PathBuf)> + 'a {
    let paths = TYPES.into_iter().map(move |extension| (extension, folder.join(format!("{name}.{extension}"))));
    paths.filter(|(_, path)| path.is_file())
}

/// The picture in one of them, or why it is not shown. The outer error is for one that cannot be read,
/// maybe only for now.
fn open((extension, path): (&str, PathBuf)) -> Result<Result<Picture, String>, String> {
    let bytes = stored(&path, LIMIT).map_err(|e| format!("Görsel okunamadı ({e})."))?;
    Ok(bytes.and_then(|bytes| check(extension, bytes)))
}

/// The picture for `mood` in `folder`, or the `work` one if that mood is missing. A file that is not
/// shown counts as missing. An error if there is one that cannot be read.
fn load(folder: &Path, mood: &str) -> Result<Option<Picture>, String> {
    for file in [mood, "work"].into_iter().flat_map(|name| files(folder, name)) {
        if let Ok(picture) = open(file)? {
            return Ok(Some(picture));
        }
    }
    Ok(None)
}

/// Why none of the files for `mood` is shown. `None` if there is no file.
fn refusal(folder: &Path, mood: &str) -> Option<String> {
    files(folder, mood).find_map(|file| open(file).ok()?.err())
}

/// Also if it cannot be read right now.
fn has_picture(folder: &Path, mood: &str) -> bool {
    !matches!(load(folder, mood), Ok(None))
}

/// The one in the first of the roots that has the mascot.
fn first_picture<'a>(
    mut roots: impl Iterator<Item = &'a PathBuf>, name: &str, mood: &str,
) -> Result<Option<Picture>, String> {
    roots.find_map(|root| load(&root.join(name), mood).transpose()).transpose()
}

fn has_pictures(folder: &Path) -> bool {
    MOODS.iter().any(|mood| has_picture(folder, mood))
}

/// A folder with mascots, and what the Claude one in it is called in the settings window.
type Root = (PathBuf, &'static str);
const BUNDLED: &str = "Claude";

/// A debug build uses the project's folder.
#[cfg(debug_assertions)]
fn own_roots(_: &AppHandle) -> Vec<Root> {
    vec![(Path::new(env!("CARGO_MANIFEST_DIR")).join("../maskot"), BUNDLED)]
}

/// An installed app looks in its data folder, then in the files installed with it.
#[cfg(not(debug_assertions))]
fn own_roots(app: &AppHandle) -> Vec<Root> {
    let paths = app.path();
    let roots = [(paths.app_data_dir(), "Benim"), (paths.resource_dir(), BUNDLED)];
    roots.into_iter().filter_map(|(dir, name)| Some((dir.ok()?.join("maskot"), name))).collect()
}

/// The name of the first one that is there.
fn first_name(roots: &[Root]) -> Option<&'static str> {
    roots.iter().find(|(root, _)| has_pictures(&root.join("claude"))).map(|(_, name)| *name)
}

/// Where the mascots added in the settings window are.
pub fn added_root(app: &AppHandle) -> Result<PathBuf, String> {
    let folder = app.path().app_data_dir().map_err(|e| format!("Veri klasörü bulunamadı ({e})."))?;
    Ok(folder.join("maskot"))
}

/// What `OWN` is called, or `None` if there is no such mascot.
pub fn own_name(app: &AppHandle) -> Option<&'static str> {
    first_name(&own_roots(app))
}

pub fn exists(app: &AppHandle, id: &str) -> bool {
    match id {
        OWN => own_name(app).is_some(),
        _ if BUILT_IN.contains(&id) => true,
        _ => added_root(app).is_ok_and(|root| usable(&root, id)),
    }
}

/// The mascot to show: the chosen one while it exists, otherwise the default.
pub fn resolve(app: &AppHandle, chosen: Option<&str>) -> String {
    match chosen.filter(|id| exists(app, id)) {
        Some(id) => id.into(),
        None if own_name(app).is_some() => OWN.into(),
        None => BUILT_IN[0].into(),
    }
}

/// Only known names reach the file system.
fn is_picture(name: &str) -> bool {
    MOODS.contains(&name) || JOBS.contains(&name)
}

/// The picture of a mascot that is not built in, read at runtime. `None` means use the built-in; after an
/// error the page asks again.
pub fn picture(app: &AppHandle, id: &str, mood: &str) -> Result<Option<Picture>, String> {
    if !is_picture(mood) {
        return Ok(None);
    }
    let own = match id {
        OWN => "claude",
        "agy" => "agy",
        _ if is_added(id) => return load(&added_root(app)?.join(id), mood),
        _ => return Ok(None),
    };
    first_picture(own_roots(app).iter().map(|(root, _)| root), own, mood)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header of one with 1 × 1 pixels.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
    const WEBP: &[u8] = b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\0\0\0\x9d\x01\x2a\x01\0\x01\0";
    const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("mascot-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png(mark: &str) -> Picture {
        check("png", [PNG, mark.as_bytes()].concat()).unwrap()
    }

    fn draft(pictures: &[(&str, Picture)]) -> Draft {
        let mut draft = Draft::default();
        for (slot, picture) in pictures {
            draft.put(Draft::slot(slot).unwrap(), Some(picture.clone()));
        }
        draft
    }

    #[test]
    fn mascot_order_and_fallback() {
        let folder = std::env::temp_dir().join(format!("mascot-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(load(&folder, "wait").unwrap().is_none());
        std::fs::write(folder.join("work.webp"), WEBP).unwrap();
        assert_eq!(TYPES[load(&folder, "wait").unwrap().unwrap().kind], "webp");
        std::fs::write(folder.join("wait.png"), PNG).unwrap();
        assert_eq!(TYPES[load(&folder, "wait").unwrap().unwrap().kind], "png");
        std::fs::write(folder.join("wait.svg"), SVG).unwrap();
        assert_eq!(load(&folder, "wait").unwrap().unwrap().bytes, SVG);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_picture_that_is_there_but_cannot_be_read_is_an_error() {
        use std::os::windows::fs::OpenOptionsExt;
        let (data, installed) = (Folder::new("locked"), Folder::new("behind"));
        let roots = [data.0.clone(), installed.0.clone()];
        let shown = |mood| first_picture(roots.iter(), "claude", mood);
        assert_eq!(shown("wait"), Ok(None));
        for (root, mark) in roots.iter().zip(["1", "2"]) {
            std::fs::create_dir(root.join("claude")).unwrap();
            std::fs::write(root.join("claude/work.png"), png(mark).bytes).unwrap();
        }
        let path = roots[0].join("claude/work.png");
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        // Neither missing nor replaced by the mascot behind it: the page is to ask again.
        assert!(shown("work").is_err() && shown("wait").is_err());
        drop(lock);
        assert_eq!(shown("wait"), Ok(Some(png("1"))));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(shown("wait"), Ok(Some(png("2"))));
    }

    #[test]
    fn content_must_match_the_extension() {
        for (extension, bytes) in [("png", PNG), ("PNG", PNG), ("webp", WEBP), ("svg", SVG)] {
            assert!(check(extension, bytes.to_vec()).is_ok(), "{extension}");
        }
        for (extension, bytes) in [
            ("png", SVG), ("svg", PNG), ("webp", PNG), ("webp", b"RIFF"), ("png", b""),
            ("jpg", PNG), ("", PNG), ("html", SVG),
        ] {
            assert!(check(extension, bytes.to_vec()).is_err(), "{extension}");
        }
    }

    #[test]
    fn svg_may_have_a_prologue_but_nothing_else() {
        for text in [
            "<svg>", "\u{feff}<?xml version=\"1.0\"?>\n<!-- <html> -->\n<svg\nwidth=\"1\">",
            "<!DOCTYPE svg PUBLIC \"a\" \"b\"><svg >",
            "<!DOCTYPE svg [ <!ENTITY a \"b\"> <!ENTITY c \"d\"> ]><svg >",
        ] {
            assert!(is_svg(text.as_bytes()), "{text}");
        }
        for text in ["", "<html><svg></svg></html>", "<svgx>", "svg", "<!-- <svg>", "<!DOCTYPE svg ["] {
            assert!(!is_svg(text.as_bytes()), "{text}");
        }
    }

    fn png_of(width: u32, height: u32) -> Vec<u8> {
        [&PNG[..16], &width.to_be_bytes(), &height.to_be_bytes()].concat()
    }

    /// One of each kind of WebP.
    fn webps_of(width: u32, height: u32) -> [Vec<u8>; 3] {
        let file = |kind: &[u8], body: &[u8]| [b"RIFF\0\0\0\0WEBP", kind, b"\x0a\0\0\0", body].concat();
        let (w, h) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
        let bits = ((width - 1) | (height - 1) << 14).to_le_bytes();
        let (short, tall) = ((width as u16).to_le_bytes(), (height as u16).to_le_bytes());
        [
            file(b"VP8X", &[&[0x12, 0, 0, 0], &w[..3], &h[..3]].concat()),
            file(b"VP8L", &[&[0x2f][..], &bits, &[0; 5]].concat()),
            file(b"VP8 ", &[&[0, 0, 0, 0x9d, 0x01, 0x2a][..], &short, &tall].concat()),
        ]
    }

    #[test]
    fn a_picture_with_too_many_pixels_is_refused() {
        for (width, height, fits) in [
            (1, 1, true), (512, 300, true), (SIDE, SIDE, true), (SIDE + 1, 1, false), (1, SIDE + 1, false),
        ] {
            assert_eq!(png_size(&png_of(width, height)), Some((width, height)));
            assert_eq!(check("png", png_of(width, height)).is_ok(), fits, "{width} {height}");
            for bytes in webps_of(width, height) {
                assert_eq!(webp_size(&bytes), Some((width, height)));
                assert_eq!(check("webp", bytes).is_ok(), fits, "{width} {height}");
            }
        }
        let error = check("png", png_of(u32::MAX, 1)).unwrap_err();
        assert!(error.contains("4096 × 4096"), "{error}");
        // Without a size it is no picture.
        for bytes in [png_of(0, 1), png_of(1, 0), PNG[..23].to_vec(), PNG[..8].to_vec()] {
            assert!(check("png", bytes).unwrap_err().contains("PNG değil"));
        }
        for bytes in webps_of(9, 9) {
            // The lossless kind needs less.
            let end = if &bytes[12..16] == b"VP8L" { 25 } else { 30 };
            assert!(check("webp", bytes[..end].to_vec()).is_ok());
            assert!(check("webp", bytes[..end - 1].to_vec()).unwrap_err().contains("WEBP değil"));
        }
        assert!(check("webp", [&WEBP[..12], b"ABCD", &WEBP[16..]].concat()).is_err());
    }

    fn svg(inside: &str) -> Result<Picture, String> {
        check("svg", format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{inside}</svg>").into_bytes())
    }

    #[test]
    fn an_svg_may_name_its_type_but_define_nothing() {
        let with = |prologue: &str| check("svg", [prologue.as_bytes(), SVG].concat());
        let public = "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"";
        for prologue in [
            // As Illustrator and Inkscape write it.
            &format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Generator: x -->\n{public}>\n"),
            "<!DOCTYPE svg>", "<!DOCTYPE svg SYSTEM 'a[1].dtd'>", "<?xml version=\"1.0\"?>\n<!-- <!DOCTYPE svg [ -->\n",
        ] {
            assert_eq!(with(prologue).map(|_| ()), Ok(()), "{prologue}");
        }
        for prologue in [
            "<!DOCTYPE svg [ <!ENTITY a \"b\"> ]>", &format!("{public} [\n<!ENTITY ns \"b\">\n]>"),
            "<!DOCTYPE svg [ <!ATTLIST use href CDATA \"#a\"> ]>", "<!DOCTYPE svg[]>", "<?a?><!DOCTYPE svg SYSTEM 'a' [ ]>",
        ] {
            let error = with(prologue).unwrap_err();
            assert!(error.contains("ENTITY"), "{prologue} {error}");
        }
        assert!(svg("<!ENTITY a \"b\">").is_err());
        // Some encodings leave this out, so that something else is read.
        assert!(with("<?xml version=\"1.0\" encoding=\"iso-2022-jp\"?><!\u{1b}(BDOCTYPE svg [ ]>").is_err());
        assert!(svg("<g xlink:hr\u{1b}(Bef='#a'/>").is_err());
    }

    #[test]
    fn an_svg_declares_an_encoding_that_is_read_as_checked_or_none() {
        let with = |start: &str| check("svg", [start.as_bytes(), SVG].concat());
        for start in [
            "<?xml version=\"1.0\"?>",
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\"?>",
            "\u{feff}<?xml version='1.0' encoding='utf-8' ?>",
            "<?xml version=\"1.0\" encoding \t=\r\n \"US-ASCII\"?>",
            "<?xml version='1.0' encoding='iso-8859-1'?>",
            "<?xml version=\"1.0\" encoding=\"Windows-1252\"?>",
        ] {
            assert_eq!(with(start).map(|_| ()), Ok(()), "{start}");
        }
        let named = [
            "Shift_JIS", "GBK", "GB18030", "Big5", "UTF-16", "UTF-16LE", "UTF-7", "EUC-KR", "ISO-2022-JP",
            "utf-8x", "x-utf-8", " utf-8", "",
        ];
        let named = named.map(|name| format!("<?xml version=\"1.0\" encoding=\"{name}\"?>"));
        let odd = [
            "<?xml version='1.0' encoding='gbk'?>",
            "<?xml version=\"1.0\" encoding=utf-8?>",
            "<?xml version=\"1.0\" encoding=\"utf-8'?>",
            "<?xml version=\"1.0\" encoding=\"utf-8\" encoding=\"gbk\"?>",
            "<?xml version=\"1.0\"encoding=\"utf-8\"?>",
            "<?xml version=\"1.0\" ENCODING=\"gbk\"?>",
            "<?xml version=\"encoding='utf-8'\"?>",
            "<?xml version=\"1.0\" x=\"encoding='utf-8'\" encoding=\"gbk\"?>",
            "<?xml version=\"1.0\" encoding=\"gbk\"><?a?>",
            "<?xml-stylesheet encoding=\"gbk\"?>",
            " \n<?xml version=\"1.0\" encoding=\"gbk\"?>",
        ];
        for start in named.iter().map(String::as_str).chain(odd) {
            assert!(with(start).unwrap_err().contains("kodlama"), "{start}");
        }
        // Byte order marks of others: UTF-16, UTF-32 and GB18030. And UTF-16 without one.
        for mark in [&[0xff, 0xfe][..], &[0xfe, 0xff], &[0, 0, 0xfe, 0xff], &[0x84, 0x31, 0x95, 0x33], b"+/v8-"] {
            assert!(check("svg", [mark, SVG].concat()).is_err(), "{mark:?}");
        }
        let wide: Vec<u8> = "<svg/>".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(check("svg", wide).is_err());
        // With one byte for each letter, `ü` as written here is two letters and `&#252;` is one.
        for name in ["us-ascii", "iso-8859-1", "windows-1252"] {
            let text = format!(
                "<?xml version='1.0' encoding='{name}'?><svg ><path id='ü'/><g id='&#252;'><path/></g><use href='#&#252;'/></svg>"
            );
            assert!(check("svg", text.into_bytes()).is_err(), "{name}");
            // Alone, such a byte is not taken at all.
            let raw = [format!("<?xml version='1.0' encoding='{name}'?><svg >").as_bytes(), b"\xfc</svg>"].concat();
            assert!(check("svg", raw).is_err(), "{name}");
        }
    }

    #[test]
    fn a_long_svg_is_checked_in_one_go() {
        // Of a quadratic scan these would take minutes.
        let start = std::time::Instant::now();
        let long = |one: &str| one.repeat(LIMIT as usize / one.len());
        for one in ["<!DOCTYPE >", "<!DOCTYPE [", "<!-- ", "<!-->", "<?x?>", "<a>", "<![CDATA[", "<a b='c' ", "&#", "<a ="] {
            assert!(check("svg", long(one).into_bytes()).is_err(), "{one}");
            let _ = svg(&long(one));
        }
        let many: String = (0..200_000).map(|i| format!(" a{i}:href='#b{i}'")).collect();
        assert!(svg(&format!("<use{many}/>")).is_err());
        let ids: String = (0..100_000).map(|i| format!("<use id='a{i}' href='#a{}'/>", i / 2)).collect();
        assert!(svg(&ids).is_err());
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }

    #[test]
    fn an_svg_whose_uses_multiply_is_refused() {
        // Each group holds ten of the one before.
        let bomb = |levels: usize, prefix: &str, link: &str| -> String {
            let group = |level: usize| match level {
                0 => "<g id='g0'><path d='M0 0'/></g>".to_string(),
                _ => {
                    let one = format!("<{prefix}use {link}='#g{}'/>", level - 1);
                    format!("<g id=\"g{level}\">{}</g>", one.repeat(10))
                }
            };
            (0..=levels).map(group).collect()
        };
        for (prefix, link) in [("", "href"), ("", "xlink:href"), ("s:", "x:href"), ("", "x='1' href \n")] {
            assert!(svg(&bomb(3, prefix, link)).is_ok(), "{prefix} {link}");
            assert!(svg(&bomb(6, prefix, link)).unwrap_err().contains("<use>"), "{prefix} {link}");
        }
        // Whichever prefix is the real one, and whatever stands beside it.
        for link in ["x:href='' xlink:href", "xlink:href='' x:href", "x:href='#yok' y:href='#g0' href"] {
            assert!(svg(&bomb(6, "", link)).is_err(), "{link}");
        }
        // Many copies of something large.
        let large = |uses: usize| {
            format!("<g id='a'>{}</g>{}", "<path/>".repeat(999), "<use href='#a'/>".repeat(uses))
        };
        assert!(svg(&large(100)).is_ok());
        assert!(svg(&large(101)).is_err());
    }

    #[test]
    fn an_svg_whose_uses_lead_too_deep_or_in_a_circle_is_refused() {
        let chain = |length: usize| -> String {
            let link = |i: usize| format!("<use id='u{i}' href='#u{}'/>", i + 1);
            (0..length).map(link).collect::<String>() + &format!("<path id='u{length}'/>")
        };
        assert!(svg(&chain(NESTING)).is_ok());
        assert!(svg(&chain(NESTING + 1)).is_err());
        assert!(svg("<g id='a'><use href='#a'/></g>").is_err());
        assert!(svg("<g id='a'><use href='#b'/></g><g id='b'><use href='#a'/></g>").is_err());
    }

    #[test]
    fn however_the_name_is_spelled_it_is_followed_or_refused() {
        let circle = |id: &str, link: &str| svg(&format!("<g id='{id}'><use href='{link}'/></g>"));
        for (id, link) in [
            ("a", "&#35;a"), ("&#97;", "#a"), ("&#x61;", "#&#97;"), ("a&amp;b", "#a&#38;b"), ("a", " #a "),
            ("a", "blob:http://tauri.localhost/x#a"), ("ü", "#&#252;"),
        ] {
            assert!(circle(id, link).is_err(), "{id} {link}");
            assert_eq!(svg(&format!("<g id='{id}'/><use href='{link}'/>")).map(|_| ()), Ok(()), "{id} {link}");
        }
        // Those cannot be told, so they are taken for the worst.
        for link in ["#%61", "#a&#10;b", "#&yok;", "#a b"] {
            assert!(circle("a", link).is_err(), "{link}");
        }
        assert!(svg("<g id='&yok;'/><use href='#a'/>").is_err());
        for name in ["href", "xlink:href", "&#104;ref"] {
            let animated = |element: &str| svg(&format!("<{element}><set attributeName='{name}' to='#a'/></{element}>"));
            assert!(animated("use").is_err(), "{name}");
            assert!(animated("image").is_ok(), "{name}");
        }
        assert!(svg("<use><set attributeName='x' to='1'/></use>").is_ok());
        let foreign = |encoding: &str| {
            let text = format!("<?xml version='1.0' encoding='{encoding}'?><svg ><g id='ü'/><use href='#ü'/></svg>");
            check("svg", text.into_bytes()).is_ok()
        };
        assert_eq!([foreign("UTF-8"), foreign("gbk")], [true, false]);
        // An id has nothing to do with links to others, and without a link it does not matter.
        for id in ["R&amp;D", "R&#38;D", "K&#252;che", "a b"] {
            assert!(svg(&format!("<path id='{id}'/><path id='icon'/><use href='#icon'/>")).is_ok(), "{id}");
        }
        assert!(svg("<path id='&yok;'/><a href='#%61'/>").is_ok());
    }

    #[test]
    fn an_svg_with_plain_uses_is_accepted() {
        for inside in [
            "<use/>", "<path id='a'/><use href='#a' xlink:href='#a'/>", "<use href='#yok'/>", "<use href='#yok'></use>", "<used id='a'/>",
            "<defs><symbol id='a'><path d='M0 0'/></symbol></defs><use xlink:href='#a' x='1'/><use href=\"#a\"/>",
            "<!-- <use href='#a'> --><style><![CDATA[ a > b { } <use ]]></style><g id='a'><g/></g><use href='#a'/>",
        ] {
            assert_eq!(svg(inside).map(|_| ()), Ok(()), "{inside}");
        }
        let many = format!("<path id='a'/>{}", "<use href='#a'/>".repeat(5000));
        assert!(svg(&many).is_ok());
    }

    #[test]
    fn a_bad_file_counts_as_missing() {
        let folder = Folder::new("bad");
        let write = |name: &str, bytes: &[u8]| std::fs::write(folder.0.join(name), bytes).unwrap();
        let large = [PNG, &vec![0; LIMIT as usize]].concat();
        for bad in [&b"<html>"[..], b"", &png_of(SIDE + 1, 1), &large] {
            write("wait.png", bad);
            // Alone, before another type, and before the picture of its work.
            assert_eq!(load(&folder.0, "wait"), Ok(None));
            assert!(!has_pictures(&folder.0));
            write("wait.webp", WEBP);
            assert_eq!(TYPES[load(&folder.0, "wait").unwrap().unwrap().kind], "webp");
            std::fs::remove_file(folder.0.join("wait.webp")).unwrap();
            write("work.svg", SVG);
            assert_eq!(TYPES[load(&folder.0, "wait").unwrap().unwrap().kind], "svg");
            std::fs::remove_file(folder.0.join("work.svg")).unwrap();
        }
    }

    #[test]
    fn a_bad_mascot_gives_way_to_the_one_behind_it() {
        let (data, installed) = (Folder::new("bad-data"), Folder::new("bad-installed"));
        let roots = [(data.0.clone(), "Benim"), (installed.0.clone(), BUNDLED)];
        for (root, bytes) in [(&data, &b"<html>"[..]), (&installed, SVG)] {
            std::fs::create_dir(root.0.join("claude")).unwrap();
            std::fs::write(root.0.join("claude/work.svg"), bytes).unwrap();
        }
        assert_eq!(first_name(&roots), Some(BUNDLED));
        let shown = first_picture(roots.iter().map(|(root, _)| root), "claude", "wait");
        assert_eq!(shown.unwrap().unwrap().bytes, SVG);
    }

    #[test]
    fn an_added_mascot_that_is_refused_by_now_stays_in_the_list_until_it_is_removed() {
        let folder = Folder::new("refused");
        let root = &folder.0;
        let id = add(root, "Ad", &draft(&[("main", png("1"))])).unwrap();
        let work = root.join(&id).join("work.png");
        assert!(usable(root, &id));
        assert_eq!(list(root)[0].unusable, None);
        let large = [PNG, &vec![0; LIMIT as usize]].concat();
        for (bytes, reason) in [(&png_of(SIDE + 1, 1)[..], "4096"), (b"<html>", "PNG değil"), (&large, "5 MB")] {
            std::fs::write(&work, bytes).unwrap();
            let listed = list(root);
            assert_eq!((listed.len(), &listed[0].id, listed[0].name.as_str()), (1, &id, "Ad"));
            assert!(listed[0].unusable.as_ref().unwrap().contains(reason), "{listed:?}");
            // Not shown, like one that is missing, and not deleted either.
            assert!(!usable(root, &id));
            assert_eq!(load(&root.join(&id), "wait"), Ok(None));
            assert!(work.exists());
        }
        // One with entities, as 0.8.0 took it.
        std::fs::remove_file(&work).unwrap();
        std::fs::write(root.join(&id).join("work.svg"), "<!DOCTYPE svg [ <!ENTITY a \"b\"> ]><svg />").unwrap();
        assert!(list(root)[0].unusable.as_ref().unwrap().contains("ENTITY"));
        // Another mood does not matter for that.
        std::fs::write(&work, PNG).unwrap();
        std::fs::write(root.join(&id).join("wait.png"), "<html>").unwrap();
        assert_eq!(list(root)[0].unusable, None);
        std::fs::write(&work, "<html>").unwrap();
        remove(root, &id).unwrap();
        assert!(list(root).is_empty() && !root.join(&id).exists());
    }

    #[test]
    fn a_mascot_that_cannot_be_read_right_now_is_not_called_unusable() {
        let folder = Folder::new("busy");
        let id = add(&folder.0, "Ad", &draft(&[("main", png("1"))])).unwrap();
        let path = folder.0.join(&id).join("work.png");
        let _lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap();
        assert_eq!(list(&folder.0), [Added { id: id.clone(), name: "Ad".into(), unusable: None }]);
        assert!(usable(&folder.0, &id));
    }

    #[test]
    fn a_folder_without_a_name_or_a_picture_is_no_mascot() {
        let folder = Folder::new("bad-added");
        let id = add(&folder.0, "Ad", &draft(&[("main", png("1"))])).unwrap();
        let about = folder.0.join(&id).join(ABOUT);
        let good = std::fs::read(&about).unwrap();
        assert_eq!(list(&folder.0).len(), 1);
        // Still JSON, but longer than it could ever get.
        std::fs::write(&about, [&good[..], &vec![b' '; ABOUT_LIMIT as usize]].concat()).unwrap();
        assert!(list(&folder.0).is_empty());
        std::fs::write(&about, good).unwrap();
        std::fs::remove_file(folder.0.join(&id).join("work.png")).unwrap();
        assert!(list(&folder.0).is_empty());
    }

    #[test]
    fn the_longest_name_fits_its_file() {
        let folder = Folder::new("long-name");
        // Each of these takes six bytes in JSON or four as it is.
        for name in ["\u{10ffff}".repeat(60), "\"".repeat(60)] {
            let id = add(&folder.0, &name, &draft(&[("main", png("1"))])).unwrap();
            assert!(usable(&folder.0, &id));
        }
    }

    /// Makes the file of a socket. Like a link it is a reparse point, but anyone may make one.
    fn reparse_point(path: &Path) {
        use windows::Win32::Networking::WinSock::{
            bind, closesocket, socket, AF_UNIX, SOCKADDR_UN, SOCK_STREAM,
        };
        // The standard library gets Winsock ready.
        drop(std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let mut address = SOCKADDR_UN::default();
        address.sun_family.0 = AF_UNIX;
        for (to, from) in address.sun_path.iter_mut().zip(path.to_str().unwrap().bytes()) {
            *to = from as _;
        }
        // SAFETY: the address is of the size that is given, and the socket is only used here.
        unsafe {
            let socket = socket(AF_UNIX.into(), SOCK_STREAM, 0).unwrap();
            let bound = bind(socket, std::ptr::from_ref(&address).cast(), size_of_val(&address) as i32);
            closesocket(socket);
            assert_eq!(bound, 0);
        }
    }

    #[test]
    fn a_reparse_point_is_never_read() {
        let folder = Folder::new("reparse");
        let path = folder.0.join("work.png");
        reparse_point(&path);
        assert!(path.symlink_metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0);
        assert!(stored(&path, LIMIT).unwrap().unwrap_err().contains("bağlantı"));
        assert_eq!(load(&folder.0, "work"), Ok(None));
    }

    #[test]
    fn a_link_is_no_picture() {
        let folder = Folder::new("link");
        let inside = folder.0.join("claude");
        std::fs::create_dir(&inside).unwrap();
        let target = folder.0.join("baska.png");
        std::fs::write(&target, PNG).unwrap();
        assert!(stored(&target, LIMIT).unwrap().is_ok());
        // A link to a file takes rights that not every user has.
        if let Err(error) = std::os::windows::fs::symlink_file(&target, inside.join("work.png")) {
            assert_eq!(error.raw_os_error(), Some(1314), "{error}");
            return;
        }
        assert!(stored(&inside.join("work.png"), LIMIT).unwrap().is_err());
        assert_eq!(load(&inside, "work"), Ok(None));
        assert!(!has_pictures(&inside));
    }

    #[test]
    fn large_file_is_refused() {
        let folder = Folder::new("large");
        let path = folder.0.join("a.png");
        let mut bytes = PNG.to_vec();
        bytes.resize(LIMIT as usize, 0);
        std::fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_ok());
        bytes.push(0);
        std::fs::write(&path, &bytes).unwrap();
        assert!(read(&path).unwrap_err().contains("5 MB"));
    }

    #[test]
    fn only_generated_ids_and_known_moods_are_accepted() {
        assert!(is_added("m-0123456789abcdef"));
        for id in ["", "m-", "claude", "..", "m-../../../../aaaa", "m-0123456789ABCDEF", "m-0123456789abcdef0", "m-0123456789abcde\\"] {
            assert!(!is_added(id), "{id}");
            assert!(remove(Path::new("yok"), id).is_err());
        }
        for slot in ["main", "sleep", "work", "wait", "done", "angry", "sulk"] {
            assert_eq!(Draft::slot(slot), Ok(slot));
        }
        for slot in ["", "../work", "Work", "work.svg"] {
            assert!(Draft::slot(slot).is_err() && !is_picture(slot));
        }
    }

    #[test]
    fn one_picture_serves_every_mood() {
        for slot in ["main", "work", "sulk"] {
            let folder = Folder::new(&format!("one-{slot}"));
            let id = add(&folder.0, "Ad", &draft(&[(slot, png("1"))])).unwrap();
            for mood in MOODS {
                assert_eq!(load(&folder.0.join(&id), mood), Ok(Some(png("1"))), "{slot} {mood}");
            }
        }
        assert!(add(Path::new("yok"), "Ad", &Draft::default()).is_err());
    }

    #[test]
    fn a_mascot_without_a_picture_of_its_job_shows_the_one_of_its_work() {
        let folder = Folder::new("jobs");
        let picked = draft(&[("main", png("m")), ("work", png("w"))]);
        let id = add(&folder.0, "Ad", &picked).unwrap();
        let folder = folder.0.join(&id);
        for job in JOBS {
            assert!(is_picture(job) && Draft::slot(job).is_err());
            assert_eq!(load(&folder, job), Ok(Some(png("w"))), "{job}");
        }
        std::fs::write(folder.join("run.png"), png("r").bytes).unwrap();
        assert_eq!([load(&folder, "run"), load(&folder, "read")], [Ok(Some(png("r"))), Ok(Some(png("w")))]);
    }

    #[test]
    fn main_picture_fills_in_beside_a_separate_work_one() {
        let folder = Folder::new("main");
        let picked = draft(&[("main", png("m")), ("work", png("w")), ("done", png("d"))]);
        let id = add(&folder.0, "Ad", &picked).unwrap();
        let shown = |mood| load(&folder.0.join(&id), mood).unwrap().unwrap();
        assert_eq!([shown("sleep"), shown("wait")], [png("m"), png("m")]);
        assert_eq!([shown("work"), shown("done")], [png("w"), png("d")]);
        // Left out, so the page replaces them with `wait`.
        assert_eq!([shown("angry"), shown("sulk")], [png("w"), png("w")]);
    }

    #[test]
    fn added_mascots_are_listed_in_order_and_removed() {
        let folder = Folder::new("list");
        let picked = draft(&[("main", png("1"))]);
        let first = add(&folder.0, "..\\..\\ kötü\n ad ", &picked).unwrap();
        let second = add(&folder.0, "  ", &picked).unwrap();
        // A folder of the user's own and one whose copying never finished.
        std::fs::create_dir(folder.0.join("claude")).unwrap();
        std::fs::create_dir(folder.0.join("m-0000000000000000")).unwrap();
        let names: Vec<_> = list(&folder.0).into_iter().map(|a| (a.id, a.name)).collect();
        assert_eq!(names, [(first.clone(), "..\\..\\ kötü ad".into()), (second.clone(), "Maskotum".into())]);
        remove(&folder.0, &first).unwrap();
        assert_eq!(list(&folder.0).len(), 1);
        assert!(!usable(&folder.0, &first) && usable(&folder.0, &second));
        assert!(list(Path::new("yok")).is_empty());
    }

    #[test]
    fn the_users_own_mascot_comes_before_the_installed_one() {
        let (data, installed) = (Folder::new("data"), Folder::new("installed"));
        let roots = [(data.0.clone(), "Benim"), (installed.0.clone(), BUNDLED)];
        assert_eq!(first_name(&roots), None);
        let put = |folder: &Folder| {
            std::fs::create_dir(folder.0.join("claude")).unwrap();
            assert_eq!(first_name(&roots[..1]), None, "an empty folder is none");
            std::fs::write(folder.0.join("claude/work.svg"), SVG).unwrap();
        };
        put(&installed);
        assert_eq!(first_name(&roots), Some("Claude"));
        put(&data);
        assert_eq!(first_name(&roots), Some("Benim"));
    }

    #[test]
    fn the_mascot_is_installed_with_the_app() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["bundle"]["resources"]["../maskot/claude/"], "maskot/claude/");
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../maskot/claude");
        for mood in MOODS.into_iter().chain(JOBS) {
            let bytes = std::fs::read(folder.join(format!("{mood}.svg"))).unwrap();
            assert_eq!(check("svg", bytes).map(|_| ()), Ok(()), "{mood}");
        }
    }

    #[test]
    fn the_built_in_mascots_have_a_picture_of_every_job() {
        for id in BUILT_IN {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../public/{id}"));
            for name in MOODS.into_iter().chain(JOBS).chain(["failed"]) {
                let bytes = std::fs::read(folder.join(format!("{name}.svg"))).unwrap();
                assert_eq!(check("svg", bytes).map(|_| ()), Ok(()), "{id} {name}");
            }
        }
    }

    #[test]
    fn packed_picture_starts_with_its_type() {
        assert_eq!(Picture::pack(None), b"");
        assert_eq!(Picture::pack(Some(check("webp", WEBP.to_vec()).unwrap()))[..5], *b"\x02RIFF");
    }
}
