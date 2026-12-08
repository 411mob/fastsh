use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::runner_win::OwnedHandle;
use parking_lot::{Mutex, RwLock};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_IO_PENDING, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_MODIFIED, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};

const MAX_CACHE_CONTENT_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_SINGLE_CACHED_FILE_BYTES: usize = 512 * 1024;
const MAX_CACHED_TREE_ENTRIES: usize = 50_000;
const MAX_WATCHED_ROOTS: usize = 8;

#[derive(Clone, Debug)]
pub struct CachedFileEntry {
    pub abs_path: PathBuf,
    pub rel_path: String,
    pub file_name: String,
    pub ext_lower: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
}

#[allow(dead_code)]
pub struct TreeRecord {
    pub root: PathBuf,
    pub hidden: bool,
    pub no_ignore: bool,
    pub max_depth: Option<usize>,
    pub entries: Arc<Vec<CachedFileEntry>>,
    pub skipped_ignored: usize,
    pub dirty: Arc<AtomicBool>,
    pub watcher_epoch: u64,
    pub built_at: Instant,
}

#[derive(Hash, PartialEq, Eq, Clone)]
pub struct TreeKey {
    pub root: PathBuf,
    pub hidden: bool,
    pub no_ignore: bool,
    pub max_depth: Option<usize>,
}

struct FileContentEntry {
    size: u64,
    mtime_ns: u128,
    watcher_id: u64,
    content_epoch: u64,
    gen_num: u64,
    referenced: AtomicBool,
    bytes: Arc<Vec<u8>>,
}

type PeekedContentEntry = (u64, u64, u64, u128, Arc<Vec<u8>>);

struct ContentLru {
    map: BTreeMap<String, FileContentEntry>,
    order: VecDeque<(String, u64)>,
    next_gen: u64,
    total_bytes: usize,
    max_bytes: usize,
}

#[allow(dead_code)]
impl ContentLru {
    fn new(max_bytes: usize) -> Self {
        Self {
            map: BTreeMap::new(),
            order: VecDeque::new(),
            next_gen: 0,
            total_bytes: 0,
            max_bytes,
        }
    }

    fn compact_if_needed(&mut self) {
        if self.order.len() > self.map.len().saturating_mul(2).saturating_add(1024) {
            let map = &self.map;
            self.order
                .retain(|(k, g)| map.get(k).map(|e| e.gen_num == *g).unwrap_or(false));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        key: String,
        size: u64,
        mtime_ns: u128,
        watcher_id: u64,
        content_epoch: u64,
        bytes: Arc<Vec<u8>>,
    ) {
        let blen = bytes.len();
        if blen > MAX_SINGLE_CACHED_FILE_BYTES || blen > self.max_bytes {
            return;
        }
        if let Some(old) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
        }
        // Clock / Second-Chance LRU eviction: give referenced entries one second chance.
        let mut spins = 0usize;
        let max_spins = self.order.len().saturating_mul(2).saturating_add(4);
        while self.total_bytes + blen > self.max_bytes {
            if spins >= max_spins {
                break;
            }
            spins += 1;
            let Some((evict_key, evict_gen)) = self.order.pop_front() else {
                break;
            };
            let should_requeue = self
                .map
                .get(&evict_key)
                .filter(|e| e.gen_num == evict_gen)
                .map(|e| e.referenced.swap(false, Ordering::Relaxed));
            match should_requeue {
                Some(true) => {
                    self.order.push_back((evict_key, evict_gen));
                }
                Some(false) => {
                    if let Some(removed) = self.map.remove(&evict_key) {
                        self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
                    }
                }
                None => {}
            }
        }
        self.next_gen = self.next_gen.wrapping_add(1);
        let gen_num = self.next_gen;
        self.total_bytes += blen;
        self.order.push_back((key.clone(), gen_num));
        self.map.insert(
            key,
            FileContentEntry {
                size,
                mtime_ns,
                watcher_id,
                content_epoch,
                gen_num,
                referenced: AtomicBool::new(false),
                bytes,
            },
        );
        self.compact_if_needed();
    }

    fn get_if_matching(&self, key: &str, size: u64, mtime_ns: u128) -> Option<Arc<Vec<u8>>> {
        let hit = self.map.get(key)?;
        if hit.size == size && hit.mtime_ns == mtime_ns {
            hit.referenced.store(true, Ordering::Relaxed);
            Some(hit.bytes.clone())
        } else {
            None
        }
    }

    /// Never serves unwatched entries (`watcher_id == 0`).
    fn get_unchecked(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        let hit = self.map.get(key)?;
        if hit.watcher_id == 0 {
            return None;
        }
        hit.referenced.store(true, Ordering::Relaxed);
        Some(hit.bytes.clone())
    }

    fn get_checked_watched(
        &self,
        key: &str,
        watcher_id: u64,
        content_epoch: u64,
    ) -> Option<Arc<Vec<u8>>> {
        if watcher_id == 0 {
            return None;
        }
        let hit = self.map.get(key)?;
        if hit.watcher_id == watcher_id && hit.content_epoch == content_epoch {
            hit.referenced.store(true, Ordering::Relaxed);
            Some(hit.bytes.clone())
        } else {
            None
        }
    }

    fn peek_entry(&self, key: &str) -> Option<PeekedContentEntry> {
        let hit = self.map.get(key)?;
        Some((
            hit.watcher_id,
            hit.content_epoch,
            hit.size,
            hit.mtime_ns,
            hit.bytes.clone(),
        ))
    }

    fn mark_referenced(&self, key: &str) {
        if let Some(hit) = self.map.get(key) {
            hit.referenced.store(true, Ordering::Relaxed);
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some(removed) = self.map.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
        }
        self.compact_if_needed();
    }

