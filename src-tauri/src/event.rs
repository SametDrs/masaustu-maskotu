use crate::digest::Digest;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Agy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Working,
    /// `input` stands for what the tool is given: it is only ever compared.
    Waiting { tool: String, input: Digest },
    /// `id` tells one use of the tool from another. `helper`: a subagent used it.
    ToolDone { tool: String, input: Digest, id: Option<String>, helper: bool },
    /// The session itself began or ended using a tool. Says nothing about its alerts or its turn, and
    /// may come late.
    Tool { tool: String, id: Option<String>, running: bool },
    Done { background: bool },
    Failed,
    Interrupted,
    Closed,
    /// A session began. Only its process matters.
    Opened,
    /// A subagent of the session began or ended.
    AgentStarted { id: String },
    AgentStopped { id: String },
    /// agy calls its model for the first time in a turn: for a new prompt, or because a background
    /// task has ended.
    TurnStarted,
    /// agy's status line says whether an approval is open, and whether agy has nothing to do. It
    /// repeats itself, and says so at `at` on a clock of its own.
    Approval { pending: bool, idle: bool, at: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub agent: Agent,
    pub session: String,
    pub project: String,
    /// The name of the folder that the project's is in. Empty if there is none to show.
    pub parent: String,
    /// The name the user gave the session, empty for none. `None`: the event does not say.
    pub title: Option<String>,
    pub kind: Kind,
}

/// The longest name of a session, a folder or a tool that is shown, in characters.
const NAME_CHARS: usize = 40;
/// Stands for the user's own folder, whose name is theirs.
const HOME: &str = "Kullanıcı klasörü";

/// An id longer than this, in bytes, is none.
const ID_LIMIT: usize = 128;
/// The longest name of a tool, in characters. Those of real ones end at half of it.
const TOOL_LIMIT: usize = 256;

/// The field that `relay.rs` puts in the place of `tool_input`. The `http` hooks of versions before
/// 0.4.0 and older relays send the input itself.
pub const INPUT_DIGEST: &str = "tool_input_sha256";

/// Turns a Claude Code hook body into an event. `None` for bad or irrelevant bodies.
pub fn parse_claude(body: &[u8]) -> Option<Event> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let text = |key: &str| body.get(key).and_then(Value::as_str);
    let tool = || text("tool_name").map(tool_name);
    let input = || {
        let told = text(INPUT_DIGEST).and_then(Digest::parse);
        told.unwrap_or_else(|| Digest::of(body.get("tool_input").unwrap_or(&Value::Null)))
    };
    let by_helper = || text("agent_id").is_some_and(|id| !id.is_empty());
    let agent_id = || text("agent_id").filter(|id| !id.is_empty() && id.len() <= ID_LIMIT).map(str::to_owned);
    let use_id = || text("tool_use_id").filter(|id| !id.is_empty() && id.len() <= ID_LIMIT).map(str::to_owned);
    let kind = match text("hook_event_name")? {
        "UserPromptSubmit" => Kind::Working,
        "PermissionRequest" => Kind::Waiting { tool: tool()?, input: input() },
        "PreToolUse" if text("tool_name") == Some("AskUserQuestion") => {
            Kind::Waiting { tool: tool()?, input: input() }
        }
        // The little ones stand for what subagents do.
        "PreToolUse" | "PermissionDenied" if by_helper() => return None,
        // Auto mode denies a tool after it was told to start, and no other event tells its end.
        event @ ("PreToolUse" | "PermissionDenied") => {
            let tool = tool().filter(|name| !name.is_empty())?;
            Kind::Tool { tool, id: use_id(), running: event == "PreToolUse" }
        }
        "PostToolUse" | "PostToolUseFailure" => {
            Kind::ToolDone { tool: tool()?, input: input(), id: use_id(), helper: by_helper() }
        }
        "Stop" => Kind::Done {
            background: body
                .get("background_tasks")
                .and_then(Value::as_array)
                .is_some_and(|tasks| tasks.iter().any(holds_turn)),
        },
        "StopFailure" => Kind::Failed,
        "Interrupt" => Kind::Interrupted,
        "SessionEnd" => Kind::Closed,
        "SessionStart" => Kind::Opened,
        "SubagentStart" => Kind::AgentStarted { id: agent_id()? },
        "SubagentStop" => Kind::AgentStopped { id: agent_id()? },
        _ => return None,
    };
    let title = match text("session_title") {
        Some(title) => Some(clean(title)),
        // Every prompt of a session with a name tells it.
        None => (kind == Kind::Working).then(String::new),
    };
    let (project, parent) = place(text("cwd").unwrap_or_default());
    let session = text("session_id").filter(|id| id.len() <= ID_LIMIT)?.to_owned();
    Some(Event { agent: Agent::Claude, session, project, parent, title, kind })
}

