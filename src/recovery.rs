//! Host-level automatic recovery for every editor.
//!
//! While a document has unsaved changes the host periodically writes a copy of it, in the
//! editor's own format, into this run's recovery folder. A clean save, a discarded close or a
//! normal exit removes the copy; after a crash the copies stay behind, and the next start offers
//! to reopen them as unsaved documents. Each run's folder holds a lock for the life of the
//! process, so a second running instance never offers (or deletes) the first one's copies.
//!
//! Serializing and writing happen on one background thread, in the order they were asked for, so
//! typing never waits on the disk and a removal never overtakes the write before it.

use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use weave_workspace::{DocumentKind, FileStamp, TabId};

/// How long the person must pause before a copy is written, so writing never competes with
/// typing.
pub const IDLE: Duration = Duration::from_secs(2);
/// The shortest time between two copies of one document.
pub const INTERVAL: Duration = Duration::from_secs(30);
/// Documents whose saved form is larger than this are not copied.
pub const MAX_COPY: usize = 256 << 20;

const LOCK: &str = "session.lock";

/// Produces a document's bytes on the recovery thread.
pub type Snapshot = Box<dyn FnOnce() -> Result<Vec<u8>, String> + Send>;

/// What a copy is of: enough to reopen it as the document it was.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub kind: String,
    pub title: String,
    /// The file the document was opened from or last saved to, if any.
    pub origin: Option<PathBuf>,
    /// When the copy was written, in milliseconds since the Unix epoch.
    pub written_ms: u64,
}

impl Manifest {
    pub fn document_kind(&self) -> Option<DocumentKind> {
        kinds()
            .into_iter()
            .find(|kind| kind_key(*kind) == self.kind)
    }
}

/// A copy a previous run left behind.
#[derive(Clone, Debug)]
pub struct Found {
    pub manifest: Manifest,
    pub file: PathBuf,
    document_stamp: FileStamp,
    manifest_stamp: FileStamp,
}

impl Found {
    /// The prompt can be open for a long time. Don't adopt or discard a
    /// replacement, an incomplete pair, or the target of a new symlink.
    pub(crate) fn unchanged(&self) -> bool {
        self.file
            .parent()
            .is_some_and(|dir| dir.symlink_metadata().is_ok_and(|m| m.is_dir()))
            && FileStamp::read(&self.file).as_ref().ok() == Some(&self.document_stamp)
            && read_manifest(&self.file.with_extension("json")).is_some_and(|(manifest, stamp)| {
                manifest == self.manifest && stamp == self.manifest_stamp
            })
    }

    fn discard(&self) -> std::io::Result<()> {
        if !self.unchanged() {
            return Err(std::io::Error::other(crate::language::tr(
                "恢复副本已改变，已保留。请重新启动后核对。",
            )));
        }
        std::fs::remove_file(&self.file)?;
        std::fs::remove_file(self.file.with_extension("json"))
    }
}

enum Task {
    Write {
        tab: u64,
        manifest: Manifest,
        snapshot: Snapshot,
        completed: mpsc::Sender<Result<(), String>>,
    },
    Remove(u64, DocumentKind),
    Flush(mpsc::Sender<()>),
    Stop,
}

#[derive(Default)]
struct TabState {
    /// The editor owns only this tab's document and manifest.
    kind: Option<DocumentKind>,
    /// A change or a failed write needs another attempt.
    touched: bool,
    /// At most one autosave snapshot per tab waits on the worker. A late
    /// result for a closed or replaced tab is dropped with its receiver.
    pending: Option<mpsc::Receiver<Result<(), String>>>,
    /// Keep the last failure visible until a retry succeeds or the tab is saved or closed.
    failure: Option<String>,
    /// When a copy was last submitted. None until the first attempt.
    last: Option<Instant>,
}

