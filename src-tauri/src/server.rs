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
use std::collections::VecDeque;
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
use tokio::task::spawn_blocking;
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
/// How much of all bodies together is kept, in bytes. What finds no room is dropped at once: nobody
/// waits for the end of another one's body.
static ROOM: Semaphore = Semaphore::const_new(4 * BODY_LIMIT);
/// Of the bodies above this only one is parsed at a time. That takes a while, and a lot of memory.
const SMALL: usize = 64 * 1024;
static LARGE: Mutex<()> = Mutex::const_new(());
/// How much of a stranger's body is read before the answer.
const STRANGE: usize = 1024 * 1024;

/// How many connections are open at once. A hook is done in milliseconds, so one more only waits.
const PLACES: usize = 32;
/// The same for those of nobody we know. One more is hung up on, and they take no place of the others.
const STRANGERS: usize = 4;
/// How many connections are looked up together.
const CROWD: usize = 256;
/// The pause before the next look while strangers crowd the door. More of them come together then.
const BREATH: Duration = Duration::from_millis(5);
/// How often, and how long apart, the port is opened again after the clock was set back.
const TRIES: u32 = 20;
const TRY_AGAIN: Duration = Duration::from_millis(100);
/// How long a connection is listened to. Whoever has a hook for us sends it at once, and gives up on
/// us after two seconds.
const PATIENCE: Duration = Duration::from_secs(5);

/// An event, its process, and where Warp shows it.
pub type Report = (Event, Option<u32>, Option<Pane>);
type Sender = mpsc::Sender<Report>;
type Shared = (Sender, Arc<Heard>);
/// Tells the clients by their addresses and our port: `look`.
type Lookup = fn(&[SocketAddr], u16) -> Vec<Option<Client>>;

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

/// A process of the user at the other end of a connection.
#[derive(Debug, Clone)]
struct Client {
    pid: u32,
    /// Those that started it, the nearest first.
    above: Vec<u32>,
}

/// All that is asked about the processes, and only here: a relay may be gone before its report is read.
fn look(addresses: &[SocketAddr], port: u16) -> Vec<Option<Client>> {
    let pids = peer::clients(addresses, port);
    let known: Vec<_> = pids.iter().flatten().copied().collect();
    let mut above = relay::starters(&known).into_iter();
    let mut client = |pid| Client { pid, above: above.next().unwrap_or_default() };
    pids.into_iter().map(|pid| pid.map(&mut client)).collect()
}

/// Our open port. Finds out who is there before a word is read.
struct Door {
    listener: TcpListener,
    port: u16,
    lookup: Lookup,
    patience: Duration,
    places: Arc<Semaphore>,
    strangers: Arc<Semaphore>,
    /// Looked up, and not let in yet.
    known: VecDeque<(TcpStream, Caller)>,
    /// A stranger was hung up on since the last look.
    crowded: bool,
}

impl Door {
    fn new(listener: TcpListener) -> io::Result<Self> {
        Ok(Self {
            port: listener.local_addr()?.port(),
            listener,
            lookup: look,
            patience: PATIENCE,
            places: Arc::new(Semaphore::new(PLACES)),
            strangers: Arc::new(Semaphore::new(STRANGERS)),
            known: VecDeque::new(),
            crowded: false,
        })
    }

    /// Waits until somebody is there, and looks up all who are. With thousands of sockets on this
    /// computer a look takes some 20 ms, so it must neither be taken for each of a crowd nor on the
    /// threads that answer the others.
    async fn meet(&mut self) {
        if std::mem::take(&mut self.crowded) {
            sleep(BREATH).await;
        }
        // Goes on after an error by itself.
        let mut come = vec![Listener::accept(&mut self.listener).await];
        while come.len() < CROWD {
            let next = poll_fn(|cx| Poll::Ready(self.listener.poll_accept(cx))).await;
            let Poll::Ready(Ok(next)) = next else { break };
            come.push(next);
        }
        let addresses: Vec<_> = come.iter().map(|(_, address)| *address).collect();
        let (lookup, port) = (self.lookup, self.port);
        let clients = spawn_blocking(move || lookup(&addresses, port)).await.unwrap_or_default();
        let callers = clients.into_iter().chain(std::iter::repeat(None)).map(Caller);
        self.known.extend(come.into_iter().map(|(stream, _)| stream).zip(callers));
    }
}

