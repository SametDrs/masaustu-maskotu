//! What kind of work a tool does, and which tool a session is at, as far as its hooks tell. Only
//! names, ids and times: what a tool is given never gets here.

use serde::Serialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// After its last tool a session looks for this long as if it were still at it: the next one often
/// follows at once.
const LINGER: Duration = Duration::from_secs(8);
/// A tool that runs for this long is taken to be gone: an end may get lost.
const LIFE: Duration = Duration::from_secs(2 * 60 * 60);
/// A start without an id this soon after the end of the same tool may be the late word of that one.
const LATE: Duration = Duration::from_secs(2);
/// How many tools are remembered, each of those running and those ended.
const KEPT: usize = 64;

/// The work there is a picture for. Everything else is plain work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Job {
    Read,
    Edit,
    Run,
    Web,
}

impl Job {
    /// Knows the tools of Claude Code and of agy, and the MCP servers that are plainly a browser.
    pub fn of(tool: &str) -> Option<Self> {
        if let Some((server, tool)) = tool.strip_prefix("mcp__").and_then(|rest| rest.rsplit_once("__")) {
            const BROWSERS: [&str; 6] = ["browser", "browsermcp", "chrome", "firefox", "playwright", "puppeteer"];
            let server = server.to_ascii_lowercase();
            let mut words = server.split(|c: char| !c.is_ascii_alphanumeric());
            let browser = words.any(|word| BROWSERS.contains(&word)) || tool.starts_with("browser_");
            return browser.then_some(Job::Web);
        }
        Some(match tool {
            "Read" | "Grep" | "Glob" | "LS" | "LSP" | "NotebookRead" => Job::Read,
            "view_file" | "view_file_outline" | "view_code_item" | "list_dir" | "grep_search"
            | "find_by_name" | "codebase_search" => Job::Read,
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Job::Edit,
            "write_to_file" | "replace_file_content" | "multi_replace_file_content" | "edit_file" => Job::Edit,
            "Bash" | "PowerShell" | "BashOutput" | "KillShell" | "KillBash" => Job::Run,
            "run_command" | "command_status" | "send_command_input" | "read_terminal" => Job::Run,
            "WebFetch" | "WebSearch" => Job::Web,
            "search_web" | "read_url_content" | "open_browser_url" | "browser_subagent" => Job::Web,
            _ => return None,
        })
    }
}

/// One use of a tool.
#[derive(Debug)]
struct Call {
    tool: String,
    id: Option<String>,
    /// When it started or, once it has ended, when it did.
    at: Instant,
}

impl Call {
    /// Without an id on both sides the name has to do.
    fn is(&self, tool: &str, id: Option<&str>) -> bool {
        match (self.id.as_deref(), id) {
            (Some(own), Some(id)) => own == id,
            _ => self.tool == tool,
        }
    }
}

/// The tools of one session. Starts and ends may get lost, come twice or in the wrong order.
#[derive(Debug, Default)]
pub struct Tools {
    /// In the order they started.
    running: Vec<Call>,
    /// Those whose start may still come, the oldest first. Outlives the turn.
    ended: VecDeque<Call>,
    /// What the tool that ended last did, and when that was.
    last: Option<(Option<Job>, Instant)>,
}

impl Tools {
    pub fn start(&mut self, tool: &str, id: Option<&str>, now: Instant) {
        let over = self.ended.iter().position(|call| {
            let known = call.id.is_some() && id.is_some();
            call.is(tool, id) && (known || now.saturating_duration_since(call.at) < LATE)
        });
        if let Some(index) = over {
            // Without an id it stands for this one start only.
            if id.is_none() || self.ended[index].id.is_none() {
                self.ended.remove(index);
            }
            return;
        }
        if id.is_some() && self.running.iter().any(|call| call.id.as_deref() == id) {
            return;
        }
        if self.running.len() == KEPT {
            self.running.remove(0);
        }
        self.running.push(Call { tool: tool.to_owned(), id: id.map(str::to_owned), at: now });
    }

    pub fn finish(&mut self, tool: &str, id: Option<&str>, now: Instant) {
        self.last = Some((Job::of(tool), now));
        let started = self.running.iter().position(|call| call.is(tool, id));
        if let Some(index) = started {
            self.running.remove(index);
        }
        // With an id, a start that comes twice is known, too.
        if started.is_none() || id.is_some() {
            if self.ended.len() == KEPT {
                self.ended.pop_front();
            }
            self.ended.push_back(Call { tool: tool.to_owned(), id: id.map(str::to_owned), at: now });
        }
    }