/// Turns what `relay.rs` passes on into an event and the process of agy. `None` for bad or
/// irrelevant bodies.
pub fn parse_agy(body: &[u8]) -> Option<(Event, u32)> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let text = |key: &str| body.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let flag = |key: &str| body.get(key).and_then(Value::as_bool);
    let pid = u32::try_from(body.get("pid")?.as_u64()?).ok().filter(|pid| *pid != 0)?;
    let own = text("conversationId");
    let session = text("rootConversationId").or(own).filter(|id| id.len() <= ID_LIMIT)?;
    // A subagent must neither end nor answer for the session.
    if own.is_some_and(|own| own != session) {
        return None;
    }
    let used = body.get("toolCall").and_then(|call| call.get("name")?.as_str()).filter(|name| !name.is_empty());
    let question = used == Some("ask_question");
    // Known by one name from here on, whoever asks.
    let tool = || "AskUserQuestion".to_owned();
    let kind = match text("hookEventName")? {
        // Counted from 0 in every turn.
        "PreInvocation" if body.get("invocationNum").and_then(Value::as_u64) == Some(0) => Kind::TurnStarted,
        "PreInvocation" => Kind::Working,
        "PreToolUse" if question => Kind::Waiting { tool: tool(), input: Digest::default() },
        "PostToolUse" if question => {
            Kind::ToolDone { tool: tool(), input: Digest::default(), id: None, helper: false }
        }
        event @ ("PreToolUse" | "PostToolUse") => {
            Kind::Tool { tool: tool_name(used?), id: None, running: event == "PreToolUse" }
        }
        "Stop" => match text("terminationReason") {
            _ if flag("error") == Some(true) => Kind::Failed,
            Some("ERROR") => Kind::Failed,
            Some("USER_CANCELED") => Kind::Interrupted,
            _ => Kind::Done { background: flag("fullyIdle") == Some(false) },
        },
        "StatusLine" => Kind::Approval {
            pending: flag("pending")?,
            idle: flag("idle") == Some(true),
            at: body.get("at")?.as_u64()?,
        },
        _ => return None,
    };
    let (project, parent) = place(text("cwd").unwrap_or_default());
    // Never the name of a session of Claude, whatever the id is.
    let session = format!("agy:{session}");
    Some((Event { agent: Agent::Agy, session, project, parent, title: None, kind }, pid))
}

/// Cut the same way in every event, so what belongs together still does.
fn tool_name(name: &str) -> String {
    name.chars().take(TOOL_LIMIT).collect()
}

/// Characters without a width, and those that turn the direction of the text around.
fn is_unseen(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A name as it may be shown: one short line in which everything can be seen. May be empty.
pub fn clean(name: &str) -> String {
    let name = name.replace(is_unseen, "");
    let words = name.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty());
    let line = words.collect::<Vec<_>>().join(" ");
    line.chars().take(NAME_CHARS).collect::<String>().trim_end().to_owned()
}

/// The names of the project and of the folder it is in.
fn place(cwd: &str) -> (String, String) {
    place_in(cwd, &std::env::var("USERPROFILE").unwrap_or_default())
}

