// Derived from fastsh (https://github.com/QwinkleTee/fastsh), MIT License. Source: src/atomic_fs.rs
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_BUF_CAP: usize = 64 * 1024;
const MAX_TMP_CREATE_ATTEMPTS: usize = 8;
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Streaming atomic file writer that writes to a fenced sibling temp file and
/// commits via `fs::rename`, cleaning up on error or drop.
pub(crate) struct SafeAtomicFile {
    dst_path: PathBuf,
    tmp_path: PathBuf,
    writer: Option<BufWriter<File>>,
    committed: bool,
}
impl SafeAtomicFile {
    pub(crate) fn create(
        dst: &Path,
        root: Option<&Path>,
        _invalidate_cache: bool,
    ) -> io::Result<Self> {
        Self::with_capacity(dst, root, false, DEFAULT_BUF_CAP)
    }
    pub(crate) fn with_capacity(
        dst: &Path,
        root: Option<&Path>,
        _invalidate_cache: bool,
        buf_cap: usize,
    ) -> io::Result<Self> {
        if dst.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target path is empty",
            ));
        }
        if is_raw_dir_path(dst) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("target '{}' is a directory", dst.display()),
            ));
        }
        if let Some(r) = root {
            if let Ok(clean_root) = super::shell::canonicalize_clean(r) {
                if let Ok(clean_dst) = super::shell::canonicalize_clean(dst) {
                    if clean_dst == clean_root {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "[blocked by --root: target cannot be root directory]",
                        ));
                    }
                }
            }
        }

        let resolved_dst = match root {
            Some(r) => super::shell::check_path_within_root(r, dst)
                .map_err(|msg| io::Error::new(io::ErrorKind::PermissionDenied, msg))?,
            None => dst.to_path_buf(),
        };
        if resolved_dst.file_name().is_none()
            || resolved_dst.is_dir()
            || fs::symlink_metadata(&resolved_dst).is_ok_and(|m| m.is_dir())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("target '{}' is a directory", dst.display()),
            ));
        }
        if let Some(parent) = resolved_dst.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let base = resolved_dst
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("out");
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut last_err: Option<io::Error> = None;
        for _ in 0..MAX_TMP_CREATE_ATTEMPTS {
            let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_path = resolved_dst
                .with_file_name(format!("{base}.tmp.{}-{ms}-{seq}", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
            {
                Ok(file) => {
                    return Ok(Self {
                        dst_path: resolved_dst,
                        tmp_path,
                        writer: Some(BufWriter::with_capacity(buf_cap, file)),
                        committed: false,
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "failed to create unique atomic temporary file",
            )
        }))
    }
    pub(crate) fn writer_mut(&mut self) -> io::Result<&mut BufWriter<File>> {
        self.writer
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "atomic file writer closed"))
    }
    pub(crate) fn commit(mut self) -> io::Result<PathBuf> {
        if let Some(mut writer) = self.writer.take() {
            writer.flush()?;
            drop(writer);
        }
        fs::rename(&self.tmp_path, &self.dst_path)?;
        self.committed = true;
        Ok(self.dst_path.clone())
    }
}
impl Write for SafeAtomicFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer_mut()?.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer_mut()?.flush()
    }
}
impl Drop for SafeAtomicFile {
    fn drop(&mut self) {
        if !self.committed {
            drop(self.writer.take());
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}
pub(crate) fn write_atomic_safe(
    dst: &Path,
    bytes: &[u8],
    root: Option<&Path>,
    invalidate_cache: bool,
) -> io::Result<PathBuf> {
    let mut file = SafeAtomicFile::create(dst, root, invalidate_cache)?;
    file.write_all(bytes)?;
    file.commit()
}
pub(crate) fn is_raw_dir_target(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "."
        || trimmed == ".."
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
        || trimmed.ends_with("/.")
        || trimmed.ends_with("\\.")
        || trimmed.ends_with("/..")
        || trimmed.ends_with("\\..")
}
fn is_raw_dir_path(dst: &Path) -> bool {
    dst == Path::new(".") || dst == Path::new("..") || is_raw_dir_target(&dst.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempTestDir {
        path: PathBuf,
    }

    impl TempTestDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "fastsh_atomic_fs_{tag}_{}_{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn count_tmp_files(dir: &Path) -> usize {
        fn walk(dir: &Path, count: &mut usize) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        walk(&p, count);
                    } else if p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.contains(".tmp."))
                    {
                        *count += 1;
                    }
                }
            }
        }
        let mut count = 0;
        walk(dir, &mut count);
        count
    }

    #[test]
    fn rejects_directory_and_invalid_targets_without_temp_files() {
        let dir = TempTestDir::new("dir_reject");
        let existing_sub = dir.path.join("subdir");
        fs::create_dir_all(&existing_sub).unwrap();

        // Empty path
        let err = SafeAtomicFile::create(Path::new(""), None, false)
            .err()
            .expect("empty path must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // Literal `.` and `..`
        let err = SafeAtomicFile::create(Path::new("."), None, false)
            .err()
            .expect("dot path must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // `nonexistent_dir/.` must fail before creating `nonexistent_dir`
        let missing_dot = dir.path.join("nonexistent_dir").join(".");
        let err = SafeAtomicFile::create(&missing_dot, None, false)
            .err()
            .expect("nonexistent_dir/. must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!dir.path.join("nonexistent_dir").exists());

        // Existing directory without trailing slash
        let err = SafeAtomicFile::create(&existing_sub, None, false)
            .err()
            .expect("existing directory must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // Trailing slash / backslash paths
        let trailing_slash = PathBuf::from(format!("{}/", existing_sub.display()));
        let err = SafeAtomicFile::create(&trailing_slash, None, false)
            .err()
            .expect("trailing slash path must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let missing_trailing = PathBuf::from(format!("{}\\new_sub\\", dir.path.display()));
        let err = SafeAtomicFile::create(&missing_trailing, None, false)
            .err()
            .expect("missing trailing backslash path must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!dir.path.join("new_sub").exists());

        assert_eq!(count_tmp_files(&dir.path), 0);
    }

    #[test]
    fn root_fence_rejects_escape_and_root_dir_itself() {
        let base = TempTestDir::new("root_fence");
        let root = base.path.join("sandbox");
        fs::create_dir_all(&root).unwrap();

        // Sibling escape via `..`
        let escape = root.join("..").join("outside.txt");
        let err = SafeAtomicFile::create(&escape, Some(&root), false)
            .err()
            .expect("escaping path must fail");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!base.path.join("outside.txt").exists());

        // Root directory itself
        let err = SafeAtomicFile::create(&root, Some(&root), false)
            .err()
            .expect("root directory itself must fail");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        assert_eq!(count_tmp_files(&base.path), 0);
    }

    #[test]
    fn clean_create_and_atomic_overwrite_leave_zero_temp_files() {
        let dir = TempTestDir::new("create_overwrite");
        let target = dir.path.join("nested").join("output.txt");

        let resolved = write_atomic_safe(&target, b"first version\n", Some(&dir.path), false)
            .expect("initial create should succeed");
        assert_eq!(fs::read(&resolved).unwrap(), b"first version\n");
        assert_eq!(count_tmp_files(&dir.path), 0);

        let mut writer = SafeAtomicFile::with_capacity(&target, Some(&dir.path), false, 1024)
            .expect("overwrite should open temp file");
        writer.writer_mut().unwrap().write_all(b"second ").unwrap();
        writer.write_all(b"version\n").unwrap();
        writer.flush().unwrap();
        let resolved2 = writer.commit().expect("atomic overwrite should succeed");

        assert_eq!(fs::read(&resolved2).unwrap(), b"second version\n");
        assert_eq!(count_tmp_files(&dir.path), 0);
    }

    #[test]
    fn drop_without_commit_removes_temp_and_preserves_destination() {
        let dir = TempTestDir::new("drop_cleanup");
        let target = dir.path.join("keep.txt");
        fs::write(&target, b"original content\n").unwrap();

        let tmp_path_copy;
        {
            let mut writer = SafeAtomicFile::create(&target, Some(&dir.path), false)
                .expect("create temp for drop test");
            tmp_path_copy = writer.tmp_path.clone();
            assert!(tmp_path_copy.exists());
            writer.write_all(b"partial uncommitted\n").unwrap();
            writer.flush().unwrap();
        }

        assert!(
            !tmp_path_copy.exists(),
            "temp file should be removed on Drop without commit"
        );
        assert_eq!(count_tmp_files(&dir.path), 0);
        assert_eq!(fs::read(&target).unwrap(), b"original content\n");
    }
}