    /// The agent goes on without a word about the tools it waited for.
    pub fn finish_all(&mut self, now: Instant) {
        if let Some(call) = self.running.last() {
            self.last = Some((Job::of(&call.tool), now));
        }
        self.running.clear();
    }

    /// The turn is over, or a new one begins.
    pub fn clear(&mut self) {
        self.running.clear();
        self.last = None;
    }

    /// The tool that runs, and since when: of several the one that started last.
    pub fn running(&self, now: Instant) -> Option<(&str, Instant)> {
        self.running_for(Duration::ZERO, now)
    }

    /// The same, of those that have run for this long.
    pub fn running_for(&self, time: Duration, now: Instant) -> Option<(&str, Instant)> {
        let age = |call: &Call| now.saturating_duration_since(call.at);
        let call = self.running.iter().rev().find(|call| age(call) >= time)?;
        (age(call) < LIFE).then_some((call.tool.as_str(), call.at))
    }

    /// The work it is at: that of the running tool, or for a moment that of the last one.
    pub fn job(&self, now: Instant) -> Option<Job> {
        match self.running(now) {
            Some((tool, _)) => Job::of(tool),
            None => self.last.filter(|(_, at)| now.saturating_duration_since(*at) < LINGER)?.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }
    fn name(tools: &Tools, now: Instant) -> Option<&str> {
        tools.running(now).map(|(tool, _)| tool)
    }

    #[test]
    fn tools_are_told_by_their_work() {
        for (job, tools) in [
            (Some(Job::Read), &["Read", "Grep", "Glob", "LS", "NotebookRead", "view_file", "grep_search", "list_dir"][..]),
            (Some(Job::Edit), &["Edit", "Write", "MultiEdit", "NotebookEdit", "write_to_file", "replace_file_content"]),
            (Some(Job::Run), &["Bash", "PowerShell", "BashOutput", "KillShell", "run_command"]),
            (Some(Job::Web), &[
                "WebFetch", "WebSearch", "search_web", "read_url_content",
                "mcp__playwright__browser_click", "mcp__plugin_playwright_playwright__browser_navigate",
                "mcp__claude-in-chrome__navigate", "mcp__Claude_Browser__computer", "mcp__chrome-devtools__click",
                "mcp__x__browser_open",
            ]),
            (None, &[
                "", "Task", "Agent", "TodoWrite", "AskUserQuestion", "ask_question", "read", "Bash ",
                "mcp__files__Read", "mcp__chromecast__play", "mcp__", "mcp__playwright",
            ]),
        ] {
            for tool in tools {
                assert_eq!(Job::of(tool), job, "{tool}");
            }
        }
    }

    #[test]
    fn a_running_tool_is_told_until_shortly_after_its_end() {
        let t = Instant::now();
        let mut tools = Tools::default();
        assert_eq!((tools.job(t), tools.running(t)), (None, None));
        tools.start("Bash", Some("1"), t);
        assert_eq!(tools.running(t + secs(720)), Some(("Bash", t)));
        assert_eq!(tools.job(t + secs(720)), Some(Job::Run));
        let end = t + secs(720);
        tools.finish("Bash", Some("1"), end);
        assert_eq!(tools.running(end), None);
        assert_eq!(tools.job(end + LINGER - Duration::from_millis(1)), Some(Job::Run));
        assert_eq!(tools.job(end + LINGER), None);
    }

    #[test]
    fn without_starts_the_last_end_counts() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.finish("Read", Some("1"), t);
        assert_eq!(tools.job(t), Some(Job::Read));
        tools.finish("Edit", Some("2"), t + secs(1));
        assert_eq!((tools.job(t + secs(1)), tools.running(t + secs(1))), (Some(Job::Edit), None));
        tools.finish("TodoWrite", Some("3"), t + secs(2));
        assert_eq!(tools.job(t + secs(2)), None);
    }

