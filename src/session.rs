use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, WaitTimeoutResult};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use deno_task_shell::parser::{self, CommandInner, PipelineInner, Sequence, Word, WordPart};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};

use crate::output;
use crate::runner_win::{self, ChildHooks, ChildMode, ManagedChild, OwnedHandle, PipeSink};
use crate::shell::{self, BatchJob};
use crate::workspace_cache;

const MAX_SESSION_BUF_BYTES: usize = 1024 * 1024;
const EOF_DRAIN_GRACE_MS: u64 = 100;
const MAX_SESSIONS: usize = 32;

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait_timeout_unpoisoned<'a, T>(
    cvar: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
    cvar.wait_timeout(guard, dur)
        .unwrap_or_else(|e| e.into_inner())
}

enum WaitForSpec {
    Port(u16),
    Regex(RegexMatcher),
}

enum SessionLaunch {
    Direct(PathBuf, Vec<OsString>),
    CmdRaw(String),
}

struct SessionOutputState {
    buf: VecDeque<u8>,
    exited: bool,
    exit_code: Option<i32>,
    stdout_eof: bool,
    stderr_eof: bool,
    generation: u64,
}

impl SessionOutputState {
    fn is_fully_finished(&self) -> bool {
        self.exited && self.stdout_eof && self.stderr_eof
    }

    fn push_bytes(&mut self, data: &[u8]) {
        if !data.is_empty() {
            self.generation = self.generation.wrapping_add(1);
        }
        for &b in data {
            if self.buf.len() >= MAX_SESSION_BUF_BYTES {
                self.buf.pop_front();
            }
            self.buf.push_back(b);
        }
    }

