// Derived from fastsh (https://github.com/QwinkleTee/fastsh), MIT License. Source: src/shell/mod.rs

// Derived from fastsh (https://github.com/QwinkleTee/fastsh), MIT License. Source: src/shell/mod.rs
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct SourceRef {
    pub url: String,
    pub cache_path: Option<PathBuf>,
    pub kind: String,
    pub query: Option<String>,
    pub keep_links: bool,
    pub filtered: bool,
}
#[derive(Debug, Clone)]
pub struct RunOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub elapsed_ms: u128,
    pub elapsed_us: u128,
    pub used_builtin: bool,
    pub used_external: bool,
    pub reaped_helpers: usize,
    pub timed_out: bool,
    pub web_tag: Option<String>,
    pub hint: Option<String>,
    pub source_ref: Option<SourceRef>,
    pub web_raw_bytes: usize,
    pub web_hits: usize,
    pub web_cached_hits: usize,
}
impl RunOutput {
    pub fn timing_footer(&self) -> String {
        let t = if self.web_tag.is_some() && self.elapsed_us < 1000 {
            format!("{:.1}ms", self.elapsed_us as f64 / 1000.0)
        } else {
            format!("{}ms", self.elapsed_ms)
        };
        let l = match (&self.web_tag, self.used_builtin, self.used_external) {
            (Some(tag), _, false) => tag.clone(),
            (_, _, false) => "built-in".into(),
            (_, false, true) => "external".into(),
            (_, true, true) => "mixed".into(),
        };
        let mut p = vec![t, l];
        if self.reaped_helpers == 1 {
            p.push("closed 1 background helper".into())
        } else if self.reaped_helpers > 1 {
            p.push(format!("closed {} background helpers", self.reaped_helpers))
        }
        if let Some(h) = &self.hint {
            if !h.is_empty() {
                p.push(h.clone())
            }
        }
        if self.timed_out {
            p.push("timed out".into())
        } else if self.exit_code != 0 {
            p.push(format!("exit {}", self.exit_code))
        }
        format!("[{}]", p.join(" · "))
    }
    pub fn format_output(&self) -> String {
        let mut o = String::new();
        if !self.stdout.is_empty() {
            o.push_str(&self.stdout);
            if !o.ends_with('\n') {
                o.push('\n')
            }
        }
        if !self.stderr.is_empty() {
            if !o.is_empty() {
                o.push_str("[stderr]\n")
            }
            o.push_str(&self.stderr);
            if !o.ends_with('\n') {
                o.push('\n')
            }
        }
        o.push_str(&self.timing_footer());
        o
    }
}
#[derive(Debug, Clone)]
pub struct BatchJob {
    pub id: Option<String>,
    pub cmd: String,
    pub cwd: Option<String>,
    pub timeout_ms: Option<u64>,
    pub after: Vec<String>,
    pub after_any: Vec<String>,
}
#[derive(Debug, Clone)]
pub struct BatchOutput {
    pub results: Vec<Result<RunOutput, String>>,
    pub total_elapsed_ms: u128,
}
impl BatchOutput {
    pub fn format_output(&self, cmds: &[BatchJob]) -> String {
        let (mut o, mut b, mut x, mut e) = (String::new(), 0usize, 0usize, 0usize);
        for (i, (j, r)) in cmds.iter().zip(self.results.iter()).enumerate() {
            if i > 0 {
                o.push_str("\n\n")
            }
            o.push_str(&format!("=== [{}] {} ===\n", i + 1, j.cmd));
            match r {
                Ok(run) => {
                    if run.used_external {
                        x += 1
                    } else {
                        b += 1
                    }
                    if run.exit_code != 0 || run.timed_out {
                        e += 1
                    }
                    o.push_str(&run.format_output())
                }
                Err(err) => {
                    e += 1;
                    o.push_str(&format!("error: {err}\n[0ms · error]"))
                }
            }
        }
        let mut p = vec![
            format!("{}ms", self.total_elapsed_ms),
            format!("{} jobs", self.results.len()),
        ];
        if x == 0 {
            p.push(format!("{b} built-in"))
        } else if b == 0 {
            p.push(format!("{x} external"))
        } else {
            p.push(format!("{b} built-in, {x} external"))
        }
        if e > 0 {
            p.push(format!("{e} failed"))
        }
        o.push_str(&format!("\n\n[{}]", p.join(" · ")));
        o
    }
}

// Derived from fastsh (https://github.com/QwinkleTee/fastsh), MIT License. Source: src/shell/fence.rs
use std::fs;
use std::io;
use std::path::{Component, Path};