    #[test]
    fn a_start_after_its_own_end_is_ignored() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.finish("Bash", Some("1"), t);
        // However late, and also when it comes twice or in the next turn.
        tools.clear();
        for after in [0, 1, 600] {
            tools.start("Bash", Some("1"), t + secs(after));
            assert_eq!(tools.running(t + secs(after)), None);
        }
        // Another use of the same tool is none of that.
        tools.start("Bash", Some("2"), t);
        assert_eq!(name(&tools, t), Some("Bash"));
        tools.finish("Bash", Some("2"), t);
        tools.start("Bash", Some("2"), t);
        assert_eq!(tools.running(t), None);
    }

    #[test]
    fn a_start_that_comes_twice_counts_once() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.start("Bash", Some("1"), t);
        tools.start("Bash", Some("1"), t + secs(5));
        assert_eq!(tools.running(t + secs(5)), Some(("Bash", t)));
        tools.finish("Bash", Some("1"), t + secs(6));
        assert_eq!(tools.running(t + secs(6)), None);
    }

    #[test]
    fn without_an_id_tools_are_paired_by_name() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.start("run_command", None, t);
        tools.start("view_file", None, t);
        tools.finish("run_command", None, t);
        assert_eq!(name(&tools, t), Some("view_file"));
        tools.finish("view_file", None, t);
        assert_eq!(tools.running(t), None);
        // Both were paired, so the next start is a new one.
        tools.start("view_file", None, t);
        assert_eq!(name(&tools, t), Some("view_file"));
        tools.finish("view_file", None, t);
        // An end without a start answers for one late start, and not for long.
        tools.finish("view_file", None, t);
        tools.start("view_file", None, t + LATE / 2);
        assert_eq!(tools.running(t + LATE / 2), None);
        tools.start("view_file", None, t + LATE / 2);
        assert_eq!(name(&tools, t + LATE / 2), Some("view_file"));
        tools.finish("view_file", None, t + LATE);
        tools.finish("view_file", None, t + LATE);
        tools.start("view_file", None, t + LATE * 2);
        assert_eq!(name(&tools, t + LATE * 2), Some("view_file"));
    }

    #[test]
    fn of_parallel_tools_the_last_started_is_told() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.start("Bash", Some("1"), t);
        tools.start("Read", Some("2"), t + secs(1));
        tools.start("Read", Some("3"), t + secs(1));
        assert_eq!((name(&tools, t + secs(1)), tools.job(t + secs(1))), (Some("Read"), Some(Job::Read)));
        tools.finish("Read", Some("2"), t + secs(2));
        assert_eq!(name(&tools, t + secs(2)), Some("Read"));
        tools.finish("Read", Some("3"), t + secs(2));
        assert_eq!((tools.running(t + secs(2)), tools.job(t + secs(2))), (Some(("Bash", t)), Some(Job::Run)));
        // The short ones do not hide the long one from whoever asks for such.
        tools.start("Read", Some("5"), t + secs(20));
        assert_eq!(tools.running_for(secs(10), t + secs(20)), Some(("Bash", t)));
        assert_eq!(tools.running_for(secs(10), t + secs(30)), Some(("Read", t + secs(20))));
        assert_eq!(tools.running_for(secs(31), t + secs(30)), None);
        tools.finish("Read", Some("5"), t + secs(30));
        // A running tool without a picture is plain work, whatever ended just now.
        tools.start("Task", Some("4"), t + secs(2));
        assert_eq!(tools.job(t + secs(2)), None);
    }

    #[test]
    fn a_tool_whose_end_was_lost_does_not_run_forever() {
        let t = Instant::now();
        let mut tools = Tools::default();
        tools.start("Bash", Some("1"), t);
        assert!(tools.running(t + LIFE - secs(1)).is_some());
        assert_eq!((tools.running(t + LIFE), tools.job(t + LIFE)), (None, None));
        // Going on to the next step says as much, and is an end like any other.
        tools.start("Bash", Some("2"), t);
        tools.finish_all(t + secs(9));
        assert_eq!((tools.running(t + secs(9)), tools.job(t + secs(9))), (None, Some(Job::Run)));
        tools.finish_all(t + secs(10));
        assert_eq!(tools.job(t + secs(9) + LINGER), None);
        tools.start("Bash", Some("3"), t);
        tools.clear();
        assert_eq!((tools.running(t), tools.job(t)), (None, None));
    }

    #[test]
    fn only_so_many_are_remembered() {
        let t = Instant::now();
        let mut tools = Tools::default();
        for n in 0..KEPT * 3 {
            tools.start("Bash", Some(&n.to_string()), t);
            tools.finish("Read", Some(&format!("r{n}")), t);
        }
        assert_eq!((tools.running.len(), tools.ended.len()), (KEPT, KEPT));
        assert_eq!(tools.running.last().unwrap().id.as_deref(), Some("191"));
    }
}