    fn snapshot_string(&self) -> String {
        if self.buf.is_empty() {
            return String::new();
        }
        let mut bytes = Vec::with_capacity(self.buf.len());
        let (a, b) = self.buf.as_slices();
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn drain_string(&mut self) -> String {
        if self.buf.is_empty() {
            return String::new();
        }
        let bytes: Vec<u8> = self.buf.drain(..).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

struct Session {
    pid: u32,
    job: Arc<OwnedHandle>,
    stdin_write: Arc<Mutex<Option<OwnedHandle>>>,
    shared: Arc<(Mutex<SessionOutputState>, Condvar)>,
    abort_flag: Arc<AtomicBool>,
    shutdown_event: Arc<OwnedHandle>,
    pump_thread: Option<JoinHandle<()>>,
}

type SessionSnapshotRow = (String, u32, Arc<(Mutex<SessionOutputState>, Condvar)>);

/// Manages long-running background sessions separately from one-shot `run` / `run_batch`.
pub struct SessionManager {
    sessions: Mutex<HashMap<String, Session>>,
    next_id: AtomicU64,
    max_sessions: usize,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

fn shutdown_session(mut sess: Session) {
    // Terminate job BEFORE taking stdin_write so any blocked WriteFile unblocks with ERROR_BROKEN_PIPE.
    runner_win::terminate_job(&sess.job, 1);
    sess.abort_flag.store(true, Ordering::Release);
    runner_win::signal_event(&sess.shutdown_event);
    drop(lock_unpoisoned(&sess.stdin_write).take());
    if let Some(handle) = sess.pump_thread.take() {
        let _ = handle.join();
    }
    drop(sess.job);
}

fn is_loopback_port_listening(port: u16, probe_timeout: Duration) -> bool {
    let addr_v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let addr_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr_v4, probe_timeout).is_ok()
        || TcpStream::connect_timeout(&addr_v6, probe_timeout).is_ok()
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            max_sessions: MAX_SESSIONS,
        }
    }

    #[cfg(test)]
    fn with_max_sessions(max_sessions: usize) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            max_sessions: max_sessions.max(1),
        }
    }

    fn reap_exited_locked(guard: &mut HashMap<String, Session>) -> Vec<Session> {
        let exited_ids: Vec<String> = guard
            .iter()
            .filter_map(|(id, sess)| {
                let (lock, _) = &*sess.shared;
                let st = lock_unpoisoned(lock);
                if st.exited {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();
        let mut reaped = Vec::with_capacity(exited_ids.len());
        for id in exited_ids {
            if let Some(sess) = guard.remove(&id) {
                reaped.push(sess);
            }
        }
        reaped
    }

    fn ensure_capacity_before_spawn(&self) -> Result<(), String> {
        let reaped = {
            let mut guard = lock_unpoisoned(&self.sessions);
            if guard.len() < self.max_sessions {
                return Ok(());
            }
            let reaped = Self::reap_exited_locked(&mut guard);
            if guard.len() >= self.max_sessions {
                drop(guard);
                for sess in reaped {
                    shutdown_session(sess);
                }
                return Err(format!(
                    "maximum active sessions ({}) reached; kill or wait for an existing session first",
                    self.max_sessions
                ));
            }
            reaped
        };
        for sess in reaped {
            shutdown_session(sess);
        }
        Ok(())
    }

    pub fn list(&self) -> Result<String, String> {
        let t0 = Instant::now();
        let snap: Vec<SessionSnapshotRow> = {
            let guard = lock_unpoisoned(&self.sessions);
            guard
                .iter()
                .map(|(id, s)| (id.clone(), s.pid, s.shared.clone()))
                .collect()
        };
        let mut rows: Vec<(u64, String, u32, bool, Option<i32>, usize)> =
            Vec::with_capacity(snap.len());
        for (id, pid, shared) in snap {
            let num = id.strip_prefix('s').and_then(|n| n.parse::<u64>().ok()).unwrap_or(u64::MAX);
            let (lock, _) = &*shared;
            let st = lock_unpoisoned(lock);
            rows.push((num, id, pid, st.exited, st.exit_code, st.buf.len()));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let ms = t0.elapsed().as_millis();
        if rows.is_empty() {
            return Ok(format!("no active sessions\n[{ms}ms · 0 sessions]"));
        }
        let mut out = String::new();
        for (_, id, pid, exited, exit_code, buf_len) in &rows {
            let status = if *exited {
                format!("exited {}", exit_code.unwrap_or(1))
            } else {
                "running".to_string()
            };
            out.push_str(&format!("{id} · pid {pid} · {status} · buffered {buf_len}B\n"));
        }
        let plural = if rows.len() == 1 { "" } else { "s" };
        out.push_str(&format!("[{ms}ms · {} session{plural}]", rows.len()));
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn start_with_root(
        &self,
        cmd: &str,
        cwd: Option<&str>,
        root: Option<&Path>,
    ) -> Result<String, String> {
        self.start_with_root_opts(cmd, cwd, root, None, None)
    }

    pub fn start_with_root_opts(
        &self,
        cmd: &str,
        cwd: Option<&str>,
        root: Option<&Path>,
        wait_for: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<String, String> {
        let t0 = Instant::now();
        let resolved_cwd = match (root, cwd) {
            (Some(r), None) => shell::canonicalize_clean(r).unwrap_or_else(|_| r.to_path_buf()),
            (Some(r), Some(raw)) if raw.trim().is_empty() => {
                shell::canonicalize_clean(r).unwrap_or_else(|_| r.to_path_buf())
            }
            (Some(r), Some(raw)) => {
                let p = shell::normalize_windows_path(raw);
                let candidate = if p.is_absolute() { p } else { r.join(p) };
                shell::check_path_within_root(r, &candidate)?
            }
            (None, _) => shell::resolve_cwd(cwd).map_err(|e| e.to_string())?,
        };
        if !resolved_cwd.is_dir() {
            return Err(format!(
                "session cwd is not an existing directory: {}",
                resolved_cwd.display()
            ));
        }

        // Validate wait_for BEFORE spawning so an invalid regex or port:0 never leaks a child.
        let wait_spec = match wait_for {
            Some(pattern) => Some(parse_wait_for(pattern)?),
            None => None,
        };

        if let Some(WaitForSpec::Port(port)) = wait_spec.as_ref() {
            if is_loopback_port_listening(*port, Duration::from_millis(12)) {
                return Err(format!(
                    "port {port} already has an active listener before session start"
                ));
            }
        }

        self.ensure_capacity_before_spawn()?;

        let env = runner_win::cached_process_env();
        let launch = resolve_session_command(cmd, &resolved_cwd, &env)?;

        let mut child = match launch {
            SessionLaunch::Direct(program, args) => {
                ManagedChild::spawn(&program, &args, &resolved_cwd, &env)?
            }
            SessionLaunch::CmdRaw(raw_cmd) => {
                ManagedChild::spawn_cmd_raw(&raw_cmd, &resolved_cwd, &env)?
            }
        };
        let pid = child.pid();
        let job = child.job().clone();
        let stdin_h = child.take_stdin_write().expect("stdin_write");
        let abort_flag = Arc::new(AtomicBool::new(false));
        let shutdown_event = Arc::new(runner_win::create_manual_reset_event()?);

        let shared = Arc::new((
            Mutex::new(SessionOutputState {
                buf: VecDeque::with_capacity(4096),
                exited: false,
                exit_code: None,
                stdout_eof: false,
                stderr_eof: false,
                generation: 0,
            }),
            Condvar::new(),
        ));

        let shared_pump = shared.clone();
        let abort_pump = abort_flag.clone();
        let event_pump = shutdown_event.clone();
        let pump_thread = thread::spawn(move || {
            let mut stdout_sink = PipeSink::stream({
                let sh = shared_pump.clone();
                move |chunk: &[u8]| {
                    let (lock, cvar) = &*sh;
                    let mut guard = lock_unpoisoned(lock);
                    guard.push_bytes(chunk);
                    cvar.notify_all();
                }
            });
            let mut stderr_sink = PipeSink::stream({
                let sh = shared_pump.clone();
                move |chunk: &[u8]| {
                    let (lock, cvar) = &*sh;
                    let mut guard = lock_unpoisoned(lock);
                    guard.push_bytes(chunk);
                    cvar.notify_all();
                }
            });
            let mut on_exit = {
                let sh = shared_pump.clone();
                move |code: i32| {
                    let (lock, cvar) = &*sh;
                    let mut guard = lock_unpoisoned(lock);
                    guard.exited = true;
                    guard.exit_code = Some(code);
                    guard.generation = guard.generation.wrapping_add(1);
                    cvar.notify_all();
                }
            };
            let mut on_stdout_eof = {
                let sh = shared_pump.clone();
                move || {
                    let (lock, cvar) = &*sh;
                    let mut guard = lock_unpoisoned(lock);
                    guard.stdout_eof = true;
                    guard.generation = guard.generation.wrapping_add(1);
                    cvar.notify_all();
                }
            };
            let mut on_stderr_eof = {
                let sh = shared_pump.clone();
                move || {
                    let (lock, cvar) = &*sh;
                    let mut guard = lock_unpoisoned(lock);
                    guard.stderr_eof = true;
                    guard.generation = guard.generation.wrapping_add(1);
                    cvar.notify_all();
                }
            };

            let outcome = child.drive(
                ChildMode::Session,
                &mut stdout_sink,
                &mut stderr_sink,
                None,
                (&abort_pump, Some(&event_pump)),
                ChildHooks {
                    on_primary_exit: Some(&mut on_exit),
                    on_stdout_eof: Some(&mut on_stdout_eof),
                    on_stderr_eof: Some(&mut on_stderr_eof),
                },
            );
            drop(child);

            let (lock, cvar) = &*shared_pump;
            let mut guard = lock_unpoisoned(lock);
            if !guard.exited {
                guard.exited = true;
                guard.exit_code = Some(outcome.exit_code);
            }
            guard.stdout_eof = true;
            guard.stderr_eof = true;
            guard.generation = guard.generation.wrapping_add(1);
            cvar.notify_all();
        });

        let id = format!("s{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let session = Session {
            pid,
            job,
            stdin_write: Arc::new(Mutex::new(Some(stdin_h))),
            shared: shared.clone(),
            abort_flag,
            shutdown_event,
            pump_thread: Some(pump_thread),
        };

        // Register session BEFORE `wait_for` so concurrent list/drop/capacity checks see it.
        let mut reaped_for_cap = Vec::new();
        let rejected_session: Option<Session> = {
            let mut guard = lock_unpoisoned(&self.sessions);
            if guard.len() >= self.max_sessions {
                reaped_for_cap = Self::reap_exited_locked(&mut guard);
            }
            if guard.len() >= self.max_sessions {
                Some(session)
            } else {
                guard.insert(id.clone(), session);
                None
            }
        };
        for old_sess in reaped_for_cap {
            shutdown_session(old_sess);
        }
        if let Some(rejected) = rejected_session {
            shutdown_session(rejected);
            return Err(format!(
                "maximum active sessions ({}) reached; kill or wait for an existing session first",
                self.max_sessions
            ));
        }

        let (initial_output, exited, exit_code, matched) = if let Some(spec) = wait_spec.as_ref() {
            let cap_ms = timeout_ms.unwrap_or(10_000).clamp(50, 30_000);
            wait_for_session_condition(&shared, spec, cap_ms)
        } else {
            let cap_ms = timeout_ms.unwrap_or(50).min(5_000);
            wait_until_output_or_exit(&shared, cap_ms)
        };

        let ms = t0.elapsed().as_millis();
        let status = match (exited, exit_code, wait_for.is_some() && !matched) {
            (true, Some(code), _) => format!("exited {code}"),
            (_, _, true) => format!("pid {pid} · wait_for timed out"),
            _ => format!("pid {pid}"),
        };
        let header = format!("session {id} started (pid {pid})\n");
        let footer = format!("[{ms}ms · session {id} · {status}]");
        let max_bytes = output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES);
        let clean = if max_bytes == 0 {
            initial_output
        } else {
            output::cap_mcp_output(
                initial_output,
                max_bytes.saturating_sub(header.len() + footer.len() + 2).max(256),
            )
        };
        let mut out = header;
        if !clean.is_empty() {
            out.push_str(&clean);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str(&footer);
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn read(&self, id: &str, wait_ms: Option<u64>) -> Result<String, String> {
        self.read_opts(id, wait_ms, None, None)
    }

    pub fn read_opts(
        &self,
        id: &str,
        wait_ms: Option<u64>,
        wait_for: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<String, String> {
        let t0 = Instant::now();
        let wait_spec = match wait_for {
            Some(pattern) => Some(parse_wait_for(pattern)?),
            None => None,
        };
        let shared = {
            let guard = lock_unpoisoned(&self.sessions);
            let sess = guard
                .get(id)
                .ok_or_else(|| format!("unknown session '{id}'"))?;
            sess.shared.clone()
        };

        let (text, exited, exit_code, matched) = if let Some(spec) = wait_spec.as_ref() {
            let cap_ms = timeout_ms.or(wait_ms).unwrap_or(10_000).clamp(50, 30_000);
            wait_for_session_condition(&shared, spec, cap_ms)
        } else {
            let wait_cap = wait_ms.or(timeout_ms).unwrap_or(0).min(10_000);
            wait_until_output_or_exit(&shared, wait_cap)
        };

        let ms = t0.elapsed().as_millis();
        let status = match (exited, exit_code, wait_for.is_some() && !matched) {
            (true, Some(code), _) => format!("exited {code}"),
            (_, _, true) => "running · wait_for timed out".to_string(),
            _ => "running".to_string(),
        };
        let footer = format!("[{ms}ms · session {id} · {status}]");
        let max_bytes = output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES);
        let clean = if max_bytes == 0 {
            text
        } else {
            output::cap_mcp_output(
                text,
                max_bytes.saturating_sub(footer.len() + 2).max(256),
            )
        };
        let mut out = String::new();
        if !clean.is_empty() {
            out.push_str(&clean);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str(&footer);
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn write(&self, id: &str, input: &str) -> Result<String, String> {
        self.write_opts(id, input, None, None, None)
    }

    pub fn write_opts(
        &self,
        id: &str,
        input: &str,
        wait_ms: Option<u64>,
        wait_for: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<String, String> {
        let t0 = Instant::now();
        let wait_spec = match wait_for {
            Some(pattern) => Some(parse_wait_for(pattern)?),
            None => None,
        };
        let (stdin_arc, shared) = {
            let guard = lock_unpoisoned(&self.sessions);
            let sess = guard
                .get(id)
                .ok_or_else(|| format!("unknown session '{id}'"))?;
            (sess.stdin_write.clone(), sess.shared.clone())
        };
        {
            let stdin_guard = lock_unpoisoned(&stdin_arc);
            let stdin_h = stdin_guard
                .as_ref()
                .ok_or_else(|| format!("session '{id}' stdin is closed"))?;
            runner_win::write_all_handle(stdin_h, input.as_bytes())?;
        }

        if wait_for.is_none() && wait_ms.is_none() && timeout_ms.is_none() {
            let ms = t0.elapsed().as_millis();
            return Ok(format!(
                "wrote {} bytes to session {id}\n[{ms}ms · session {id} · wrote {} bytes]",
                input.len(),
                input.len()
            ));
        }

        let (text, exited, exit_code, matched) = if let Some(spec) = wait_spec.as_ref() {
            let cap_ms = timeout_ms.or(wait_ms).unwrap_or(10_000).clamp(50, 30_000);
            wait_for_session_condition(&shared, spec, cap_ms)
        } else {
            let wait_cap = wait_ms.or(timeout_ms).unwrap_or(200).min(10_000);
            wait_until_output_or_exit(&shared, wait_cap)
        };

        let ms = t0.elapsed().as_millis();
        let status = match (exited, exit_code, wait_for.is_some() && !matched) {
            (true, Some(code), _) => format!("exited {code}"),
            (_, _, true) => "running · wait_for timed out".to_string(),
            _ => "running".to_string(),
        };
        let footer = format!("[{ms}ms · session {id} · {status}]");
        let max_bytes = output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES);
        let clean = if max_bytes == 0 {
            text
        } else {
            output::cap_mcp_output(
                text,
                max_bytes.saturating_sub(footer.len() + 2).max(256),
            )
        };
        let mut out = String::new();
        if !clean.is_empty() {
            out.push_str(&clean);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str(&footer);
        Ok(out)
    }

    pub fn kill(&self, id: &str) -> Result<String, String> {
        let t0 = Instant::now();
        let sess = {
            let mut guard = lock_unpoisoned(&self.sessions);
            guard
                .remove(id)
                .ok_or_else(|| format!("unknown session '{id}'"))?
        };

        let pid = sess.pid;
        let shared = sess.shared.clone();
        shutdown_session(sess);

        let tail = {
            let (lock, _) = &*shared;
            let mut guard = lock_unpoisoned(lock);
            guard.drain_string()
        };
        let ms = t0.elapsed().as_millis();
        let footer = format!("session {id} (pid {pid}) killed\n[{ms}ms · session {id} killed]");
        let max_bytes = output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES);
        let clean_tail = if max_bytes == 0 {
            tail
        } else {
            output::cap_mcp_output(
                tail,
                max_bytes.saturating_sub(footer.len() + 2).max(256),
            )
        };

        let mut out = String::new();
        if !clean_tail.is_empty() {
            out.push_str(&clean_tail);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str(&footer);
        Ok(out)
    }
}

fn parse_wait_for(wait_for: &str) -> Result<WaitForSpec, String> {
    if let Some(port_str) = wait_for.strip_prefix("port:") {
        let port: u16 = port_str
            .trim()
            .parse()
            .map_err(|_| format!("invalid port in wait_for '{wait_for}'"))?;
        if port == 0 {
            return Err("invalid port 0 in wait_for".to_string());
        }
        return Ok(WaitForSpec::Port(port));
    }
    let matcher = RegexMatcherBuilder::new()
        .multi_line(true)
        .crlf(true)
        .size_limit(2 * 1024 * 1024)
        .dfa_size_limit(2 * 1024 * 1024)
        .build(wait_for)
        .map_err(|e| format!("invalid wait_for regex '{wait_for}': {e}"))?;
    Ok(WaitForSpec::Regex(matcher))
}

fn wait_until_output_or_exit(
    shared: &Arc<(Mutex<SessionOutputState>, Condvar)>,
    wait_cap_ms: u64,
) -> (String, bool, Option<i32>, bool) {
    let (lock, cvar) = &**shared;
    let mut guard = lock_unpoisoned(lock);
    if wait_cap_ms > 0 {
        let deadline = Instant::now() + Duration::from_millis(wait_cap_ms);
        while guard.buf.is_empty() && !guard.is_fully_finished() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (ng, wr) = wait_timeout_unpoisoned(cvar, guard, deadline.duration_since(now));
            guard = ng;
            if wr.timed_out() {
                break;
            }
        }
    }
    // If child already exited while pipe reader is closing, give a short drain grace.
    if guard.exited && !(guard.stdout_eof && guard.stderr_eof) {
        let drain_dl = Instant::now() + Duration::from_millis(EOF_DRAIN_GRACE_MS);
        while !(guard.stdout_eof && guard.stderr_eof) {
            let now = Instant::now();
            if now >= drain_dl {
                break;
            }
            let (ng, wr) = wait_timeout_unpoisoned(cvar, guard, drain_dl.duration_since(now));
            guard = ng;
            if wr.timed_out() {
                break;
            }
        }
    }
    (guard.drain_string(), guard.exited, guard.exit_code, true)
}

fn wait_for_session_condition(
    shared: &Arc<(Mutex<SessionOutputState>, Condvar)>,
    spec: &WaitForSpec,
    cap_ms: u64,
) -> (String, bool, Option<i32>, bool) {
    let deadline = Instant::now() + Duration::from_millis(cap_ms);
    let (lock, cvar) = &**shared;

    match spec {
        WaitForSpec::Port(port) => {
            let addr_v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, *port));
            let addr_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, *port));
            let mut connected = false;
            loop {
                // Check exited state BEFORE probing loopback so a process that died on EADDRINUSE
                // cannot match a pre-existing or external listener.
                {
                    let guard = lock_unpoisoned(lock);
                    if guard.exited {
                        break;
                    }
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let probe_timeout = rem.min(Duration::from_millis(10)).max(Duration::from_millis(1));
                let v4_ok = TcpStream::connect_timeout(&addr_v4, probe_timeout).is_ok();
                let v6_ok = if !v4_ok {
                    let rem_v6 = deadline.saturating_duration_since(Instant::now());
                    let exited = lock_unpoisoned(lock).exited;
                    if exited || rem_v6.is_zero() {
                        false
                    } else {
                        let t6 = rem_v6.min(Duration::from_millis(10)).max(Duration::from_millis(1));
                        TcpStream::connect_timeout(&addr_v6, t6).is_ok()
                    }
                } else {
                    false
                };
                if v4_ok || v6_ok {
                    let guard = lock_unpoisoned(lock);
                    if !guard.exited {
                        connected = true;
                    }
                    break;
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let mut guard = lock_unpoisoned(lock);
                if guard.exited {
                    break;
                }
                let wait_step = rem.min(Duration::from_millis(25));
                let (ng, _) = wait_timeout_unpoisoned(cvar, guard, wait_step);
                guard = ng;
                if guard.exited || Instant::now() >= deadline {
                    break;
                }
            }
            let mut guard = lock_unpoisoned(lock);
            if guard.exited && !(guard.stdout_eof && guard.stderr_eof) {
                let drain_dl = Instant::now() + Duration::from_millis(EOF_DRAIN_GRACE_MS);
                while !(guard.stdout_eof && guard.stderr_eof) {
                    let now = Instant::now();
                    if now >= drain_dl {
                        break;
                    }
                    let (ng, wr) = wait_timeout_unpoisoned(cvar, guard, drain_dl.duration_since(now));
                    guard = ng;
                    if wr.timed_out() {
                        break;
                    }
                }
            }
            (guard.drain_string(), guard.exited, guard.exit_code, connected)
        }
        WaitForSpec::Regex(matcher) => {
            let matched;
            let mut guard = lock_unpoisoned(lock);
            loop {
                let snap = guard.snapshot_string();
                let snap_gen = guard.generation;
                drop(guard);

                let cleaned = output::strip_ansi(&snap);
                if matcher.is_match(cleaned.as_bytes()).unwrap_or(false) {
                    matched = true;
                    guard = lock_unpoisoned(lock);
                    break;
                }

                guard = lock_unpoisoned(lock);
                if guard.generation != snap_gen {
                    continue;
                }
                if guard.is_fully_finished() {
                    matched = false;
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    matched = false;
                    break;
                }
                let wait_step = deadline.saturating_duration_since(now);
                let (ng, _) = wait_timeout_unpoisoned(cvar, guard, wait_step);
                guard = ng;
            }
            (guard.drain_string(), guard.exited, guard.exit_code, matched)
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        let drained: Vec<Session> = {
            let mut guard = lock_unpoisoned(&self.sessions);
            guard.drain().map(|(_, s)| s).collect()
        };
        for sess in drained {
            shutdown_session(sess);
        }
    }
}

fn resolve_session_command(
    cmd: &str,
    cwd: &Path,
    env: &HashMap<OsString, OsString>,
) -> Result<SessionLaunch, String> {
    let normalized = shell::preprocess_command(cmd);
    if let Ok(list) = parser::parse(&normalized) {
        if list.items.len() == 1 && !list.items[0].is_async {
            if let Sequence::Pipeline(p) = &list.items[0].sequence {
                if !p.negated {
                    if let PipelineInner::Command(c) = &p.inner {
                        if c.redirect.is_none() {
                            if let CommandInner::Simple(s) = &c.inner {
                                if s.env_vars.is_empty() && !s.args.is_empty() {
                                    if let Some(parts) = try_literal_args(&s.args) {
                                        let prog = runner_win::resolve_executable(
                                            OsStr::new(&parts[0]),
                                            cwd,
                                            env,
                                        )?;
                                        let args: Vec<OsString> =
                                            parts.into_iter().skip(1).map(OsString::from).collect();
                                        return Ok(SessionLaunch::Direct(prog, args));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(SessionLaunch::CmdRaw(cmd.to_string()))
}

fn try_literal_args(words: &[Word]) -> Option<Vec<String>> {
    let mut out = Vec::with_capacity(words.len());
    for w in words {
        let mut s = String::new();
        for part in w.parts() {
            match part {
                WordPart::Text(t) => {
                    if t.contains('*') || t.contains('?') || t.contains('[') {
                        return None;
                    }
                    s.push_str(t);
                }
                WordPart::Quoted(inner) => {
                    for p in inner {
                        if let WordPart::Text(t) = p {
                            s.push_str(t);
                        } else {
                            return None;
                        }
                    }
                }
                _ => return None,
            }
        }
        out.push(s);
    }
    Some(out)
}

/// Runs a ~1-second latency profiler + Windows 11 Dev Drive & tool check.
pub async fn run_doctor() -> String {
    let total_start = Instant::now();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let exe_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let mut report = String::new();
    report.push_str("fastsh doctor\n");
    report.push_str("=============\n");
    report.push_str(&format!("Binary:   {exe_path}\n"));
    report.push_str(&format!("OS / CPU: Windows · {cpus} logical threads\n"));
    report.push_str(&format!("CWD:      {}\n", cwd.display()));
    report.push_str(&format!("Web search: {}\n", crate::web::search_provider_status()));

    if let Some((root, fs_name, is_refs)) = runner_win::inspect_volume(&cwd) {
        if is_refs {
            report.push_str(&format!(
                "Storage:  {root} ({fs_name} Dev Drive — optimal for fast builds & Defender async scan)\n"
            ));
        } else {
            report.push_str(&format!(
                "Storage:  {root} ({fs_name} — tip: a Windows 11 ReFS Dev Drive or Defender folder exclusion cuts antivirus scan pauses on tiny spawns)\n"
            ));
        }
    }

    // Warmup
    let _ = shell::run_command("echo ok", None, None).await;

    // 1. Built-in latency (5 runs)
    let mut builtin_samples = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let _ = shell::run_command("echo ok", None, None).await;
        builtin_samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    builtin_samples.sort_by(|a, b| a.total_cmp(b));
    let builtin_med = builtin_samples[2];

    // 2. Built-in 12x parallel burst
    let jobs: Vec<BatchJob> = (0..12)
        .map(|_| BatchJob {
            id: None,
            cmd: "ls . | wc -l".to_string(),
            cwd: None,
            timeout_ms: None,
            after: Vec::new(),
            after_any: Vec::new(),
        })
        .collect();
    let burst_out = shell::run_batch(jobs, None).await;

    // 2b. Piped rg self-check & 6x parallel rg (cold vs warm cache)
    let pipe_rg = shell::run_command("echo fastsh_ok | rg fastsh_ok", None, None).await;
    let pipe_ok = pipe_rg
        .map(|o| o.exit_code == 0 && o.stdout.trim() == "fastsh_ok")
        .unwrap_or(false);
    let rg_jobs: Vec<BatchJob> = (0..6)
        .map(|_| BatchJob {
            id: None,
            cmd: "rg -c \"fastsh\" .".to_string(),
            cwd: None,
            timeout_ms: Some(5000),
            after: Vec::new(),
            after_any: Vec::new(),
        })
        .collect();
    let rg_cold = shell::run_batch(rg_jobs.clone(), None).await;
    let rg_warm = shell::run_batch(rg_jobs, None).await;

    // 3. External native spawn latency (5 runs)
    let mut ext_samples = Vec::with_capacity(5);
    for _ in 0..5 {
        let t = Instant::now();
        let _ = shell::run_command("cmd /c exit 0", None, None).await;
        ext_samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    ext_samples.sort_by(|a, b| a.total_cmp(b));
    let ext_med = ext_samples[2];

    // 4. PowerShell 5.1 baseline (1 run)
    let ps_t = Instant::now();
    let ps_res = shell::run_command(
        "powershell -NoProfile -NonInteractive -Command exit 0",
        None,
        Some(5000),
    )
    .await;
    let ps_ms = ps_t.elapsed().as_secs_f64() * 1000.0;
    let ps_note = match ps_res {
        Ok(o) if o.exit_code == 0 => {
            let ratio = ps_ms / builtin_med.max(0.05);
            format!("{ps_ms:.1} ms ({ratio:.0}x slower than fastsh built-in)")
        }
        _ => "unavailable".to_string(),
    };

    let (tc, ec, lb, hits, misses) = workspace_cache::global().stats_summary();
    report.push_str("\nLatency check:\n");
    report.push_str(&format!("  built-in (echo ok, median of 5): {builtin_med:.2} ms\n"));
    report.push_str(&format!(
        "  built-in 12x parallel burst:       {} ms\n",
        burst_out.total_elapsed_ms
    ));
    report.push_str(&format!(
        "  6x parallel rg (cold -> warm):     {} ms -> {} ms\n",
        rg_cold.total_elapsed_ms, rg_warm.total_elapsed_ms
    ));
    report.push_str(&format!(
        "  piped `| rg` self-test:            {}\n",
        if pipe_ok { "PASS" } else { "FAIL" }
    ));
    report.push_str(&format!("  external (cmd /c exit, median 5):  {ext_med:.2} ms\n"));
    report.push_str(&format!("  powershell 5.1 (-NoProfile):       {ps_note}\n"));
    report.push_str(&format!(
        "  workspace cache:                   enabled={} (trees={}, entries={}, lru={}KB, hits={}, misses={})\n",
        workspace_cache::global().is_enabled(),
        tc,
        ec,
        lb / 1024,
        hits,
        misses
    ));

    report.push_str("\nTools on PATH:\n");
    for tool in ["git", "python", "node", "cargo", "rojo"] {
        match which::which(tool) {
            Ok(p) => report.push_str(&format!("  {tool:<7} -> {}\n", p.display())),
            Err(_) => report.push_str(&format!("  {tool:<7} -> not found\n")),
        }
    }

    let total_ms = total_start.elapsed().as_millis();
    report.push_str(&format!("\n[{total_ms}ms · doctor]"));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_start_wait_for_banner_and_kill_work() {
        let mgr = SessionManager::new();
        let out = mgr
            .start_with_root_opts(
                "cmd /c echo BEFORE_TOKEN & ping -n 2 127.0.0.1 >nul",
                None,
                None,
                Some("BEFORE_TOKEN"),
                Some(3000),
            )
            .unwrap();
        assert!(out.contains("BEFORE_TOKEN"));
        assert!(!out.contains("wait_for timed out"));
        let id = out
            .split_whitespace()
            .nth(1)
            .expect("session id")
            .to_string();
        let killed = mgr.kill(&id).unwrap();
        assert!(killed.contains("killed"));
    }

    #[test]
    fn kill_unblocks_full_stdin_pipe_writer_without_deadlock() {
        let mgr = Arc::new(SessionManager::new());
        let out = mgr
            .start_with_root_opts(
                "cmd /c ping -n 4 127.0.0.1 >nul",
                None,
                None,
                None,
                Some(200),
            )
            .unwrap();
        let id = out
            .split_whitespace()
            .nth(1)
            .expect("session id")
            .to_string();

        let mgr_writer = mgr.clone();
        let id_writer = id.clone();
        let writer_handle = thread::spawn(move || {
            let big = "x".repeat(128 * 1024);
            mgr_writer.write(&id_writer, &big)
        });

        thread::sleep(Duration::from_millis(120));
        let t0 = Instant::now();
        let killed = mgr.kill(&id).unwrap();
        assert!(killed.contains("killed"));
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "kill took too long ({:?})",
            t0.elapsed()
        );
        let write_res = writer_handle.join().unwrap();
        assert!(write_res.is_err(), "expected blocked write to fail once killed");
    }

    #[test]
    fn wait_for_port_rejects_preexisting_listener_and_exited_process_never_false_matches() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mgr = SessionManager::new();

        // Pre-existing listener must fail before spawning.
        let err = mgr
            .start_with_root_opts(
                "cmd /c echo should_not_run",
                None,
                None,
                Some(&format!("port:{port}")),
                Some(1000),
            )
            .unwrap_err();
        assert!(
            err.contains("already has an active listener"),
            "unexpected error: {err}"
        );
        drop(listener);

        // Exited process must NOT false-positive match even if a listener appears right after exit,
        // and must return exited promptly without 120ms/iter loopback SYN stalls.
        let t0 = Instant::now();
        let out = mgr
            .start_with_root_opts(
                "cmd /c exit 7",
                None,
                None,
                Some(&format!("port:{port}")),
                Some(2000),
            )
            .unwrap();
        assert!(out.contains("exited 7"), "expected exited 7, got: {out}");
        assert!(
            t0.elapsed() < Duration::from_millis(900),
            "port wait on exited process took too long: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn max_sessions_enforced_auto_reaps_exited_and_list_works() {
        let mgr = SessionManager::with_max_sessions(2);
        assert!(mgr.list().unwrap().contains("0 sessions"));

        let s1 = mgr
            .start_with_root_opts("cmd /c ping -n 5 127.0.0.1 >nul", None, None, None, Some(20))
            .unwrap();
        let id1 = s1.split_whitespace().nth(1).unwrap().to_string();
        let s2 = mgr
            .start_with_root_opts("cmd /c ping -n 5 127.0.0.1 >nul", None, None, None, Some(20))
            .unwrap();
        let id2 = s2.split_whitespace().nth(1).unwrap().to_string();

        let listed = mgr.list().unwrap();
        assert!(listed.contains(&id1) && listed.contains(&id2) && listed.contains("running"));
        assert!(listed.contains("2 sessions"));

        // 3rd live session must fail with MAX_SESSIONS limit.
        let err = mgr
            .start_with_root_opts("cmd /c ping -n 5 127.0.0.1 >nul", None, None, None, Some(20))
            .unwrap_err();
        assert!(err.contains("maximum active sessions"), "got: {err}");

        mgr.kill(&id1).unwrap();
        mgr.kill(&id2).unwrap();

        // Start 2 short-lived sessions that exit quickly, then start a 3rd: auto-reap must free slots!
        let _ = mgr
            .start_with_root_opts("cmd /c exit 0", None, None, None, Some(200))
            .unwrap();
        let _ = mgr
            .start_with_root_opts("cmd /c exit 0", None, None, None, Some(200))
            .unwrap();
        // Wait briefly for watch_threads to record exit.
        let dl = Instant::now() + Duration::from_secs(2);
        while Instant::now() < dl {
            if mgr.list().map(|l| l.contains("exited 0")).unwrap_or(false) {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        let s5 = mgr
            .start_with_root_opts("cmd /c exit 0", None, None, None, Some(200))
            .unwrap();
        assert!(s5.contains("started"));
    }

    #[test]
    fn session_manager_drop_handles_poisoned_mutex_without_panic() {
        let mgr = Arc::new(SessionManager::new());
        let _ = mgr
            .start_with_root_opts("cmd /c ping -n 5 127.0.0.1 >nul", None, None, None, Some(20))
            .unwrap();
        let mgr_poison = mgr.clone();
        let _ = thread::spawn(move || {
            let _guard = mgr_poison.sessions.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(mgr.sessions.is_poisoned());
        // Dropping mgr must terminate child job via lock_unpoisoned without panicking.
        drop(mgr);
    }

    #[test]
    fn session_streams_stdout_and_stderr_and_records_fast_exit_via_managed_child() {
        let mgr = SessionManager::new();
        let mut combined = mgr
            .start_with_root_opts(
                "cmd /c \"echo SESS_OUT & echo SESS_ERR 1>&2 & exit 3\"",
                None,
                None,
                None,
                Some(1500),
            )
            .unwrap();
        let id = combined.split_whitespace().nth(1).unwrap().to_string();
        let dl = Instant::now() + Duration::from_secs(3);
        while !combined.contains("exited 3") && Instant::now() < dl {
            let chunk = mgr.read_opts(&id, Some(500), None, None).unwrap();
            combined.push('\n');
            combined.push_str(&chunk);
        }
        assert!(combined.contains("SESS_OUT"), "missing stdout: {combined:?}");
        assert!(combined.contains("SESS_ERR"), "missing stderr: {combined:?}");
        assert!(combined.contains("exited 3"), "expected exited 3: {combined:?}");
        let listed = mgr.list().unwrap();
        assert!(listed.contains("exited 3"), "list missing exited 3: {listed:?}");
    }

    #[test]
    fn session_interactive_write_and_read_roundtrip() {
        let mgr = SessionManager::new();
        let started = mgr
            .start_with_root_opts("cmd /q", None, None, None, Some(150))
            .unwrap();
        let id = started.split_whitespace().nth(1).unwrap().to_string();

        let echoed = mgr
            .write_opts(
                &id,
                "echo PING_ROUNDTRIP\r\n",
                Some(2000),
                Some("PING_ROUNDTRIP"),
                Some(2000),
            )
            .unwrap();
        assert!(echoed.contains("PING_ROUNDTRIP"), "got: {echoed:?}");
        assert!(!echoed.contains("wait_for timed out"), "got: {echoed:?}");

        let killed = mgr.kill(&id).unwrap();
        assert!(killed.contains("killed"), "got: {killed:?}");
    }
}