    fn remove_under(&mut self, prefix: &str) {
        let clean = prefix.trim_end_matches('\\');
        if clean.is_empty() {
            return;
        }
        let slash_prefix = format!("{clean}\\");
        let mut to_remove = Vec::new();
        if self.map.contains_key(clean) {
            to_remove.push(clean.to_string());
        }
        for (k, _) in self.map.range(slash_prefix.clone()..) {
            if !k.starts_with(&slash_prefix) {
                break;
            }
            to_remove.push(k.clone());
        }
        for k in to_remove {
            if let Some(removed) = self.map.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
        self.compact_if_needed();
    }

    fn apply_invalidation_batch(&mut self, files: &[String], prefixes: &[String]) {
        for f in files {
            if let Some(removed) = self.map.remove(f.as_str()) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
        for p in prefixes {
            let clean = p.trim_end_matches('\\');
            if clean.is_empty() {
                continue;
            }
            let slash_prefix = format!("{clean}\\");
            let mut to_remove = Vec::new();
            if self.map.contains_key(clean) {
                to_remove.push(clean.to_string());
            }
            for (k, _) in self.map.range(slash_prefix.clone()..) {
                if !k.starts_with(&slash_prefix) {
                    break;
                }
                to_remove.push(k.clone());
            }
            for k in to_remove {
                if let Some(removed) = self.map.remove(&k) {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
                }
            }
        }
        self.compact_if_needed();
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}

static NEXT_WATCHER_ID: AtomicU64 = AtomicU64::new(1);

pub struct DirWatcher {
    pub(crate) id: u64,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pub(crate) tree_epoch: Arc<AtomicU64>,
    pub(crate) content_epoch: Arc<AtomicU64>,
    stop_event: Option<Arc<OwnedHandle>>,
    thread_handle: Mutex<Option<thread::JoinHandle<()>>>,
}

impl DirWatcher {
    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(evt) = &self.stop_event {
            if evt.is_valid() {
                unsafe {
                    SetEvent(evt.raw());
                }
            }
        }
    }

    fn stop_and_join(&self) {
        self.stop();
        let handle = self.thread_handle.lock().take();
        if let Some(h) = handle {
            if h.thread().id() != thread::current().id() {
                let _ = h.join();
            }
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct WorkspaceCache {
    enabled: AtomicBool,
    trees: Mutex<HashMap<TreeKey, Arc<TreeRecord>>>,
    watchers: Mutex<VecDeque<(PathBuf, Arc<DirWatcher>)>>,
    contents: RwLock<ContentLru>,
    hits: AtomicU64,
    misses: AtomicU64,
}

static WORKSPACE_CACHE: OnceLock<WorkspaceCache> = OnceLock::new();

pub fn global() -> &'static WorkspaceCache {
    WORKSPACE_CACHE.get_or_init(|| {
        let disabled = std::env::var("FASTSH_NO_CACHE")
            .ok()
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false);
        WorkspaceCache {
            enabled: AtomicBool::new(!disabled),
            trees: Mutex::new(HashMap::new()),
            watchers: Mutex::new(VecDeque::new()),
            contents: RwLock::new(ContentLru::new(MAX_CACHE_CONTENT_BYTES)),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    })
}

thread_local! { static LRU_KEY_SCRATCH: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) }; }
fn lru_key_into(p: &Path, buf: &mut String) {
    buf.clear();
    let s = p.to_string_lossy();
    let (prefix, raw) = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") { ("\\\\", unc) } else { ("", s.strip_prefix(r"\\?\").unwrap_or(&s)) };
    buf.push_str(prefix);
    buf.extend(raw.chars().map(|c| if c == '/' { '\\' } else { c.to_ascii_lowercase() }));
}
fn lru_key(p: &Path) -> String { let mut buf = String::new(); lru_key_into(p, &mut buf); buf }
fn with_lru_key<T>(p: &Path, f: impl FnOnce(&str) -> T) -> T {
    LRU_KEY_SCRATCH.with(|c| { let mut b = c.borrow_mut(); lru_key_into(p, &mut b); f(&b) })
}

fn clean_win_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}").replace('/', "\\"))
    } else if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped.replace('/', "\\"))
    } else {
        PathBuf::from(s.replace('/', "\\"))
    }
}

fn normalize_lexical_join(base: &Path, tail: &[OsString]) -> PathBuf {
    let mut out = clean_win_path(base);
    for seg in tail {
        let s = seg.to_string_lossy();
        if s == "." || s.is_empty() {
            continue;
        }
        if s == ".." {
            out.pop();
        } else {
            out.push(seg);
        }
    }
    clean_win_path(&out)
}

fn canonical_key(p: &Path) -> PathBuf {
    if let Ok(clean) = crate::shell::canonicalize_clean(p) {
        return clean_win_path(&clean);
    }
    // Walk up to nearest existing ancestor so post-unlink / short-name paths resolve canonically.
    let abs = if p.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    } else {
        p.to_path_buf()
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut cur: &Path = &normalized;
    let mut missing_tail: Vec<OsString> = Vec::new();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            missing_tail.push(name.to_os_string());
        } else {
            break;
        }
        if let Ok(clean_anc) = crate::shell::canonicalize_clean(parent) {
            missing_tail.reverse();
            return normalize_lexical_join(&clean_anc, &missing_tail);
        }
        cur = parent;
    }
    clean_win_path(&normalized)
}

fn is_symlink_or_reparse(p: &Path) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    match fs::symlink_metadata(p) {
        Ok(m) => {
            m.file_type().is_symlink() || (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        }
        Err(_) => false,
    }
}

