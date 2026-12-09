//! Device-local originals. Only a completed download directory is visible to the player.
use crate::media::{Item, PlaybackState, Progress, Source, Stream, Version};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

const MANIFEST: &str = "download.json";
const MAX_METADATA: u64 = 4 * 1024 * 1024;

fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Context::new(&SHA256);
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The Audiobookshelf login identifier survives token rotation. Fixed credentials
/// have no separate local account identifier, so use their one-way fingerprint.
pub fn account_scope(server_scope: &str, token: &crate::plugins::SessionToken) -> String {
    if let Some(pair) = token.snapshot() {
        digest(&[server_scope.as_bytes(), b"login", &pair.login.to_le_bytes()])
    } else {
        digest(&[
            server_scope.as_bytes(),
            b"fixed",
            token.fixed().expect("fixed session token").as_bytes(),
        ])
    }
}

/// An opaque key separates accounts, titles and copies of a title. File references
/// are hashed in memory and are never used as filenames or written to the manifest.
pub fn key(scope: &str, item: &Item, version: usize) -> String {
    let reference = item
        .versions
        .get(version)
        .and_then(|v| serde_json::to_vec(&v.stream).ok());
    digest(&[
        scope.as_bytes(),
        item.id.as_bytes(),
        reference.as_deref().unwrap_or_default(),
    ])
}

