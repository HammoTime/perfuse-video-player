use crate::prefs::Resolution;
use perfuse::media::{Browse, Item, Kind, MediaSource, Page, SourceResult, Stream, Version};
use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) fn collect_episodes(
    source: &dyn MediaSource,
    root: &Item,
    cancelled: &AtomicBool,
) -> Result<Vec<Item>, String> {
    episode_listing(root, cancelled, |scope, offset| {
        source.browse(scope, "", offset)
    })
}

fn episode_listing(
    root: &Item,
    cancelled: &AtomicBool,
    mut browse: impl FnMut(&Browse, usize) -> SourceResult<Page>,
) -> Result<Vec<Item>, String> {
    if !matches!(root.kind, Kind::Series | Kind::Season) || root.id.is_empty() {
        return Err("Choose a show or season to download its episodes.".into());
    }
    let mut parents = VecDeque::from([(root.kind, root.id.clone())]);
    let mut seen = HashSet::from([root.id.clone()]);
    let mut episodes = Vec::new();
    // Limit both the work of a server returning endless pages and the metadata
    // retained until the batch finishes. Full media details are loaded per title.
    let mut pages_left = 8192usize;
    let mut bytes_left = 64 * 1024 * 1024usize;
    let too_large = "This episode listing is too large. Download a smaller selection.";
    while let Some((kind, id)) = parents.pop_front() {
        let scope = Browse::Children(id.clone());
        let mut offset = 0;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Download cancelled.".into());
            }
            pages_left = pages_left.checked_sub(1).ok_or(too_large)?;
            let page = browse(&scope, offset)?;
            let end = offset
                .checked_add(page.items.len())
                .ok_or("The server returned an invalid episode listing offset.")?;
            // Without a total, even a short page can reflect a provider's own
            // page limit. Confirm the end with an empty response.
            let next = page
                .next
                .or_else(|| (page.total.is_none() && end > offset).then_some(end));
            if page.offset != offset
                || next.is_some_and(|n| n <= offset)
                || (next.is_none() && page.total.is_some_and(|total| end < total))
            {
                return Err("The server returned an unexpected episode listing page.".into());
            }
            for item in page.items {
                if item.id.is_empty() || seen.contains(&item.id) {
                    continue;
                }
                match (kind, item.kind) {
                    (Kind::Series, Kind::Season) => {
                        bytes_left = bytes_left
                            .checked_sub(size_of::<String>() * 3 + item.id.len() * 2)
                            .ok_or(too_large)?;
                        seen.insert(item.id.clone());
                        parents.push_back((Kind::Season, item.id));
                    }
                    (_, Kind::Episode) => {
                        if item.episode_parents.as_deref().is_some_and(|parents| {
                            (kind == Kind::Season && parents.season_id != id)
                                || (root.kind == Kind::Series
                                    && parents.series_id.as_ref().is_some_and(|s| s != &root.id))
                        }) {
                            return Err(
                                "The server returned an episode from another show or season."
                                    .into(),
                            );
                        }
                        bytes_left = bytes_left
                            .checked_sub(
                                size_of::<Item>()
                                    + size_of::<String>() * 2
                                    + item.id.len() * 2
                                    + item.title.len(),
                            )
                            .ok_or(too_large)?;
                        seen.insert(item.id.clone());
                        episodes.push(Item {
                            id: item.id,
                            title: item.title,
                            index: item.index,
                            season_number: item.season_number,
                            kind: Kind::Episode,
                            ..Item::default()
                        });
                    }
                    _ => {}
                }
            }
            match next {
                Some(next) => offset = next,
                None => break,
            }
        }
    }
    Ok(episodes)
}

pub(super) fn resolve_original(
    source: &dyn MediaSource,
    item: Item,
    resolution: Resolution,
) -> Result<Option<(Item, usize)>, String> {
    if !item.playable() || item.id.is_empty() {
        return Err("Choose a movie, episode or audiobook to download.".into());
    }
    let details = source.item(&item.id)?;
    if details.id != item.id || details.kind != item.kind {
        return Err("The server returned details for a different title.".into());
    }
    Ok(original_version(&details.versions, resolution).map(|version| (details, version)))
}

fn original_version(versions: &[Version], resolution: Resolution) -> Option<usize> {
    let downloadable = |version: &Version| match &version.stream {
        Stream::Direct(file) => !file.is_empty(),
        Stream::Audiobook(tracks) => {
            !tracks.is_empty() && tracks.iter().all(|t| !t.file.is_empty())
        }
        _ => false,
    };
    let preferred = resolution.select(versions);
    if versions.get(preferred).is_some_and(downloadable) {
        Some(preferred)
    } else {
        versions.iter().position(downloadable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind, id: &str) -> Item {
        Item {
            kind,
            id: id.into(),
            ..Item::default()
        }
    }

    #[test]
    fn follows_short_pages_with_no_total_until_the_server_returns_an_empty_page() {
        let root = item(Kind::Season, "season");
        let episodes = episode_listing(&root, &AtomicBool::new(false), |_, offset| {
            let items = match offset {
                0 => vec![item(Kind::Episode, "a")],
                1 => vec![item(Kind::Episode, "b")],
                2 => vec![],
                _ => panic!("unexpected page at {offset}"),
            };
            Ok(Page::new(items, offset, None))
        })
        .unwrap();
        assert_eq!(episodes.len(), 2);
    }

    #[test]
    fn lists_unique_episodes_across_pages_and_seasons_in_server_order() {
        let root = item(Kind::Series, "show");
        let result = episode_listing(&root, &AtomicBool::new(false), |scope, offset| {
            let Browse::Children(id) = scope else {
                panic!("expected children")
            };
            let (items, total) = match (id.as_str(), offset) {
                ("show", 0) => (vec![item(Kind::Season, "1")], 2),
                ("show", 1) => (vec![item(Kind::Season, "2")], 2),
                ("1", 0) => (vec![item(Kind::Episode, "a")], 3),
                ("1", 1) => (vec![item(Kind::Episode, "a"), item(Kind::Episode, "b")], 3),
                ("2", 0) => (vec![item(Kind::Episode, "c")], 1),
                _ => panic!("unexpected page {id} at {offset}"),
            };
            Ok(Page::new(items, offset, Some(total)))
        })
        .unwrap();
        assert_eq!(
            result
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
    }

    #[test]
    fn cancels_before_requesting_another_page_and_rejects_nonadvancing_offsets() {
        let root = item(Kind::Season, "1");
        let cancelled = AtomicBool::new(false);
        assert!(
            episode_listing(&root, &cancelled, |_, offset| {
                assert_eq!(offset, 0);
                cancelled.store(true, Ordering::Relaxed);
                Ok(Page::new(vec![item(Kind::Episode, "a")], 0, Some(2)))
            })
            .is_err()
        );
        assert!(
            episode_listing(&root, &AtomicBool::new(false), |_, _| {
                Ok(Page {
                    next: Some(0),
                    ..Page::default()
                })
            })
            .is_err()
        );
    }

    #[test]
    fn chooses_the_preferred_original_and_skips_an_unavailable_server_default() {
        let direct = |size: &str| Version {
            stream: Stream::Direct(size.into()),
            video_resolution: Some(size.into()),
            ..Version::default()
        };
        let versions = [Version::default(), direct("720p"), direct("4k")];
        assert_eq!(original_version(&versions, Resolution::Server), Some(1));
        assert_eq!(original_version(&versions, Resolution::Highest), Some(2));
        assert_eq!(original_version(&versions, Resolution::Lowest), Some(1));
        assert_eq!(original_version(&[], Resolution::Server), None);
    }
}
