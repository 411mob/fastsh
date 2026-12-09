use std::{
    ffi::CString,
    fs::{self, File},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
};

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

fn open_digest_file(root: &Path, path: &Path) -> std::io::Result<File> {
    let canonical_root = fs::canonicalize(root)?;
    let relative = path
        .strip_prefix(&canonical_root)
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::PermissionDenied))?;
    let parts: Vec<_> = relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        })
        .collect::<std::io::Result<_>>()?;
    let (last, parents) = parts
        .split_last()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let root_name = CString::new(canonical_root.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: the path is NUL terminated and open returns a newly owned descriptor.
    let root_fd = unsafe {
        libc::open(
            root_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: root_fd was returned by open and is uniquely owned here.
    let mut current = unsafe { OwnedFd::from_raw_fd(root_fd) };
    for name in parents {
        let name = CString::new(name.as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        // SAFETY: current is open and name is NUL terminated.
        let fd = unsafe {
            libc::openat(
                current.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: fd was returned by openat and is uniquely owned here.
        current = unsafe { OwnedFd::from_raw_fd(fd) };
    }
    let last = CString::new(last.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: current is open and last is NUL terminated.
    let fd = unsafe {
        libc::openat(
            current.as_raw_fd(),
            last.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd was returned by openat and is uniquely owned here.
    Ok(unsafe { File::from(OwnedFd::from_raw_fd(fd)) })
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

use crate::{output, web};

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

    #[tool(description = "Digest a local text file")]
    async fn digest(
        &self,
        Parameters(a): Parameters<DigestArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let p = PathBuf::from(&a.path);
        let p = if p.is_absolute() {
            p
        } else {
            self.root.join(p)
        };
        let p = match crate::compat::shell::check_path_within_root(
            &self.root,
            &p,
            crate::compat::shell::PathAccess::Read,
        ) {
            Ok(p) => p,
            Err(e) => return Ok(user_error(e)),
        };
        let file = match open_digest_file(&self.root, &p) {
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
