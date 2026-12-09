use crate::compat::shell::{BatchOutput, RunOutput, StreamSpill};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::fd::{AsRawFd, OwnedFd, RawFd},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const MEMORY_LIMIT: usize = 512 * 1024;
const PREVIEW_EDGE: usize = 64 * 1024;
const OMIT: &str = "\n… output omitted …\n";
static BATCH_SEMAPHORE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static STREAM_SPILL_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn run_one(cmd: &str, dir_fd: RawFd, timeout: Duration) -> RunOutput {
    let start = Instant::now();
    let mut c = Command::new("/bin/zsh");
    c.arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        c.pre_exec(move || {
            if libc::fchdir(dir_fd) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = match c.spawn() {
        Ok(child) => child,
        Err(e) => {
            let mut result = output(
                String::new(),
                e.to_string(),
                127,
                start.elapsed(),
                false,
                None,
                None,
            );
            result.capture_error = None;
            return result;
        }
    };
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let out_done = Arc::new(AtomicBool::new(false));
    let err_done = Arc::new(AtomicBool::new(false));
    let out_flag = out_done.clone();
    let err_flag = err_done.clone();
    let stdout = thread::spawn(move || {
        let v = capture(out);
        out_flag.store(true, Ordering::Release);
        v
    });
    let timed_out_for_reader = Arc::new(AtomicBool::new(false));
    let timeout_flag = timed_out_for_reader.clone();
    let stderr = thread::spawn(move || {
        let v = capture(err);
        err_flag.store(true, Ordering::Release);
        v
    });
    let deadline = start + timeout;
    let mut timed_out = false;
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait().ok().flatten();
        }
        if status.is_some() && out_done.load(Ordering::Acquire) && err_done.load(Ordering::Acquire)
        {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            timed_out_for_reader.store(true, Ordering::Release);
            let pgid = child.id() as i32;
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            let grace = Instant::now() + Duration::from_millis(100);
            while Instant::now() < grace
                && !(out_done.load(Ordering::Acquire) && err_done.load(Ordering::Acquire))
            {
                thread::sleep(
                    Duration::from_millis(5).min(grace.saturating_duration_since(Instant::now())),
                );
            }
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
            if status.is_none() {
                let _ = child.wait();
            }
            break;
        }
        thread::sleep(Duration::from_millis(10).min(deadline.saturating_duration_since(now)));
    }
    let stderr = stderr
        .join()
        .unwrap_or_else(|_| Err("stderr reader panicked".into()));
    let stdout = stdout
        .join()
        .unwrap_or_else(|_| Err("stdout reader panicked".into()));
    let (stdout, stdout_spill, mut capture_error) = match stdout {
        Ok(c) => c.finish("stdout"),
        Err(e) => (e.clone(), None, Some(format!("stdout capture failed: {e}"))),
    };
    let stderr = match stderr {
        Ok(mut c) => {
            if timeout_flag.load(Ordering::Acquire) {
                c.consume(format!("[timed out after {}ms]\n", timeout.as_millis()).as_bytes());
            }
            c.finish("stderr")
        }
        Err(e) => (e.clone(), None, Some(format!("stderr capture failed: {e}"))),
    };
    let (stderr, stderr_spill, stderr_error) = stderr;
    if capture_error.is_none() {
        capture_error = stderr_error;
    }
    let mut result = output(
        stdout,
        stderr,
        if timed_out {
            124
        } else {
            status.and_then(|s| s.code()).unwrap_or(1)
        },
        start.elapsed(),
        timed_out,
        stdout_spill,
        stderr_spill,
    );
    result.capture_error = capture_error;
    result
}
struct Capture {
    head: Vec<u8>,
    tail: Vec<u8>,
    total_bytes: u64,
    newline_count: u64,
    last: Option<u8>,
    file: Option<File>,
    spill: Option<StreamSpill>,
    error: Option<String>,
}
impl Capture {
    fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: Vec::new(),
            total_bytes: 0,
            newline_count: 0,
            last: None,
            file: None,
            spill: None,
            error: None,
        }
    }
    fn consume(&mut self, bytes: &[u8]) {
        self.total_bytes += bytes.len() as u64;
        self.newline_count += bytes.iter().filter(|&&b| b == b'\n').count() as u64;
        self.last = bytes.last().copied().or(self.last);
        if self.error.is_some() {
            self.extend_tail(bytes);
            return;
        }
        if let Some(file) = self.file.as_mut() {
            let write_result = file.write_all(bytes);
            self.extend_tail(bytes);
            if let Err(e) = write_result {
                self.fail(format!("stream spill write failed: {e}"));
            }
        } else {
            self.head.extend_from_slice(bytes);
            if self.head.len() > MEMORY_LIMIT {
                match create_spill(&self.head) {
                    Ok((f, s)) => {
                        self.tail
                            .extend_from_slice(&self.head[self.head.len() - PREVIEW_EDGE..]);
                        self.head.truncate(PREVIEW_EDGE);
                        self.file = Some(f);
                        self.spill = Some(s);
                    }
                    Err(e) => {
                        self.fail(format!("stream spill create failed: {e}"));
                    }
                }
            }
        }
    }
    fn extend_tail(&mut self, bytes: &[u8]) {
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > PREVIEW_EDGE {
            self.tail.drain(..self.tail.len() - PREVIEW_EDGE);
        }
    }
    fn fail(&mut self, error: String) {
        self.error.get_or_insert(error);
        self.file.take();
        self.spill.take();
        if self.tail.len() > PREVIEW_EDGE {
            self.tail.drain(..self.tail.len() - PREVIEW_EDGE);
        }
    }
    fn finish(mut self, stream: &str) -> (String, Option<StreamSpill>, Option<String>) {
        if let Some(file) = self.file.as_mut() {
            if let Err(e) = file.flush() {
                self.fail(format!("stream spill flush failed: {e}"));
            }
        }
        let spill = self.spill.as_mut();
        if let Some(s) = spill {
            s.total_bytes = self.total_bytes;
            s.newline_count = self.newline_count;
            s.ends_in_newline = self.last == Some(b'\n');
        }
        let bytes = if self.total_bytes > self.head.len() as u64 {
            let mut p = self.head;
            p.extend_from_slice(OMIT.as_bytes());
            p.extend_from_slice(&self.tail);
            p
        } else {
            self.head
        };
        let mut preview = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(e) = &self.error {
            preview.push_str(&format!("\n[{e}]"));
        }
        (
            preview,
            self.spill,
            self.error.map(|e| format!("{stream}: {e}")),
        )
    }
}
fn capture<R: Read>(mut r: R) -> Result<Capture, String> {
    let mut buf = [0u8; 65536];
    let mut capture = Capture::new();
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => capture.consume(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                capture.fail(format!("stream read failed: {e}"));
                break;
            }
        }
    }
    Ok(capture)
}
fn create_spill(initial: &[u8]) -> io::Result<(File, StreamSpill)> {
    use std::os::unix::fs::OpenOptionsExt;
    for _ in 0..32 {
        let seq = STREAM_SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("fastsh-stream-{}-{seq}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut f) => {
                if let Err(e) = f.write_all(initial) {
                    drop(f);
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
                return Ok((
                    f,
                    StreamSpill {
                        path,
                        total_bytes: 0,
                        newline_count: 0,
                        ends_in_newline: false,
                    },
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique spill file",
    ))
}
fn output(
    stdout: String,
    stderr: String,
    exit_code: i32,
    elapsed: Duration,
    timed_out: bool,
    stdout_spill: Option<StreamSpill>,
    stderr_spill: Option<StreamSpill>,
) -> RunOutput {
    RunOutput {
        stdout,
        stderr,
        exit_code,
        elapsed_ms: elapsed.as_millis(),
        elapsed_us: elapsed.as_micros(),
        used_builtin: false,
        used_external: true,
        reaped_helpers: 0,
        timed_out,
        web_tag: None,
        hint: None,
        source_ref: None,
        stdout_spill,
        stderr_spill,
        capture_error: None,
    }
}
pub(crate) async fn run_all(cmds: &[String], dir_fd: OwnedFd, timeout: Duration) -> BatchOutput {
    let start = Instant::now();
    let dir_fd = Arc::new(dir_fd);
    let tasks = cmds.iter().map(|cmd| {
        let cmd = cmd.clone();
        let dir_fd = dir_fd.clone();
        async move {
            let permit = BATCH_SEMAPHORE
                .acquire()
                .await
                .expect("batch semaphore closed");
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                run_one(&cmd, dir_fd.as_raw_fd(), timeout)
            })
            .await
        }
    });
    let results = futures::future::join_all(tasks)
        .await
        .into_iter()
        .map(|r| r.map_err(|e| e.to_string()))
        .collect();
    BatchOutput {
        results,
        total_elapsed_ms: start.elapsed().as_millis(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, os::fd::AsRawFd};

    fn temp_dir() -> std::path::PathBuf {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("fastsh_batch_{}_{}", std::process::id(), sequence));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn preserves_result_order() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let cmds = vec!["echo a".into(), "echo b".into()];
        let result = run_all(&cmds, fd.into(), Duration::from_secs(2)).await;
        assert_eq!(result.results[0].as_ref().unwrap().stdout.trim(), "a");
        assert_eq!(result.results[1].as_ref().unwrap().stdout.trim(), "b");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runs_concurrently() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let cmds = vec!["sleep 0.3".into(); 3];
        let result = run_all(&cmds, fd.into(), Duration::from_secs(2)).await;
        assert!(
            result.total_elapsed_ms < 800,
            "{}ms",
            result.total_elapsed_ms
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enforces_timeout() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let result = run_one("sleep 5", fd.as_raw_fd(), Duration::from_millis(300));
        assert!(result.timed_out);
        assert!(result.elapsed_ms < 2000, "{}ms", result.elapsed_ms);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn times_out_when_child_holds_pipes_after_parent_exits() {
        let dir = std::env::temp_dir().join(format!(
            "fastsh_batch_timeout_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fd = File::open(&dir).unwrap();
        let start = Instant::now();
        let result = run_one(
            "sleep 2 & echo $! > child.pid; exit 0",
            fd.as_raw_fd(),
            Duration::from_millis(150),
        );
        let elapsed = start.elapsed();
        assert!(result.timed_out);
        assert_eq!(result.exit_code, 124);
        assert!(result.stderr.contains("timed out"));
        assert!(
            elapsed >= Duration::from_millis(150) && elapsed < Duration::from_secs(2),
            "{elapsed:?}"
        );
        let pid: i32 = std::fs::read_to_string(dir.join("child.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn changes_working_directory() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let result = run_one("pwd", fd.as_raw_fd(), Duration::from_secs(2));
        assert_eq!(
            result.stdout.trim(),
            dir.canonicalize().unwrap().to_str().unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn six_parallel_jobs_spill_both_streams_without_collisions() {
        use std::sync::Barrier;
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let barrier = Arc::new(Barrier::new(6));
        let mut workers = Vec::new();
        for i in 0..6 {
            let barrier = barrier.clone();
            let fd = fd.try_clone().unwrap();
            workers.push(thread::spawn(move || {
                let start_out = format!("OUT_FIRST_{i}"); let end_out = format!("OUT_LAST_{i}");
                let start_err = format!("ERR_FIRST_{i}"); let end_err = format!("ERR_LAST_{i}");
                let cmd = format!("(printf '{start_out}'; yes x | head -c 1048576; printf '{end_out}') & (printf '{start_err}'; yes y | head -c 1048576; printf '{end_err}') >&2; wait");
                barrier.wait();
                let r = run_one(&cmd, fd.as_raw_fd(), Duration::from_secs(15));
                assert_eq!(r.exit_code, 0, "job {i}: {}", r.stderr);
                assert!(r.capture_error.is_none(), "{:?}", r.capture_error);
                (i, r)
            }));
        }
        let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        let batch = BatchOutput {
            results: results.into_iter().map(|(_, r)| Ok(r)).collect(),
            total_elapsed_ms: 0,
        };
        let known_paths: Vec<_> = batch
            .results
            .iter()
            .flat_map(|r| {
                let run = r.as_ref().unwrap();
                [
                    run.stdout_spill.as_ref().unwrap().path().to_path_buf(),
                    run.stderr_spill.as_ref().unwrap().path().to_path_buf(),
                ]
            })
            .collect();
        let jobs: Vec<_> = (0..6)
            .map(|i| crate::compat::shell::BatchJob {
                id: None,
                cmd: format!("job{i}"),
            })
            .collect();
        let formatted = crate::output::format_budgeted_batch(&batch, &jobs, 8_800, false);
        let saved = formatted
            .split_once("full batch saved to: ")
            .expect("saved batch footer")
            .1
            .split(']')
            .next()
            .unwrap();
        let saved = std::path::PathBuf::from(saved.trim());
        assert!(saved.exists());
        assert_eq!(known_paths.len(), 12);
        assert!(known_paths.iter().all(|p| p.exists()));
        let distinct: std::collections::HashSet<_> = known_paths.iter().collect();
        assert_eq!(distinct.len(), 12);
        for result in &batch.results {
            let run = result.as_ref().unwrap();
            assert!(run.stdout_spill.as_ref().unwrap().total_bytes > MEMORY_LIMIT as u64);
            assert!(run.stderr_spill.as_ref().unwrap().total_bytes > MEMORY_LIMIT as u64);
        }
        let text = std::fs::read_to_string(&saved).unwrap();
        assert!(!text.contains("stream spill create failed"));
        for i in 0..6 {
            for marker in [
                format!("OUT_FIRST_{i}"),
                format!("OUT_LAST_{i}"),
                format!("ERR_FIRST_{i}"),
                format!("ERR_LAST_{i}"),
            ] {
                assert_eq!(text.matches(&marker).count(), 1, "{marker}");
            }
        }
        std::fs::remove_file(&saved).unwrap();
        drop(batch);
        for path in &known_paths {
            assert!(!path.exists(), "{}", path.display());
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
