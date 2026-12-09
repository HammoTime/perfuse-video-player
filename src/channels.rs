//! Clock-based TV and radio schedules built from the user's libraries.

use crate::media::{Item, Kind};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ChannelKind {
    Tv,
    Radio,
}

pub struct CatalogLibrary {
    pub server_key: String,
    pub library_id: String,
    pub items: Vec<Item>,
}

#[derive(Clone)]
pub struct Programme {
    pub server_key: Arc<str>,
    pub library_id: Arc<str>,
    pub item: Arc<Item>,
    pub chapter: Option<usize>,
    work: Arc<Work>,
    part: Part,
}

#[derive(Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Work {
    Movie(String, Option<u32>),
    Series(String),
    Book(String, String),
    Local(Arc<str>, Arc<str>, String),
}

#[derive(Clone, Eq, Hash, PartialEq)]
enum Part {
    Whole,
    Episode(u32, u32),
    NamedEpisode(Option<u32>, String),
    LocalEpisode(Arc<str>, Arc<str>, String),
    Chapter(usize, String),
}

impl Work {
    fn from_item(item: &Item, source: &(Arc<str>, Arc<str>)) -> Self {
        let title = item.title.trim();
        let series = item.series_title.as_deref().unwrap_or_default().trim();
        match item.kind {
            Kind::Movie if !title.is_empty() => Self::Movie(title.to_lowercase(), item.year),
            Kind::Audiobook if !title.is_empty() => {
                Self::Book(title.to_lowercase(), item.book.author.trim().to_lowercase())
            }
            Kind::Episode if !series.is_empty() => Self::Series(series.to_lowercase()),
            _ => {
                let id = item
                    .episode_parents
                    .as_deref()
                    .and_then(|p| p.series_id.as_ref())
                    .unwrap_or(&item.id);
                Self::Local(source.0.clone(), source.1.clone(), id.clone())
            }
        }
    }
}

impl Programme {
    pub fn same_work(&self, other: &Self) -> bool {
        self.work == other.work
    }

    pub fn same_programme(&self, other: &Self) -> bool {
        self.same_work(other) && self.part == other.part
    }

    pub fn title(&self) -> &str {
        self.chapter
            .map(|i| self.item.book.chapters[i].title.as_str())
            .filter(|title| !title.is_empty())
            .unwrap_or(&self.item.title)
    }

    pub fn start_ms(&self) -> u64 {
        self.chapter
            .map_or(0, |i| self.item.book.chapters[i].start_ms)
    }

    pub fn end_ms(&self) -> u64 {
        let duration = self.item.duration_ms.filter(|&ms| ms > 0);
        match self.chapter {
            Some(i) => self.item.book.chapters[i]
                .end_ms
                .min(duration.unwrap_or(u64::MAX)),
            None => duration.unwrap_or(0),
        }
    }
}

pub struct Channel {
    pub kind: ChannelKind,
    pub name: &'static str,
    // Cumulative, exclusive end times for a nonempty lineup.
    slots: Vec<(u128, Arc<Programme>)>,
    phase_ms: u128,
}

pub struct Airing<'a> {
    pub current: &'a Programme,
    pub next: &'a Programme,
    /// Position on the original item timeline, including the chapter's start.
    pub offset_ms: u64,
    /// Exclusive deadline on the Unix clock.
    pub ends_at_ms: u64,
}

impl Channel {
    fn slot_at(&self, unix_ms: u64) -> (usize, u128) {
        let cycle_ms = self.slots.last().unwrap().0;
        let position = (u128::from(unix_ms) + self.phase_ms) % cycle_ms;
        let index = self.slots.partition_point(|(end, _)| *end <= position);
        (index, position)
    }

