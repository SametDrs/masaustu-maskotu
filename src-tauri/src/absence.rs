//! What came up while nobody was at the computer, told in one balloon once the user is back. Only the
//! name, the state and the time, and only in memory.

use crate::state::{News, Status};
use std::time::{Duration, Instant};

/// No input for this long means that nobody is there.
pub const AWAY: Duration = Duration::from_secs(5 * 60);
/// How long the balloon stays by itself.
const LENGTH: Duration = Duration::from_secs(15);
/// Up for less than this, nobody can have read it.
const SEEN: Duration = Duration::from_secs(2);
/// The most that counts between two ticks: a sleeping computer shows nothing.
const STEP: Duration = Duration::from_secs(1);
/// The most sessions told by their name, and the longest such name in characters.
const NAMED: usize = 3;
const NAME_CHARS: usize = 24;

/// Notices that the user is back: at the first input after a long time without any, or after a lock
/// of any length.
#[derive(Default)]
pub struct Absence {
    /// The last input that was heard of.
    input: Option<Instant>,
    /// A long time without input that is over, until the user is known to be back.
    gap: Option<Duration>,
    /// Since when the session was locked, until the user is back.
    lock: Option<Instant>,
}

impl Absence {
    pub fn lock(&mut self, now: Instant) {
        self.lock.get_or_insert(now);
    }

    /// `idle`: how long ago the last input was, if known. `locked`: the desktop is not the user's now.
    /// Tells once for each return how long the user was away. Call it often.
    pub fn tick(&mut self, idle: Option<Duration>, locked: bool, now: Instant) -> Option<Duration> {
        let input = idle.and_then(|idle| now.checked_sub(idle));
        if let (Some(last), Some(input)) = (self.input, input) {
            let gap = input.saturating_duration_since(last);
            self.gap = self.gap.max((gap >= AWAY).then_some(gap));
        }
        self.input = self.input.max(input);
        if locked {
            return None;
        }
        if let Some(from) = self.lock {
            // Unlocked by a look at the camera, for one: nobody has touched anything yet.
            if input.is_some_and(|input| input <= from) {
                return None;
            }
            self.lock = None;
            return self.gap.take().max(Some(now.saturating_duration_since(from)));
        }
        self.gap.take()
    }
}

/// The balloon. It takes the place of the text of the alert on screen, and changes nothing else.
#[derive(Default)]
pub struct Summary {
    /// The numbers of the news it tells. Empty when there is none.
    news: Vec<u64>,
    /// The newest alert when it was made.
    newest: u64,
    /// How long it has been on screen, and when it was last seen there.
    up: Duration,
    last: Option<Instant>,
    /// The numbers of the news that were told before.
    told: Vec<u64>,
}

impl Summary {
    /// The user is back. One piece of news needs no summary, and those that were all told get none.
    pub fn offer(&mut self, news: &[News]) {
        self.end();
        self.told.retain(|number| news.iter().any(|n| n.number == *number));
        if news.len() < 2 || news.iter().all(|n| self.told.contains(&n.number)) {
            return;
        }
        self.news = news.iter().map(|n| n.number).collect();
        self.newest = news.iter().map(|n| n.alert).max().unwrap_or_default();
        self.up = Duration::ZERO;
    }

    pub fn end(&mut self) {
        self.news.clear();
        self.last = None;
    }

    /// The user has read it, or sees the same on the card.
    pub fn read(&mut self) {
        self.remember();
        self.end();
    }

    fn remember(&mut self) {
        for number in &self.news {
            if !self.told.contains(number) {
                self.told.push(*number);
            }
        }
    }

    /// What to show now. `news`: all there is at the moment. `clear`: an alert can be seen, whose
    /// text this is to replace. A newer alert ends it, and so does having less than two left to tell.
    pub fn tick(&mut self, news: &[News], clear: bool, now: Instant) -> Option<String> {
        if self.news.is_empty() {
            return None;
        }
        if let Some(last) = self.last.take() {
            self.up += now.saturating_duration_since(last).min(STEP);
        }
        // At once, as a lock or a mute may end it.
        if self.up >= SEEN {
            self.remember();
        }
        let left: Vec<_> = news.iter().filter(|n| self.news.contains(&n.number)).collect();
        let newer = news.iter().any(|n| n.alert > self.newest);
        if newer || left.len() < 2 || self.up >= LENGTH {
            self.end();
            return None;
        }
        if !clear {
            return None;
        }
        self.last = Some(now);
        Some(text(&left))
    }
}

