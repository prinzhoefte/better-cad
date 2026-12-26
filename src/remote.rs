//! The local socket through which an agent talks to the running app: one JSON request per
//! line, one JSON response per line. Also the client side used by `bettercad ctl` and
//! `bettercad mcp`.


use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the app may take to answer one request.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// What `instances` does, for `bettercad ctl --help` and the MCP tool list.
pub const INSTANCES_HELP: &str = "The running BetterCAD windows: process id and what each has open. Pass a pid as `instance` to work on one of them; without it the most recently started window is used.";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: u64, v: Value) -> Response {
        Response { id, ok: true, result: Some(v), error: None }
    }
    pub fn err(id: u64, msg: impl Into<String>) -> Response {
        Response { id, ok: false, result: None, error: Some(msg.into()) }
    }
}

/// A request from a client, and where its answer goes.
pub struct Incoming {
    pub req: Request,
    pub reply: mpsc::Sender<Response>,
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity((b.len() + 2) / 3 * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(B64[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim().as_bytes();
    if s.len() % 4 != 0 {
        return Err("base64 text must be a multiple of 4 characters long".into());
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for c in s.chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for &ch in c {
            let v = match ch {
                b'=' => {
                    pad += 1;
                    0
                }
                _ if pad > 0 => return Err("invalid base64 padding".into()),
                _ => B64.iter().position(|&x| x == ch).ok_or("invalid base64 character")? as u32,
            };
            n = n << 6 | v;
        }
        if pad > 2 {
            return Err("invalid base64 padding".into());
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Ok(out)
}

#[cfg(unix)]
pub use unix::*;

/// Without Unix sockets there is no remote control; the app runs without it.
#[cfg(not(unix))]
pub struct Server {
    pub rx: mpsc::Receiver<Incoming>,
}

#[cfg(not(unix))]
impl Server {
    pub fn active(&self) -> bool {
        false
    }
}

#[cfg(not(unix))]
pub fn start_server() -> std::io::Result<Server> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "not supported on this platform"))
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};

    /// Where running instances put their sockets.
    pub fn socket_dir() -> PathBuf {
        match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            Some(d) => PathBuf::from(d).join("bettercad"),
            None => {
                use std::os::unix::fs::MetadataExt;
                let uid = std::env::var_os("HOME").and_then(|h| std::fs::metadata(h).ok()).map_or(0, |m| m.uid());
                PathBuf::from(format!("/tmp/bettercad-{}", uid))
            }
        }
    }

    /// Creates the socket directory, readable and writable only by this user.
    pub fn ensure_dir(dir: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }

    /// The listening side, owned by the app. Dropping it removes the socket file.
    pub struct Server {
        pub rx: mpsc::Receiver<Incoming>,
        /// connections open right now
        pub clients: Arc<AtomicUsize>,
        /// when the last request came in
        pub last_seen: Arc<Mutex<Option<Instant>>>,
        path: PathBuf,
    }