fn blocked_root_err() -> String {
    "[blocked by --root: path escapes allowed root]".to_string()
}
fn normalize_lexical_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
            Component::Prefix(_) => {}
        }
    }
    out
}
/// Canonicalizes an existing path.
pub fn canonicalize_clean(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathAccess {
    Read,
    Write,
}

/// Ensures `candidate` (existing or not yet created) stays inside canonical `root`.
pub fn check_path_within_root(
    root: &Path,
    candidate: &Path,
    access: PathAccess,
) -> Result<PathBuf, String> {
    let clean_root = canonicalize_clean(root).map_err(|_| blocked_root_err())?;
    let abs = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| blocked_root_err())?
            .join(candidate)
    };
    if access == PathAccess::Read {
        let mut cur = PathBuf::new();
        let mut verified_depth = 0usize;
        for component in abs.components() {
            match component {
                Component::RootDir => {
                    cur.push(component.as_os_str());
                    verified_depth = 0;
                }
                Component::CurDir => {}
                Component::Normal(segment) => {
                    cur.push(segment);
                    verified_depth += 1;
                }
                Component::ParentDir => {
                    if verified_depth == 0 {
                        return Err(blocked_root_err());
                    }
                    let meta = fs::symlink_metadata(&cur).map_err(|_| blocked_root_err())?;
                    if !meta.is_dir() || meta.file_type().is_symlink() {
                        return Err(blocked_root_err());
                    }
                    cur.pop();
                    verified_depth -= 1;
                }
                Component::Prefix(_) => return Err(blocked_root_err()),
            }
        }
        let canonical = fs::canonicalize(&cur).map_err(|_| blocked_root_err())?;
        return if canonical.starts_with(&clean_root) {
            Ok(canonical)
        } else {
            Err(blocked_root_err())
        };
    }
    let mut cur = PathBuf::new();
    for (idx, comp) in abs.components().enumerate() {
        let is_last = idx + 1 == abs.components().count();
        match comp {
            Component::RootDir => cur.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !cur.pop() {
                    return Err(blocked_root_err());
                }
            }
            Component::Normal(seg) => {
                cur.push(seg);
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        let is_sym = meta.file_type().is_symlink();
                        if !is_last && !meta.is_dir() && !is_sym {
                            return Err(blocked_root_err());
                        }
                        cur = canonicalize_clean(&cur).map_err(|_| blocked_root_err())?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(blocked_root_err()),
                }
            }
            Component::Prefix(_) => return Err(blocked_root_err()),
        }
    }
    let final_clean = normalize_lexical_components(&cur);
    if final_clean.starts_with(&clean_root) {
        Ok(final_clean)
    } else {
        Err(blocked_root_err())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
    fn temp() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "fastsh_lite_fence_{}_{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn parent_escape_is_rejected() {
        let b = temp();
        let root = b.join("root");
        fs::create_dir(&root).unwrap();
        assert!(
            check_path_within_root(&root, &root.join("../outside"), PathAccess::Write).is_err()
        );
        let _ = fs::remove_dir_all(b);
    }
    #[test]
    fn symlink_outside_is_rejected() {
        let b = temp();
        let root = b.join("root");
        let outside = b.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(check_path_within_root(&root, &root.join("link/file"), PathAccess::Write).is_err());
        let _ = fs::remove_dir_all(b);
    }
    #[test]
    fn inside_file_is_allowed() {
        let b = temp();
        let root = b.join("root");
        fs::create_dir_all(&root).unwrap();
        let f = root.join("file");
        fs::write(&f, b"x").unwrap();
        assert_eq!(
            check_path_within_root(&root, &f, PathAccess::Write).unwrap(),
            f.canonicalize().unwrap()
        );
        let _ = fs::remove_dir_all(b);
    }
    #[test]
    fn rejects_parent_traversal_after_regular_file() {
        let b = temp();
        let root = b.join("root");
        fs::create_dir_all(root.join("intended")).unwrap();
        fs::write(root.join("regular"), b"file").unwrap();
        assert!(check_path_within_root(
            &root,
            &root.join("regular/../intended/x"),
            PathAccess::Write
        )
        .is_err());
        let _ = fs::remove_dir_all(b);
    }

    #[test]
    fn read_allows_parent_only_after_real_directory() {
        let b = temp();
        let root = b.join("root");
        fs::create_dir_all(root.join("sub/nested")).unwrap();
        fs::write(root.join("regular"), b"file").unwrap();
        fs::write(root.join("doc.md"), b"doc").unwrap();
        std::os::unix::fs::symlink("sub", root.join("link")).unwrap();
        assert!(check_path_within_root(
            &root,
            &root.join("sub/nested/../../doc.md"),
            PathAccess::Read
        )
        .is_ok());
        for path in [
            "regular/../doc.md",
            "link/../doc.md",
            "missing/../doc.md",
            "../outside",
        ] {
            assert!(
                check_path_within_root(&root, &root.join(path), PathAccess::Read).is_err(),
                "{path}"
            );
        }
        let _ = fs::remove_dir_all(b);
    }

    #[test]
    fn read_rejects_unresolved_components_before_parent_traversal() {
        let b = temp();
        let root = b.join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("doc.md"), b"doc").unwrap();
        fs::write(root.join("regular"), b"file").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("regular", root.join("link")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file("regular", root.join("link")).unwrap();
        assert!(
            check_path_within_root(&root, &root.join("link/../doc.md"), PathAccess::Read).is_err()
        );
        assert!(
            check_path_within_root(&root, &root.join("missing/../doc.md"), PathAccess::Read)
                .is_err()
        );
        assert!(check_path_within_root(&root, &root.join("doc.md"), PathAccess::Read).is_ok());
        let _ = fs::remove_dir_all(b);
    }
}