/// One run's recovery folder.
pub struct Recovery {
    dir: PathBuf,
    lock: Option<File>,
    tasks: mpsc::Sender<Task>,
    report: mpsc::Sender<String>,
    errors: mpsc::Receiver<String>,
    worker: Option<JoinHandle<()>>,
    tabs: HashMap<TabId, TabState>,
    found: Vec<Found>,
    // Keep the lock until the person has decided what to do with these files.
    stale: Vec<PreviousRun>,
}

struct PreviousRun {
    dir: PathBuf,
    _lock: File,
}

/// The recovery folder: `WEAVE_RECOVERY_DIR`, or `Recovery` beside the settings file.
pub fn default_root(settings: &Path) -> PathBuf {
    std::env::var_os("WEAVE_RECOVERY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            settings
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(std::env::temp_dir)
                .join("Recovery")
        })
}

impl Recovery {
    /// Start this run's folder under `root`, and collect the copies runs that are no longer
    /// running left there.
    pub fn open(root: &Path) -> std::io::Result<Self> {
        Self::open_with_previous(root, None)
    }

    /// Only the new directory receives snapshots. Claim old drafts with the
    /// same locks as the previous version so a running instance keeps its files.
    pub(crate) fn open_with_previous(
        root: &Path,
        previous: Option<&Path>,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let (mut found, mut stale) = previous_runs(root);
        if let Some(old) = previous
            && old != root
            && old.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            let (drafts, runs) = previous_runs(old);
            found.extend(drafts);
            stale.extend(runs);
            found.sort_by_key(|entry| entry.manifest.written_ms);
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("run-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir_in(root)?;
        let lock = File::create_new(dir.path().join(LOCK))?;
        lock.try_lock()?;
        let (tasks, receive) = mpsc::channel();
        let (report, errors) = mpsc::channel();
        let target = dir.path().to_owned();
        let worker_report = report.clone();
        let worker = std::thread::Builder::new()
            .name("recovery".into())
            .spawn(move || work(&target, receive, worker_report))?;
        Ok(Self {
            dir: dir.keep(),
            lock: Some(lock),
            tasks,
            report,
            errors,
            worker: Some(worker),
            tabs: HashMap::new(),
            found,
            stale,
        })
    }

    /// This run's folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The copies previous runs left behind, oldest first.
    pub fn found(&self) -> &[Found] {
        &self.found
    }

    /// Explicitly discard all complete copies offered for recovery.
    pub fn clear_found(&mut self) {
        self.discard_selected(&vec![true; self.found.len()]);
    }

    /// Only the matched pairs shown and confirmed by the user may be deleted.
    pub(crate) fn discard_selected(&mut self, selected: &[bool]) -> Vec<String> {
        let mut errors = Vec::new();
        for (draft, &chosen) in self.found.iter().zip(selected) {
            if chosen && let Err(error) = draft.discard() {
                errors.push(format!("{}: {error}", draft.manifest.title));
            }
        }
        self.finish_prompt();
        errors
    }

    /// Release the previous locks. Unselected, unrecognized and failed copies
    /// stay in their original directories so the next launch can offer them.
    pub(crate) fn finish_prompt(&mut self) {
        self.found.clear();
        for run in self.stale.drain(..) {
            if !run.dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            if std::fs::read_dir(&run.dir).is_ok_and(|mut entries| {
                entries.all(|entry| entry.is_ok_and(|entry| entry.file_name() == LOCK))
            }) {
                // Windows may defer deletion while the handle is open.
                drop(run._lock);
                let _ = std::fs::remove_file(run.dir.join(LOCK));
                let _ = std::fs::remove_dir(&run.dir);
            }
        }
    }

    /// Transfer the original, complete bytes into this run without a second
    /// (possibly lossy) trip through the editor's serializer. Moving the manifest
    /// is the commit point. Until then, a crash leaves the old pair discoverable.
    pub(crate) fn adopt(&mut self, tab: TabId, found: &Found) -> std::io::Result<()> {
        let name = self.dir.join(tab.get().to_string());
        let ext = found
            .file
            .extension()
            .ok_or_else(|| std::io::Error::other("missing recovery format"))?;
        let target = name.with_extension(ext);
        let manifest = found.file.with_extension("json");
        let new_manifest = name.with_extension("json");
        if !found.unchanged() {
            return Err(std::io::Error::other(crate::language::tr(
                "恢复副本已改变，已保留。请重新启动后核对。",
            )));
        }
        if std::fs::hard_link(&found.file, &target).is_err() {
            copy_new(&found.file, &target)?;
        }
        if let Err(error) = move_manifest(&manifest, &new_manifest) {
            let _ = std::fs::remove_file(&target);
            return Err(error);
        }
        let _ = std::fs::remove_file(&found.file);
        self.tabs.insert(
            tab,
            TabState {
                kind: found.manifest.document_kind(),
                last: Some(Instant::now()),
                ..Default::default()
            },
        );
        Ok(())
    }

    /// The document in `tab` was edited.
    pub fn touch(&mut self, tab: TabId) {
        self.tabs.entry(tab).or_default().touched = true;
    }

    /// Whether `tab` needs a copy now: it is dirty, was edited since its last copy (or has none),
    /// the person has paused for [`IDLE`] and the last copy is [`INTERVAL`] old. Otherwise how
    /// long until it may (`Err`), or `Err(None)` when nothing is waiting.
    pub fn due(
        &mut self,
        tab: TabId,
        dirty: bool,
        now: Instant,
        last_input: Instant,
    ) -> Result<(), Option<Duration>> {
        if !dirty {
            self.forget(tab);
            return Err(None);
        }
        let state = self.tabs.entry(tab).or_default();
        let interval_left = state.last.map_or(Duration::ZERO, |last| {
            INTERVAL.saturating_sub(now.saturating_duration_since(last))
        });
        if let Some(pending) = &state.pending {
            match pending.try_recv() {
                // A busy disk or a slow serializer can take longer than the
                // interval. Keep checking without cloning another document.
                Err(mpsc::TryRecvError::Empty) => return Err(Some(IDLE)),
                Ok(result) => state.failure = result.err(),
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.failure = Some("recovery worker stopped".into());
                }
            }
            state.touched |= state.failure.is_some();
            state.pending = None;
        }
        if state.last.is_some() && !state.touched {
            return Err(None);
        }
        let idle_left = IDLE.saturating_sub(now.saturating_duration_since(last_input));
        let wait = idle_left.max(interval_left);
        if wait.is_zero() {
            Ok(())
        } else {
            Err(Some(wait))
        }
    }