    impl Server {
        /// Is an agent working with the app (connected, or sent something in the last minute)?
        pub fn active(&self) -> bool {
            self.clients.load(Ordering::Relaxed) > 0 || self.last_seen.lock().map_or(false, |t| t.map_or(false, |t| t.elapsed() < Duration::from_secs(60)))
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Listens on `<socket_dir>/<pid>.sock`.
    pub fn start_server() -> std::io::Result<Server> {
        start_server_at(&socket_dir().join(format!("{}.sock", std::process::id())))
    }

    pub fn start_server_at(path: &Path) -> std::io::Result<Server> {
        if let Some(d) = path.parent() {
            ensure_dir(d)?;
            remove_stale(d);
        }
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        let (tx, rx) = mpsc::channel();
        let clients = Arc::new(AtomicUsize::new(0));
        let last_seen = Arc::new(Mutex::new(None));
        let (c, l) = (clients.clone(), last_seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, c, l) = (tx.clone(), c.clone(), l.clone());
                std::thread::spawn(move || serve(stream, tx, c, l));
            }
        });
        Ok(Server { rx, clients, last_seen, path: path.to_path_buf() })
    }

    struct Count(Arc<AtomicUsize>);
    impl Drop for Count {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn serve(stream: UnixStream, tx: mpsc::Sender<Incoming>, clients: Arc<AtomicUsize>, last_seen: Arc<Mutex<Option<Instant>>>) {
        clients.fetch_add(1, Ordering::Relaxed);
        let _count = Count(clients);
        let Ok(read) = stream.try_clone() else { return };
        let mut out = stream;
        for line in BufReader::new(read).lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Request>(&line) {
                Err(e) => Response::err(0, format!("bad request: {}", e)),
                Ok(req) => {
                    if let Ok(mut t) = last_seen.lock() {
                        *t = Some(Instant::now());
                    }
                    let id = req.id;
                    let (rtx, rrx) = mpsc::channel();
                    if tx.send(Incoming { req, reply: rtx }).is_err() {
                        Response::err(id, "BetterCAD is closing")
                    } else {
                        rrx.recv_timeout(REPLY_TIMEOUT).unwrap_or_else(|_| Response::err(id, "BetterCAD took too long to answer"))
                    }
                }
            };
            let Ok(mut s) = serde_json::to_string(&resp) else { break };
            s.push('\n');
            if out.write_all(s.as_bytes()).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }

    fn alive(p: &Path) -> bool {
        UnixStream::connect(p).is_ok()
    }

    /// Deletes sockets nobody listens on any more (left behind by a crash).
    fn remove_stale(dir: &Path) {
        for p in sockets(dir) {
            if !alive(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    /// The sockets in `dir`, newest first.
    fn sockets(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().map_or(false, |x| x == "sock"))
                    .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|x| x.1).collect()
    }

    /// The socket of a running instance: `pick` (or $BETTERCAD_INSTANCE), else the newest.
    pub fn find_instance(pick: Option<u32>) -> Result<PathBuf, String> {
        let pick = pick.or_else(|| std::env::var("BETTERCAD_INSTANCE").ok().and_then(|s| s.trim().parse().ok()));
        find_instance_in(&socket_dir(), pick)
    }

    pub fn find_instance_in(dir: &Path, pick: Option<u32>) -> Result<PathBuf, String> {
        if let Some(pid) = pick {
            let p = dir.join(format!("{}.sock", pid));
            return if alive(&p) { Ok(p) } else { Err(format!("BetterCAD instance {} is not running", pid)) };
        }
        for p in sockets(dir) {
            if alive(&p) {
                return Ok(p);
            }
            let _ = std::fs::remove_file(&p);
        }
        Err("BetterCAD is not running: open it first".into())
    }

    /// Every running instance, newest first: its pid and what it has open. Instances that do
    /// not answer are left out (and their stale socket removed).
    pub fn instances() -> Vec<Value> {
        instances_in(&socket_dir())
    }

    pub fn instances_in(dir: &Path) -> Vec<Value> {
        let mut out = vec![];
        for p in sockets(dir) {
            let Some(pid) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok()) else { continue };
            match call(&p, "status", serde_json::json!({})) {
                Ok(r) if r.ok => {
                    let st = r.result.unwrap_or(Value::Null);
                    out.push(serde_json::json!({
                        "pid": pid,
                        "default": out.is_empty(),
                        "name": st["name"],
                        "path": st["path"],
                        "unsaved": st["unsaved"],
                    }));
                }
                Ok(_) => {}
                Err(_) => {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        out
    }

    /// Sends one request and waits for its answer.
    pub fn call(path: &Path, cmd: &str, args: Value) -> Result<Response, String> {
        let mut s = UnixStream::connect(path).map_err(|e| format!("cannot reach BetterCAD ({})", e))?;
        s.set_read_timeout(Some(REPLY_TIMEOUT + Duration::from_secs(10))).map_err(|e| e.to_string())?;
        let mut line = serde_json::to_string(&Request { id: 1, cmd: cmd.into(), args }).map_err(|e| e.to_string())?;
        line.push('\n');
        s.write_all(line.as_bytes()).map_err(|e| format!("cannot send to BetterCAD ({})", e))?;
        let mut answer = String::new();
        BufReader::new(s).read_line(&mut answer).map_err(|e| format!("no answer from BetterCAD ({})", e))?;
        if answer.is_empty() {
            return Err("BetterCAD closed the connection".into());
        }
        serde_json::from_str(&answer).map_err(|e| format!("unreadable answer from BetterCAD ({})", e))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bc-remote-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn echo(srv: Server) -> Arc<AtomicUsize> {
        let clients = srv.clients.clone();
        std::thread::spawn(move || {
            let _keep = &srv;
            while let Ok(inc) = srv.rx.recv() {
                let _ = inc.reply.send(Response::ok(inc.req.id, json!({"echo": inc.req.cmd})));
            }
        });
        clients
    }

    #[test]
    fn base64_roundtrip() {
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b""), "");
        let all: Vec<u8> = (0..=255).collect();
        for b in [&b""[..], b"f", b"fo", b"foo", &all] {
            assert_eq!(base64_decode(&base64_encode(b)).unwrap(), b);
        }
        assert!(base64_decode("Zm9").is_err());
        assert!(base64_decode("Z!9v").is_err());
    }

    #[test]
    fn request_reply_roundtrip() {
        let d = tmp("rr");
        let path = d.join("1.sock");
        echo(start_server_at(&path).unwrap());
        let r = call(&path, "tree", json!({})).unwrap();
        assert!(r.ok);
        assert_eq!(r.result.unwrap()["echo"], "tree");
    }

    #[test]
    fn malformed_line_gets_error_and_connection_survives() {
        let d = tmp("bad");
        let path = d.join("2.sock");
        echo(start_server_at(&path).unwrap());
        let mut s = UnixStream::connect(&path).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        s.write_all(b"not json\n").unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(&line).unwrap();
        assert!(!resp.ok && resp.error.unwrap().contains("bad request"), "{}", line);
        s.write_all(b"{\"id\":7,\"cmd\":\"tree\"}\n").unwrap();
        line.clear();
        r.read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(&line).unwrap();
        assert!(resp.ok && resp.id == 7, "{}", line);
    }

    #[test]
    fn stale_socket_removed() {
        let d = tmp("stale");
        ensure_dir(&d).unwrap();
        let p = d.join("4242.sock");
        drop(UnixListener::bind(&p).unwrap());
        assert!(p.exists());
        let e = find_instance_in(&d, None).unwrap_err();
        assert!(e.contains("not running"), "{}", e);
        assert!(!p.exists());
    }

    #[test]
    fn newest_instance_wins_and_pick_selects() {
        let d = tmp("pick");
        echo(start_server_at(&d.join("10.sock")).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(30));
        echo(start_server_at(&d.join("11.sock")).unwrap());
        assert_eq!(find_instance_in(&d, None).unwrap(), d.join("11.sock"));
        assert_eq!(find_instance_in(&d, Some(10)).unwrap(), d.join("10.sock"));
        assert!(find_instance_in(&d, Some(12)).is_err());
    }

    fn serve_status(srv: Server, name: &'static str) {
        std::thread::spawn(move || {
            let _keep = &srv;
            while let Ok(inc) = srv.rx.recv() {
                let r = Response::ok(inc.req.id, json!({"name": name, "path": format!("/parts/{}.bcpart", name), "unsaved": false}));
                let _ = inc.reply.send(r);
            }
        });
    }

    #[test]
    fn instances_lists_live_windows_newest_first() {
        let d = tmp("inst");
        serve_status(start_server_at(&d.join("10.sock")).unwrap(), "lower");
        std::thread::sleep(std::time::Duration::from_millis(30));
        serve_status(start_server_at(&d.join("11.sock")).unwrap(), "upper");
        let stale = d.join("12.sock");
        drop(UnixListener::bind(&stale).unwrap());

        let v = instances_in(&d);
        assert_eq!(v.len(), 2, "{:?}", v);
        assert_eq!(v[0]["pid"], 11);
        assert_eq!(v[0]["name"], "upper");
        assert_eq!(v[0]["default"], true);
        assert_eq!(v[1]["pid"], 10);
        assert_eq!(v[1]["name"], "lower");
        assert_eq!(v[1]["default"], false);
        assert!(!stale.exists(), "a socket nobody listens on should be cleaned up");
    }

    #[test]
    fn dir_mode_0700_and_socket_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("mode");
        let p = d.join("5.sock");
        let srv = start_server_at(&p).unwrap();
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(p.exists());
        drop(srv);
        assert!(!p.exists());
    }

    #[test]
    fn activity_is_tracked() {
        let d = tmp("act");
        let p = d.join("6.sock");
        let srv = start_server_at(&p).unwrap();
        assert!(!srv.active());
        let last = srv.last_seen.clone();
        echo(srv);
        call(&p, "tree", json!({})).unwrap();
        assert!(last.lock().unwrap().is_some());
    }
}