fn nonce() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}-{now:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn plain_file(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

fn read_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Option<T> {
    if !plain_file(path, false) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    pub key: String,
    pub server_label: String,
    pub item: Item,
    pub bytes: u64,
    sizes: Vec<u64>,
    generation: String,
    #[serde(skip)]
    dir: PathBuf,
}

impl Saved {
    fn load(dir: PathBuf) -> Option<Self> {
        let name = dir.file_name()?.to_str()?;
        if name.len() != 64
            || !name.bytes().all(|c| c.is_ascii_hexdigit())
            || !plain_file(&dir, true)
        {
            return None;
        }
        let mut saved = read_json::<Self>(&dir.join(MANIFEST), MAX_METADATA)
            .filter(|saved| saved.valid(name))
            .unwrap_or_else(|| Self {
                // Keep damaged committed records removable without overwriting the user's files.
                key: name.to_owned(),
                item: Item {
                    title: format!("Damaged download ({})", &name[..8]),
                    ..Item::default()
                },
                ..Self::default()
            });
        saved.dir = dir;
        Some(saved)
    }

    fn valid(&self, name: &str) -> bool {
        self.key == name
            && valid_generation(&self.generation)
            && self.item.playable()
            && self.item.versions.len() == 1
            && self.sizes.len() == self.item.versions[0].tracks()
            && !self.sizes.is_empty()
            && !self.sizes.contains(&0)
            && self
                .sizes
                .iter()
                .try_fold(0u64, |n, size| n.checked_add(*size))
                == Some(self.bytes)
    }

    /// Resolve only the generated regular files in this entry, never a path from server metadata.
    pub fn paths(&self) -> Result<Vec<PathBuf>, String> {
        let missing = "This download is incomplete. Remove it and download the title again.";
        if self.sizes.is_empty() || !plain_file(&self.dir, true) {
            return Err(missing.into());
        }
        self.sizes
            .iter()
            .enumerate()
            .map(|(i, size)| {
                let path = self.dir.join(format!("track-{i}"));
                if !plain_file(&path, false)
                    || fs::metadata(&path).map_or(true, |m| m.len() != *size)
                {
                    return Err(missing.into());
                }
                Ok(path)
            })
            .collect()
    }

    fn progress_path(&self) -> PathBuf {
        self.dir.join(format!("resume-{}.json", self.generation))
    }

    pub fn resume_item(&self) -> Item {
        let mut item = self.item.clone();
        if plain_file(&self.dir, true)
            && let Some((position, watched)) = read_json::<(u64, bool)>(&self.progress_path(), 128)
        {
            item.resume_ms = (position != 0 && !watched).then_some(position);
            item.watched = watched;
        }
        item
    }

    pub fn save_progress(&self, progress: &Progress) -> Result<(), String> {
        let complete = matches!(progress.state, PlaybackState::Stopped)
            && progress.duration_ms > 0
            && progress.position_ms >= progress.duration_ms;
        let position = progress.position_ms;
        if !plain_file(&self.dir, true) {
            return Err("The download was removed.".into());
        }
        let temp = self.dir.join(format!(".resume-{}", nonce()));
        let write = || -> io::Result<()> {
            let file = File::create_new(&temp)?;
            serde_json::to_writer(&file, &(position, complete))?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, self.progress_path())
        };
        write().map_err(|_| {
            let _ = fs::remove_file(&temp);
            "Could not save the offline playback position.".into()
        })
    }
}

#[derive(Default)]
struct State {
    bytes: AtomicU64,
    cancelled: AtomicBool,
    // Serialises cancellation with the final publish only, never with network reads.
    publish: Mutex<()>,
}

pub struct Transfer {
    pub key: String,
    pub title: String,
    pub version_label: String,
    state: Arc<State>,
    result: Receiver<Result<Saved, String>>,
}

impl Transfer {
    pub fn bytes(&self) -> u64 {
        self.state.bytes.load(Ordering::Relaxed)
    }
    pub fn cancelling(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }
}

pub struct Downloads {
    root: Option<PathBuf>,
    saved: Vec<Saved>,
    active: Option<Transfer>,
}

impl Default for Downloads {
    fn default() -> Self {
        let root = crate::cache::dir().and_then(|p| Some(p.parent()?.join("Downloads")));
        root.map_or_else(Self::disabled, Self::open)
    }
}

impl Downloads {
    pub fn disabled() -> Self {
        Self {
            root: None,
            saved: vec![],
            active: None,
        }
    }

    pub fn open(root: PathBuf) -> Self {
        let mut saved = Vec::new();
        let mut cleanup = Vec::new();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_name().to_str().is_some_and(|name| {
                    name.starts_with(".removed-")
                        || (name.starts_with(".part-") && name.ends_with(".lock"))
                }) {
                    cleanup.push(path);
                    continue;
                }
                if let Some(download) = Saved::load(path) {
                    saved.push(download);
                }
            }
        }
        cleanup_files(cleanup);
        saved.sort_by(|a, b| a.item.title.cmp(&b.item.title));
        Self {
            root: Some(root),
            saved,
            active: None,
        }
    }

    pub fn saved(&self) -> &[Saved] {
        &self.saved
    }
    pub fn active(&self) -> Option<&Transfer> {
        self.active.as_ref()
    }

    pub fn start(
        &mut self,
        scope: &str,
        server_label: &str,
        source: Source,
        item: &Item,
        version: usize,
    ) -> Result<(), String> {
        let root = self
            .root
            .clone()
            .ok_or("The Windows downloads folder is unavailable.")?;
        if self.active.is_some() {
            return Err("Another download is in progress.".into());
        }
        let selected = item
            .versions
            .get(version)
            .ok_or("Select an original file to download.")?;
        if !item.playable()
            || !matches!(selected.stream, Stream::Direct(_) | Stream::Audiobook(_))
            || selected.tracks() == 0
        {
            return Err("This title has no original file to download.".into());
        }
        let key = key(scope, item, version);
        if let Some(existing) = self.saved.iter().find(|s| s.key == key) {
            if existing.sizes.is_empty() {
                return Err(format!(
                    "Remove ‘{}’ from Downloads before downloading this version again.",
                    existing.item.title
                ));
            }
            return Err("This version is already downloaded.".into());
        }
        let server_label = if server_label.contains("://") {
            "Media server"
        } else {
            server_label
        };
        let saved = Saved {
            key: key.clone(),
            server_label: server_label.to_owned(),
            item: local_item(item, selected, &key),
            bytes: 0,
            sizes: vec![],
            dir: root.join(&key),
            generation: nonce(),
        };
        let title = item.title.clone();
        let version_label = selected.label();
        let item = item.clone();
        let state = Arc::new(State::default());
        let worker = state.clone();
        let (tx, result) = mpsc::channel();
        thread::Builder::new()
            .name("offline-download".into())
            .spawn(move || {
                let _ = tx.send(download(&root, saved, source, &item, version, &worker));
            })
            .map_err(|_| "Could not start the download worker.")?;
        self.active = Some(Transfer {
            key,
            title,
            version_label,
            state,
            result,
        });
        Ok(())
    }

    pub fn cancel(&self) {
        if let Some(transfer) = &self.active {
            let _guard = transfer
                .state
                .publish
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            transfer.state.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn poll(&mut self) -> Option<Result<(), String>> {
        let result = match self.active.as_ref()?.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The download stopped unexpectedly.".into()),
        };
        self.active = None;
        Some(result.map(|saved| {
            self.saved.retain(|s| s.key != saved.key);
            self.saved.push(saved);
            self.saved.sort_by(|a, b| a.item.title.cmp(&b.item.title));
        }))
    }

    pub fn remove(&mut self, key: &str) -> Result<(), String> {
        let i = self
            .saved
            .iter()
            .position(|s| s.key == key)
            .ok_or("Download not found.")?;
        let dir = &self.saved[i].dir;
        if dir
            .try_exists()
            .map_err(|_| "Could not check the download folder.")?
        {
            if !plain_file(dir, true) {
                return Err("The download folder has changed.".into());
            }
            // Withdraw the whole record before deleting tracks so a failed delete cannot
            // leave a visible, half-removed book.
            let trash = dir.with_file_name(format!(".removed-{}", nonce()));
            fs::rename(dir, &trash)
                .map_err(|_| "Could not remove the download. Close its player and try again.")?;
            self.saved.remove(i);
            cleanup_files(vec![trash]);
            return Ok(());
        }
        self.saved.remove(i);
        Ok(())
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn local_item(original: &Item, selected: &Version, key: &str) -> Item {
    let mut book = original.book.clone();
    for (i, mark) in book.bookmarks.iter_mut().enumerate() {
        mark.id = i.to_string();
    }
    let mut version = selected.clone();
    match &mut version.stream {
        Stream::Direct(reference) => *reference = "0".into(),
        Stream::Audiobook(tracks) => {
            for (i, track) in tracks.iter_mut().enumerate() {
                track.file = i.to_string();
            }
        }
        _ => {}
    }
    // Whitelist display fields. Never persist server IDs, image URLs or stream references.
    Item {
        id: key.to_owned(),
        title: original.title.clone(),
        kind: original.kind,
        year: original.year,
        index: original.index,
        season_number: original.season_number,
        series_title: original.series_title.clone(),
        duration_ms: original.duration_ms,
        watched: original.watched,
        resume_ms: original.resume_ms,
        book,
        versions: vec![version],
        ..Item::default()
    }
}

fn check_cancel(state: &State) -> Result<(), String> {
    if state.cancelled.load(Ordering::Acquire) {
        Err("Download cancelled.".into())
    } else {
        Ok(())
    }
}

fn download(
    root: &Path,
    mut saved: Saved,
    source: Source,
    original: &Item,
    version: usize,
    state: &State,
) -> Result<Saved, String> {
    let storage_error =
        |_| "Could not write the download. Check the free space on this PC.".to_string();
    fs::create_dir_all(root).map_err(storage_error)?;
    let stage = root.join(format!(".part-{}", saved.generation));
    // Keep the lease beside the directory. Windows cannot rename a directory
    // containing an open file, even if that child was opened for shared deletion.
    let lease_path = stage.with_extension("lock");
    let lease = writer_lease(&lease_path).map_err(storage_error)?;
    let write = || -> Result<Saved, String> {
        fs::create_dir(&stage).map_err(storage_error)?;
        let selected = &original.versions[version];
        let mut buffer = vec![0; 128 * 1024];
        for track in 0..selected.tracks() {
            check_cancel(state)?;
            let mut response = source
                .download(original, selected, track)
                .map_err(String::from)?;
            let expected = response.content_length();
            let mut size = 0u64;
            let mut file =
                File::create_new(stage.join(format!("track-{track}"))).map_err(storage_error)?;
            loop {
                check_cancel(state)?;
                let n = response
                    .read(&mut buffer)
                    .map_err(|_| "The connection ended before the download finished.")?;
                if n == 0 {
                    break;
                }
                file.write_all(&buffer[..n]).map_err(storage_error)?;
                size += n as u64;
                state.bytes.fetch_add(n as u64, Ordering::Relaxed);
            }
            if size == 0 || expected.is_some_and(|length| length != size) {
                return Err("The server returned an incomplete download.".into());
            }
            file.sync_all().map_err(storage_error)?;
            saved.sizes.push(size);
        }
        saved.bytes = state.bytes.load(Ordering::Relaxed);
        let metadata =
            serde_json::to_vec(&saved).map_err(|_| "Could not save download details.")?;
        if metadata.len() as u64 > MAX_METADATA {
            return Err("Download details are too large to save.".into());
        }
        let mut manifest = File::create_new(stage.join(MANIFEST)).map_err(storage_error)?;
        manifest.write_all(&metadata).map_err(storage_error)?;
        manifest.sync_all().map_err(storage_error)?;
        drop(manifest);
        let _guard = state.publish.lock().unwrap_or_else(|e| e.into_inner());
        check_cancel(state)?;
        fs::rename(&stage, &saved.dir)
            .map_err(|_| "Could not publish the download. This version may already be saved.")?;
        Ok(saved)
    };
    let result = write();
    release_stage(lease, &lease_path, &stage);
    result
}

fn release_stage(lease: File, lease_path: &Path, stage: &Path) {
    let gone = if plain_file(stage, true) {
        fs::remove_dir_all(stage).is_ok()
    } else {
        stage
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    };
    drop(lease);
    // If storage is still in use, retain the marker so the next launch retries.
    if gone {
        let _ = fs::remove_file(lease_path);
    }
}

fn writer_lease(path: &Path) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(0);
    }
    open.open(path)
}