/// The process at the other end, if it is one of the user's.
#[derive(Debug, Clone)]
struct Caller(Option<Client>);

impl Connected<IncomingStream<'_, Door>> for Caller {
    fn connect_info(stream: IncomingStream<'_, Door>) -> Self {
        stream.remote_addr().clone()
    }
}

impl Listener for Door {
    type Io = Connection;
    type Addr = Caller;

    async fn accept(&mut self) -> (Connection, Caller) {
        loop {
            let Some((stream, caller)) = self.known.pop_front() else {
                self.meet().await;
                continue;
            };
            let place = match caller.0 {
                Some(_) => self.places.clone().acquire_owned().await.ok(),
                None => self.strangers.clone().try_acquire_owned().ok(),
            };
            if let Some(place) = place {
                let over = Box::pin(sleep(self.patience));
                return (Connection { stream, over, _place: place }, caller);
            }
            self.crowded = true;
        }
    }

    fn local_addr(&self) -> io::Result<Caller> {
        Ok(Caller(None))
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

/// Listens on `127.0.0.1:port`. Fails if the port is taken. Ends without an error only if the clock
/// was set back so far that no relay would believe this process: a new one has to take over.
pub async fn serve(port: u16, tx: Sender, heard: Arc<Heard>) -> io::Result<()> {
    let Some(listener) = open(port, peer::dates).await? else { return Ok(()) };
    serve_at(Door::new(listener)?, tx, heard).await
}

/// Opens the port, and once more as long as that is dated before the start of this process. `None` if
/// the clock does not catch up soon. `dates`: `peer::dates`.
async fn open(port: u16, dates: impl Fn(u16) -> Option<(u64, u64)>) -> io::Result<Option<TcpListener>> {
    for _ in 0..TRIES {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        // Not a look at the clock before: that can be set back until the very moment of opening.
        if dates(listener.local_addr()?.port()).is_none_or(|(opened, began)| began <= opened) {
            return Ok(Some(listener));
        }
        // Kept until then, or somebody else could take the port.
        sleep(TRY_AGAIN).await;
    }
    Ok(None)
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
    let Some((pid, pane)) = caller.0.as_ref().and_then(|client| about(client, &headers)) else {
        return refuse(caller, body).await;
    };
    if let Some(event) = read(body, &ROOM, BODY_LIMIT, parse_claude).await {
        heard.note(Agent::Claude);
        // A full channel drops the event: the hook must never wait for us.
        let _ = tx.try_send((event, Some(pid), pane));
    }
    passive()
}

/// The process of Claude Code that the client speaks for, and the pane of Warp it runs in. The client
/// is that process itself, or was started by the one it names.
fn about(client: &Client, headers: &HeaderMap) -> Option<(u32, Option<Pane>)> {
    let Some(told) = headers.get(PID_HEADER) else { return Some((client.pid, None)) };
    let pid = told.to_str().ok()?.parse().ok().filter(|pid| client.above.contains(pid))?;
    // Any process of the user can send one, so it is not taken as it comes.
    let pane = headers.get(PANE_HEADER).and_then(|pane| Pane::parse(pane.to_str().ok()?));
    Some((pid, pane))
}

/// Told by `relay.rs`, which is gone in a moment, so the body names the process of agy. Nobody can
/// speak for a process that did not start it.
async fn agy(
    State((tx, heard)): State<Shared>,
    ConnectInfo(caller): ConnectInfo<Caller>,
    body: Body,
) -> Response {
    let Some(client) = &caller.0 else { return refuse(caller, body).await };
    if let Some((event, pid)) = read(body, &ROOM, BODY_LIMIT, parse_agy).await {
        if client.above.contains(&pid) {
            heard.note(Agent::Agy);
            let _ = tx.try_send((event, Some(pid), None));
        }
    }
    passive()
}

/// The answer to one that is not believed: the same as to all others. The body is read before, or
/// its sender may miss the answer, but nobody has to read whatever a stranger can think of.
async fn refuse(Caller(client): Caller, mut body: Body) -> Response {
    let mut left = if client.is_some() { usize::MAX } else { STRANGE };
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let Some(rest) = left.checked_sub(frame.data_ref().map_or(0, |data| data.len())) else { break };
        left = rest;
    }
    passive()
}

/// What `parse` makes of the body. All of that is read, or its sender may miss the answer, but it is
/// forgotten once it is longer than `limit` or finds no more room. `None` also if it does not come to
/// an end in time.
async fn read<T: Send + 'static>(
    mut body: Body,
    room: &Semaphore,
    limit: usize,
    parse: impl FnOnce(&[u8]) -> Option<T> + Send + 'static,
) -> Option<T> {
    let mut kept = Some((Vec::new(), room.try_acquire_many(0).ok()?));
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let Ok(data) = frame.ok()?.into_data() else { continue };
        kept = kept.filter(|(kept, _)| kept.len() + data.len() <= limit).and_then(|(mut kept, mut place)| {
            place.merge(room.try_acquire_many(data.len().try_into().ok()?).ok()?);
            kept.extend_from_slice(&data);
            Some((kept, place))
        });
    }
    let (kept, _place) = kept?;
    if kept.len() <= SMALL {
        return parse(&kept);
    }
    let _alone = LARGE.lock().await;
    spawn_blocking(move || parse(&kept)).await.ok()?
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

    /// To this look all are strangers.
    fn nobody(addresses: &[SocketAddr], _: u16) -> Vec<Option<Client>> {
        vec![None; addresses.len()]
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
        let (_runtime, port, mut rx, heard) = start_at(4, |door| door.lookup = nobody);
        let host = format!("127.0.0.1:{port}");
        let starter = relay::starter();
        // Whatever it says of itself.
        for about in ["", &format!("{PID_HEADER}: {starter}\r\n")] {
            for body in [VALID, "{not json", &" ".repeat(STRANGE)] {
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
        let client = |_: &[SocketAddr], _| vec![Some(Client { pid: 4, above: vec![] })];
        let (_runtime, port, mut rx, _) = start_at(4, |door| door.lookup = client);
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
            door.lookup = |addresses, port| {
                let clients = look(addresses, port).into_iter();
                clients.map(|client| client.filter(|_| ASKED.fetch_add(1, Relaxed) >= 40)).collect()
            };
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

    #[test]
    fn a_relay_may_be_gone_before_its_report_is_read() {
        // Neither process exists, so nothing about them can be asked any more.
        const GONE: u32 = u32::MAX - 3;
        const STARTER: u32 = GONE - 4;
        let client = |_: &[SocketAddr], _| vec![Some(Client { pid: GONE, above: vec![7, STARTER] })];
        let (_runtime, port, mut rx, _) = start_at(4, |door| door.lookup = client);
        let host = format!("127.0.0.1:{port}");
        assert_eq!(post(port, &host, &format!("{PID_HEADER}: {STARTER}\r\n"), VALID).0, 200);
        assert_eq!(rx.try_recv().unwrap().1, Some(STARTER));
        assert_eq!(post_to("agy", port, &host, "", &from_agy(STARTER)).0, 200);
        assert_eq!(rx.try_recv().unwrap().1, Some(STARTER));
    }

    #[test]
    fn a_crowd_is_looked_up_together() {
        static LOOKS: AtomicU64 = AtomicU64::new(0);
        let (_runtime, port, mut rx, _) = start_at(4, |door| {
            door.lookup = |addresses, port| {
                LOOKS.fetch_add(1, Relaxed);
                std::thread::sleep(Duration::from_millis(50));
                // Whoever comes alone is one of the user's.
                if addresses.len() == 1 { look(addresses, port) } else { nobody(addresses, port) }
            };
        });
        let crowd: Vec<_> = (0..80).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
        std::thread::sleep(Duration::from_millis(600));
        // One by one they would take four seconds.
        assert!(LOOKS.load(Relaxed) < 12, "{LOOKS:?}");
        assert_eq!(post(port, &format!("127.0.0.1:{port}"), "", VALID).0, 200);
        assert!(rx.try_recv().is_ok());
        drop(crowd);
    }

    #[test]
    fn a_stranger_cannot_make_us_read_for_ever() {
        let (_runtime, port, _rx, _) = start_at(4, |door| door.lookup = nobody);
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(head(port, "claude", usize::MAX >> 1).as_bytes()).unwrap();
        let start = Instant::now();
        let sent = (0..).take_while(|_| stream.write_all(&[b' '; 64 * 1024]).is_ok()).count();
        // Some of it is only on its way.
        assert!(sent * 64 * 1024 < 32 * STRANGE && start.elapsed() < PATIENCE, "{sent} {:?}", start.elapsed());
    }

    #[test]
    fn nobody_waits_for_the_end_of_another_large_body() {
        let (_runtime, port, mut rx) = start(4);
        let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(slow, "{}{}", head(port, "claude", 9 * SMALL), " ".repeat(3 * SMALL)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        let body = format!("{VALID}{}", " ".repeat(3 * SMALL));
        assert_eq!(post(port, &format!("127.0.0.1:{port}"), "", &body), (200, "{}".into()));
        assert!(rx.try_recv().is_ok() && start.elapsed() < Duration::from_secs(2));
        drop(slow);
    }

    #[test]
    fn a_body_without_room_is_dropped_and_leaves_room_behind() {
        let room = Semaphore::new(3 * SMALL);
        let read = |length: usize, limit: usize| {
            let runtime = Runtime::new().unwrap();
            let body = Body::from("x".repeat(length));
            runtime.block_on(read(body, &room, limit, |body| Some(body.len())))
        };
        for length in [0, 1, SMALL, 3 * SMALL] {
            assert_eq!(read(length, BODY_LIMIT), Some(length));
            assert_eq!(room.available_permits(), 3 * SMALL);
        }
        assert_eq!(read(3 * SMALL + 1, BODY_LIMIT), None);
        assert_eq!(read(9, 8), None);
        assert_eq!(room.available_permits(), 3 * SMALL);
        // Others have it.
        let others = room.try_acquire_many(3 * SMALL as u32 - 5).unwrap();
        assert_eq!((read(5, BODY_LIMIT), read(6, BODY_LIMIT)), (Some(5), None));
        drop(others);
        assert_eq!(room.available_permits(), 3 * SMALL);
    }

    #[test]
    fn a_clock_that_was_set_back_is_waited_for_but_not_for_ever() {
        let runtime = Runtime::new().unwrap();
        let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        // The process began at 1000 on a clock in milliseconds, which was set back right after that.
        let open_after = |back: u64| {
            let (port, start) = (free(), Instant::now());
            let (tries, hooks) = (AtomicU64::new(0), std::sync::Mutex::new(Vec::new()));
            let clock = |asked| {
                assert_eq!(asked, port);
                tries.fetch_add(1, Relaxed);
                // Hooks that come meanwhile do not keep the port from being opened again.
                hooks.lock().unwrap().push(TcpStream::connect(("127.0.0.1", port)).unwrap());
                Some(((1000 + start.elapsed().as_millis() as u64).saturating_sub(back), 1000))
            };
            let listener = runtime.block_on(open(port, clock)).unwrap();
            assert!(start.elapsed() < Duration::from_secs(4));
            if let Some(listener) = &listener {
                assert_eq!(listener.local_addr().unwrap().port(), port);
            }
            (listener.is_some(), tries.into_inner())
        };
        assert_eq!(open_after(0), (true, 1));
        // Only just before the port was opened: seen by its date, and it is opened again.
        assert_eq!(open_after(50), (true, 2));
        let (opened, tries) = open_after(500);
        assert!(opened && (3..=6).contains(&tries), "{tries}");
        assert_eq!(open_after(3_600_000), (false, TRIES.into()));
        // What Windows does not tell cannot be helped by waiting.
        assert!(runtime.block_on(open(free(), |_| None)).unwrap().is_some());
        let own = Instant::now();
        assert!(runtime.block_on(open(free(), peer::dates)).unwrap().is_some());
        assert!(own.elapsed() < TRY_AGAIN);
    }
}
