use std::{
    ffi::CString,
    fs::File,
    io::Read,
    os::fd::AsRawFd,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
    time::Duration,
};

fn dup_cloexec(fd: &OwnedFd) -> std::io::Result<OwnedFd> {
    let raw_fd = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fcntl returned a new descriptor owned by this function.
    Ok(unsafe { OwnedFd::from_raw_fd(raw_fd) })
}

pub(crate) fn open_root_dir(p: &Path) -> std::io::Result<OwnedFd> {
    let name = CString::new(p.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: name is NUL terminated and open returns a newly owned descriptor.
    let fd = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd was returned by open and is uniquely owned here.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

const DIGEST_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

fn open_digest_file(root_fd: &OwnedFd, rel: &Path) -> std::io::Result<File> {
    let components: Vec<_> = rel.components().collect();
    let mut stack: Vec<OwnedFd> = Vec::new();
    for (index, component) in components.iter().enumerate() {
        let last = index + 1 == components.len();
        match component {
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
            }
            Component::Normal(name) => {
                let name = CString::new(name.as_bytes())
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
                let dir_fd = stack.last().unwrap_or(root_fd);
                let flags = libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | if last {
                        libc::O_NONBLOCK
                    } else {
                        libc::O_DIRECTORY
                    };
                // SAFETY: dir_fd is valid and name is NUL terminated.
                let fd = unsafe { libc::openat(dir_fd.as_raw_fd(), name.as_ptr(), flags) };
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // SAFETY: fd was returned by openat and is uniquely owned here.
                let owned = unsafe { OwnedFd::from_raw_fd(fd) };
                if last {
                    return Ok(File::from(owned));
                }
                stack.push(owned);
            }
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::InvalidInput))
}

fn open_dir_at(root_fd: &OwnedFd, rel: &Path) -> std::io::Result<OwnedFd> {
    if rel.as_os_str().is_empty() {
        return dup_cloexec(root_fd);
    }
    let mut stack: Vec<OwnedFd> = Vec::new();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            }
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
            }
            Component::Normal(name) => {
                let name = CString::new(name.as_bytes())
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
                let fd = unsafe {
                    libc::openat(
                        stack.last().unwrap_or(root_fd).as_raw_fd(),
                        name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                stack.push(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
    }
    stack.pop().map(Ok).unwrap_or_else(|| dup_cloexec(root_fd))
}

fn read_digest_file(mut file: File) -> Result<Vec<u8>, String> {
    if !file
        .metadata()
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
    {
        return Err("invalid file".into());
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(DIGEST_MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > DIGEST_MAX_FILE_BYTES {
        return Err("file exceeds 8 MiB limit".into());
    }
    Ok(bytes)
}

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars::JsonSchema,
    tool, tool_router, ErrorData,
};
use serde::Deserialize;

use crate::{batch, compat::shell::BatchJob, output, web};

fn user_error(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

#[derive(Deserialize, JsonSchema)]
pub struct FetchArgs {
    url: String,
    query: Option<String>,
    section: Option<String>,
    find: Option<String>,
    lines: Option<String>,
    fresh: Option<bool>,
    max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RunBatchArgs {
    cmds: Vec<String>,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    max_output_bytes: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DigestArgs {
    path: String,
    find: Option<String>,
    lines: Option<String>,
    max_chars: Option<usize>,
}

pub fn parse_lines(s: &str) -> Result<(usize, usize), String> {
    let (a, b) = s.split_once('-').ok_or("expected A-B")?;
    let a = a.parse::<usize>().map_err(|_| "invalid line")?;
    let b = b.parse::<usize>().map_err(|_| "invalid line")?;
    if a == 0 || b < a {
        return Err("invalid range".into());
    }
    Ok((a, b))
}

#[tool_router(vis = "pub(crate)")]
impl super::Lite {
    #[tool(description = "Fetch a web page")]
    async fn fetch(
        &self,
        Parameters(a): Parameters<FetchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let lines = match a.lines.as_deref().map(parse_lines).transpose() {
            Ok(v) => v,
            Err(e) => return Ok(user_error(e)),
        };
        let r = web::fetch_url_with_root(
            web::FetchOptions {
                url: a.url,
                raw: false,
                fresh: a.fresh.unwrap_or(false),
                keep_links: false,
                max_chars: a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
                lines,
                find: a.find,
                section: a.section,
                query: a.query,
                timeout_ms: None,
                out_file: None,
            },
            None,
        )
        .await;
        let s = output::cap_mcp_output(
            format!("{}{}", r.stdout, r.stderr),
            output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES),
        );
        if r.exit_code != 0 {
            return Ok(user_error(s));
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(s)]))
    }

    #[tool(description = "Run shell commands in parallel")]
    async fn run_batch(
        &self,
        Parameters(a): Parameters<RunBatchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        if a.cmds.is_empty()
            || a.cmds.iter().any(|c| c.trim().is_empty())
            || a.timeout_ms == Some(0)
            || a.max_output_bytes == Some(0)
        {
            return Ok(user_error("invalid batch arguments"));
        }
        let configured =
            output::configured_max_output_bytes(output::DEFAULT_BATCH_MAX_OUTPUT_BYTES);
        let configured = if configured == 0 {
            output::DEFAULT_BATCH_MAX_OUTPUT_BYTES
        } else {
            configured
        };
        let budget = a
            .max_output_bytes
            .unwrap_or(output::DEFAULT_BATCH_MAX_OUTPUT_BYTES)
            .min(configured)
            .min(output::DEFAULT_BATCH_MAX_OUTPUT_BYTES);
        let minimum = 256usize.max(std::env::temp_dir().to_string_lossy().len() + 192);
        if budget < minimum {
            return Ok(user_error("invalid batch output budget"));
        }
        let path = a.cwd.as_deref().map(PathBuf::from).unwrap_or_default();
        let rel = if path.is_absolute() {
            path.strip_prefix(&self.root)
                .or_else(|_| path.strip_prefix(&self.raw_root))
        } else {
            Ok(path.as_path())
        };
        let rel = match rel {
            Ok(p) => p,
            Err(_) => return Ok(user_error("[blocked by --root: path escapes allowed root]")),
        };
        let dir = match open_dir_at(&self.root_fd, rel) {
            Ok(d) => d,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        let batch = batch::run_all(
            &a.cmds,
            dir,
            Duration::from_millis(a.timeout_ms.unwrap_or(30_000)),
        )
        .await;
        let jobs: Vec<_> = a
            .cmds
            .iter()
            .map(|cmd| BatchJob {
                id: None,
                cmd: cmd.clone(),
            })
            .collect();
        let text = output::cap_mcp_output(
            output::format_budgeted_batch_measured(&batch, &jobs, budget, false).text,
            budget,
        );
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    #[tool(description = "Digest a local text file")]
    async fn digest(
        &self,
        Parameters(a): Parameters<DigestArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let path = PathBuf::from(&a.path);
        let rel = if path.is_absolute() {
            path.strip_prefix(&self.root)
                .or_else(|_| path.strip_prefix(&self.raw_root))
        } else {
            Ok(path.as_path())
        };
        let rel = match rel {
            Ok(rel) => rel,
            Err(_) => return Ok(user_error("[blocked by --root: path escapes allowed root]")),
        };
        let file = match open_digest_file(&self.root_fd, rel) {
            Ok(file) => file,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        let bytes = match read_digest_file(file) {
            Ok(bytes) => bytes,
            Err(error) => return Ok(user_error(error)),
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let lines = match a.lines.as_deref().map(parse_lines).transpose() {
            Ok(v) => v,
            Err(e) => return Ok(user_error(e)),
        };
        let s = web::digest_local_text(
            text,
            &a.path,
            a.find,
            lines,
            a.max_chars.unwrap_or(web::DEFAULT_FETCH_MAX_CHARS),
        );
        let s = match s {
            Ok(s) => s,
            Err(e) => return Ok(user_error(e.to_string())),
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(
            output::cap_mcp_output(
                s,
                output::configured_max_output_bytes(output::DEFAULT_RUN_MAX_OUTPUT_BYTES),
            ),
        )]))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lines() {
        assert_eq!(super::parse_lines("12-40").unwrap(), (12, 40));
        assert!(super::parse_lines("0-2").is_err());
    }

    #[test]
    fn open_dir_at_root_results_are_cloexec() {
        use std::os::fd::AsRawFd;
        let root = temp_root();
        std::fs::create_dir(root.join("sub")).unwrap();
        let fd = super::open_root_dir(&root).unwrap();
        for path in ["", ".", "sub/.."] {
            let opened = super::open_dir_at(&fd, std::path::Path::new(path)).unwrap();
            let flags = unsafe { libc::fcntl(opened.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0, "{path}");
            assert_ne!(flags & libc::FD_CLOEXEC, 0, "{path}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    use std::{
        os::fd::OwnedFd,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fn temp_root() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "fastsh_fd_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn read_at(fd: &OwnedFd, path: &str) -> Result<Vec<u8>, String> {
        super::open_digest_file(fd, std::path::Path::new(path))
            .map_err(|e| e.to_string())
            .and_then(super::read_digest_file)
    }
    #[test]
    fn digest_root_fd_survives_root_rename() {
        let base = temp_root();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("doc.md"), b"original").unwrap();
        let fd = super::open_root_dir(&root).unwrap();
        std::fs::rename(&root, base.join("root_old")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("doc.md"), b"replacement").unwrap();
        assert_eq!(read_at(&fd, "doc.md").unwrap(), b"original");
        let _ = std::fs::remove_dir_all(base);
    }
    #[test]
    fn digest_fifo_open_does_not_block() {
        let root = temp_root();
        let fd = std::sync::Arc::new(super::open_root_dir(&root).unwrap());
        let fifo = std::ffi::CString::new(root.join("f").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = read_at(&fd, "f");
            let _ = tx.send(result);
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .is_err());
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn digest_parent_walk_only_through_directories() {
        let root = temp_root();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("regular"), b"file").unwrap();
        std::fs::write(root.join("doc.md"), b"doc").unwrap();
        std::os::unix::fs::symlink("sub", root.join("link")).unwrap();
        let fd = super::open_root_dir(&root).unwrap();
        assert_eq!(read_at(&fd, "sub/../doc.md").unwrap(), b"doc");
        for path in [
            "regular/../doc.md",
            "link/../doc.md",
            "missing/../doc.md",
            "../outside",
        ] {
            assert!(read_at(&fd, path).is_err(), "{path}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn digest_rejects_file_over_8_mib() {
        let path = std::env::temp_dir().join(format!("fastsh_digest_{}.bin", std::process::id()));
        std::fs::write(&path, vec![0; super::DIGEST_MAX_FILE_BYTES as usize + 1]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        assert_eq!(
            super::read_digest_file(file).unwrap_err(),
            "file exceeds 8 MiB limit"
        );
        let _ = std::fs::remove_file(path);
    }
}
