//! Local receiver for agent hooks. It only observes: every accepted request gets `200 {}`.

use crate::event::{parse_agy, parse_claude, Agent, Event};
use crate::tab::Pane;
use crate::{peer, relay};
use axum::body::{Body, HttpBody};
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::serve::{IncomingStream, Listener};
use axum::Router;
use std::future::{poll_fn, Future};
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{self, AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep, Sleep};

pub const PORT: u16 = 47831;
/// Names the process of Claude Code when `relay.rs` speaks for it.
pub const PID_HEADER: &str = "Yaratik-Pid";
/// Names the pane of Warp it runs in, only beside the process.
pub const PANE_HEADER: &str = "Yaratik-Bolme";
/// `relay.rs` sends about a kilobyte. The `http` hooks of versions before 0.4.0 send all that a tool
/// was given and has answered, and losing the end of one leaves its session waiting. What it answered
/// goes on to Claude, whose API takes no request above 32 MB.
const BODY_LIMIT: usize = 32 * 1024 * 1024;
/// Only one body above this is kept at a time.
const SMALL: usize = 64 * 1024;
static LARGE: Mutex<()> = Mutex::const_new(());

/// How many connections are open at once. A hook is done in milliseconds, so one more only waits.
const PLACES: usize = 32;
/// The same for those of nobody we know. One more is hung up on, and they take no place of the others.
const STRANGERS: usize = 4;
/// How long a connection is listened to. Whoever has a hook for us sends it at once, and gives up on
/// us after two seconds.
const PATIENCE: Duration = Duration::from_secs(5);

/// An event, its process, and where Warp shows it.
pub type Report = (Event, Option<u32>, Option<Pane>);
type Sender = mpsc::Sender<Report>;
type Shared = (Sender, Arc<Heard>);
/// Tells the process of a client, by its address and our port: `peer::client`.
type Lookup = fn(SocketAddr, u16) -> Option<u32>;

/// When each source was last heard from. Only the time, and only in memory. Atomic, so that noting
/// it never makes a hook wait.
pub struct Heard {
    start: Instant,
    /// Milliseconds after `start`, plus one: 0 is never.
    claude: AtomicU64,
    agy: AtomicU64,
}

impl Default for Heard {
    fn default() -> Self {
        Self { start: Instant::now(), claude: AtomicU64::new(0), agy: AtomicU64::new(0) }
    }
}

impl Heard {
    fn last(&self, agent: Agent) -> &AtomicU64 {
        match agent {
            Agent::Claude => &self.claude,
            Agent::Agy => &self.agy,
        }
    }

    fn note(&self, agent: Agent) {
        self.note_at(agent, self.start.elapsed());
    }

    /// Two at once may come in either order; the later time stays.
    fn note_at(&self, agent: Agent, now: Duration) {
        self.last(agent).fetch_max(now.as_millis() as u64 + 1, Relaxed);
    }

    /// Whole seconds since the last event, `None` if there was none.
    pub fn ago(&self, agent: Agent) -> Option<u64> {
        self.ago_at(agent, self.start.elapsed())
    }

    fn ago_at(&self, agent: Agent, now: Duration) -> Option<u64> {
        let at = self.last(agent).load(Relaxed).checked_sub(1)?;
        Some((now.as_millis() as u64).saturating_sub(at) / 1000)
    }
}

/// Our open port. Finds out who is there before a word is read.
struct Door {
    listener: TcpListener,
    port: u16,
    lookup: Lookup,
    patience: Duration,
    places: Arc<Semaphore>,
    strangers: Arc<Semaphore>,
}

impl Door {
    fn new(listener: TcpListener) -> io::Result<Self> {
        Ok(Self {
            port: listener.local_addr()?.port(),
            listener,
            lookup: peer::client,
            patience: PATIENCE,
            places: Arc::new(Semaphore::new(PLACES)),
            strangers: Arc::new(Semaphore::new(STRANGERS)),
        })
    }
}

