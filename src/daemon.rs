use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::matching::{DeckMatch, ScanEvent, ScanParams, run_scan};
use crate::search::{SearchDeckItem, SearchEvent, SearchJobParams, run_search_job};

// ── State file ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DaemonStateFile {
    port: u16,
    token: String,
    pid: u32,
}

fn state_dir() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("", "", "mtga-tools") {
        dirs.data_dir().to_path_buf()
    } else {
        PathBuf::from(".mtga-tools")
    }
}

fn state_file() -> PathBuf {
    state_dir().join("daemon.json")
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id() as u128;
    let mixed = nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (pid << 32) ^ (nanos >> 17);
    format!("{:032x}", mixed)
}

fn write_state_file(state: &DaemonStateFile) -> Result<(), String> {
    let dir = state_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = state_file();
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let json = serde_json::to_string(state).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_state_file() -> Option<DaemonStateFile> {
    let data = fs::read_to_string(state_file()).ok()?;
    serde_json::from_str(&data).ok()
}

// ── Job state ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Cancelled,
    Done,
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanJob {
    pub generation: u64,
    pub status: JobStatus,
    pub params: ScanParams,
    pub phase: String,
    pub processed: u64,
    pub total: u64,
    pub matches: HashMap<String, DeckMatch>,
}

impl ScanJob {
    fn apply_event(&mut self, event: &ScanEvent) {
        match event {
            ScanEvent::Progress { phase, processed, total } => {
                self.phase = phase.clone();
                self.processed = *processed;
                self.total = *total;
            }
            ScanEvent::Batch { matches } => {
                for m in matches {
                    self.matches.insert(m.provider_id.clone(), m.clone());
                }
            }
            ScanEvent::Warning { .. } => {}
            ScanEvent::Error { message } => {
                self.status = JobStatus::Error(message.clone());
            }
            ScanEvent::Done { .. } => {
                self.status = JobStatus::Done;
            }
            ScanEvent::Cancelled => {
                self.status = JobStatus::Cancelled;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchJob {
    pub generation: u64,
    pub status: JobStatus,
    pub params: SearchJobParams,
    pub found: u32,
    pub total: u32,
    pub fetched: u32,
    pub skipped: u32,
    pub message: String,
    pub waiting: Option<(u64, u64)>,
    pub results: Vec<SearchDeckItem>,
}

impl SearchJob {
    fn apply_event(&mut self, event: &SearchEvent) {
        match event {
            SearchEvent::Progress { found, total, fetched, skipped, message } => {
                self.found = *found;
                self.total = *total;
                self.fetched = *fetched;
                self.skipped = *skipped;
                self.message = message.clone();
                self.waiting = None;
            }
            SearchEvent::Waiting { remaining, total } => {
                self.waiting = Some((*remaining, *total));
                self.message = format!("Rate limited — waiting {remaining}s");
            }
            SearchEvent::Found { decks } => {
                self.results = decks.clone();
                self.found = decks.len() as u32;
            }
            SearchEvent::DeckStatus { id, status } => {
                if let Some(item) = self.results.iter_mut().find(|d| d.id == *id) {
                    item.status = status.clone();
                }
            }
            SearchEvent::Done { found, fetched, skipped, cancelled, error } => {
                self.found = *found;
                self.fetched = *fetched;
                self.skipped = *skipped;
                self.waiting = None;
                if *cancelled {
                    self.status = JobStatus::Cancelled;
                    self.message = "Cancelled".into();
                } else if let Some(e) = error {
                    self.status = JobStatus::Error(e.clone());
                    self.message = format!("Error: {e}");
                } else {
                    self.status = JobStatus::Done;
                    self.message = format!("Finished: {fetched} saved, {skipped} skipped, {found} found");
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StateSnapshot {
    pub scan: Option<ScanJob>,
    pub search: Option<SearchJob>,
}

#[derive(Default)]
struct DaemonState {
    scan: Option<ScanJob>,
    search: Option<SearchJob>,
    next_gen: u64,
}

impl DaemonState {
    fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            scan: self.scan.clone(),
            search: self.search.clone(),
        }
    }
}

// ── Protocol ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientEnvelope {
    pub token: String,
    pub id: u64,
    #[serde(flatten)]
    pub cmd: DaemonCmd,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DaemonCmd {
    Ping,
    GetState,
    StartScan { params: ScanParams },
    CancelScan,
    StartSearch { params: SearchJobParams },
    CancelSearch,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMsg {
    Pong { id: u64 },
    Ack { id: u64, generation: Option<u64> },
    Error { id: Option<u64>, message: String },
    State { snapshot: StateSnapshot },
    ScanDelta { generation: u64, event: ScanEvent },
    SearchDelta { generation: u64, event: SearchEvent },
}

// ── Server ───────────────────────────────────────────────────────────────────

struct Shared {
    token: String,
    subscribers: Mutex<Vec<Sender<DaemonMsg>>>,
    state: Mutex<DaemonState>,
    scan_cancel: Mutex<Option<Arc<AtomicBool>>>,
    search_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

impl Shared {
    fn broadcast(&self, msg: DaemonMsg) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|tx| tx.send(msg.clone()).is_ok());
    }

    fn apply_scan_event(&self, generation: u64, event: ScanEvent) {
        let mut state = self.state.lock().unwrap();
        let is_current = state.scan.as_ref().map(|j| j.generation == generation).unwrap_or(false);
        if !is_current {
            return;
        }
        if let Some(job) = state.scan.as_mut() {
            job.apply_event(&event);
        }
        drop(state);
        self.broadcast(DaemonMsg::ScanDelta { generation, event });
    }

    fn apply_search_event(&self, generation: u64, event: SearchEvent) {
        let mut state = self.state.lock().unwrap();
        let is_current = state.search.as_ref().map(|j| j.generation == generation).unwrap_or(false);
        if !is_current {
            return;
        }
        if let Some(job) = state.search.as_mut() {
            job.apply_event(&event);
        }
        drop(state);
        self.broadcast(DaemonMsg::SearchDelta { generation, event });
    }
}

fn handle_connection(shared: Arc<Shared>, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let writer_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };

    let (tx_out, rx_out) = mpsc::channel::<DaemonMsg>();
    shared.subscribers.lock().unwrap().push(tx_out.clone());

    // Writer thread: serializes all messages sent to this client.
    thread::spawn(move || {
        let mut w = writer_stream;
        while let Ok(msg) = rx_out.recv() {
            let Ok(line) = serde_json::to_string(&msg) else {
                continue;
            };
            if w.write_all(line.as_bytes()).is_err() || w.write_all(b"\n").is_err() {
                break;
            }
            let _ = w.flush();
        }
    });

    // Send current state to newly connected client.
    let snapshot = shared.state.lock().unwrap().snapshot();
    let _ = tx_out.send(DaemonMsg::State { snapshot });

    let reader = BufReader::new(reader_stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let env: ClientEnvelope = match serde_json::from_str(line) {
            Ok(env) => env,
            Err(e) => {
                let _ = tx_out.send(DaemonMsg::Error {
                    id: None,
                    message: format!("bad request: {e}"),
                });
                continue;
            }
        };
        if env.token != shared.token {
            let _ = tx_out.send(DaemonMsg::Error {
                id: Some(env.id),
                message: "unauthorized".into(),
            });
            continue;
        }

        match env.cmd {
            DaemonCmd::Ping => {
                let _ = tx_out.send(DaemonMsg::Pong { id: env.id });
            }
            DaemonCmd::GetState => {
                let snapshot = shared.state.lock().unwrap().snapshot();
                let _ = tx_out.send(DaemonMsg::State { snapshot });
            }
            DaemonCmd::CancelScan => {
                if let Some(cancel) = shared.scan_cancel.lock().unwrap().as_ref() {
                    cancel.store(true, Ordering::SeqCst);
                }
                let _ = tx_out.send(DaemonMsg::Ack { id: env.id, generation: None });
            }
            DaemonCmd::CancelSearch => {
                if let Some(cancel) = shared.search_cancel.lock().unwrap().as_ref() {
                    cancel.store(true, Ordering::SeqCst);
                }
                let _ = tx_out.send(DaemonMsg::Ack { id: env.id, generation: None });
            }
            DaemonCmd::StartScan { params } => {
                let generation = {
                    let mut state = shared.state.lock().unwrap();
                    state.next_gen += 1;
                    let job_gen = state.next_gen;
                    state.scan = Some(ScanJob {
                        generation: job_gen,
                        status: JobStatus::Running,
                        params: params.clone(),
                        phase: "Starting".into(),
                        processed: 0,
                        total: 0,
                        matches: HashMap::new(),
                    });
                    job_gen
                };
                let cancel = Arc::new(AtomicBool::new(false));
                {
                    let mut slot = shared.scan_cancel.lock().unwrap();
                    if let Some(old) = slot.take() {
                        old.store(true, Ordering::SeqCst);
                    }
                    *slot = Some(cancel.clone());
                }
                let _ = tx_out.send(DaemonMsg::Ack { id: env.id, generation: Some(generation) });

                let shared_clone = shared.clone();
                thread::spawn(move || {
                    let emit_shared = shared_clone.clone();
                    let emit = move |event: ScanEvent| {
                        emit_shared.apply_scan_event(generation, event);
                    };
                    if let Err(e) = run_scan(&params, cancel, &emit) {
                        shared_clone.apply_scan_event(generation, ScanEvent::Error { message: e });
                    }
                });
            }
            DaemonCmd::StartSearch { params } => {
                let generation = {
                    let mut state = shared.state.lock().unwrap();
                    state.next_gen += 1;
                    let job_gen = state.next_gen;
                    state.search = Some(SearchJob {
                        generation: job_gen,
                        status: JobStatus::Running,
                        params: params.clone(),
                        found: 0,
                        total: 0,
                        fetched: 0,
                        skipped: 0,
                        message: "Starting...".into(),
                        waiting: None,
                        results: Vec::new(),
                    });
                    job_gen
                };
                let cancel = Arc::new(AtomicBool::new(false));
                {
                    let mut slot = shared.search_cancel.lock().unwrap();
                    if let Some(old) = slot.take() {
                        old.store(true, Ordering::SeqCst);
                    }
                    *slot = Some(cancel.clone());
                }
                let _ = tx_out.send(DaemonMsg::Ack { id: env.id, generation: Some(generation) });

                let shared_clone = shared.clone();
                thread::spawn(move || {
                    if let Some(dirs) = ProjectDirs::from("", "", "mtga-tools") {
                        let _ = fs::create_dir_all(dirs.data_dir());
                        let _ = fs::write(dirs.data_dir().join("daemon-search.log"), "search thread started\n");
                    }
                    let (jtx, jrx) = mpsc::channel::<(u64, SearchEvent)>();
                    let fwd_shared = shared_clone.clone();
                    thread::spawn(move || {
                        while let Ok((g, ev)) = jrx.recv() {
                            fwd_shared.apply_search_event(g, ev);
                        }
                    });
                    run_search_job(params, cancel, generation, jtx);
                    if let Some(dirs) = ProjectDirs::from("", "", "mtga-tools") {
                        let _ = fs::write(dirs.data_dir().join("daemon-search.log"), "search thread finished\n");
                    }
                });
            }
            DaemonCmd::Shutdown => {
                let _ = tx_out.send(DaemonMsg::Ack { id: env.id, generation: None });
                thread::spawn(move || {
                    let _ = fs::remove_file(state_file());
                    thread::sleep(Duration::from_millis(100));
                    std::process::exit(0);
                });
            }
        }
    }
}

// ── Server entry ─────────────────────────────────────────────────────────────

pub fn run_daemon() -> Result<(), String> {
    if let Some(state) = read_state_file() {
        let addr: SocketAddr = ([127, 0, 0, 1], state.port).into();
        if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
            println!("mtga-tools daemon already running on 127.0.0.1:{}", state.port);
            return Ok(());
        }
        let _ = fs::remove_file(state_file());
    }

    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = generate_token();

    write_state_file(&DaemonStateFile {
        port,
        token: token.clone(),
        pid: std::process::id(),
    })?;

    let shared = Arc::new(Shared {
        token,
        subscribers: Mutex::new(Vec::new()),
        state: Mutex::new(DaemonState::default()),
        scan_cancel: Mutex::new(None),
        search_cancel: Mutex::new(None),
    });

    println!("mtga-tools daemon listening on 127.0.0.1:{port}");

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let shared = shared.clone();
                thread::spawn(move || handle_connection(shared, stream));
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

// ── Client ───────────────────────────────────────────────────────────────────

pub struct DaemonClient {
    stream: TcpStream,
    rx: Receiver<DaemonMsg>,
    token: String,
    next_id: u64,
}

impl DaemonClient {
    fn connect_with(port: u16, token: String) -> Result<Self, String> {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
            .map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let reader_stream = stream.try_clone().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel::<DaemonMsg>();
        thread::spawn(move || {
            let reader = BufReader::new(reader_stream);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Ok(msg) = serde_json::from_str::<DaemonMsg>(&line) {
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Self {
            stream,
            rx,
            token,
            next_id: 1,
        })
    }

    fn send_cmd(&mut self, cmd: DaemonCmd) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        let env = ClientEnvelope {
            token: self.token.clone(),
            id,
            cmd,
        };
        let mut line = serde_json::to_string(&env).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .and_then(|_| self.stream.flush())
            .map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn ping(&mut self, timeout: Duration) -> Result<(), String> {
        let id = self.send_cmd(DaemonCmd::Ping)?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("daemon ping timeout".into());
            }
            match self.rx.recv_timeout(remaining) {
                Ok(DaemonMsg::Pong { id: got }) if got == id => return Ok(()),
                Ok(DaemonMsg::Error { message, .. }) => return Err(message),
                Ok(_) => continue,
                Err(_) => return Err("daemon ping timeout".into()),
            }
        }
    }

    pub fn get_state(&mut self) -> Result<StateSnapshot, String> {
        let _id = self.send_cmd(DaemonCmd::GetState)?;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("daemon state timeout".into());
            }
            match self.rx.recv_timeout(remaining) {
                Ok(DaemonMsg::State { snapshot }) => return Ok(snapshot),
                Ok(DaemonMsg::Error { message, .. }) => return Err(message),
                Ok(_) => continue,
                Err(_) => return Err("daemon state timeout".into()),
            }
        }
    }

    pub fn start_scan(&mut self, params: ScanParams) -> Result<u64, String> {
        let id = self.send_cmd(DaemonCmd::StartScan { params })?;
        self.wait_ack(id)
    }

    pub fn start_search(&mut self, params: SearchJobParams) -> Result<u64, String> {
        let id = self.send_cmd(DaemonCmd::StartSearch { params })?;
        self.wait_ack(id)
    }

    pub fn cancel_scan(&mut self) -> Result<(), String> {
        self.send_cmd(DaemonCmd::CancelScan).map(|_| ())
    }

    pub fn cancel_search(&mut self) -> Result<(), String> {
        self.send_cmd(DaemonCmd::CancelSearch).map(|_| ())
    }

    fn wait_ack(&mut self, id: u64) -> Result<u64, String> {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("daemon ack timeout".into());
            }
            match self.rx.recv_timeout(remaining) {
                Ok(DaemonMsg::Ack { id: got, generation }) if got == id => {
                    return Ok(generation.unwrap_or(0));
                }
                Ok(DaemonMsg::Error { message, .. }) => return Err(message),
                Ok(_) => continue,
                Err(_) => return Err("daemon ack timeout".into()),
            }
        }
    }

    pub fn drain(&mut self) -> Vec<DaemonMsg> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            out.push(msg);
        }
        out
    }
}

/// Try connecting to an already running daemon. Returns None if there is none
/// or the handshake fails.
pub fn connect_existing() -> Option<DaemonClient> {
    let state = read_state_file()?;
    let mut client = DaemonClient::connect_with(state.port, state.token).ok()?;
    if client.ping(Duration::from_millis(800)).is_ok() {
        Some(client)
    } else {
        None
    }
}

/// Stop a running daemon via the protocol and clean up its state file.
pub fn kill_daemon() -> Result<String, String> {
    let Some(state) = read_state_file() else {
        return Ok("No running mtga-tools daemon found.".into());
    };
    let mut client = match DaemonClient::connect_with(state.port, state.token.clone()) {
        Ok(client) => client,
        Err(_) => {
            let _ = fs::remove_file(state_file());
            return Ok(format!(
                "Removed stale daemon state file (pid {}, port {} was not responding).",
                state.pid, state.port
            ));
        }
    };

    let id = client.send_cmd(DaemonCmd::Shutdown)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut acked = false;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match client.rx.recv_timeout(remaining) {
            Ok(DaemonMsg::Ack { id: got, .. }) if got == id => {
                acked = true;
                break;
            }
            Ok(DaemonMsg::Error { message, .. }) => return Err(message),
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    if !acked {
        let _ = fs::remove_file(state_file());
        return Err(format!(
            "Daemon (pid {}, port {}) did not acknowledge shutdown",
            state.pid, state.port
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let addr: SocketAddr = ([127, 0, 0, 1], state.port).into();
    while Instant::now() < deadline {
        if fs::metadata(state_file()).is_err()
            && TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err()
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = fs::remove_file(state_file());
    Ok(format!(
        "Stopped mtga-tools daemon (pid {}, port {}).",
        state.pid, state.port
    ))
}

/// Connect to the daemon, spawning it detached if necessary.
pub fn ensure_daemon() -> Result<DaemonClient, String> {
    if let Some(client) = connect_existing() {
        return Ok(client);
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        const DETACHED_PROCESS: u32 = 0x00000008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }

    cmd.spawn()
        .map_err(|e| format!("failed to spawn daemon: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Some(client) = connect_existing() {
            return Ok(client);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("daemon did not start in time".into())
}