    /// Write a copy of `tab` (on the recovery thread).
    pub fn copy(
        &mut self,
        tab: TabId,
        kind: DocumentKind,
        title: &str,
        origin: Option<&Path>,
        snapshot: Snapshot,
        now: Instant,
    ) {
        let state = self.tabs.entry(tab).or_default();
        let (completed, pending) = mpsc::channel();
        state.pending = Some(pending);
        state.kind = Some(kind);
        state.touched = false;
        state.last = Some(now);
        let manifest = Manifest {
            kind: kind_key(kind).into(),
            title: title.into(),
            origin: origin.map(Path::to_path_buf),
            written_ms: 0,
        };
        if self
            .tasks
            .send(Task::Write {
                tab: tab.get(),
                manifest,
                snapshot,
                completed,
            })
            .is_err()
        {
            state.pending = None;
            state.touched = true;
            let error = format!("{title}: recovery worker stopped");
            let _ = self.report.send(error.clone());
            state.failure = Some(error);
        }
    }

    /// Remove `tab`'s copy: it was saved, closed or discarded.
    pub fn forget(&mut self, tab: TabId) {
        if let Some(kind) = self.tabs.remove(&tab).and_then(|state| state.kind) {
            let _ = self.tasks.send(Task::Remove(tab.get(), kind));
        }
    }

    /// Forget every tab not in `open`.
    pub fn retain(&mut self, open: &[TabId]) {
        self.retain_open(|tab| open.contains(&tab));
    }