/// `home`: the user's folder, whose name is never told.
fn place_in(cwd: &str, home: &str) -> (String, String) {
    let parts = |path: &str| -> Vec<String> {
        path.split(['/', '\\']).filter(|part| !part.is_empty()).map(str::to_owned).collect()
    };
    let lower = |parts: &[String]| parts.iter().map(|part| part.to_lowercase()).collect::<Vec<_>>();
    let (cwd, home) = (parts(cwd), lower(&parts(home)));
    let Some((project, above)) = cwd.split_last() else { return Default::default() };
    if lower(&cwd) == home {
        return (HOME.to_owned(), String::new());
    }
    // Not a drive, and not the user's name, wherever it is. Compared as it would be shown.
    let user = home.last().map(|name| clean(name));
    let shown = |parent: &String| !parent.ends_with(':') && Some(parent.to_lowercase()) != user;
    (clean(project), above.last().map(|name| clean(name)).filter(shown).unwrap_or_default())
}

/// Whether Claude still works on the turn through this background task. A command or a monitor may
/// run for as long as the session, such as a development server.
fn holds_turn(task: &Value) -> bool {
    !matches!(task.get("type").and_then(Value::as_str), Some("shell" | "monitor"))
}

#[cfg(test)]
pub(crate) mod fixtures {
    macro_rules! fixture {
        ($name:ident, $file:literal) => {
            pub const $name: &[u8] =
                include_bytes!(concat!("../tests/fixtures/", $file, ".json"));
        };
    }
    fixture!(PROMPT, "user_prompt_submit");
    fixture!(STOP, "stop");
    fixture!(STOP_BACKGROUND, "stop_background");
    fixture!(PERMISSION_WRITE, "permission_request_write");
    fixture!(PERMISSION_QUESTION, "permission_request_question");
    fixture!(PRE_QUESTION, "pre_tool_use_question");
    fixture!(POST_WRITE, "post_tool_use_write");
    fixture!(POST_QUESTION, "post_tool_use_question");
    fixture!(INTERRUPT_DENIED, "interrupt_permission_denied");
    fixture!(INTERRUPT_STOP, "interrupt_stop");
    fixture!(STOP_FAILURE, "stop_failure.unobserved");
    fixture!(POST_FAILURE, "post_tool_use_failure.unobserved");
    fixture!(SESSION_END, "session_end.unobserved");
    fixture!(SUBAGENT_START, "subagent_start");
    fixture!(SUBAGENT_STOP, "subagent_stop");
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn a_command_left_running_does_not_hold_the_turn_open() {
        let stop = |types: &[&str]| {
            let tasks: Vec<_> =
                types.iter().map(|kind| serde_json::json!({ "id": "1", "type": kind })).collect();
            let body = serde_json::json!({
                "hook_event_name": "Stop", "session_id": "a", "cwd": "C:\\x\\sbypass",
                "background_tasks": tasks,
            });
            parse_claude(body.to_string().as_bytes()).expect("must parse").kind
        };
        for types in [&["shell"][..], &["monitor"], &["shell", "monitor", "shell"]] {
            assert_eq!(stop(types), Kind::Done { background: false }, "{types:?}");
        }
        for types in [&["subagent"][..], &["shell", "subagent"], &["workflow"], &["teammate"], &["new"]] {
            assert_eq!(stop(types), Kind::Done { background: true }, "{types:?}");
        }
        // A task without a type may be an agent.
        let body = br#"{"hook_event_name":"Stop","session_id":"a","cwd":"C:\\x","background_tasks":[{"id":"1"}]}"#;
        assert_eq!(parse_claude(body).expect("must parse").kind, Kind::Done { background: true });
    }