/// The process at the other end, if it is one of the user's.
#[derive(Debug, Clone, Copy)]
struct Caller(Option<u32>);

impl Connected<IncomingStream<'_, Door>> for Caller {
    fn connect_info(stream: IncomingStream<'_, Door>) -> Self {
        *stream.remote_addr()
    }
}

impl Listener for Door {
    type Io = Connection;
    type Addr = Caller;

    async fn accept(&mut self) -> (Connection, Caller) {
        loop {
            // Goes on after an error by itself.
            let (stream, address) = Listener::accept(&mut self.listener).await;
            // Takes less than a millisecond, and nobody else gets in meanwhile.
            let caller = (self.lookup)(address, self.port);
            let place = match caller {
                Some(_) => self.places.clone().acquire_owned().await.ok(),
                None => self.strangers.clone().try_acquire_owned().ok(),
            };
            if let Some(place) = place {
                let over = Box::pin(sleep(self.patience));
                return (Connection { stream, over, _place: place }, Caller(caller));
            }
        }
    }

    fn local_addr(&self) -> io::Result<Caller> {
        Ok(Caller(Some(std::process::id())))
    }
}

/// A connection that nothing is read from once its time is over: neither the rest of a request nor
/// another one. An answer still gets through.
struct Connection {
    stream: TcpStream,
    over: Pin<Box<Sleep>>,
    _place: OwnedSemaphorePermit,
}