fn text(news: &[&News]) -> String {
    let named: Vec<_> = news.iter().take(NAMED).map(|news| piece(news)).collect();
    let more = match news.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" ve {more} oturum daha"),
    };
    named.join(", ") + &more
}

/// The name of a session, cut to fit a balloon. What tells it from others stays: its number, and
/// something of its title or parent folder.
pub fn short(name: &str) -> String {
    let digits = |end: &str| (1..=3).contains(&end.len()) && end.bytes().all(|b| b.is_ascii_digit());
    let rest = name.rsplit_once(' ').filter(|(_, end)| digits(end)).map_or(name, |(rest, _)| rest);
    let number = &name[rest.len()..];
    cut(rest, NAME_CHARS - number.len()) + number
}

/// Cuts each part of a name, but none that is short.
fn cut(name: &str, room: usize) -> String {
    let length = |text: &str| text.chars().count();
    if length(name) <= room {
        return name.to_owned();
    }
    for between in [" · ", "/"] {
        if let Some((first, last)) = name.split_once(between) {
            let room = room - length(between);
            let first = cut(first, (room / 2).max(room.saturating_sub(length(last))));
            let last = cut_end(last, room - length(&first));
            return first + between + &last;
        }
    }
    cut_end(name, room)
}

fn cut_end(text: &str, room: usize) -> String {
    match text.chars().count() {
        length if length <= room => text.to_owned(),
        _ => text.chars().take(room - 1).chain(['…']).collect(),
    }
}