fn paths_ci_prefix(candidate: &Path, root: &Path) -> bool {
    let c = candidate.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let r = root
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if c == r {
        return true;
    }
    c.starts_with(&format!("{r}\\"))
}

pub(crate) fn metadata_sig(meta: &fs::Metadata) -> (u64, u128) {
    let size = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (size, mtime_ns)
}

impl WorkspaceCache {
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[allow(dead_code)]
    pub fn set_enabled(&self, val: bool) {
        self.enabled.store(val, Ordering::Relaxed);
        if !val {
            self.clear_all();
        }
    }

    #[allow(dead_code)]
    pub fn clear_all(&self) {
        self.trees.lock().clear();
        let stopped: Vec<Arc<DirWatcher>> = {
            let mut w = self.watchers.lock();
            w.drain(..).map(|(_, dw)| dw).collect()
        };
        for dw in stopped {
            dw.stop_and_join();
        }
        self.contents.write().clear();
    }

    #[allow(dead_code)]
    pub fn unwatch_root(&self, root: &Path) {
        let key_root = canonical_key(root);
        self.trees
            .lock()
            .retain(|k, _| !paths_ci_prefix(&k.root, &key_root));
        let stopped: Vec<Arc<DirWatcher>> = {
            let mut w = self.watchers.lock();
            let mut kept = VecDeque::new();
            let mut to_stop = Vec::new();
            while let Some((p, dw)) = w.pop_front() {
                if paths_ci_prefix(&p, &key_root) || paths_ci_prefix(&key_root, &p) {
                    to_stop.push(dw);
                } else {
                    kept.push_back((p, dw));
                }
            }
            *w = kept;
            to_stop
        };
        // Stop and join watcher threads outside all cache locks to avoid deadlocks.
        for dw in stopped {
            dw.stop_and_join();
        }
        let mut lru = self.contents.write();
        lru.remove_under(&lru_key(&key_root));
        let raw_key = lru_key(root);
        if raw_key != lru_key(&key_root) {
            lru.remove_under(&raw_key);
        }
    }

    pub fn invalidate_file_mutation(&self, path: &Path, created_or_deleted: bool) {
        if !self.is_enabled() {
            return;
        }
        let canon = canonical_key(path);
        let raw_k = lru_key(path);
        let canon_k = lru_key(&canon);
        {
            let mut lru = self.contents.write();
            lru.remove(&raw_k);
            if canon_k != raw_k {
                lru.remove(&canon_k);
            }
        }
        let name = canon
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if created_or_deleted || name == ".gitignore" || name == ".ignore" || canon.is_dir() {
            self.invalidate_tree(&canon);
        } else {
            let watchers = self.watchers.lock();
            for (p, dw) in watchers.iter() {
                if paths_ci_prefix(&canon, p) {
                    dw.content_epoch.fetch_add(1, Ordering::AcqRel);
                }
            }
        }
    }

    pub fn invalidate_tree(&self, path: &Path) {
        if !self.is_enabled() {
            return;
        }
        let canon = canonical_key(path);
        {
            let watchers = self.watchers.lock();
            for (p, dw) in watchers.iter() {
                if paths_ci_prefix(&canon, p) || paths_ci_prefix(p, &canon) {
                    dw.tree_epoch.fetch_add(1, Ordering::AcqRel);
                    dw.content_epoch.fetch_add(1, Ordering::AcqRel);
                }
            }
        }
        let trees = self.trees.lock();
        for (k, rec) in trees.iter() {
            if paths_ci_prefix(&canon, &k.root) || paths_ci_prefix(&k.root, &canon) {
                rec.dirty.store(true, Ordering::Release);
            }
        }
        drop(trees);
        let raw_k = lru_key(path);
        let canon_k = lru_key(&canon);
        let mut lru = self.contents.write();
        lru.remove_under(&raw_k);
        if canon_k != raw_k {
            lru.remove_under(&canon_k);
        }
    }

    /// Starts or attaches an active watcher before beginning a tree walk, capturing its epoch.
    pub fn begin_watched_walk(&self, root: &Path) -> Option<(Arc<DirWatcher>, u64)> {
        if !self.is_enabled() {
            return None;
        }
        let canon_root = canonical_key(root);
        if !canon_root.is_dir() {
            return None;
        }
        let dw = self.ensure_watcher(&canon_root);
        if !dw.active.load(Ordering::Acquire) {
            return None;
        }
        let epoch = dw.tree_epoch.load(Ordering::Acquire);
        Some((dw, epoch))
    }

    /// Returns cached tree entries if the directory has an active non-dirty watcher at matching epoch.
    pub fn get_tree(
        &self,
        root: &Path,
        hidden: bool,
        no_ignore: bool,
        max_depth: Option<usize>,
    ) -> Option<Arc<TreeRecord>> {
        if !self.is_enabled() {
            return None;
        }
        let key = TreeKey {
            root: canonical_key(root),
            hidden,
            no_ignore,
            max_depth,
        };
        let key_lkey = lru_key(&key.root);
        let current_epoch = {
            let watchers = self.watchers.lock();
            watchers
                .iter()
                .find(|(p, _)| lru_key(p) == key_lkey)
                .and_then(|(_, w)| {
                    if w.active.load(Ordering::Acquire) {
                        Some(w.tree_epoch.load(Ordering::Acquire))
                    } else {
                        None
                    }
                })
        };

        let Some(watcher_epoch) = current_epoch else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };

        let guard = self.trees.lock();
        if let Some(rec) = guard.get(&key) {
            if !rec.dirty.load(Ordering::Acquire) && rec.watcher_epoch == watcher_epoch {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Some(rec.clone());
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_tree(
        &self,
        root: &Path,
        hidden: bool,
        no_ignore: bool,
        max_depth: Option<usize>,
        mut entries: Vec<CachedFileEntry>,
        skipped_ignored: usize,
        walk_ticket: Option<(Arc<DirWatcher>, u64)>,
    ) {
        if !self.is_enabled() || entries.len() > MAX_CACHED_TREE_ENTRIES {
            return;
        }
        let canon_root = canonical_key(root);
        if !canon_root.is_dir() {
            return;
        }
        let (dw, walk_epoch) = match walk_ticket {
            Some((dw, epoch)) => {
                if !dw.active.load(Ordering::Acquire)
                    || dw.tree_epoch.load(Ordering::Acquire) != epoch
                {
                    return;
                }
                (dw, epoch)
            }
            None => {
                let dw = self.ensure_watcher(&canon_root);
                if !dw.active.load(Ordering::Acquire) {
                    return;
                }
                let ep = dw.tree_epoch.load(Ordering::Acquire);
                (dw, ep)
            }
        };

        for e in &mut entries {
            if !e.rel_path.is_empty() && e.rel_path != "." && !e.rel_path.starts_with("..") {
                e.abs_path = canon_root.join(e.rel_path.replace('/', "\\"));
            }
        }

        if dw.tree_epoch.load(Ordering::Acquire) != walk_epoch {
            return;
        }

        let key = TreeKey {
            root: canon_root.clone(),
            hidden,
            no_ignore,
            max_depth,
        };
        let rec = Arc::new(TreeRecord {
            root: canon_root,
            hidden,
            no_ignore,
            max_depth,
            entries: Arc::new(entries),
            skipped_ignored,
            dirty: Arc::new(AtomicBool::new(false)),
            watcher_epoch: walk_epoch,
            built_at: Instant::now(),
        });
        let mut trees = self.trees.lock();
        if trees.len() >= 24 && !trees.contains_key(&key) {
            trees.clear();
        }
        trees.insert(key, rec);
    }

    fn ensure_watcher(&self, canon_root: &Path) -> Arc<DirWatcher> {
        let canon_lkey = lru_key(canon_root);
        let mut evicted: Vec<(PathBuf, Arc<DirWatcher>)> = Vec::new();
        {
            let mut watchers = self.watchers.lock();
            let mut i = 0;
            while i < watchers.len() {
                if !watchers[i].1.active.load(Ordering::Acquire)
                    || watchers[i].1.stop.load(Ordering::Acquire)
                {
                    if let Some(dead) = watchers.remove(i) {
                        evicted.push(dead);
                    }
                } else {
                    i += 1;
                }
            }
            if let Some((_, existing)) = watchers
                .iter()
                .find(|(p, _)| lru_key(p) == canon_lkey)
            {
                let ret = existing.clone();
                drop(watchers);
                self.cleanup_evicted_watchers(evicted);
                return ret;
            }
        }

        // Release `self.watchers` lock before waiting on `ready_rx.recv_timeout(500ms)`.
        let watcher = spawn_dir_watcher(canon_root.to_path_buf());
        let mut duplicate_to_stop: Option<Arc<DirWatcher>> = None;
        let ret = {
            let mut watchers = self.watchers.lock();
            if let Some((_, existing)) = watchers
                .iter()
                .find(|(p, w)| lru_key(p) == canon_lkey && w.active.load(Ordering::Acquire))
            {
                duplicate_to_stop = Some(watcher);
                existing.clone()
            } else {
                if watcher.active.load(Ordering::Acquire) {
                    while watchers.len() >= MAX_WATCHED_ROOTS {
                        if let Some(old) = watchers.pop_front() {
                            evicted.push(old);
                        }
                    }
                    watchers.push_back((canon_root.to_path_buf(), watcher.clone()));
                }
                watcher
            }
        };

        if let Some(dup) = duplicate_to_stop {
            dup.stop_and_join();
        }
        self.cleanup_evicted_watchers(evicted);
        ret
    }

    fn cleanup_evicted_watchers(&self, evicted: Vec<(PathBuf, Arc<DirWatcher>)>) {
        if evicted.is_empty() {
            return;
        }
        for (_, dw) in &evicted {
            dw.stop_and_join();
        }
        {
            let mut trees = self.trees.lock();
            for (old_root, _) in &evicted {
                trees.retain(|k, _| !paths_ci_prefix(&k.root, old_root));
            }
        }
        let mut lru = self.contents.write();
        for (old_root, _) in &evicted {
            lru.remove_under(&lru_key(old_root));
        }
    }

    fn covering_watcher(&self, canon_path: &Path) -> Option<Arc<DirWatcher>> {
        let watchers = self.watchers.lock();
        let mut best: Option<(usize, Arc<DirWatcher>)> = None;
        for (p, dw) in watchers.iter() {
            if dw.active.load(Ordering::Acquire)
                && !dw.stop.load(Ordering::Acquire)
                && paths_ci_prefix(canon_path, p)
            {
                let plen = p.as_os_str().len();
                if best.as_ref().is_none_or(|(b_len, _)| plen > *b_len) {
                    best = Some((plen, dw.clone()));
                }
            }
        }
        best.map(|(_, dw)| dw)
    }

    fn watcher_by_id(&self, id: u64) -> Option<Arc<DirWatcher>> {
        if id == 0 {
            return None;
        }
        let watchers = self.watchers.lock();
        watchers
            .iter()
            .find(|(_, dw)| {
                dw.id == id
                    && dw.active.load(Ordering::Acquire)
                    && !dw.stop.load(Ordering::Acquire)
            })
            .map(|(_, dw)| dw.clone())
    }

    /// Fast O(1) read-lock cache lookup returning `None` on miss (used for cache-only fast path).
    pub fn get_cached_bytes(&self, path: &Path) -> Option<Arc<Vec<u8>>> {
        if !self.is_enabled() || is_symlink_or_reparse(path) {
            return None;
        }
        let canon = canonical_key(path);
        if canon != path && is_symlink_or_reparse(&canon) {
            return None;
        }
        let key = lru_key(&canon);
        let (watcher_id, content_epoch, size, mtime_ns, bytes) =
            self.contents.read().peek_entry(&key)?;
        if watcher_id != 0 {
            let dw = self.watcher_by_id(watcher_id)?;
            if dw.content_epoch.load(Ordering::Acquire) != content_epoch {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            self.contents.read().mark_referenced(&key);
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(bytes);
        }
        // Unwatched entry (watcher_id == 0): never serve unchecked; verify disk metadata first.
        let meta = fs::symlink_metadata(&canon).ok()?;
        if meta.file_type().is_symlink() || (meta.file_attributes() & 0x0400) != 0 || !meta.is_file() {
            return None;
        }
        if metadata_sig(&meta) == (size, mtime_ns) {
            self.contents.read().mark_referenced(&key);
            self.hits.fetch_add(1, Ordering::Relaxed);
            Some(bytes)
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    /// Reads file bytes with metadata validation against the hot LRU cache.
    pub fn read_file_verified(&self, path: &Path) -> std::io::Result<Arc<Vec<u8>>> {
        if !self.is_enabled() {
            return fs::read(path).map(Arc::new);
        }
        let raw_is_link = is_symlink_or_reparse(path);
        let canon = canonical_key(path);
        if raw_is_link || is_symlink_or_reparse(&canon) {
            return fs::read(&canon).map(Arc::new);
        }
        let meta = fs::metadata(&canon)?;
        let (size, mtime_ns) = metadata_sig(&meta);
        if size as usize <= MAX_SINGLE_CACHED_FILE_BYTES {
            if let Some(hit) = with_lru_key(&canon, |k| self.contents.read().get_if_matching(k, size, mtime_ns)) {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(hit);
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let bytes = Arc::new(fs::read(&canon)?);
        if bytes.len() <= MAX_SINGLE_CACHED_FILE_BYTES
            && memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_none()
        {
            self.contents.write().insert(
                lru_key(&canon),
                size,
                mtime_ns,
                0,
                0,
                bytes.clone(),
            );
        }
        Ok(bytes)
    }

    /// Fast hot-walk file read when `ReadDirectoryChangesW` guarantees eviction on writes.
    pub fn read_file_for_watched_walk(&self, path: &Path) -> std::io::Result<Arc<Vec<u8>>> {
        if !self.is_enabled() || is_symlink_or_reparse(path) {
            return fs::read(path).map(Arc::new);
        }
        let canon = canonical_key(path);
        if is_symlink_or_reparse(&canon) {
            return fs::read(&canon).map(Arc::new);
        }
        let dw_opt = self.covering_watcher(&canon);
        let pre_tag = dw_opt
            .as_ref()
            .map(|dw| (dw.id, dw.content_epoch.load(Ordering::Acquire)));

        if let Some((wid, cur_ep)) = pre_tag {
            if let Some(hit) = with_lru_key(&canon, |k| {
                self.contents.read().get_checked_watched(k, wid, cur_ep)
            }) {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(hit);
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let file = fs::File::open(&canon)?;
        let meta = file.metadata()?;
        let (size, mtime_ns) = metadata_sig(&meta);
        let mut raw = Vec::with_capacity(size.min(MAX_SINGLE_CACHED_FILE_BYTES as u64) as usize);
        std::io::Read::read_to_end(&mut std::io::BufReader::new(file), &mut raw)?;
        let bytes = Arc::new(raw);
        if bytes.len() <= MAX_SINGLE_CACHED_FILE_BYTES
            && memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_none()
        {
            if let (Some(dw), Some((wid, ep))) = (dw_opt, pre_tag) {
                if dw.active.load(Ordering::Acquire)
                    && dw.content_epoch.load(Ordering::Acquire) == ep
                {
                    self.contents.write().insert(
                        lru_key(&canon),
                        size,
                        mtime_ns,
                        wid,
                        ep,
                        bytes.clone(),
                    );
                }
            } else {
                self.contents.write().insert(
                    lru_key(&canon),
                    size,
                    mtime_ns,
                    0,
                    0,
                    bytes.clone(),
                );
            }
        }
        Ok(bytes)
    }

    pub fn put_file_bytes_batch(&self, items: Vec<(PathBuf, u64, u128, Arc<Vec<u8>>)>) {
        if !self.is_enabled() || items.is_empty() {
            return;
        }
        let watchers_snap: Vec<(PathBuf, Arc<DirWatcher>)> = {
            let watchers = self.watchers.lock();
            watchers
                .iter()
                .filter(|(_, dw)| {
                    dw.active.load(Ordering::Acquire) && !dw.stop.load(Ordering::Acquire)
                })
                .map(|(p, dw)| (p.clone(), dw.clone()))
                .collect()
        };
        if watchers_snap.is_empty() {
            return;
        }

        let mut validated = Vec::with_capacity(items.len());
        for (p, size, mtime_ns, bytes) in items {
            if bytes.len() > MAX_SINGLE_CACHED_FILE_BYTES || is_symlink_or_reparse(&p) {
                continue;
            }
            let canon = canonical_key(&p);
            if is_symlink_or_reparse(&canon) {
                continue;
            }
            let mut best_dw: Option<(usize, &Arc<DirWatcher>)> = None;
            for (root_p, dw) in &watchers_snap {
                if paths_ci_prefix(&canon, root_p) {
                    let plen = root_p.as_os_str().len();
                    if best_dw.as_ref().is_none_or(|(bl, _)| plen > *bl) {
                        best_dw = Some((plen, dw));
                    }
                }
            }
            let Some((_, dw)) = best_dw else {
                continue;
            };
            let ep_before = dw.content_epoch.load(Ordering::Acquire);
            let Ok(meta) = fs::symlink_metadata(&canon) else {
                continue;
            };
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & 0x0400) != 0
                || !meta.is_file()
                || metadata_sig(&meta) != (size, mtime_ns)
            {
                continue;
            }
            if !dw.active.load(Ordering::Acquire)
                || dw.content_epoch.load(Ordering::Acquire) != ep_before
            {
                continue;
            }
            validated.push((lru_key(&canon), size, mtime_ns, dw.clone(), ep_before, bytes));
        }

        if validated.is_empty() {
            return;
        }
        let mut lru = self.contents.write();
        for (key, size, mtime_ns, dw, ep_before, bytes) in validated {
            if dw.active.load(Ordering::Acquire)
                && dw.content_epoch.load(Ordering::Acquire) == ep_before
            {
                lru.insert(key, size, mtime_ns, dw.id, ep_before, bytes);
            }
        }
    }

    pub fn stats_summary(&self) -> (usize, usize, usize, u64, u64) {
        let tree_count = self.trees.lock().len();
        let entry_count: usize = self.trees.lock().values().map(|r| r.entries.len()).sum();
        let lru_bytes = self.contents.read().total_bytes;
        (
            tree_count,
            entry_count,
            lru_bytes,
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }
}

fn spawn_dir_watcher(root: PathBuf) -> Arc<DirWatcher> {
    let id = NEXT_WATCHER_ID.fetch_add(1, Ordering::Relaxed);
    let active = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let tree_epoch = Arc::new(AtomicU64::new(1));
    let content_epoch = Arc::new(AtomicU64::new(1));

    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dir_raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            null_mut(),
        )
    };
    if dir_raw == INVALID_HANDLE_VALUE || dir_raw.is_null() {
        return Arc::new(DirWatcher {
            id,
            active,
            stop,
            tree_epoch,
            content_epoch,
            stop_event: None,
            thread_handle: Mutex::new(None),
        });
    }
    let dir_handle = Arc::new(OwnedHandle(dir_raw));

    let io_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    let stop_raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    if io_raw.is_null() || stop_raw.is_null() {
        if !io_raw.is_null() {
            drop(OwnedHandle(io_raw));
        }
        if !stop_raw.is_null() {
            drop(OwnedHandle(stop_raw));
        }
        return Arc::new(DirWatcher {
            id,
            active,
            stop,
            tree_epoch,
            content_epoch,
            stop_event: None,
            thread_handle: Mutex::new(None),
        });
    }
    let io_event = Arc::new(OwnedHandle(io_raw));
    let stop_event = Arc::new(OwnedHandle(stop_raw));

    let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);

    let active_t = active.clone();
    let stop_t = stop.clone();
    let tree_ep_t = tree_epoch.clone();
    let content_ep_t = content_epoch.clone();
    let dir_t = dir_handle.clone();
    let io_t = io_event.clone();
    let stop_ev_t = stop_event.clone();
    let root_t = root.clone();

    let join_handle = thread::spawn(move || {
        let mut buf = vec![0u32; 16 * 1024]; // 64 KB, 4-byte aligned
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_SIZE;
        let mut armed_sent = false;

        while !stop_t.load(Ordering::Acquire) {
            unsafe {
                ResetEvent(io_t.raw());
            }
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = io_t.raw();

            let ok = unsafe {
                ReadDirectoryChangesW(
                    dir_t.raw(),
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    (buf.len() * std::mem::size_of::<u32>()) as u32,
                    1,
                    filter,
                    null_mut(),
                    &mut ov,
                    None,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    if !armed_sent {
                        let _ = ready_tx.send(false);
                    }
                    break;
                }
            }
            if !armed_sent {
                armed_sent = true;
                active_t.store(true, Ordering::Release);
                let _ = ready_tx.send(true);
            }

            let handles = [io_t.raw(), stop_ev_t.raw()];
            let wait_res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if wait_res != WAIT_OBJECT_0 || stop_t.load(Ordering::Acquire) {
                unsafe {
                    CancelIoEx(dir_t.raw(), &ov);
                    let mut dummy: u32 = 0;
                    GetOverlappedResult(dir_t.raw(), &ov, &mut dummy, 1);
                }
                break;
            }

            let mut returned: u32 = 0;
            let got = unsafe { GetOverlappedResult(dir_t.raw(), &ov, &mut returned, 1) };
            if got == 0 || stop_t.load(Ordering::Acquire) {
                break;
            }
            if returned == 0 {
                tree_ep_t.fetch_add(1, Ordering::AcqRel);
                content_ep_t.fetch_add(1, Ordering::AcqRel);
                global().contents.write().remove_under(&lru_key(&root_t));
                continue;
            }

            let ret_len = (returned as usize).min(buf.len() * std::mem::size_of::<u32>());
            let buf_bytes =
                unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, ret_len) };

            let mut offset = 0usize;
            let mut structural_change = false;
            let mut modified_keys: Vec<String> = Vec::new();
            let mut prefix_keys: Vec<String> = Vec::new();
            loop {
                if offset.saturating_add(12) > ret_len {
                    break;
                }
                let next_entry =
                    u32::from_le_bytes(buf_bytes[offset..offset + 4].try_into().unwrap()) as usize;
                let action =
                    u32::from_le_bytes(buf_bytes[offset + 4..offset + 8].try_into().unwrap());
                let name_len =
                    u32::from_le_bytes(buf_bytes[offset + 8..offset + 12].try_into().unwrap())
                        as usize;
                let name_start = offset + 12;
                let name_end = name_start.saturating_add(name_len);
                if name_end > ret_len {
                    break;
                }
                let mut wide_name = Vec::with_capacity(name_len / 2);
                for chunk in buf_bytes[name_start..name_end].as_chunks::<2>().0 {
                    wide_name.push(u16::from_le_bytes([chunk[0], chunk[1]]));
                }
                let rel = OsString::from_wide(&wide_name);
                let full_changed = root_t.join(&rel);
                let raw_key = lru_key(&full_changed);
                let canon_key = lru_key(&canonical_key(&full_changed));
                if action == FILE_ACTION_MODIFIED {
                    modified_keys.push(raw_key.clone());
                    if canon_key != raw_key {
                        modified_keys.push(canon_key);
                    }
                } else {
                    prefix_keys.push(raw_key.clone());
                    if canon_key != raw_key {
                        prefix_keys.push(canon_key);
                    }
                }

                let rel_lower = rel.to_string_lossy().to_ascii_lowercase();
                if action != FILE_ACTION_MODIFIED
                    || rel_lower.ends_with(".gitignore")
                    || rel_lower.ends_with(".ignore")
                {
                    structural_change = true;
                }

                if next_entry == 0 {
                    break;
                }
                if next_entry < 12 || offset.saturating_add(next_entry) > ret_len {
                    break;
                }
                offset += next_entry;
            }

            if !modified_keys.is_empty() || !prefix_keys.is_empty() {
                content_ep_t.fetch_add(1, Ordering::AcqRel);
            }
            if structural_change {
                tree_ep_t.fetch_add(1, Ordering::AcqRel);
            }
            if !modified_keys.is_empty() || !prefix_keys.is_empty() {
                modified_keys.sort();
                modified_keys.dedup();
                prefix_keys.sort();
                prefix_keys.dedup();
                global()
                    .contents
                    .write()
                    .apply_invalidation_batch(&modified_keys, &prefix_keys);
            }
        }

        global().contents.write().remove_under(&lru_key(&root_t));
        content_ep_t.fetch_add(1, Ordering::AcqRel);
        tree_ep_t.fetch_add(1, Ordering::AcqRel);
        active_t.store(false, Ordering::Release);
    });

    let _ = ready_rx.recv_timeout(Duration::from_millis(500));

    Arc::new(DirWatcher {
        id,
        active,
        stop,
        tree_epoch,
        content_epoch,
        stop_event: Some(stop_event),
        thread_handle: Mutex::new(Some(join_handle)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_invalidates_synchronously_and_via_watcher() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("sample.txt");
        fs::write(&file, "v1\n").unwrap();

        let cache = global();
        assert!(cache.is_enabled());
        let d1 = cache.read_file_verified(&file).unwrap();
        assert_eq!(&*d1, b"v1\n");

        fs::write(&file, "v2_updated\n").unwrap();
        let d2 = cache.read_file_verified(&file).unwrap();
        assert_eq!(&*d2, b"v2_updated\n");

        cache.unwatch_root(&base);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lru_key_normalizes_unc_and_lru_evicts_old_entries() {
        assert_eq!(
            lru_key(Path::new(r"\\?\UNC\Server\Share\Repo\File.RS")),
            r"\\server\share\repo\file.rs"
        );
        assert_eq!(
            lru_key(Path::new(r"\\?\F:\Repos\Fastsh\SRC\Main.rs")),
            r"f:\repos\fastsh\src\main.rs"
        );

        let mut lru = ContentLru::new(10);
        lru.insert("a".into(), 1, 0, 1, 1, Arc::new(vec![1; 6]));
        lru.insert("b".into(), 1, 0, 1, 1, Arc::new(vec![2; 6]));
        // 'a' should be evicted because max_bytes is 10
        assert!(lru.get_if_matching("a", 1, 0).is_none());
        assert!(lru.get_if_matching("b", 1, 0).is_some());
    }

    #[test]
    fn stale_walk_epoch_rejects_outdated_tree_snapshot() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_epoch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let f = base.join("a.txt");
        fs::write(&f, "hello\n").unwrap();

        let cache = global();
        let ticket = cache.begin_watched_walk(&base).unwrap();
        // Bump tree_epoch via synchronous tree mutation before stale walk commits
        cache.invalidate_tree(&base);
        cache.put_tree(
            &base,
            false,
            false,
            None,
            vec![CachedFileEntry {
                abs_path: f.clone(),
                rel_path: "a.txt".into(),
                file_name: "a.txt".into(),
                ext_lower: "txt".into(),
                is_dir: false,
                is_file: true,
                is_symlink: false,
            }],
            0,
            Some(ticket),
        );
        assert!(cache.get_tree(&base, false, false, None).is_none());

        cache.unwatch_root(&base);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn directory_delete_and_rename_evict_cached_children() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_dir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sub = base.join("nested");
        fs::create_dir_all(&sub).unwrap();
        let child = sub.join("leaf.txt");
        fs::write(&child, "cached_payload\n").unwrap();

        let cache = global();
        let _ = cache.begin_watched_walk(&base);
        let d1 = cache.read_file_for_watched_walk(&child).unwrap();
        assert_eq!(&*d1, b"cached_payload\n");

        // Remove child directory directly and wait briefly for ReadDirectoryChangesW event
        fs::remove_dir_all(&sub).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if cache.contents.read().get_unchecked(&lru_key(&canonical_key(&child))).is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            cache.contents.read().get_unchecked(&lru_key(&canonical_key(&child))).is_none(),
            "stale child remained in content LRU after directory deletion"
        );

        cache.unwatch_root(&base);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn get_unchecked_never_serves_unwatched_and_cat_edit_rg_never_serves_stale() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_catedit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("note.txt");
        fs::write(&file, "version_one\n").unwrap();

        let cache = global();
        let v1 = cache.read_file_verified(&file).unwrap();
        assert_eq!(&*v1, b"version_one\n");

        // Unwatched entry (watcher_id == 0) must NEVER be served from get_unchecked.
        let key = lru_key(&canonical_key(&file));
        assert!(cache.contents.read().get_unchecked(&key).is_none());

        // External edit changes size & mtime.
        fs::write(&file, "version_two_modified\n").unwrap();
        let _ = cache.begin_watched_walk(&base).unwrap();
        let v2_walk = cache.read_file_for_watched_walk(&file).unwrap();
        assert_eq!(&*v2_walk, b"version_two_modified\n");
        let v2_cached = cache.get_cached_bytes(&file).unwrap();
        assert_eq!(&*v2_cached, b"version_two_modified\n");

        cache.unwatch_root(&base);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn content_epoch_rejects_stale_batch_and_clock_lru_evicts_cold_before_hot() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_epbatch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("data.txt");
        fs::write(&file, "fresh_on_disk\n").unwrap();

        let cache = global();
        let (dw, _) = cache.begin_watched_walk(&base).unwrap();
        let old_meta = fs::metadata(&file).unwrap();
        let (old_sz, old_mt) = metadata_sig(&old_meta);

        // Mutate file on disk so batch metadata is stale.
        fs::write(&file, "newer_content_different_len\n").unwrap();
        dw.content_epoch.fetch_add(1, Ordering::AcqRel);
        cache.put_file_bytes_batch(vec![(
            file.clone(),
            old_sz,
            old_mt,
            Arc::new(b"stale_bytes\n".to_vec()),
        )]);

        assert!(
            cache.get_cached_bytes(&file).is_none(),
            "stale put_file_bytes_batch item must not be inserted"
        );

        // Test Clock / Second-Chance LRU: hot 'a' survives over cold 'b'.
        let mut lru = ContentLru::new(12);
        lru.insert("a".into(), 1, 0, 1, 1, Arc::new(vec![1; 5]));
        lru.insert("b".into(), 1, 0, 1, 1, Arc::new(vec![2; 5]));
        // Touch 'a' so its clock reference bit is set.
        assert!(lru.get_checked_watched("a", 1, 1).is_some());
        // Insert 'c' (5 bytes) -> total 15 > 12 -> 'a' gets second chance, 'b' is evicted!
        lru.insert("c".into(), 1, 0, 1, 1, Arc::new(vec![3; 5]));
        assert!(lru.get_checked_watched("a", 1, 1).is_some());
        assert!(lru.get_checked_watched("b", 1, 1).is_none());
        assert!(lru.get_checked_watched("c", 1, 1).is_some());

        // BTreeMap prefix removal must not touch sibling prefixes (`dir` vs `dir2`).
        lru.insert(r"c:\repo\dir\a.txt".into(), 1, 0, 1, 1, Arc::new(vec![1; 2]));
        lru.insert(r"c:\repo\dir2\b.txt".into(), 1, 0, 1, 1, Arc::new(vec![2; 2]));
        lru.remove_under(r"c:\repo\dir");
        assert!(lru.get_checked_watched(r"c:\repo\dir\a.txt", 1, 1).is_none());
        assert!(lru.get_checked_watched(r"c:\repo\dir2\b.txt", 1, 1).is_some());

        cache.unwatch_root(&base);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn canonical_key_resolves_post_unlink_and_junctions_skip_unchecked_cache() {
        let base = std::env::temp_dir().join(format!("fastsh_wcache_junc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let real_dir = base.join("real");
        let outside_dir = base.join("outside");
        let link_dir = real_dir.join("junc");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        let target_file = outside_dir.join("secret.txt");
        fs::write(&target_file, "outside_v1\n").unwrap();

        // Create an NTFS junction real\junc -> outside
        let status = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&outside_dir)
            .output()
            .unwrap();
        assert!(status.status.success(), "mklink /J failed: {:?}", status);

        let cache = global();
        let _ = cache.begin_watched_walk(&real_dir).unwrap();
        let via_junction = link_dir.join("secret.txt");
        let bytes = cache.read_file_for_watched_walk(&via_junction).unwrap();
        assert_eq!(&*bytes, b"outside_v1\n");

        // Because the junction escapes `real_dir`, it must NOT be trusted unchecked under `real_dir`.
        let key = lru_key(&canonical_key(&via_junction));
        assert!(cache.contents.read().get_unchecked(&key).is_none());
        // Direct junction reparse point itself must also return None on get_cached_bytes.
        assert!(cache.get_cached_bytes(&link_dir).is_none());

        // Post-unlink canonical_key test: delete a file via a non-canonical `..` path and verify
        // canonical_key still matches the canonical key in ContentLru.
        let sub = real_dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let tracked = sub.join("gone.txt");
        fs::write(&tracked, "bye\n").unwrap();
        let _ = cache.read_file_verified(&tracked).unwrap();
        let non_canon = real_dir.join("sub").join("..").join("sub").join("gone.txt");
        fs::remove_file(&tracked).unwrap();
        cache.invalidate_file_mutation(&non_canon, true);
        assert!(cache.get_cached_bytes(&tracked).is_none());

        // unwatch_root must join watcher thread cleanly so immediate dir removal succeeds.
        cache.unwatch_root(&real_dir);
        let _ = std::process::Command::new("cmd")
            .args(["/d", "/c", "rmdir"])
            .arg(&link_dir)
            .output();
        fs::remove_dir_all(&base).unwrap();
    }
}