impl AsyncRead for Connection {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context, buffer: &mut ReadBuf) -> Poll<io::Result<()>> {
        if self.over.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Listens on `127.0.0.1:port`. Fails if the port is taken.
pub async fn serve(port: u16, tx: Sender, heard: Arc<Heard>) -> io::Result<()> {
    let door = Door::new(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?)?;
    serve_at(door, tx, heard).await
}

async fn serve_at(door: Door, tx: Sender, heard: Arc<Heard>) -> io::Result<()> {
    let app = Router::new()
        .route("/claude", post(claude))
        .route("/agy", post(agy))
        .layer(middleware::from_fn_with_state(door.port, local_only))
        .with_state((tx, heard));
    axum::serve(door, app.into_make_service_with_connect_info::<Caller>()).await
}

/// Keeps web pages out: browsers send `Origin`, and DNS rebinding shows up in `Host`. Every answer
/// ends its connection, so none is kept open for a next request.
async fn local_only(State(port): State<u16>, request: Request, next: Next) -> Response {
    let headers: &HeaderMap = request.headers();
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let local = host.is_some_and(|host| {
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
    });
    let mut response = if !local || headers.contains_key(header::ORIGIN) {
        StatusCode::FORBIDDEN.into_response()
    } else {
        next.run(request).await
    };
    response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// Told by `relay.rs`, or by Claude Code itself with the hooks of versions before 0.4.0.
async fn claude(
    State((tx, heard)): State<Shared>,
    ConnectInfo(caller): ConnectInfo<Caller>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // Before the body is read: it is kept only for those who may tell us something.
    let Some((pid, pane)) = about(caller, &headers).await else { return refuse(body).await };
    if let Some(event) = read(body, BODY_LIMIT, parse_claude).await {
        heard.note(Agent::Claude);
        // A full channel drops the event: the hook must never wait for us.
        let _ = tx.try_send((event, Some(pid), pane));
    }
    passive()
}

/// The process of Claude Code that the caller speaks for, and the pane of Warp it runs in.
async fn about(Caller(caller): Caller, headers: &HeaderMap) -> Option<(u32, Option<Pane>)> {
    let caller = caller?;
    let Some(told) = headers.get(PID_HEADER) else { return Some((caller, None)) };
    let pid = told.to_str().ok()?.parse().ok()?;
    if !speaks_for(pid, caller).await {
        return None;
    }
    // Any process of the user can send one, so it is not taken as it comes.
    let pane = headers.get(PANE_HEADER).and_then(|pane| Pane::parse(pane.to_str().ok()?));
    Some((pid, pane))
}

/// Told by `relay.rs`, which is gone in a moment, so the body names the process of agy. The relay
/// still waits for the reply, and nobody can speak for a process that did not start it.
async fn agy(
    State((tx, heard)): State<Shared>,
    ConnectInfo(Caller(caller)): ConnectInfo<Caller>,
    body: Body,
) -> Response {
    let Some(caller) = caller else { return refuse(body).await };
    if let Some((event, pid)) = read(body, BODY_LIMIT, parse_agy).await {
        if speaks_for(pid, caller).await {
            heard.note(Agent::Agy);
            let _ = tx.try_send((event, Some(pid), None));
        }
    }
    passive()
}

/// Whether the client was started by `pid`. Walks all processes, so not on the threads that answer
/// the other hooks.
async fn speaks_for(pid: u32, client: u32) -> bool {
    tokio::task::spawn_blocking(move || relay::started(pid, client)).await.unwrap_or(false)
}

/// The answer to one that is not believed: the same as to all others.
async fn refuse(body: Body) -> Response {
    read(body, 0, |_| None::<()>).await;
    passive()
}

/// What `parse` makes of the body. All of that is read, or its sender may miss the answer, but it is
/// forgotten once it is longer than `limit`. `None` also if it does not come to an end in time.
async fn read<T>(mut body: Body, limit: usize, parse: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    let mut kept = Some(Vec::new());
    let mut large = None;
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let Ok(data) = frame.ok()?.into_data() else { continue };
        kept = kept.filter(|kept| kept.len() + data.len() <= limit);
        let Some(kept) = &mut kept else {
            large = None;
            continue;
        };
        if large.is_none() && kept.len() + data.len() > SMALL {
            large = Some(LARGE.lock().await);
        }
        kept.extend_from_slice(&data);
    }
    parse(&kept?)
}

/// The answer without an opinion.
fn passive() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], "{}").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Kind;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use tokio::runtime::Runtime;

    const VALID: &str = r#"{"session_id":"s","cwd":"C:\\x\\sbypass","hook_event_name":"UserPromptSubmit"}"#;

    type Events = mpsc::Receiver<Report>;

    /// A server on a free port, so a running app or spike listener is never disturbed.
    fn start(capacity: usize) -> (Runtime, u16, Events) {
        let (runtime, port, rx, _) = start_heard(capacity);
        (runtime, port, rx)
    }

    fn start_heard(capacity: usize) -> (Runtime, u16, Events, Arc<Heard>) {
        start_at(capacity, |_| {})
    }

    /// `change`: what is different at this door.
    fn start_at(capacity: usize, change: impl FnOnce(&mut Door)) -> (Runtime, u16, Events, Arc<Heard>) {
        let runtime = Runtime::new().unwrap();
        let mut door = runtime.block_on(async { Door::new(TcpListener::bind("127.0.0.1:0").await?) }).unwrap();
        change(&mut door);
        let port = door.port;
        let (tx, rx) = mpsc::channel(capacity);
        let heard = Arc::new(Heard::default());
        runtime.spawn(serve_at(door, tx, heard.clone()));
        (runtime, port, rx, heard)
    }

    fn post(port: u16, host: &str, extra: &str, body: &str) -> (u16, String) {
        post_to("claude", port, host, extra, body)
    }

    fn post_to(path: &str, port: u16, host: &str, extra: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        write!(
            stream,
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response.split(' ').nth(1).unwrap().parse().unwrap();
        let body = response.split_once("\r\n\r\n").unwrap().1.to_owned();
        (status, body)
    }

    #[test]
    fn valid_event_is_forwarded() {
        let (_runtime, port, mut rx) = start(4);
        for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
            assert_eq!(post(port, &host, "", VALID), (200, "{}".into()));
            let (event, pid, _) = rx.try_recv().expect("event is queued before the reply");
            assert_eq!(event.kind, Kind::Working);
            assert_eq!(event.project, "sbypass");
            assert_eq!(pid, Some(std::process::id()));
        }
    }

    /// An event of agy that says it comes from `pid`.
    fn from_agy(pid: u32) -> String {
        format!(r#"{{"pid":{pid},"hookEventName":"PreInvocation","conversationId":"c","cwd":"C:\\x\\proje"}}"#)
    }

    #[test]
    fn agy_event_names_its_own_process() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        // Whatever runs this test stands in for agy.
        let agy = relay::starter();
        let body = from_agy(agy);
        assert_eq!(post_to("agy", port, &host, "", &body), (200, "{}".into()));
        let (event, pid, _) = rx.try_recv().unwrap();
        assert_eq!((event.kind, event.session.as_str(), pid), (Kind::Working, "agy:c", Some(agy)));
        // Without it the event is dropped, not given that of the sender. The same goes for a process
        // that did not start the sender.
        let without = body.replace(&format!("\"pid\":{agy},"), "");
        assert_ne!(without, body);
        for body in [&without, &from_agy(std::process::id()), &from_agy(4), "{not json", VALID] {
            assert_eq!(post_to("agy", port, &host, "", body), (200, "{}".into()));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn relayed_claude_event_names_its_own_process() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        let claude = relay::starter();
        let from = |pid: &str| post(port, &host, &format!("{PID_HEADER}: {pid}\r\n"), VALID);
        assert_eq!(from(&claude.to_string()), (200, "{}".into()));
        assert_eq!(rx.try_recv().unwrap().1, Some(claude));
        // Not a process that started the sender.
        for wrong in ["4", "x", &std::process::id().to_string()] {
            assert_eq!(from(wrong), (200, "{}".into()));
            assert!(rx.try_recv().is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_pane_of_warp_is_checked_before_it_is_believed() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        let about = format!("{PID_HEADER}: {}\r\n", relay::starter());
        let mut from = |headers: &str| {
            assert_eq!(post(port, &host, headers, VALID), (200, "{}".into()));
            rx.try_recv().unwrap().2
        };
        let address = format!("warp://session/{}", "0a".repeat(16));
        let header = format!("{PANE_HEADER}: {address}\r\n");
        assert_eq!(from(&format!("{about}{header}")), Pane::parse(&address));
        // The event counts without it.
        for wrong in ["file:///C:/x.exe", "warp://action/new_tab", "warp://session/x", &format!("{address}0"), "ş", ""] {
            assert_eq!(from(&format!("{about}{PANE_HEADER}: {wrong}\r\n")), None, "{wrong}");
        }
        // Not without the process it belongs to.
        assert_eq!(from(&header), None);
        assert_eq!(from(&about), None);
    }

    /// Which of Claude and agy was heard from.
    fn both(heard: &Heard) -> (bool, bool) {
        (heard.ago(Agent::Claude).is_some(), heard.ago(Agent::Agy).is_some())
    }

    #[test]
    fn only_accepted_events_are_heard() {
        let (_runtime, port, _rx, heard) = start_heard(1);
        let host = format!("127.0.0.1:{port}");
        let agy = from_agy(relay::starter());
        assert_eq!(post(port, &host, "", "{not json").0, 200);
        assert_eq!(post(port, &host, "Origin: null\r\n", VALID).0, 403);
        // Not from the process it names.
        assert_eq!(post_to("agy", port, &host, "", &from_agy(4)).0, 200);
        assert_eq!(both(&heard), (false, false));
        assert_eq!(post_to("agy", port, &host, "", &agy), (200, "{}".into()));
        assert_eq!(both(&heard), (false, true));
        // The channel is full by now, but Claude did reach us.
        assert_eq!(post(port, &host, "", VALID), (200, "{}".into()));
        assert_eq!(both(&heard), (true, true));
    }

    #[test]
    fn time_since_an_event_is_in_whole_seconds() {
        let (heard, ms) = (Heard::default(), Duration::from_millis);
        let ago = |now| heard.ago_at(Agent::Claude, ms(now));
        assert_eq!(ago(5000), None);
        heard.note_at(Agent::Claude, ms(0));
        assert_eq!((ago(0), ago(999), ago(1000)), (Some(0), Some(0), Some(1)));
        heard.note_at(Agent::Claude, ms(60_500));
        // One that was overtaken.
        heard.note_at(Agent::Claude, ms(60_400));
        assert_eq!((ago(61_499), ago(61_500), ago(7_260_500)), (Some(0), Some(1), Some(7200)));
        // Asked just before the event came.
        assert_eq!(ago(60_000), Some(0));
        assert_eq!(heard.ago_at(Agent::Agy, ms(60_500)), None);
    }

    #[test]
    fn agy_is_as_local_as_claude() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        let body = from_agy(relay::starter());
        assert_eq!(post_to("agy", port, &host, "Origin: http://example.com\r\n", &body).0, 403);
        assert_eq!(post_to("agy", port, "example.com", "", &body).0, 403);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn bad_json_returns_200_and_empty_object() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        assert_eq!(post(port, &host, "", "{not json"), (200, "{}".into()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn full_channel_drops_the_event_and_still_replies() {
        let (_runtime, port, mut rx) = start(1);
        let host = format!("127.0.0.1:{port}");
        for _ in 0..2 {
            assert_eq!(post(port, &host, "", VALID), (200, "{}".into()));
        }
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn large_answer_is_forwarded() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        let body = format!(
            r#"{{"session_id":"s","hook_event_name":"PostToolUse","tool_name":"Write","tool_input":{{}},"tool_response":"{}"}}"#,
            "x".repeat(6 * 1024 * 1024)
        );
        assert_eq!(post(port, &host, "", &body), (200, "{}".into()));
        assert!(matches!(rx.try_recv().unwrap().0.kind, Kind::ToolDone { .. }));
    }

    #[test]
    fn oversized_body_is_dropped_and_still_replies() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        assert_eq!(post(port, &host, "", &" ".repeat(BODY_LIMIT + 1)), (200, "{}".into()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn origin_header_is_rejected() {
        let (_runtime, port, mut rx) = start(4);
        let host = format!("127.0.0.1:{port}");
        for origin in ["Origin: http://example.com\r\n", "Origin: null\r\n"] {
            assert_eq!(post(port, &host, origin, VALID).0, 403);
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn foreign_host_is_rejected() {
        let (_runtime, port, mut rx) = start(4);
        for host in ["example.com".to_owned(), "127.0.0.1".to_owned(), format!("evil.test:{port}")] {
            assert_eq!(post(port, &host, "", VALID).0, 403);
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn busy_port_returns_error() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let (tx, _rx) = mpsc::channel(1);
        assert!(Runtime::new().unwrap().block_on(serve(port, tx, Arc::default())).is_err());
    }

    /// What comes back on a connection until its end.
    fn answer(mut stream: TcpStream) -> String {
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut answer = String::new();
        // One that is hung up on may also break.
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    /// The beginning of a request with `length` bytes to follow.
    fn head(port: u16, path: &str, length: usize) -> String {
        format!("POST /{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {length}\r\n\r\n")
    }

    #[test]
    fn a_stranger_is_answered_like_everybody_and_not_believed() {
        let (_runtime, port, mut rx, heard) = start_at(4, |door| door.lookup = |_, _| None);
        let host = format!("127.0.0.1:{port}");
        let starter = relay::starter();
        // Whatever it says of itself.
        for about in ["", &format!("{PID_HEADER}: {starter}\r\n")] {
            for body in [VALID, "{not json", &" ".repeat(BODY_LIMIT + 1)] {
                assert_eq!(post(port, &host, about, body), (200, "{}".into()));
            }
        }
        assert_eq!(post_to("agy", port, &host, "", &from_agy(starter)), (200, "{}".into()));
        assert!(rx.try_recv().is_err());
        assert_eq!(both(&heard), (false, false));
    }

    #[test]
    fn a_process_is_not_the_one_that_only_has_its_id() {
        // The caller is known, but neither is nor was started by the one it names.
        let (_runtime, port, mut rx, _) = start_at(4, |door| door.lookup = |_, _| Some(4));
        let host = format!("127.0.0.1:{port}");
        let about = format!("{PID_HEADER}: {}\r\n", relay::starter());
        assert_eq!(post(port, &host, &about, VALID), (200, "{}".into()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn one_that_goes_silent_is_not_waited_for() {
        let (_runtime, port, mut rx, _) = start_at(4, |door| door.patience = Duration::from_millis(300));
        let begin = |text: &str| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(text.as_bytes()).unwrap();
            stream
        };
        let start = Instant::now();
        // In the middle of the head, or before it.
        for text in ["", "POST /claude HTTP/1.1\r\nHost:"] {
            assert!(!answer(begin(text)).contains("200"), "{text}");
        }
        // In the middle of the body, which is still answered.
        for path in ["claude", "agy"] {
            let answer = answer(begin(&format!("{}{{", head(port, path, 99))));
            assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("{}"), "{answer}");
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_connection_ends_with_its_answer() {
        let (_runtime, port, mut rx) = start(4);
        // Without asking for that.
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(stream, "{}{VALID}", head(port, "claude", VALID.len())).unwrap();
        let start = Instant::now();
        assert!(answer(stream).to_ascii_lowercase().contains("connection: close"));
        assert!(start.elapsed() < PATIENCE);
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn one_connection_too_many_waits_and_is_not_lost() {
        let (_runtime, port, mut rx, _) = start_at(4, |door| {
            door.places = Arc::new(Semaphore::new(2));
            door.patience = Duration::from_secs(1);
        });
        let silent: Vec<_> = (0..2).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
        let mut late = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(late, "{}{VALID}", head(port, "claude", VALID.len())).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(rx.try_recv().is_err());
        // The two are given up on.
        assert!(answer(late).starts_with("HTTP/1.1 200"));
        assert!(rx.try_recv().is_ok());
        drop(silent);
    }

    #[test]
    fn strangers_take_no_place_of_the_others() {
        // The first forty connections.
        static ASKED: AtomicU64 = AtomicU64::new(0);
        let (_runtime, port, mut rx, _) = start_at(4, |door| {
            door.lookup = |address, port| peer::client(address, port).filter(|_| ASKED.fetch_add(1, Relaxed) >= 40);
            door.strangers = Arc::new(Semaphore::new(2));
        });
        let strangers: Vec<_> = (0..40).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
        // Those beyond the second are hung up on at once.
        let start = Instant::now();
        let mut open = 0;
        for mut stream in &strangers {
            stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
            let waits = |kind| matches!(kind, std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut);
            open += usize::from(stream.read(&mut [0]).is_err_and(|error| waits(error.kind())));
        }
        assert!(open <= 2 && start.elapsed() < PATIENCE, "{open}");
        assert_eq!(post(port, &format!("127.0.0.1:{port}"), "", VALID), (200, "{}".into()));
        assert!(rx.try_recv().is_ok() && start.elapsed() < PATIENCE);
    }

    #[test]
    fn large_bodies_come_one_after_the_other_and_all_count() {
        let (_runtime, port, mut rx) = start(8);
        let host = format!("127.0.0.1:{port}");
        let body = format!(
            r#"{{"session_id":"s","hook_event_name":"PostToolUse","tool_name":"Write","tool_response":"{}"}}"#,
            "x".repeat(2 * 1024 * 1024)
        );
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert_eq!(post(port, &host, "", &body), (200, "{}".into())));
            }
        });
        assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).count(), 4);
    }
}