    /// Join a refreshed guide at the end of an existing broadcast. Keep its
    /// clock unless the handover needs a different show, film or chapter.
    pub fn align_after(&mut self, boundary: u64, playing: &Channel) {
        // A metadata refresh may replace every Item, including its artwork,
        // while leaving the ordered broadcasts and their timing intact.
        if self.slots.len() == playing.slots.len()
            && self
                .slots
                .iter()
                .zip(&playing.slots)
                .all(|((end, a), (old_end, b))| {
                    end == old_end
                        && a.server_key == b.server_key
                        && a.library_id == b.library_id
                        && a.item.kind == b.item.kind
                        && a.item.id == b.item.id
                        && a.chapter == b.chapter
                        && a.start_ms() == b.start_ms()
                })
        {
            self.phase_ms = playing.phase_ms;
            return;
        }
        let previous = playing.at(boundary.saturating_sub(1)).current;
        let (index, position) = self.slot_at(boundary);
        let scheduled = &self.slots[index].1;
        if !scheduled.same_work(previous) {
            return;
        }
        let mut replacement = None;
        let repeated = scheduled.same_programme(previous);
        for step in 1..self.slots.len() {
            let next = (index + step) % self.slots.len();
            let candidate = &self.slots[next].1;
            if candidate.same_programme(previous) {
                continue;
            }
            if !candidate.same_work(previous) {
                replacement = Some(next);
                break;
            }
            if repeated && replacement.is_none() {
                replacement = Some(next);
            }
        }
        if let Some(next) = replacement {
            let start = next.checked_sub(1).map_or(0, |i| self.slots[i].0);
            let cycle = self.slots.last().unwrap().0;
            self.phase_ms = (self.phase_ms + cycle - position + start) % cycle;
        }
    }