fn cleanup_files(files: Vec<PathBuf>) {
    if files.is_empty() {
        return;
    }
    let _ = thread::Builder::new()
        .name("offline-cleanup".into())
        .spawn(move || {
            for path in files {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if let Some(id) = name.strip_prefix(".removed-") {
                    if valid_generation(id) && plain_file(&path, true) {
                        let _ = fs::remove_dir_all(path);
                    }
                } else {
                    #[cfg(windows)]
                    if name
                        .strip_prefix(".part-")
                        .and_then(|s| s.strip_suffix(".lock"))
                        .is_some_and(valid_generation)
                    {
                        cleanup_interrupted(&path);
                    }
                }
            }
        });
}

fn valid_generation(id: &str) -> bool {
    let mut parts = id.split('-');
    id.len() <= 64
        && (0..3).all(|_| {
            parts
                .next()
                .is_some_and(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        && parts.next().is_none()
}

#[cfg(windows)]
fn cleanup_interrupted(stage: &Path) {
    // Look up only the lease file. A live transfer in another instance holds it
    // open exclusively. After a crash the OS releases it for the next launch.
    if stage.extension().is_some_and(|ext| ext == "lock")
        && plain_file(stage, false)
        && let Ok(lease) = OpenOptions::new().write(true).open(stage)
    {
        release_stage(lease, stage, &stage.with_extension(""));
    }
}

#[cfg(test)]
mod tests;
