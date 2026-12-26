//! Who holds the other end of a connection on this computer. Every user of it can connect to our
//! port, or take it before the app does. So neither the app nor `relay.rs` believes the other before
//! Windows has named its process, and what is in doubt counts as a stranger.

use std::ffi::OsString;
use std::mem::offset_of;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStringExt;
use std::sync::OnceLock;
use windows::core::PWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, NO_ERROR, WIN32_ERROR,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_MODULE, MIB_TCPTABLE_OWNER_MODULE, MIB_TCP_STATE_LISTEN,
    TCP_TABLE_OWNER_MODULE_ALL,
};
use windows::Win32::Networking::WinSock::AF_INET;
use windows::Win32::Security::{GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The client of each connection to our server on this port, if it is a process of the user who runs
/// us. Ask while they are open. One look at all sockets does for however many.
pub fn clients(addresses: &[SocketAddr], server_port: u16) -> Vec<Option<u32>> {
    let sockets = sockets().unwrap_or_default();
    let client = |address: &SocketAddr| {
        let (pid, since) = client_end(&sockets, address.port(), server_port)?;
        Process::open(pid, since)?.is_ours().then_some(pid)
    };
    addresses.iter().map(client).collect()
}

/// Whether the server of this connection is the app: this very program, run by the same user.
pub fn is_the_app(connection: &TcpStream) -> bool {
    let known = || {
        let (client, server) = (connection.local_addr().ok()?.port(), connection.peer_addr().ok()?.port());
        let (pid, since) = server_end(&sockets()?, client, server)?;
        let process = Process::open(pid, since)?;
        (process.is_ours() && same_file(&process.program()?, &Process::own().program()?)).then_some(())
    };
    known().is_some()
}

/// When this process opened that port, and when it began. If the clock was set back in between, the
/// port is the older one, and `is_the_app` will not take it for ours, however long we run.
pub fn dates(port: u16) -> Option<(u64, u64)> {
    let (sockets, own) = (sockets()?, std::process::id());
    let door = sockets.iter().find(|s| s.listens && s.port == port && s.pid == own)?;
    Some((door.since, Process::own().created()?))
}

/// An end of a connection on 127.0.0.1, or a socket there that waits for some.
#[derive(Debug, Clone, Copy)]
struct Socket {
    listens: bool,
    port: u16,
    /// The port of the other end.
    to: u16,
    /// The process that made it. It may have ended, and handed the socket on before that.
    pid: u32,
    /// When it was made, on the clock that processes are dated by.
    since: u64,
}

/// The process at the client's end, and what it cannot be younger than: a younger one only took over
/// the id of the one that made the socket.
fn client_end(sockets: &[Socket], client: u16, server: u16) -> Option<(u32, u64)> {
    let end = sockets.iter().find(|s| !s.listens && s.port == client && s.to == server)?;
    Some((end.pid, end.since))
}

/// The same at the server's end. That itself is as new as the connection, so the socket that took it
/// in is asked for its age. Otherwise a stranger could end after opening the port, and be taken for
/// one of our many short-lived processes that gets its id later.
fn server_end(sockets: &[Socket], client: u16, server: u16) -> Option<(u32, u64)> {
    let end = sockets.iter().find(|s| !s.listens && s.port == server && s.to == client)?;
    let door = sockets.iter().filter(|s| s.listens && s.port == server && s.pid == end.pid);
    Some((end.pid, door.map(|s| s.since).min()?))
}

/// All sockets on 127.0.0.1 that somebody has. There can be thousands of closed ones besides, which
/// stay in the table for minutes.
fn sockets() -> Option<Vec<Socket>> {
    // Ports are stored in network byte order in the low 16 bits.
    let port = |raw: u32| u16::from_be(raw as u16);
    let loopback = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
    // `u64` storage keeps the table aligned. This is enough for some 200 sockets.
    let mut buffer = vec![0u64; 4096];
    // The table can grow between two tries.
    for _ in 0..4 {
        let mut size = size_of_val(buffer.as_slice()) as u32;
        // SAFETY: the buffer has `size` writable bytes.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                u32::from(AF_INET.0),
                TCP_TABLE_OWNER_MODULE_ALL,
                0,
            )
        };
        match WIN32_ERROR(status) {
            NO_ERROR => {}
            ERROR_INSUFFICIENT_BUFFER => {
                let size = size as usize;
                buffer.resize((size + size / 4).div_ceil(size_of::<u64>()), 0);
                continue;
            }
            _ => return None,
        }
        let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_MODULE>();
        let room = size_of_val(buffer.as_slice()) - offset_of!(MIB_TCPTABLE_OWNER_MODULE, table);
        let room = room / size_of::<MIB_TCPROW_OWNER_MODULE>();
        // SAFETY: on success the buffer holds a count followed by that many rows.
        let rows: &[MIB_TCPROW_OWNER_MODULE] = unsafe {
            std::slice::from_raw_parts(
                std::ptr::addr_of!((*table).table).cast(),
                room.min((*table).dwNumEntries as usize),
            )
        };
        let here = rows.iter().filter(|row| row.dwLocalAddr == loopback && row.dwOwningPid != 0);
        let sockets = here.filter_map(|row| {
            let listens = row.dwState == MIB_TCP_STATE_LISTEN.0 as u32;
            (listens || row.dwRemoteAddr == loopback).then(|| Socket {
                listens,
                port: port(row.dwLocalPort),
                to: port(row.dwRemotePort),
                pid: row.dwOwningPid,
                since: row.liCreateTimestamp as u64,
            })
        });
        return Some(sockets.collect());
    }
    None
}

