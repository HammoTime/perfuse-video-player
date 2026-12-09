use super::{Item, Kind, Library, LibraryKind, SourceResult};
use crate::metadata::search::Title;
use std::collections::HashMap;

/// Build a TV library's schedule from its complete, account-scoped title index.
pub fn tv_catalog(library: &Library, titles: &[Title]) -> SourceResult<Vec<Item>> {
    let playable = match library.kind {
        LibraryKind::Shows => Kind::Episode,
        LibraryKind::Movies => Kind::Movie,
        LibraryKind::Audiobooks => return Ok(Vec::new()),
    };
    let mut by_id = HashMap::new();
    let mut by_name = HashMap::new();
    if library.kind == LibraryKind::Shows {
        for show in titles
            .iter()
            .filter(|r| r.kind == Kind::Series && !r.id.is_empty())
        {
            by_id.insert(show.id.as_str(), show);
            // Name-only episode metadata identifies a series only if its name is unique.
            by_name
                .entry(show.title.as_str())
                .and_modify(|r| *r = None)
                .or_insert(Some(show));
        }
    }

    let mut entries = Vec::new();
    // Series metadata inherited by many episodes can exceed the size of the index.
    let mut budget = 128 * 1024 * 1024usize;
    let too_large = "The library exceeds the channel catalogue size limit.";
    for row in titles
        .iter()
        .filter(|r| r.kind == playable && !r.id.is_empty() && r.duration_ms.unwrap_or(0) > 0)
    {
        budget = budget
            .checked_sub(size_of::<Item>() + row.heap_bytes() + library.id.len())
            .ok_or(too_large)?;
        let mut item = row.item(&library.id);
        let parent = match item
            .episode_parents
            .as_deref()
            .and_then(|p| p.series_id.as_deref())
        {
            Some(id) => by_id.get(id).copied(),
            None => item
                .series_title
                .as_deref()
                .and_then(|name| by_name.get(name).copied().flatten()),
        };
        if let Some(show) = parent {
            // Episodes may retain a previous series name after a library rename.
            if !show.title.trim().is_empty() && item.series_title.as_deref() != Some(&show.title) {
                budget = budget.checked_sub(show.title.len()).ok_or(too_large)?;
                item.series_title = Some(show.title.clone());
            }
            if item.thumb.is_none() && item.art.is_none() {
                let image = show.art.as_ref().or(show.thumb.as_ref());
                budget = budget
                    .checked_sub(image.map_or(0, String::len))
                    .ok_or(too_large)?;
                item.art = image.cloned();
            }
            let bytes = show
                .genres
                .iter()
                .map(|s| size_of::<String>() + s.len())
                .sum();
            budget = budget.checked_sub(bytes).ok_or(too_large)?;
            item.genres.extend_from_slice(&show.genres);
            item.genres.sort_unstable();
            item.genres.dedup();
        }
        entries.push(item);
    }
    Ok(entries)
}