fn piece(news: &News) -> String {
    let row = &news.listed;
    let name = if row.project.is_empty() { "Bir oturum".to_owned() } else { short(&row.project) };
    let minutes = row.seconds.unwrap_or_default() / 60;
    match row.status {
        Status::Done => format!("{name} bitti"),
        Status::Failed => format!("{name} hata verdi"),
        _ if minutes >= 60 => format!("{name} {} saattir bekliyor", minutes / 60),
        _ if minutes > 0 => format!("{name} {minutes} dakikadır bekliyor"),
        _ => format!("{name} bekliyor"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Bell, Listed};

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// Far enough on that there can have been an input long before.
    fn start() -> Instant {
        Instant::now() + secs(100_000)
    }

    /// Ticks at `second` after `t`, with the last input at `input`.
    fn at(absence: &mut Absence, t: Instant, second: u64, input: u64, locked: bool) -> Option<Duration> {
        absence.tick(Some(secs(second - input)), locked, t + secs(second))
    }

    #[test]
    fn the_first_input_after_five_minutes_is_a_return() {
        let t = start();
        let mut a = Absence::default();
        assert_eq!(at(&mut a, t, 10, 10, false), None);
        assert_eq!(at(&mut a, t, 309, 309, false), None); // a second too early
        for second in 310..1000 {
            assert_eq!(at(&mut a, t, second, 309, false), None);
        }
        assert_eq!(at(&mut a, t, 1000, 1000, false), Some(secs(691)));
        assert_eq!(at(&mut a, t, 1001, 1001, false), None);
    }

    #[test]
    fn a_lock_of_any_length_is_an_absence() {
        let t = start();
        let mut a = Absence::default();
        assert_eq!(at(&mut a, t, 1, 1, false), None);
        a.lock(t + secs(2));
        assert_eq!(at(&mut a, t, 2, 1, true), None);
        assert_eq!(at(&mut a, t, 11, 11, true), None); // the password
        assert_eq!(at(&mut a, t, 12, 11, false), Some(secs(10)));
        assert_eq!(at(&mut a, t, 13, 13, false), None);
    }

    #[test]
    fn after_a_lock_the_user_is_back_with_the_first_input() {
        let t = start();
        let mut a = Absence::default();
        at(&mut a, t, 1, 1, false);
        a.lock(t + secs(2));
        assert_eq!(at(&mut a, t, 20, 1, false), None);
        a.lock(t + secs(30)); // again, without having been back
        assert_eq!(at(&mut a, t, 40, 40, false), Some(secs(38)));
        // If nobody knows of any input, the unlocking has to do.
        let mut a = Absence::default();
        a.lock(t);
        assert_eq!(a.tick(None, true, t + secs(5)), None);
        assert_eq!(a.tick(None, false, t + secs(6)), Some(secs(6)));
        assert_eq!(a.tick(None, false, t + secs(7)), None);
    }

    #[test]
    fn input_on_the_lock_screen_is_no_return_until_it_is_unlocked() {
        let t = start();
        let mut a = Absence::default();
        at(&mut a, t, 0, 0, false);
        a.lock(t + secs(400));
        assert_eq!(at(&mut a, t, 1000, 1000, true), None);
        // One return, and the longer time of both.
        assert_eq!(at(&mut a, t, 1001, 1000, false), Some(secs(1000)));
        assert_eq!(at(&mut a, t, 1002, 1002, false), None);
    }

    fn news(number: u64, project: &str, status: Status, seconds: Option<u64>) -> News {
        let listed = Listed { session: number.to_string(), project: project.into(), status, seconds, bell: Bell::All };
        News { number, alert: number, listed }
    }

    #[test]
    fn it_tells_the_project_the_state_and_the_time() {
        let all = [
            news(1, "sbypass", Status::Approval, Some(299)),
            news(2, "adisyon", Status::Question, Some(59)),
            news(3, "portfolyo", Status::Done, None),
            news(4, "oyun", Status::Failed, None),
            news(5, "", Status::Approval, Some(2 * 3600 + 5)),
        ];
        let told = |range: std::ops::Range<usize>| text(&all[range].iter().collect::<Vec<_>>());
        assert_eq!(told(0..3), "sbypass 4 dakikadır bekliyor, adisyon bekliyor, portfolyo bitti");
        assert_eq!(told(2..4), "portfolyo bitti, oyun hata verdi");
        assert_eq!(told(3..5), "oyun hata verdi, Bir oturum 2 saattir bekliyor");
        assert_eq!(told(0..5), "sbypass 4 dakikadır bekliyor, adisyon bekliyor, portfolyo bitti ve 2 oturum daha");
    }

    #[test]
    fn it_stays_short_whatever_the_names() {
        let long = "ş".repeat(200);
        let all: Vec<_> = (0..100).map(|n| news(n, &long, Status::Approval, Some(3599))).collect();
        let told = text(&all.iter().collect::<Vec<_>>());
        assert!(told.chars().count() < 180, "{told}");
        assert!(told.ends_with(" ve 97 oturum daha") && told.starts_with(&format!("{}… 59", "ş".repeat(23))));
        let fits = "a".repeat(24);
        assert_eq!(piece(&news(1, &fits, Status::Done, None)), format!("{fits} bitti"));
    }

    #[test]
    fn a_short_name_keeps_what_tells_it_from_others() {
        let long = "a".repeat(40);
        for (name, expected) in [
            ("portfolyo 2".to_owned(), "portfolyo 2".to_owned()),
            (format!("{long} 12"), format!("{}… 12", "a".repeat(20))),
            (format!("{long} · Sepet"), format!("{}… · Sepet", "a".repeat(15))),
            (format!("web · {long} 2"), format!("web · {}… 2", "a".repeat(15))),
            (format!("{long} · {long} 2"), format!("{}… · {}… 2", "a".repeat(8), "a".repeat(9))),
            (format!("{long}/web"), format!("{}…/web", "a".repeat(19))),
            (format!("{long}/{long} · {long} 999"), "aa…/aaa… · aaaaaaaa… 999".to_owned()),
        ] {
            assert_eq!(short(&name), expected, "{name}");
            assert!(short(&name).chars().count() <= NAME_CHARS);
        }
    }

    #[test]
    fn it_goes_by_itself_once_it_could_be_read() {
        let t = Instant::now();
        let two = [news(1, "a", Status::Done, None), news(2, "b", Status::Done, None)];
        let mut s = Summary::default();
        s.offer(&two);
        // Nobody can see it yet.
        for second in 0..60 {
            assert_eq!(s.tick(&two, false, t + secs(second)), None);
        }
        for second in 60..75 {
            assert_eq!(s.tick(&two, true, t + secs(second)).as_deref(), Some("a bitti, b bitti"), "{second}");
        }
        assert_eq!(s.tick(&two, true, t + secs(75)), None);
        s.offer(&two);
        assert_eq!(s.tick(&two, true, t + secs(76)), None);
    }

    #[test]
    fn one_that_nobody_could_read_is_told_again() {
        let t = Instant::now();
        let two = [news(1, "a", Status::Done, None), news(2, "b", Status::Done, None)];
        for (seconds, again) in [(1, true), (2, false)] {
            let mut s = Summary::default();
            s.offer(&two);
            for second in 0..=seconds {
                assert!(s.tick(&two, true, t + secs(second)).is_some());
            }
            s.end(); // locked again
            s.offer(&two);
            assert_eq!(s.tick(&two, true, t + secs(9)).is_some(), again);
        }
    }
}