    pub fn at(&self, unix_ms: u64) -> Airing<'_> {
        let (index, position) = self.slot_at(unix_ms);
        let (end, current) = &self.slots[index];
        let remaining = (end - position) as u64;
        Airing {
            current,
            next: &self.slots[(index + 1) % self.slots.len()].1,
            offset_ms: current.end_ms() - remaining,
            ends_at_ms: unix_ms.saturating_add(remaining),
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

type Theme = (&'static str, &'static [&'static str]);
const SCI_FI: Theme = (
    "Science Fiction & Fantasy",
    &["science fiction", "sci fi", "scifi", "fantasy"],
);
const TV: &[Theme] = &[
    ("Variety TV", &[]),
    ("Comedy", &["comedy", "sitcom"]),
    ("Drama", &["drama"]),
    ("Action & Adventure", &["action", "adventure"]),
    ("Crime & Mystery", &["crime", "mystery", "detective"]),
    SCI_FI,
    (
        "Family & Animation",
        &["family", "kids", "children", "animation", "anime"],
    ),
    ("Documentary", &["documentary", "documentaries"]),
    (
        "Horror & Thrillers",
        &["horror", "thriller", "thrillers", "suspense"],
    ),
];
const RADIO: &[Theme] = &[
    ("Book Radio", &[]),
    (
        "Talk & Ideas",
        &[
            "nonfiction",
            "non fiction",
            "essay",
            "essays",
            "interview",
            "interviews",
            "current affairs",
            "politics",
            "psychology",
            "self help",
            "business",
            "philosophy",
            // Match the whole Science tag so Science Fiction stays on its own station.
            "=science",
            "popular science",
            "science technology",
            "science and technology",
        ],
    ),
    (
        "History & Biography",
        &[
            "history",
            "biography",
            "biographies",
            "autobiography",
            "memoir",
            "memoirs",
        ],
    ),
    (
        "Mystery & Thrillers",
        &[
            "mystery",
            "mysteries",
            "crime",
            "detective",
            "thriller",
            "thrillers",
            "suspense",
        ],
    ),
    SCI_FI,
    ("Romance", &["romance"]),
    ("Classics", &["classic", "classics"]),
];

fn genre_words(genres: &[String]) -> String {
    // Spaces delimit whole words, pipes delimit whole tags.
    let mut words = String::new();
    for genre in genres {
        words.push_str("| ");
        for word in genre
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
        {
            words.push_str(&word.to_ascii_lowercase());
            words.push(' ');
        }
        words.push('|');
    }
    words
}

fn rank(seed: impl Hash, key: impl Hash) -> u64 {
    // An explicitly constructed hasher has the same seed across launches.
    let mut hash = DefaultHasher::new();
    (seed, key).hash(&mut hash);
    hash.finish()
}

/// Space each group's allotted turns around the entire cycle, including its seam.
fn rotation(mut counts: Vec<usize>) -> Vec<usize> {
    if counts.len() < 2 {
        return vec![0; counts.first().copied().unwrap_or(0)];
    }
    let (largest, &longest) = counts.iter().enumerate().max_by_key(|(_, n)| *n).unwrap();
    let others = counts.iter().sum::<usize>() - longest;
    let extra = longest.saturating_sub(others);
    counts[largest] -= extra;
    let mut order = Vec::with_capacity(counts.iter().sum());
    let mut waiting: BinaryHeap<_> = counts
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, Reverse(i)))
        .collect();
    let mut previous = None;
    while let Some((left, Reverse(i))) = waiting.pop() {
        order.push(i);
        waiting.extend(previous.take());
        if left > 1 {
            previous = Some((left - 1, Reverse(i)));
        }
    }
    // Also alternate when the last programme wraps back to the first.
    if order.first() == order.last() {
        let last = order.pop().unwrap();
        // No group exceeds half the cycle, so a gap between two others exists.
        let gap = order
            .windows(2)
            .position(|pair| !pair.contains(&last))
            .unwrap();
        order.insert(gap + 1, last);
    }
    if extra == 0 {
        return order;
    }
    // One group owns more than half the slots. Spread its unavoidable adjacent
    // turns uniformly rather than replaying programmes from smaller groups.
    let mut remainder = 0;
    let mut expanded = Vec::with_capacity(order.len() + extra);
    for i in order {
        expanded.push(i);
        if i == largest {
            remainder += extra;
            expanded.extend(std::iter::repeat_n(i, remainder / others));
            remainder %= others;
        }
    }
    expanded
}

fn mix<K: Hash + Ord>(
    groups: BTreeMap<K, Vec<Arc<Programme>>>,
    seed: impl Hash + Copy,
    skip_duplicates: bool,
) -> Vec<Arc<Programme>> {
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_cached_key(|(key, _)| rank(seed, key));
    interleave(
        groups.into_iter().map(|(_, entries)| entries).collect(),
        skip_duplicates,
    )
}

fn interleave(groups: Vec<Vec<Arc<Programme>>>, skip_duplicates: bool) -> Vec<Arc<Programme>> {
    let mut seen = HashSet::new();
    let mut queues: Vec<_> = groups.iter().map(|entries| entries.iter()).collect();
    rotation(groups.iter().map(Vec::len).collect())
        .into_iter()
        // A duplicate doesn't use up a library's turn, even if two servers have identical catalogues.
        .filter_map(|i| {
            queues[i]
                .find(|p| !skip_duplicates || seen.insert((&p.work, &p.part)))
                .cloned()
        })
        .collect()
}

fn space_works(programmes: Vec<Arc<Programme>>) -> Vec<Arc<Programme>> {
    if programmes
        .iter()
        .zip(programmes.iter().cycle().skip(1))
        .all(|(a, b)| !a.same_work(b))
    {
        return programmes;
    }
    // The same show or book can span libraries. Repair conflicts in the
    // combined rotation, preserving the library order of entries in each work.
    let mut positions = HashMap::new();
    let mut works: Vec<Vec<_>> = Vec::new();
    for p in programmes {
        let i = *positions.entry(p.work.clone()).or_insert_with(|| {
            works.push(Vec::new());
            works.len() - 1
        });
        works[i].push(p);
    }
    interleave(works, false)
}

struct WorkLineup {
    eligible: Vec<bool>,
    programmes: Vec<Arc<Programme>>,
}

// Reserve a different work for each station. Move an earlier reservation when
// that station has another choice and this one needs its work to get on air.
fn reserve_work(
    station: usize,
    candidates: &[Vec<usize>],
    owner: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    if std::mem::replace(&mut visited[station], true) {
        return false;
    }
    for &work in &candidates[station] {
        if owner[work].is_none() {
            owner[work] = Some(station);
            return true;
        }
    }
    for &work in &candidates[station] {
        if let Some(other) = owner[work]
            && reserve_work(other, candidates, owner, visited)
        {
            owner[work] = Some(station);
            return true;
        }
    }
    false
}

// Assign entire series, movies and books once across the guide. Independent
// station clocks can then run at their actual durations without collisions.
fn distribute_works(
    works: BTreeMap<Arc<Work>, WorkLineup>,
    station_count: usize,
) -> Vec<Vec<Arc<Programme>>> {
    let mut works: Vec<_> = works.into_iter().collect();
    works.sort_by_cached_key(|(work, lineup)| {
        (
            lineup.eligible.iter().filter(|&&yes| yes).count(),
            rank("station", work),
        )
    });
    let mut candidates = vec![Vec::new(); station_count];
    for (index, (_, lineup)) in works.iter().enumerate() {
        for (station, &eligible) in lineup.eligible.iter().enumerate() {
            if eligible {
                candidates[station].push(index);
            }
        }
    }

    let mut owner = vec![None; works.len()];
    let mut specialties: Vec<_> = (1..station_count).collect();
    specialties.sort_by_key(|&s| candidates[s].len());
    // Variety can use any work. Give specialties first claim on scarce genres.
    for station in specialties.into_iter().chain([0]) {
        reserve_work(
            station,
            &candidates,
            &mut owner,
            &mut vec![false; station_count],
        );
    }
    let mut counts = vec![0_usize; station_count];
    for &station in owner.iter().flatten() {
        counts[station] += 1;
    }
    let mut stations = vec![Vec::new(); station_count];
    for ((_, lineup), seed) in works.into_iter().zip(owner) {
        let station = seed.unwrap_or_else(|| {
            let station = (0..station_count)
                .filter(|&s| lineup.eligible[s])
                .min_by_key(|&s| (counts[s], s == 0))
                .expect("every work is eligible for Variety");
            counts[station] += 1;
            station
        });
        stations[station].extend(lineup.programmes);
    }
    stations
}

pub fn build_channels(kind: ChannelKind, libraries: Vec<CatalogLibrary>) -> Vec<Channel> {
    let themes = match kind {
        ChannelKind::Tv => TV,
        ChannelKind::Radio => RADIO,
    };
    let mut works = BTreeMap::new();
    let aliases: Vec<Vec<_>> = themes
        .iter()
        .map(|(_, aliases)| {
            aliases
                .iter()
                .map(|alias| match alias.strip_prefix('=') {
                    Some(tag) => format!("| {tag} |"),
                    None => format!(" {alias} "),
                })
                .collect()
        })
        .collect();
    for library in libraries {
        let key = (
            Arc::<str>::from(library.server_key),
            Arc::<str>::from(library.library_id),
        );
        for item in library.items {
            if item.id.is_empty() {
                continue;
            }
            let item = Arc::new(item);
            let work = Arc::new(Work::from_item(&item, &key));
            let programme = |chapter| {
                let part = match (item.kind, chapter) {
                    (_, Some(i)) => {
                        Part::Chapter(i, item.book.chapters[i].title.trim().to_lowercase())
                    }
                    (Kind::Episode, _) => match (item.season_number, item.index) {
                        (Some(s), Some(e)) => Part::Episode(s, e),
                        _ if !item.title.trim().is_empty() => {
                            Part::NamedEpisode(item.season_number, item.title.trim().to_lowercase())
                        }
                        _ => Part::LocalEpisode(key.0.clone(), key.1.clone(), item.id.clone()),
                    },
                    _ => Part::Whole,
                };
                Arc::new(Programme {
                    server_key: key.0.clone(),
                    library_id: key.1.clone(),
                    item: item.clone(),
                    chapter,
                    work: work.clone(),
                    part,
                })
            };
            let segments: Vec<_> = match (kind, item.kind) {
                (ChannelKind::Tv, Kind::Movie | Kind::Episode) => vec![programme(None)],
                (ChannelKind::Radio, Kind::Audiobook) => (0..item.book.chapters.len())
                    .map(|i| programme(Some(i)))
                    .collect(),
                _ => continue,
            };
            let segments: Vec<_> = segments
                .into_iter()
                .filter(|p| p.end_ms() > p.start_ms())
                .collect();
            if segments.is_empty() {
                continue;
            }
            let lineup = works.entry(work).or_insert_with(|| WorkLineup {
                eligible: vec![false; themes.len()],
                programmes: Vec::new(),
            });
            let genres = genre_words(&item.genres);
            for (eligible, aliases) in lineup.eligible.iter_mut().zip(&aliases) {
                *eligible = *eligible
                    || aliases.is_empty()
                    || aliases.iter().any(|alias| genres.contains(alias));
            }
            lineup.programmes.extend(segments);
        }
    }
    themes
        .iter()
        .zip(distribute_works(works, themes.len()))
        .filter_map(|((name, _), programmes)| {
            let mut libraries = BTreeMap::new();
            for p in programmes {
                let key = (p.server_key.clone(), p.library_id.clone());
                libraries
                    .entry(key)
                    .or_insert_with(BTreeMap::new)
                    .entry(p.work.clone())
                    .or_insert_with(Vec::new)
                    .push(p);
            }
            let groups = libraries
                .into_iter()
                .map(|(key, mut works)| {
                    for entries in works.values_mut() {
                        entries
                            .sort_by_cached_key(|p| rank(name, (&key, &p.item.id, p.start_ms())));
                        entries.dedup_by(|a, b| {
                            a.item.id == b.item.id && a.start_ms() == b.start_ms()
                        });
                    }
                    let programmes = mix(works, (name, &key), false);
                    (key, programmes)
                })
                .collect();
            let mut total = 0;
            let slots: Vec<_> = space_works(mix(groups, name, true))
                .into_iter()
                .map(|p| {
                    total += u128::from(p.end_ms() - p.start_ms());
                    (total, p)
                })
                .collect();
            (!slots.is_empty()).then(|| Channel {
                name,
                kind,
                slots,
                phase_ms: u128::from(rank(name, "phase")) % total,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Book, Chapter};
    use std::collections::BTreeSet;

    fn library(server: &str, items: Vec<Item>) -> CatalogLibrary {
        CatalogLibrary {
            server_key: server.into(),
            library_id: "1".into(),
            items,
        }
    }

    fn episode(id: &str, show: &str) -> Item {
        Item {
            id: id.into(),
            title: id.into(),
            series_title: Some(show.into()),
            kind: Kind::Episode,
            duration_ms: Some(43_001),
            genres: vec!["Sci-Fi & Fantasy".into()],
            ..Item::default()
        }
    }

    fn assert_distinct_on_air(channels: &[Channel]) {
        let mut now = 1_800_123_123_111;
        // Check both sides of every actual station handoff across multiple cycles.
        for _ in 0..128 {
            let boundary = channels.iter().map(|s| s.at(now).ends_at_ms).min().unwrap();
            for time in [now, boundary - 1, boundary] {
                let mut works = HashSet::new();
                assert!(
                    channels
                        .iter()
                        .all(|s| works.insert(&s.at(time).current.work))
                );
            }
            now = boundary;
        }
    }

    #[test]
    fn rotation_uses_every_slot_once_and_minimizes_adjacent_works_across_the_seam() {
        for counts in [vec![8, 8, 8, 9], vec![12, 1], vec![1, 1, 1]] {
            let order = rotation(counts.clone());
            let largest = *counts.iter().max().unwrap();
            let repeats = largest.saturating_sub(order.len() - largest);
            for (i, required) in counts.into_iter().enumerate() {
                assert_eq!(order.iter().filter(|&&group| group == i).count(), required);
            }
            assert_eq!(
                order
                    .iter()
                    .zip(order.iter().cycle().skip(1))
                    .filter(|(a, b)| a == b)
                    .count(),
                repeats
            );
        }
    }

    #[test]
    fn unequal_libraries_use_every_programme_once_and_rebuilding_keeps_the_same_clock() {
        let first = vec![
            episode("e1", "One"),
            episode("e2", "One"),
            episode("e3", "Two"),
        ];
        let second = vec![episode("e1", "Three")];
        let channels = build_channels(
            ChannelKind::Tv,
            vec![
                library("plex", first.clone()),
                library("jellyfin", second.clone()),
            ],
        );
        let rebuilt = build_channels(
            ChannelKind::Tv,
            vec![
                library("jellyfin", second),
                library("plex", first.into_iter().rev().collect()),
            ],
        );
        assert_eq!(
            channels.iter().map(|c| c.name).collect::<Vec<_>>(),
            ["Variety TV", "Science Fiction & Fantasy"]
        );
        assert_distinct_on_air(&channels);
        let mut all = BTreeSet::new();
        for (channel, rebuilt) in channels.iter().zip(&rebuilt) {
            let mut seen = BTreeSet::new();
            let mut now = 1_800_000_000_000;
            for _ in 0..channel.slots.len() + 1 {
                let airing = channel.at(now);
                let again = rebuilt.at(now);
                assert_eq!(airing.current.server_key, again.current.server_key);
                assert_eq!(airing.current.item.id, again.current.item.id);
                assert_eq!(airing.offset_ms, again.offset_ms);
                assert_eq!(airing.ends_at_ms, again.ends_at_ms);
                seen.insert((&airing.current.server_key, &airing.current.item.id));
                now = airing.ends_at_ms;
                assert_eq!(channel.at(now).offset_ms, 0);
                assert_eq!(channel.at(now).current.item.id, airing.next.item.id);
            }
            assert_eq!(channel.slots.len(), seen.len());
            for id in seen {
                assert!(all.insert(id));
            }
        }
        assert_eq!(all.len(), 4);
    }

    #[test]
    fn radio_switches_books_at_the_actual_chapter_boundary() {
        let book = |title: &str, chapters: &[(u64, u64)]| Item {
            id: title.into(),
            title: title.into(),
            kind: Kind::Audiobook,
            duration_ms: Some(90_000),
            genres: vec!["Non-Fiction / Memoirs".into()],
            book: Book {
                chapters: chapters
                    .iter()
                    .map(|&(start_ms, end_ms)| Chapter {
                        title: format!("Chapter at {start_ms}"),
                        start_ms,
                        end_ms,
                    })
                    .collect(),
                ..Book::default()
            },
            ..Item::default()
        };
        let channels = build_channels(
            ChannelKind::Radio,
            vec![library(
                "abs",
                vec![
                    book(
                        "North",
                        &[(10_000, 13_200), (62_000, 125_000), (40_000, 35_000)],
                    ),
                    book("South", &[(1_000, 4_777), (7_000, 12_000)]),
                    book("Empty", &[]),
                ],
            )],
        );
        assert_eq!(
            channels.iter().map(|c| c.name).collect::<Vec<_>>(),
            ["Talk & Ideas", "History & Biography"]
        );
        assert_distinct_on_air(&channels);
        for station in &channels {
            assert_eq!(station.slots.len(), 2);
            let mut time = 1_800_123_123_111;
            for _ in 0..station.slots.len() + 1 {
                let airing = station.at(time);
                assert!(!airing.current.same_programme(airing.next));
                assert!(airing.current.start_ms() <= airing.offset_ms);
                assert!(airing.offset_ms < airing.current.end_ms());
                assert!(airing.current.end_ms() <= 90_000);
                assert_eq!(
                    station.at(airing.ends_at_ms - 1).offset_ms,
                    airing.current.end_ms() - 1
                );
                time = airing.ends_at_ms;
                let next = station.at(time);
                assert_eq!(next.offset_ms, airing.next.start_ms());
                assert_eq!(next.current.title(), airing.next.title());
            }
        }
    }

    #[test]
    fn a_single_playable_film_and_its_copy_create_one_continuous_station() {
        let movie = Item {
            id: "movie".into(),
            title: "Only movie".into(),
            kind: Kind::Movie,
            duration_ms: Some(10),
            ..Item::default()
        };
        let empty = Item {
            duration_ms: None,
            ..movie.clone()
        };
        assert!(
            build_channels(
                ChannelKind::Radio,
                vec![library("plex", vec![movie.clone()])]
            )
            .is_empty()
        );
        let stations = build_channels(
            ChannelKind::Tv,
            vec![
                library("plex", vec![empty, movie.clone()]),
                library(
                    "jellyfin",
                    vec![Item {
                        id: "duplicate".into(),
                        ..movie
                    }],
                ),
            ],
        );
        assert_eq!(stations.len(), 1);
        let channel = &stations[0];
        assert_eq!(channel.name, "Variety TV");
        assert_eq!(channel.slots.len(), 1);
        let airing = channel.at(50);
        assert_eq!(airing.current.title(), "Only movie");
        assert_eq!(channel.at(airing.ends_at_ms).offset_ms, 0);
    }

    #[test]
    fn mirrored_libraries_share_turns_without_replaying_episodes_or_merging_remakes() {
        let items = vec![
            Item {
                index: Some(1),
                season_number: Some(2),
                ..episode("a", "North")
            },
            Item {
                index: Some(2),
                season_number: Some(2),
                genres: Vec::new(),
                ..episode("b", "North")
            },
            Item {
                id: "c".into(),
                title: "Arrival".into(),
                kind: Kind::Movie,
                year: Some(2016),
                duration_ms: Some(10),
                ..Item::default()
            },
            Item {
                id: "d".into(),
                title: "Arrival".into(),
                kind: Kind::Movie,
                year: Some(1996),
                duration_ms: Some(10),
                ..Item::default()
            },
        ];
        let copies = items
            .iter()
            .cloned()
            .map(|mut p| {
                p.id = format!("other-{}", p.id);
                p.title = p.title.to_uppercase();
                p.series_title = p.series_title.map(|s| s.to_lowercase());
                p
            })
            .collect();
        let channels = build_channels(
            ChannelKind::Tv,
            vec![library("plex", items), library("jellyfin", copies)],
        );
        assert_distinct_on_air(&channels);
        assert_eq!(channels.len(), 2);
        for channel in channels {
            let expected = 2;
            assert_eq!(channel.slots.len(), expected);
            assert_eq!(
                channel
                    .slots
                    .iter()
                    .filter(|(_, p)| p.server_key.as_ref() == "plex")
                    .count(),
                expected / 2
            );
            for (i, (_, p)) in channel.slots.iter().enumerate() {
                assert!(
                    channel.slots[i + 1..]
                        .iter()
                        .all(|(_, q)| !p.same_programme(q))
                );
                let next = &channel.slots[(i + 1) % expected].1;
                assert!(!p.same_programme(next));
                if channel.name == "Variety TV" {
                    assert!(!p.same_work(next));
                }
            }
        }
    }

    #[test]
    fn science_interviews_and_essays_play_on_talk_radio() {
        let books = ["Science", "Interviews", "Essays", "Science Fiction"].map(|tag| Item {
            id: tag.into(),
            title: tag.into(),
            kind: Kind::Audiobook,
            genres: vec![tag.into()],
            book: Book {
                chapters: vec![Chapter {
                    end_ms: 10_000,
                    ..Chapter::default()
                }],
                ..Book::default()
            },
            ..Item::default()
        });
        for book in books {
            let name = if book.title == "Science Fiction" {
                "Science Fiction & Fantasy"
            } else {
                "Talk & Ideas"
            };
            let stations = build_channels(ChannelKind::Radio, vec![library("abs", vec![book])]);
            assert_eq!(stations.len(), 1);
            assert_eq!(stations[0].name, name);
        }
    }

    #[test]
    fn overlapping_movies_fill_specialties_without_stealing_constrained_or_untagged_films() {
        let movie = |title: &str, genres: &[&str]| Item {
            title: title.into(),
            id: title.into(),
            kind: Kind::Movie,
            duration_ms: Some(125 + title.len() as u64),
            genres: genres.iter().map(|s| s.to_string()).collect(),
            ..Item::default()
        };
        let mut films = vec![
            movie("A", &["Comedy", "Drama", "Documentary"]),
            movie("BB", &["Comedy", "Drama", "Documentary"]),
        ];
        let build = |films| build_channels(ChannelKind::Tv, vec![library("plex", films)]);
        let scarce = build(films.clone());
        assert_eq!(scarce.len(), 2);
        assert_distinct_on_air(&scarce);
        films.push(movie("Only comedy", &["Comedy"]));
        films.push(movie("No tags", &[]));
        let channels = build(films);
        assert_eq!(
            channels.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["Variety TV", "Comedy", "Drama", "Documentary"]
        );
        assert_distinct_on_air(&channels);
        assert_eq!(channels[0].at(0).current.title(), "No tags");
        assert_eq!(channels[1].at(0).current.title(), "Only comedy");
    }
}