    pub(crate) fn retain_open(&mut self, open: impl Fn(TabId) -> bool) {
        self.tabs.retain(|&tab, state| {
            if open(tab) {
                return true;
            }
            if let Some(kind) = state.kind {
                let _ = self.tasks.send(Task::Remove(tab.get(), kind));
            }
            false
        });
    }

    /// Errors the recovery thread met since the last call.
    pub fn take_errors(&self) -> Vec<String> {
        self.errors.try_iter().collect()
    }

    /// Draining the log must not dismiss an unresolved write error in the UI.
    pub(crate) fn failures(&self) -> impl Iterator<Item = &str> {
        self.tabs.values().filter_map(|tab| tab.failure.as_deref())
    }

    /// Wait until every copy and removal asked for so far is on disk.
    pub fn flush(&mut self) {
        let (done, wait) = mpsc::channel();
        if self.tasks.send(Task::Flush(done)).is_err() || wait.recv().is_err() {
            let _ = self.report.send("recovery worker stopped".into());
        }
    }

    fn stop_worker(&mut self) {
        let _ = self.tasks.send(Task::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    /// Stop as a crash would: the copies stay and the folder is unlocked.
    #[cfg(test)]
    pub fn crash(mut self) {
        self.stop_worker();
        self.lock = None;
        self.dir = PathBuf::new();
    }
}

impl Drop for Recovery {
    /// A normal exit: nothing needs recovering.
    fn drop(&mut self) {
        let clean = !std::thread::panicking()
            && !self.dir.as_os_str().is_empty()
            && self.dir.symlink_metadata().is_ok_and(|m| m.is_dir());
        if clean {
            // Queue removals behind any pending saves. Never recursively
            // delete a run directory, even when this instance created it.
            self.retain_open(|_| false);
        }
        self.stop_worker();
        self.lock = None;
        if clean {
            let _ = std::fs::remove_file(self.dir.join(LOCK));
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

fn work(dir: &Path, tasks: mpsc::Receiver<Task>, errors: mpsc::Sender<String>) {
    let mut written: HashMap<u64, u64> = HashMap::new();
    for task in tasks {
        match task {
            Task::Write {
                tab,
                mut manifest,
                snapshot,
                completed,
            } => {
                // Snapshot closures own their data. A codec panic must not
                // disable recovery for every other open document.
                let bytes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(snapshot))
                    .unwrap_or_else(|_| Err("could not serialize recovery copy".into()));
                let result = bytes.and_then(|bytes| {
                    if bytes.len() > MAX_COPY {
                        return Err("recovery copy exceeds 256 MiB".into());
                    }
                    let hash = fingerprint(&bytes, &manifest);
                    let ext = manifest
                        .document_kind()
                        .map_or("bin", crate::host::extension);
                    let document = dir.join(format!("{tab}.{ext}"));
                    let metadata = dir.join(format!("{tab}.json"));
                    if written.get(&tab) == Some(&hash) && document.is_file() && metadata.is_file()
                    {
                        return Ok(());
                    }
                    manifest.written_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;
                    let json = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
                    // The document first: a manifest always names a complete copy.
                    write_atomically(&document, &bytes)?;
                    write_atomically(&metadata, &json)?;
                    written.insert(tab, hash);
                    Ok(())
                });
                let result = result.map_err(|error| format!("{}: {error}", manifest.title));
                if let Err(error) = &result {
                    let _ = errors.send(error.clone());
                }
                let _ = completed.send(result);
            }
            Task::Remove(tab, kind) => {
                written.remove(&tab);
                let _ = std::fs::remove_file(dir.join(format!("{tab}.json")));
                let ext = crate::host::extension(kind);
                let _ = std::fs::remove_file(dir.join(format!("{tab}.{ext}")));
            }
            Task::Flush(done) => {
                let _ = done.send(());
            }
            Task::Stop => break,
        }
    }
}

fn fingerprint(bytes: &[u8], manifest: &Manifest) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    manifest.kind.hash(&mut hasher);
    manifest.title.hash(&mut hasher);
    manifest.origin.hash(&mut hasher);
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn copy_new(source: &Path, target: &Path) -> std::io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| std::io::Error::other("missing recovery folder"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut File::open(source)?, &mut temporary)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(target)?;
    Ok(())
}

fn move_manifest(source: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::rename(source, target) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            // A custom state directory can be on a different volume. Keep
            // the previous pair discoverable until the new pair is complete.
            copy_new(source, target)?;
            let _ = std::fs::remove_file(source);
            Ok(())
        }
        result => result,
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("missing recovery folder")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// The copies left by other instances. Keep each lock while a prompt is open.
fn previous_runs(root: &Path) -> (Vec<Found>, Vec<PreviousRun>) {
    let mut found = Vec::new();
    let mut stale = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return (found, stale);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let name = entry.file_name();
        let Some(run_id) = name.to_str().and_then(|s| s.strip_prefix("run-")) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        // A new session creates and then locks its file. Until the first
        // manifest exists, another process must not compete for that lock.
        if !std::fs::read_dir(&dir).is_ok_and(|mut entries| {
            entries.any(|entry| entry.is_ok_and(|entry| is_manifest(&entry.path())))
        }) {
            continue;
        }
        let lock_path = dir.join(LOCK);
        let lock = match lock_path.symlink_metadata() {
            Ok(meta) if meta.is_file() => File::options().read(true).write(true).open(&lock_path),
            // Only numeric run-<pid>-<timestamp> directories predate the
            // current lock convention. Never create a lock in a new run.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && run_id.split_once('-').is_some_and(|(pid, time)| {
                        pid.parse::<u32>().is_ok() && time.parse::<u128>().is_ok()
                    }) =>
            {
                File::create_new(&lock_path)
            }
            _ => continue,
        };
        let Ok(lock) = lock else { continue };
        if lock.try_lock().is_err() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let before = found.len();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some((manifest, manifest_stamp)) = read_manifest(&path) else {
                continue;
            };
            let Some(kind) = manifest.document_kind() else {
                continue;
            };
            let document = path.with_extension(crate::host::extension(kind));
            if let Ok(document_stamp) = FileStamp::read(&document)
                && document_stamp.size() <= MAX_COPY as u64
            {
                found.push(Found {
                    manifest,
                    file: document,
                    document_stamp,
                    manifest_stamp,
                });
            }
        }
        if found.len() > before {
            stale.push(PreviousRun { dir, _lock: lock });
        }
    }
    found.sort_by_key(|found| found.manifest.written_ms);
    (found, stale)
}