/// Kept open while it is asked, so that all answers are about the same process.
struct Process(HANDLE);

impl Process {
    /// The one that had this id at that time already.
    fn open(pid: u32, since: u64) -> Option<Self> {
        // SAFETY: no preconditions; the handle is closed on drop.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Self)?;
        (process.created()? <= since).then_some(process)
    }

    fn own() -> Self {
        // SAFETY: no preconditions. Closing this one does nothing.
        Self(unsafe { GetCurrentProcess() })
    }

    fn created(&self) -> Option<u64> {
        let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
        let [exit, kernel, user] = &mut other;
        // SAFETY: the handle is open and all out parameters are valid.
        unsafe { GetProcessTimes(self.0, &mut created, exit, kernel, user) }.ok()?;
        Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
    }

    /// Whether the user who runs us runs it. Windows tells that of the user's own processes which run
    /// as administrator, too, even if we do not.
    fn is_ours(&self) -> bool {
        static OWN: OnceLock<Vec<u8>> = OnceLock::new();
        if OWN.get().is_none() {
            // Kept only once it is known.
            let _ = Self::own().user().map(|own| OWN.set(own));
        }
        OWN.get().is_some_and(|own| self.user().as_ref() == Some(own))
    }

    /// The SID of the user it runs as.
    fn user(&self) -> Option<Vec<u8>> {
        // Room for the longest SID there is, aligned for the pointer before it.
        let mut buffer = [0u64; 16];
        let mut token = HANDLE::default();
        let mut length = 0;
        // SAFETY: the token is closed once. On success the buffer begins with a `TOKEN_USER`, whose
        // SID lies in the same buffer and is as long as Windows says.
        unsafe {
            OpenProcessToken(self.0, TOKEN_QUERY, &mut token).ok()?;
            let size = size_of_val(&buffer) as u32;
            let read =
                GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size, &mut length);
            let _ = CloseHandle(token);
            read.ok()?;
            let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            Some(std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize).to_vec())
        }
    }

    /// The path of its program.
    fn program(&self) -> Option<OsString> {
        let mut path = vec![0u16; 32 * 1024];
        let mut length = path.len() as u32;
        let buffer = PWSTR(path.as_mut_ptr());
        // SAFETY: the handle is open and the buffer has the given length.
        unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, buffer, &mut length) }.ok()?;
        Some(OsString::from_wide(&path[..length as usize]))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: opened by us and closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Whether both paths lead to the same file. The path counts and not what is in the file: an update
