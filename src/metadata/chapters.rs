//! Audiobookshelf lists book metadata in the title index, but serves chapter
//! timings only on expanded items. Keep those timings separately per sign-in.
use super::search::{File, Title};
use crate::media::{CHAPTER_BATCH_SIZE, Chapter, Item, Kind, Library, MediaSource, SourceResult};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const VERSION: u32 = 1;
const FILE_LIMIT: u64 = 64 * 1024 * 1024;
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;
// The first batch is playable immediately. Give the server breathing room
// between the larger expanded-book responses while filling the rest.
const BATCH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Serialize, Deserialize)]
struct Timings {
    updated_at: Option<u64>,
    listed_duration_ms: Option<u64>,
    num_chapters: Option<usize>,
    duration_ms: u64,
    chapters: Vec<Chapter>,
}

impl Timings {
    fn matches(&self, title: &Title, recheck_unversioned: bool) -> bool {
        self.updated_at == title.updated_at
            && (title.updated_at.is_some() || !recheck_unversioned)
            && self.listed_duration_ms == title.duration_ms
            && self.num_chapters == title.num_chapters
    }

    fn valid(&self) -> bool {
        let mut previous = 0;
        self.chapters.iter().all(|chapter| {
            let valid = previous <= chapter.start_ms
                && chapter.start_ms < chapter.end_ms
                && chapter.end_ms <= self.duration_ms;
            previous = chapter.end_ms;
            valid
        })
    }

    fn bytes(&self, id: &str) -> usize {
        id.len()
            + size_of::<Self>()
            + self
                .chapters
                .iter()
                .map(|c| size_of::<Chapter>() + c.title.len())
                .sum::<usize>()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    books: BTreeMap<String, Arc<Timings>>,
    #[serde(skip)]
    changed: bool,
}

impl Cache {
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// A partial index has not seen every book. Preserve earlier timings while
    /// retaining newly fetched books until the complete index can prune them.
    pub fn extend_preview(&mut self, partial: &Cache) {
        let mut bytes = self.books.iter().map(|(id, t)| t.bytes(id)).sum::<usize>();
        for (id, timings) in &partial.books {
            let prior = self.books.get(id).map_or(0, |t| t.bytes(id));
            let next = bytes - prior + timings.bytes(id);
            if next <= MEMORY_LIMIT {
                self.books.insert(id.clone(), timings.clone());
                bytes = next;
            }
        }
        self.changed |= partial.changed;
    }
}

impl File {
    pub fn load_chapters(&self) -> Option<Cache> {
        let mut bytes = Vec::new();
        fs::File::open(self.chapter_path())
            .ok()?
            .take(FILE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > FILE_LIMIT {
            return None;
        }
        let (version, cache): (u32, Cache) = serde_json::from_slice(&bytes).ok()?;
        if version != VERSION {
            return None;
        }
        let mut budget = MEMORY_LIMIT;
        for (id, timings) in &cache.books {
            budget = budget.checked_sub(timings.bytes(id))?;
            if !timings.valid() {
                return None;
            }
        }
        Some(cache)
    }

    pub fn save_chapters(&self, cache: &Cache) {
        if let Ok(bytes) = serde_json::to_vec(&(VERSION, cache))
            && bytes.len() as u64 <= FILE_LIMIT
        {
            super::write(&self.chapter_path(), &bytes);
        }
    }
}

/// Only enrich books missing from the previous chapter snapshot. A manual
/// refresh can recheck servers which omit an item's modification time.
pub fn radio_catalog(
    source: &dyn MediaSource,
    library: &Library,
    titles: &[Title],
    previous: Option<&Cache>,
    recheck_unversioned: bool,
    cancelled: impl Fn() -> bool,
    preview: impl FnOnce(Vec<Item>),
) -> SourceResult<(Vec<Item>, Cache)> {
    let mut cache = Cache::default();
    let mut items = Vec::new();
    let mut missing = Vec::new();
    let mut budget = MEMORY_LIMIT;
    let mut retain = |title: &Title,
                      timings: Arc<Timings>,
                      items: &mut Vec<Item>,
                      cache: &mut Cache|
     -> SourceResult<()> {
        budget = budget
            .checked_sub(timings.bytes(&title.id))
            .ok_or("The library exceeds the chapter cache size limit.")?;
        if !timings.chapters.is_empty() {
            let mut item = title.item(&library.id);
            item.duration_ms = Some(timings.duration_ms);
            item.book.chapters = timings.chapters.clone();
            items.push(item);
        }
        cache.books.insert(title.id.clone(), timings);
        Ok(())
    };
    for title in titles {
        if cancelled() {
            return Err("Channel loading was cancelled.".into());
        }
        if title.kind != Kind::Audiobook || title.num_chapters == Some(0) || title.id.is_empty() {
            continue;
        }
        if let Some(timings) = previous.and_then(|p| p.books.get(&title.id))
            && timings.matches(title, recheck_unversioned)
        {
            retain(title, Arc::clone(timings), &mut items, &mut cache)?;
        } else {
            missing.push(title);
        }
    }
    let mut preview = Some(preview);
    let mut next_batch = Instant::now();
    for batch in missing.chunks(CHAPTER_BATCH_SIZE) {
        if !items.is_empty()
            && let Some(send) = preview.take()
        {
            send(items.iter().take(CHAPTER_BATCH_SIZE).cloned().collect());
        }
        let wait = next_batch.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            thread::sleep(wait);
        }
        if cancelled() {
            return Err("Channel loading was cancelled.".into());
        }
        next_batch = Instant::now() + BATCH_INTERVAL;
        let ids: Vec<_> = batch.iter().map(|t| t.id.as_str()).collect();
        for item in source.chapter_batch(library, &ids)? {
            let Some(title) = batch.iter().find(|t| t.id == item.id) else {
                return Err("The chapter batch returned an unexpected book.".into());
            };
            if item.kind != Kind::Audiobook
                || item.library_id.as_deref() != Some(&library.id)
                || cache.books.contains_key(&item.id)
            {
                return Err("The chapter batch returned an unexpected book.".into());
            }
            let timings = Timings {
                updated_at: title.updated_at,
                listed_duration_ms: title.duration_ms,
                num_chapters: title.num_chapters,
                duration_ms: item.duration_ms.unwrap_or_default(),
                chapters: item.book.chapters,
            };
            if !timings.valid() {
                return Err("The server returned invalid chapter timings.".into());
            }
            retain(title, Arc::new(timings), &mut items, &mut cache)?;
            cache.changed = true;
        }
    }
    cache.changed |= previous.is_some_and(|p| p.books.len() != cache.books.len());
    Ok((items, cache))
}

#[cfg(test)]
mod tests;