    #[test]
    fn parse_all_fixtures() {
        let kind = |body: &[u8]| {
            let event = parse_claude(body).expect("fixture must parse");
            assert_eq!(event.agent, Agent::Claude);
            assert_eq!(event.session, "11111111-2222-3333-4444-555555555555");
            assert_eq!(event.project, "sbypass");
            event.kind
        };
        assert_eq!(kind(PROMPT), Kind::Working);
        assert_eq!(kind(STOP), Kind::Done { background: false });
        assert_eq!(kind(STOP_BACKGROUND), Kind::Done { background: true });
        assert!(matches!(kind(PERMISSION_WRITE), Kind::Waiting { tool, .. } if tool == "Write"));
        for body in [PERMISSION_QUESTION, PRE_QUESTION] {
            assert!(matches!(kind(body), Kind::Waiting { tool, .. } if tool == "AskUserQuestion"));
        }
        assert!(matches!(kind(POST_WRITE), Kind::ToolDone { tool, .. } if tool == "Write"));
        assert!(
            matches!(kind(POST_QUESTION), Kind::ToolDone { tool, .. } if tool == "AskUserQuestion")
        );
        assert!(matches!(kind(POST_FAILURE), Kind::ToolDone { tool, .. } if tool == "Write"));
        assert_eq!(kind(INTERRUPT_DENIED), Kind::Interrupted);
        assert_eq!(kind(INTERRUPT_STOP), Kind::Interrupted);
        assert_eq!(kind(STOP_FAILURE), Kind::Failed);
        assert_eq!(kind(SESSION_END), Kind::Closed);
        let id = "a0000000000000001".to_owned();
        assert_eq!(kind(SUBAGENT_START), Kind::AgentStarted { id: id.clone() });
        assert_eq!(kind(SUBAGENT_STOP), Kind::AgentStopped { id });

        assert!(parse_claude(br#"{"session_id":"s","hook_event_name":"Notification"}"#).is_none());
        assert!(parse_claude(b"{not json").is_none());
    }

    #[test]
    fn a_tool_is_told_when_it_starts_and_ends() {
        use serde_json::json;
        let kind = |event: &str, more: Value| {
            let mut body = json!({
                "session_id": "s", "hook_event_name": event, "tool_name": "Bash",
                "tool_use_id": "toolu_1", "tool_input": { "command": "gizli" },
            });
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            parse_claude(body.to_string().as_bytes()).map(|event| event.kind)
        };
        let id = Some("toolu_1".to_owned());
        let start = kind("PreToolUse", json!({}));
        assert_eq!(start, Some(Kind::Tool { tool: "Bash".into(), id: id.clone(), running: true }));
        assert!(!format!("{start:?}").contains("gizli"));
        for event in ["PostToolUse", "PostToolUseFailure"] {
            for (agent, by_helper) in [(json!(null), false), (json!("a1"), true)] {
                let done = kind(event, json!({ "agent_id": agent }));
                assert!(matches!(done, Some(Kind::ToolDone { id: of, helper, .. }) if of == id && helper == by_helper));
            }
        }
        for bad in [json!(null), json!(""), json!(7), json!("x".repeat(ID_LIMIT + 1))] {
            let start = kind("PreToolUse", json!({ "tool_use_id": bad }));
            assert_eq!(start, Some(Kind::Tool { tool: "Bash".into(), id: None, running: true }));
        }
        // What a subagent uses is not what the session does, but its question is one.
        assert_eq!(kind("PreToolUse", json!({ "agent_id": "a1" })), None);
        // A denied tool has ended.
        let denied = kind("PermissionDenied", json!({ "agent_id": "", "reason": "gizli" }));
        assert_eq!(denied, Some(Kind::Tool { tool: "Bash".into(), id, running: false }));
        assert_eq!(kind("PermissionDenied", json!({ "agent_id": "a1" })), None);
        assert_eq!(kind("PermissionDenied", json!({ "tool_name": "" })), None);
        let question = kind("PreToolUse", json!({ "agent_id": "a1", "tool_name": "AskUserQuestion" }));
        assert!(matches!(question, Some(Kind::Waiting { .. })));
        for bad in [json!(null), json!("")] {
            assert_eq!(kind("PreToolUse", json!({ "tool_name": bad })), None);
        }
    }

    #[test]
    fn subagent_without_an_id_is_ignored() {
        for name in ["SubagentStart", "SubagentStop"] {
            for id in ["", r#","agent_id":"""#, r#","agent_id":7"#] {
                let body = format!(r#"{{"session_id":"s","hook_event_name":"{name}"{id}}}"#);
                assert!(parse_claude(body.as_bytes()).is_none(), "{body}");
            }
        }
    }

    /// What the relay sends, with the fields of `more` added or replaced.
    fn agy(event: &str, more: Value) -> Option<Kind> {
        let mut body = serde_json::json!({
            "pid": 7, "hookEventName": event, "conversationId": "c", "rootConversationId": "c",
            "cwd": r"C:\x\proje", "toolCall": { "name": null }, "terminationReason": null,
            "error": false, "fullyIdle": null,
        });
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        let (event, pid) = parse_agy(body.to_string().as_bytes())?;
        assert_eq!((event.agent, event.session.as_str(), pid), (Agent::Agy, "agy:c", 7));
        assert_eq!(event.project, "proje");
        Some(event.kind)
    }

    #[test]
    fn agy_events() {
        use serde_json::json;
        let question = || json!({ "toolCall": { "name": "ask_question" } });
        let (tool, input) = ("AskUserQuestion".to_owned(), Digest::default());
        assert_eq!(agy("PreInvocation", json!({})), Some(Kind::Working));
        assert_eq!(agy("PreToolUse", question()), Some(Kind::Waiting { tool: tool.clone(), input }));
        assert_eq!(agy("PostToolUse", question()), Some(Kind::ToolDone { tool, input, id: None, helper: false }));
        for (event, running) in [("PreToolUse", true), ("PostToolUse", false)] {
            let used = agy(event, json!({ "toolCall": { "name": "run_command" } }));
            assert_eq!(used, Some(Kind::Tool { tool: "run_command".into(), id: None, running }));
        }
        assert_eq!(agy("StatusLine", json!({ "pending": true, "at": 5 })), Some(Kind::Approval { pending: true, idle: false, at: 5 }));
        let idle = json!({ "pending": false, "idle": true, "at": 5 });
        assert_eq!(agy("StatusLine", idle), Some(Kind::Approval { pending: false, idle: true, at: 5 }));
        // Only the first call of the model in a turn starts one.
        for (number, expected) in [
            (json!(0), Kind::TurnStarted), (json!(1), Kind::Working), (json!(null), Kind::Working),
        ] {
            assert_eq!(agy("PreInvocation", json!({ "invocationNum": number })), Some(expected));
        }
        for (event, more) in [
            ("PreToolUse", json!({})),
            ("PreToolUse", json!({ "toolCall": { "name": "" } })),
            ("PostToolUse", json!({})),
            ("PostInvocation", json!({})),
            ("SessionStart", json!({})),
            ("StatusLine", json!({ "at": 5 })),
            ("StatusLine", json!({ "pending": true })),
        ] {
            assert_eq!(agy(event, more.clone()), None, "{event} {more}");
        }
    }

    #[test]
    fn agy_stop_tells_how_it_ended() {
        use serde_json::json;
        let (done, busy) = (Kind::Done { background: false }, Kind::Done { background: true });
        for (more, expected) in [
            (json!({}), &done),
            (json!({ "terminationReason": "NO_TOOL_CALL", "fullyIdle": true }), &done),
            (json!({ "terminationReason": "NO_TOOL_CALL", "fullyIdle": false }), &busy),
            (json!({ "terminationReason": "ERROR", "fullyIdle": false }), &Kind::Failed),
            (json!({ "terminationReason": "USER_CANCELED", "error": true }), &Kind::Failed),
            (json!({ "terminationReason": "NO_TOOL_CALL", "error": true }), &Kind::Failed),
            (json!({ "terminationReason": "USER_CANCELED", "fullyIdle": false }), &Kind::Interrupted),
        ] {
            assert_eq!(agy("Stop", more.clone()).as_ref(), Some(expected), "{more}");
        }
    }

    #[test]
    fn agy_subagents_and_strangers_are_ignored() {
        use serde_json::json;
        for event in ["PreInvocation", "PreToolUse", "PostToolUse", "Stop"] {
            let child = json!({ "conversationId": "d", "toolCall": { "name": "ask_question" } });
            assert_eq!(agy(event, child), None, "{event}");
        }
        // Either id alone will do.
        for missing in [json!(null), json!("")] {
            assert_eq!(agy("PreInvocation", json!({ "conversationId": missing })), Some(Kind::Working));
            assert_eq!(agy("PreInvocation", json!({ "rootConversationId": missing })), Some(Kind::Working));
        }
        assert_eq!(agy("Stop", json!({ "conversationId": null, "rootConversationId": null })), None);
        // Without its process the event is of no use.
        for pid in [json!(null), json!(0), json!(-1), json!("7"), json!(1u64 << 32)] {
            assert_eq!(agy("Stop", json!({ "pid": pid })), None, "{pid}");
        }
        assert!(parse_agy(b"{not json").is_none());
    }

    #[test]
    fn project_is_cwd_last_part() {
        assert_eq!(place(r"C:\x\sbypass").0, "sbypass");
        assert_eq!(place(r"C:\x\sbypass\").0, "sbypass");
        assert_eq!(place("/x/sbypass").0, "sbypass");
    }

    #[test]
    fn the_parent_is_told_without_the_path_or_the_users_name() {
        for (cwd, project, parent) in [
            (r"C:\x\is\proje", "proje", "is"),
            ("c:/x/is/proje/", "proje", "is"),
            (r"D:\proje", "proje", ""),
            (r"D:\", "D:", ""),
            ("/proje", "proje", ""),
            ("", "", ""),
            (r"C:\Users\Ornek\proje", "proje", ""),
            ("c:/users/ORNEK/proje", "proje", ""),
            (r"D:\yedek\ornek\proje", "proje", ""),
            (r"C:\Users\Ornek\is\proje", "proje", "is"),
            (r"C:\Users\Ornek", HOME, ""),
            ("c:/users/ornek/", HOME, ""),
        ] {
            let expected = (project.to_owned(), parent.to_owned());
            assert_eq!(place_in(cwd, r"C:\Users\Ornek"), expected, "{cwd}");
        }
        // Nobody knows the user's folder.
        assert_eq!(place_in(r"C:\is\proje", ""), ("proje".to_owned(), "is".to_owned()));
        assert_eq!(place_in("", ""), Default::default());
    }

    #[test]
    fn a_title_is_told_by_a_start_or_a_prompt() {
        use serde_json::json;
        let title = |event: &str, title: Value| {
            let mut body = json!({ "session_id": "s", "hook_event_name": event });
            if !title.is_null() {
                body["session_title"] = title;
            }
            parse_claude(body.to_string().as_bytes()).unwrap().title
        };
        for event in ["SessionStart", "UserPromptSubmit"] {
            assert_eq!(title(event, json!("Deneme")).as_deref(), Some("Deneme"));
            assert_eq!(title(event, json!(" a\n\u{1b}b\t ")).as_deref(), Some("a b"));
            assert_eq!(title(event, json!("ş".repeat(99))), Some("ş".repeat(40)));
            // They would hide or turn around what comes after them.
            for unseen in ['\u{61c}', '\u{200b}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2060}', '\u{2069}', '\u{feff}'] {
                assert_eq!(title(event, json!(format!("{unseen}a{unseen}b {unseen} c"))).as_deref(), Some("ab c"));
                assert_eq!(title(event, json!(format!("{unseen} {unseen}"))).as_deref(), Some(""));
                let long = format!("{unseen}ş").repeat(99);
                assert_eq!(title(event, json!(long)), Some("ş".repeat(40)));
            }
        }
        // Only a prompt without one means that there is none.
        assert_eq!(title("UserPromptSubmit", json!(null)).as_deref(), Some(""));
        assert_eq!(title("SessionStart", json!(null)), None);
        assert_eq!(title("Stop", json!(null)), None);
    }

    #[test]
    fn a_folder_is_named_as_cleanly_as_a_title() {
        let place = |cwd: &str| place_in(cwd, r"C:\Users\Ornek");
        let (project, parent) = place("C:\\x\\\u{202e}i\u{200b}s\\\u{61c}pro\n\u{1b}je\u{2066}");
        assert_eq!((project.as_str(), parent.as_str()), ("pro je", "is"));
        let long = "ş".repeat(99);
        let expected = "ş".repeat(40);
        assert_eq!(place(&format!(r"C:\{long}\{long}")), (expected.clone(), expected));
        // Nor does the user's name get through by being hidden from the comparison.
        assert_eq!(place("C:\\Users\\or\u{200b}nek\\proje").1, "");
    }

    #[test]
    fn ids_and_names_of_tools_have_an_end() {
        use serde_json::json;
        let parse = |body: Value| parse_claude(body.to_string().as_bytes());
        let id = |length: usize| "x".repeat(length);
        let prompt = |session: String| parse(json!({ "hook_event_name": "UserPromptSubmit", "session_id": session }));
        assert!(prompt(id(ID_LIMIT)).is_some());
        assert!(prompt(id(ID_LIMIT + 1)).is_none());
        for event in ["SubagentStart", "SubagentStop"] {
            let helper = |id: String| parse(json!({ "hook_event_name": event, "session_id": "s", "agent_id": id }));
            assert!(helper(id(ID_LIMIT)).is_some());
            assert!(helper(id(ID_LIMIT + 1)).is_none());
        }
        // Still a subagent, whatever it is called.
        let start = json!({ "hook_event_name": "PreToolUse", "session_id": "s", "tool_name": "Bash", "agent_id": id(999) });
        assert_eq!(parse(start), None);
        assert!(agy("PreInvocation", json!({ "rootConversationId": null })).is_some());
        let long = json!({ "pid": 7, "hookEventName": "PreInvocation", "conversationId": id(ID_LIMIT + 1) });
        assert!(parse_agy(long.to_string().as_bytes()).is_none());
        // A name is cut the same way at both ends of a request, so they still belong together.
        let tool = |event: &str| match parse(json!({ "hook_event_name": event, "session_id": "s", "tool_name": id(9999) })) {
            Some(Event { kind: Kind::Waiting { tool, .. } | Kind::ToolDone { tool, .. } | Kind::Tool { tool, .. }, .. }) => tool,
            other => panic!("{other:?}"),
        };
        assert_eq!(tool("PermissionRequest"), id(TOOL_LIMIT));
        for event in ["PostToolUse", "PreToolUse", "PermissionDenied"] {
            assert_eq!(tool(event), tool("PermissionRequest"));
        }
        let used = json!({ "toolCall": { "name": id(9999) } });
        assert_eq!(agy("PreToolUse", used), Some(Kind::Tool { tool: id(TOOL_LIMIT), id: None, running: true }));
    }

    #[test]
    fn what_a_tool_is_given_is_known_by_its_digest_only() {
        use serde_json::json;
        let input = json!({ "command": "gizli", "timeout": 5 });
        let turned = json!({ "timeout": 5, "command": "gizli" });
        let kind = |event: &str, field: &str, value: Value| {
            let mut body = json!({ "hook_event_name": event, "session_id": "s", "tool_name": "Bash" });
            body[field] = value;
            parse_claude(body.to_string().as_bytes()).unwrap().kind
        };
        let asked = Kind::Waiting { tool: "Bash".into(), input: Digest::of(&input) };
        // Told by an `http` hook or an older relay, and by the relay of today.
        assert_eq!(kind("PermissionRequest", "tool_input", input.clone()), asked);
        assert_eq!(kind("PermissionRequest", "tool_input", turned), asked);
        assert_eq!(kind("PermissionRequest", INPUT_DIGEST, json!(Digest::of(&input).to_string())), asked);
        assert!(!format!("{asked:?}").contains("gizli"));
        for event in ["PostToolUse", "PostToolUseFailure"] {
            for (field, value) in [("tool_input", input.clone()), (INPUT_DIGEST, json!(Digest::of(&input).to_string()))] {
                let done = kind(event, field, value);
                assert!(matches!(done, Kind::ToolDone { input: of, .. } if of == Digest::of(&input)), "{event} {field}");
            }
        }
        // What is not one says nothing.
        let nothing = Kind::Waiting { tool: "Bash".into(), input: Digest::of(&Value::Null) };
        for wrong in [json!("gizli"), json!(null), json!(7), json!("")] {
            assert_eq!(kind("PermissionRequest", INPUT_DIGEST, wrong), nothing);
        }
        assert_eq!(kind("PermissionRequest", "tool_input", json!(null)), nothing);
    }
}