/// puts a new one there while hooks of the old one may still run.
fn same_file(a: &OsString, b: &OsString) -> bool {
    // Started by a short name, or through a link.
    let real = |path: &OsString| std::fs::canonicalize(path).ok();
    a.eq_ignore_ascii_case(b) || real(a).is_some_and(|a| Some(a) == real(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;

    /// The time on the clock that processes and sockets are dated by.
    fn now() -> u64 {
        // SAFETY: no preconditions.
        let time = unsafe { GetSystemTimePreciseAsFileTime() };
        u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
    }

    fn socket(listens: bool, port: u16, to: u16, pid: u32, since: u64) -> Socket {
        Socket { listens, port, to, pid, since }
    }

    /// A client at port 50 and a server at port 80.
    fn connected() -> Vec<Socket> {
        vec![
            socket(true, 80, 0, 7, 100),
            // Of others: to the same server, from the same port, and another server of ours.
            socket(false, 51, 80, 8, 150),
            socket(false, 80, 51, 7, 150),
            socket(false, 50, 81, 8, 150),
            socket(true, 81, 0, 7, 10),
            socket(false, 50, 80, 9, 200),
            socket(false, 80, 50, 7, 200),
        ]
    }

    #[test]
    fn each_end_of_a_connection_has_its_process_and_age() {
        let sockets = connected();
        assert_eq!(client_end(&sockets, 50, 80), Some((9, 200)));
        assert_eq!(server_end(&sockets, 50, 80), Some((7, 100)));
        for (client, server) in [(52, 80), (50, 82), (80, 50)] {
            assert_eq!(server_end(&sockets, client, server), None);
        }
        assert_eq!(client_end(&sockets, 80, 0), None);
    }

    #[test]
    fn a_server_whose_open_port_is_not_its_own_is_nobody() {
        // Another process waits at the port.
        let mut sockets = connected();
        sockets[0].pid = 6;
        assert_eq!(server_end(&sockets, 50, 80), None);
        // Of several the oldest counts.
        let mut sockets = connected();
        sockets.push(socket(true, 80, 0, 7, 40));
        assert_eq!(server_end(&sockets, 50, 80), Some((7, 40)));
    }

    fn client(address: SocketAddr, port: u16) -> Option<u32> {
        clients(&[address], port)[0]
    }

    #[test]
    fn of_many_connections_each_has_its_client() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let open: Vec<_> = (0..20).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
        let mut addresses: Vec<_> = open.iter().map(|stream| stream.local_addr().unwrap()).collect();
        // Nobody is there.
        addresses[7].set_port(0);
        let own = Some(std::process::id());
        let expected: Vec<_> = (0..20).map(|n| own.filter(|_| n != 7)).collect();
        assert_eq!(clients(&addresses, port), expected);
        assert_eq!(clients(&[], port), []);
    }

    /// A socket or a process that was dated by the last tick only could seem older than it is.
    #[test]
    fn all_are_dated_to_the_moment_by_the_same_clock() {
        let created = Process::own().created().unwrap();
        assert!(created < now());
        for _ in 0..20 {
            let before = now();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let _stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let after = now();
            let sockets = sockets().unwrap();
            let made: Vec<_> = sockets.iter().filter(|s| s.port == port || s.to == port).collect();
            let wrong: Vec<_> = made.iter().filter(|s| !(before..=after).contains(&s.since)).collect();
            assert!(made.len() == 3 && wrong.is_empty(), "{port} {before} {after} {made:?}");
            let door = made.iter().find(|s| s.listens).unwrap();
            assert_eq!(dates(port), Some((door.since, created)));
            drop(listener);
            assert_eq!(dates(port), None);
        }
    }

    #[test]
    fn a_real_connection_is_known_at_both_ends() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // The relay asks before anyone has taken the connection in.
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(is_the_app(&stream));
        let address = stream.local_addr().unwrap();
        assert_eq!(client(address, port), Some(std::process::id()));
        let (_kept, seen) = listener.accept().unwrap();
        assert_eq!(client(seen, port), Some(std::process::id()));
        // Not a connection of ours.
        assert_eq!(client(address, port.wrapping_add(1)), None);
        // Nobody waits there any more, so the age of that end is not known.
        drop(listener);
        assert!(!is_the_app(&stream));
    }

    #[test]
    fn a_process_that_only_took_over_the_id_is_nobody() {
        let (pid, created) = (std::process::id(), Process::own().created().unwrap());
        assert!(Process::open(pid, created).is_some() && Process::open(pid, u64::MAX).is_some());
        for before in [created - 1, 0] {
            assert!(Process::open(pid, before).is_none());
        }
        for pid in [0, u32::MAX - 3] {
            assert!(Process::open(pid, u64::MAX).is_none());
        }
    }

    #[test]
    fn the_user_of_a_process_is_told_by_the_sid() {
        let user = Process::own().user().unwrap();
        // As long as its count of parts says.
        assert_eq!(user.len(), 8 + 4 * usize::from(user[1]));
        assert_eq!(Process::open(std::process::id(), u64::MAX).unwrap().user().as_ref(), Some(&user));
        // That of Windows itself, if we may look at all.
        let system = Process::open(4, u64::MAX).and_then(|system| system.user());
        assert_ne!(system, Some(user));
    }

    #[test]
    fn another_program_is_not_the_app() {
        let own = Process::own().program().unwrap();
        assert_eq!(std::path::Path::new(&own), std::env::current_exe().unwrap());
        assert!(same_file(&own, &own.to_ascii_uppercase()));
        // The same file, told in another way.
        let path = std::path::Path::new(&own);
        let detour = path.parent().unwrap().join(".").join(path.file_name().unwrap());
        assert!(same_file(&own, &detour.into_os_string()));
        let gone = OsString::from(r"C:\yok\yok.exe");
        assert!(!same_file(&own, &gone) && !same_file(&gone, &OsString::from(r"C:\yok\baska.exe")));
        assert!(!same_file(&own, &std::env::var_os("ComSpec").unwrap()));
    }
}