fn read_manifest(path: &Path) -> Option<(Manifest, FileStamp)> {
    // File names and paths are metadata, never document payloads.
    if !is_manifest(path) {
        return None;
    }
    let stamp = FileStamp::read(path).ok()?;
    if stamp.size() > 1 << 20 {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::with_capacity(stamp.size() as usize);
    File::open(path)
        .ok()?
        .take(stamp.size() + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != stamp.size() {
        return None;
    }
    let manifest = serde_json::from_slice(&bytes).ok()?;
    Some((manifest, stamp))
}

fn is_manifest(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
        && path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.parse::<u64>().is_ok())
}

fn kinds() -> [DocumentKind; 7] {
    [
        DocumentKind::Text,
        DocumentKind::Spreadsheet,
        DocumentKind::Presentation,
        DocumentKind::Pdf,
        DocumentKind::Markdown,
        DocumentKind::PlainText,
        DocumentKind::RichText,
    ]
}

fn kind_key(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Text => "text",
        DocumentKind::Spreadsheet => "spreadsheet",
        DocumentKind::Presentation => "presentation",
        DocumentKind::Pdf => "pdf",
        DocumentKind::Markdown => "markdown",
        DocumentKind::PlainText => "plain-text",
        DocumentKind::RichText => "rich-text",
    }
}

#[cfg(test)]
mod tests;
