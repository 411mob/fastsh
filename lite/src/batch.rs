use crate::compat::shell::{BatchOutput, RunOutput};
use std::{
    io::{self, Read},
    os::fd::RawFd,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 8 * 1024 * 1024;

#[allow(dead_code)]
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
        Err(e) => return output(String::new(), e.to_string(), 127, start.elapsed(), false),
    };
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let stdout = thread::spawn(move || read_limited(out));
    let stderr = thread::spawn(move || read_limited(err));
    let deadline = start + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                timed_out = true;
                let pgid = child.id() as i32;
                unsafe {
                    libc::kill(-pgid, libc::SIGTERM);
                }
                thread::sleep(Duration::from_millis(100));
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
                let _ = child.wait();
                break None;
            }
        }
    };
    let mut stderr = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
    let stdout = String::from_utf8_lossy(&stdout.join().unwrap_or_default()).into_owned();
    if timed_out {
        stderr.push_str(&format!("[timed out after {}ms]\n", timeout.as_millis()));
    }
    output(
        stdout,
        stderr,
        if timed_out {
            124
        } else {
            status.and_then(|s| s.code()).unwrap_or(1)
        },
        start.elapsed(),
        timed_out,
    )
}
fn read_limited<R: Read>(mut r: R) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 65536];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let take = n.min(LIMIT - kept.len());
                kept.extend_from_slice(&buf[..take]);
            }
        }
    }
    kept
}
fn output(
    stdout: String,
    stderr: String,
    exit_code: i32,
    elapsed: Duration,
    timed_out: bool,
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
        web_raw_bytes: 0,
        web_hits: 0,
        web_cached_hits: 0,
    }
}
#[allow(dead_code)]
pub(crate) async fn run_all(cmds: &[String], dir_fd: RawFd, timeout: Duration) -> BatchOutput {
    let start = Instant::now();
    let tasks = cmds.iter().map(|cmd| {
        let cmd = cmd.clone();
        tokio::task::spawn_blocking(move || run_one(&cmd, dir_fd, timeout))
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
        let dir = std::env::temp_dir().join(format!("fastsh_batch_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn preserves_result_order() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let cmds = vec!["echo a".into(), "echo b".into()];
        let result = run_all(&cmds, fd.as_raw_fd(), Duration::from_secs(2)).await;
        assert_eq!(result.results[0].as_ref().unwrap().stdout.trim(), "a");
        assert_eq!(result.results[1].as_ref().unwrap().stdout.trim(), "b");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runs_concurrently() {
        let dir = temp_dir();
        let fd = File::open(&dir).unwrap();
        let cmds = vec!["sleep 0.3".into(); 3];
        let result = run_all(&cmds, fd.as_raw_fd(), Duration::from_secs(2)).await;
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
}
