use super::*;
use perfuse::channels::{CatalogLibrary, Channel, ChannelKind, Programme, build_channels, now_ms};
use perfuse::metadata::{
    chapters,
    search::{File, Title},
};
use search_cache::ChannelIndex;
use std::sync::atomic::AtomicBool;

#[derive(Clone)]
struct Input {
    server_key: String,
    name: String,
    library: Library,
    source: Source,
    online: bool,
    titles: Option<Arc<Vec<Title>>>,
    preview: bool,
    unavailable: bool,
    file: Option<File>,
    chapters: Option<Arc<chapters::Cache>>,
    unsaved_preview: bool,
}

impl Input {
    fn same_library(&self, other: &Self) -> bool {
        self.server_key == other.server_key
            && self.library.id == other.library.id
            && self.library.kind == other.library.kind
            && Arc::ptr_eq(&self.source, &other.source)
    }

    fn same_titles(&self, other: &Self) -> bool {
        self.preview == other.preview
            && match (&self.titles, &other.titles) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Default)]
struct Listing {
    channels: Vec<Arc<Channel>>,
    errors: Vec<String>,
}

fn accept_channels(channels: Vec<Channel>, tuned: Option<(&Channel, u64)>) -> Vec<Arc<Channel>> {
    channels
        .into_iter()
        .map(|mut channel| {
            if let Some((playing, boundary)) = tuned
                && playing.kind == channel.kind
                && playing.name == channel.name
            {
                channel.align_after(boundary, playing);
            }
            Arc::new(channel)
        })
        .collect()
}

fn build_guide(
    kind: ChannelKind,
    inputs: Vec<Input>,
    refresh: bool,
    cancel: &AtomicBool,
    tx: &Sender<Update>,
    ctx: &egui::Context,
) {
    let cancelled = || cancel.load(Ordering::Relaxed);
    let mut libraries = Vec::new();
    let mut errors = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        if cancelled() {
            return;
        }
        let name = format!("{} · {}", input.name, input.library.title);
        let Some(titles) = &input.titles else {
            if input.unavailable {
                errors.push(format!("{name} is unavailable."));
            }
            continue;
        };
        let library = |items| CatalogLibrary {
            server_key: input.server_key.clone(),
            library_id: input.library.id.clone(),
            items,
        };
        let items = if kind == ChannelKind::Tv {
            media::tv_catalog(&input.library, titles)
        } else {
            let previous = input
                .chapters
                .or_else(|| input.file.as_ref()?.load_chapters().map(Arc::new));
            chapters::radio_catalog(
                input.source.as_ref(),
                &input.library,
                titles,
                previous.as_deref(),
                refresh && !input.preview,
                cancelled,
                |items| {
                    if !cancelled() {
                        let _ =
                            tx.send(Update::Preview(build_channels(kind, vec![library(items)])));
                        ctx.request_repaint();
                    }
                },
            )
            .map(|(items, cache)| {
                let changed = cache.changed() || input.unsaved_preview;
                if input.preview
                    && let Some(mut prior) = previous
                {
                    Arc::make_mut(&mut prior).extend_preview(&cache);
                    let _ = tx.send(Update::Chapters(i, prior, changed));
                } else {
                    let _ = tx.send(Update::Chapters(i, Arc::new(cache), changed));
                }
                items
            })
        };
        match items {
            Ok(items) => libraries.push(library(items)),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    if !cancelled() {
        let _ = tx.send(Update::Complete(build_channels(kind, libraries), errors));
        ctx.request_repaint();
    }
}

enum Update {
    Preview(Vec<Channel>),
    Chapters(usize, Arc<chapters::Cache>, bool),
    Complete(Vec<Channel>, Vec<String>),
}

#[derive(Default)]
struct Guide {
    inputs: Vec<Input>,
    listing: Listing,
    pending: Option<Receiver<Update>>,
    indexing: bool,
    refresh_chapters: bool,
    cancel: Arc<AtomicBool>,
}

impl Drop for Guide {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Tune {
    source: Source,
    item: Arc<Item>,
    at_ms: u64,
    ends_at_ms: u64,
    reply: Receiver<media::SourceResult<Item>>,
}

#[derive(Default)]
pub(super) struct Live {
    pub guide: Option<ChannelKind>,
    pub station: Option<Arc<Channel>>,
    guides: HashMap<ChannelKind, Guide>,
    tune: Option<Tune>,
    next_check: Option<Instant>,
    revision: u64,
}

pub(super) struct GuideRow<'a> {
    pub station: &'a Arc<Channel>,
    pub current: &'a Programme,
    pub ends_at_ms: u64,
    pub upcoming: Option<&'a Programme>,
    pub held: bool,
}

impl Live {
    pub fn channels(&self, kind: ChannelKind) -> &[Arc<Channel>] {
        self.guides.get(&kind).map_or(&[], |g| &g.listing.channels)
    }

    fn tuned_until(&self, now: u64, player_end: Option<u64>) -> Option<u64> {
        let station = self.station.as_ref()?;
        let end = self
            .tune
            .as_ref()
            .map(|t| t.ends_at_ms)
            .or(player_end)
            .unwrap_or_else(|| station.at(now).ends_at_ms);
        (now < end).then_some(end)
    }

    pub fn guide_rows(
        &self,
        kind: ChannelKind,
        now: u64,
        player_end: Option<u64>,
    ) -> impl Iterator<Item = GuideRow<'_>> {
        let latest = self.channels(kind);
        let tuned = self
            .station
            .as_ref()
            .filter(|s| s.kind == kind)
            .zip(self.tuned_until(now, player_end));
        let removed = tuned.filter(|(s, _)| latest.iter().all(|c| c.name != s.name));
        // A catalogue refresh can move the currently playing series to another genre.
        // Reserve it until the actual playback boundary, even if its station disappeared.
        let reservation = tuned.map(|(s, end)| (s.at(end - 1).current, end));
        latest
            .iter()
            .map(|c| (c, Some(c)))
            .chain(removed.map(|(s, _)| (s, None)))
            .map(move |(station, latest)| {
                let playing = tuned.filter(|(s, _)| s.name == station.name);
                let (station, time) = playing.map_or((station, now), |(s, end)| (s, end - 1));
                let airing = station.at(time);
                let mut upcoming = latest.map(|c| {
                    if Arc::ptr_eq(c, station) {
                        airing.next
                    } else {
                        c.at(airing.ends_at_ms).current
                    }
                });
                let mut held = false;
                if playing.is_none()
                    && let Some((reserved, end)) = reservation
                {
                    held = airing.current.same_work(reserved);
                    if airing.ends_at_ms < end {
                        upcoming = upcoming.filter(|p| !p.same_work(reserved));
                    }
                }
                GuideRow {
                    station,
                    current: airing.current,
                    ends_at_ms: airing.ends_at_ms,
                    upcoming,
                    held,
                }
            })
    }

    pub fn errors(&self, kind: ChannelKind) -> &[String] {
        self.guides.get(&kind).map_or(&[], |g| &g.listing.errors)
    }

    pub fn loading(&self, kind: ChannelKind) -> bool {
        self.guides
            .get(&kind)
            .is_some_and(|g| g.indexing || g.pending.is_some())
    }

    pub fn tuning_station(&self, kind: ChannelKind) -> Option<&'static str> {
        self.tune.as_ref()?;
        self.station
            .as_ref()
            .filter(|s| s.kind == kind)
            .map(|s| s.name)
    }

    #[cfg(test)]
    pub fn set_guide_fixture(&mut self, kind: ChannelKind, channels: Vec<Arc<Channel>>) {
        self.guide = Some(kind);
        self.next_check = Some(Instant::now() + Duration::from_secs(60));
        let guide = self.guides.entry(kind).or_default();
        guide.pending = None;
        guide.listing.channels = channels;
    }
}

impl App {
    pub(super) fn open_channel_guide(&mut self, kind: ChannelKind, ctx: &egui::Context) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.busy = false;
        self.refreshing = false;
        self.overview = false;
        self.connection_open = false;
        self.book.full = false;
        self.detail = None;
        self.history.clear();
        self.selected_library = None;
        self.location = None;
        self.error = None;
        self.live.guide = Some(kind);
        self.sync_channel_guide(kind, ctx);
    }

    pub(super) fn reload_channel_guide(&mut self, kind: ChannelKind, ctx: &egui::Context) {
        if self.live.loading(kind) {
            return;
        }
        if let Some(guide) = self.live.guides.get_mut(&kind)
            && let Some(index) = &mut self.search_index
        {
            for input in &guide.inputs {
                index.refresh_library(&input.source, &input.library);
            }
            guide.refresh_chapters = true;
        }
        self.sync_channel_guide(kind, ctx);
    }

    fn sync_channel_guide(&mut self, kind: ChannelKind, ctx: &egui::Context) {
        let index = self.search_index.get_or_insert_with(Default::default);
        let mut inputs = Vec::new();
        let mut indexing = false;
        for server in &self.servers {
            for library in server.libraries() {
                if library.kind.is_audio() != (kind == ChannelKind::Radio) {
                    continue;
                }
                let status = if server.online && !server.expired {
                    index.channel_index(&server.source, &library)
                } else {
                    ChannelIndex::Unavailable
                };
                let (titles, preview, unavailable) = match status {
                    ChannelIndex::Ready(rows, refreshing) => {
                        indexing |= refreshing;
                        (Some(rows), false, false)
                    }
                    ChannelIndex::Preview(rows) => {
                        indexing = true;
                        (Some(rows), true, false)
                    }
                    ChannelIndex::Pending => {
                        indexing = true;
                        (None, false, false)
                    }
                    ChannelIndex::Unavailable => (None, false, true),
                };
                inputs.push(Input {
                    server_key: prefs::preference_scope(&server.session),
                    name: server.name(),
                    source: server.source.clone(),
                    file: index.channel_file(&server.source, &library),
                    library,
                    online: server.online && !server.expired,
                    titles,
                    preview,
                    unavailable,
                    chapters: None,
                    unsaved_preview: false,
                });
            }
        }
        inputs.sort_by(|a, b| (&a.server_key, &a.library.id).cmp(&(&b.server_key, &b.library.id)));

        let guide = self.live.guides.entry(kind).or_default();
        guide.indexing = indexing;
        let revoked = guide.inputs.iter().any(|old| {
            !inputs.iter().any(|i| {
                i.same_library(old)
                    && i.file == old.file
                    && (!old.online || i.online)
                    && (old.unavailable || !i.unavailable)
            })
        });
        if !revoked {
            // Finish a cold chapter batch before consuming newer title pages. The
            // next build can then reuse every book this one has already fetched.
            let same = inputs.len() == guide.inputs.len()
                && inputs.iter().zip(&guide.inputs).all(|(a, b)| {
                    a.same_library(b)
                        && a.online == b.online
                        && a.unavailable == b.unavailable
                        && a.same_titles(b)
                });
            if guide.pending.is_some()
                || (guide.refresh_chapters && indexing)
                || (same && !guide.refresh_chapters)
            {
                return;
            }
            if self.live.guide != Some(kind)
                && !self.live.station.as_ref().is_some_and(|s| s.kind == kind)
            {
                return;
            }
        }
        for input in &mut inputs {
            if !input.unavailable
                && let Some(old) = guide.inputs.iter().find(|o| input.same_library(o))
            {
                input.chapters = old.chapters.clone();
                input.unsaved_preview = old.unsaved_preview
                    || (old.chapters.is_some() && input.file.is_some() && input.file != old.file);
            }
        }
        let refresh = guide.refresh_chapters;
        guide.refresh_chapters = false;
        if revoked {
            guide.cancel.store(true, Ordering::Relaxed);
            guide.cancel = Arc::default();
            guide.pending = None;
            guide.listing = Listing::default();
        }
        let needed = self.live.guide == Some(kind)
            || self.live.station.as_ref().is_some_and(|s| s.kind == kind);
        if !needed {
            self.live.guides.remove(&kind);
            return;
        }
        guide.inputs = inputs.clone();
        if inputs.iter().any(|i| i.titles.is_some() || i.unavailable) {
            let (tx, rx) = mpsc::channel();
            guide.pending = Some(rx);
            let cancel = guide.cancel.clone();
            let ctx = ctx.clone();
            tasks::spawn(move || build_guide(kind, inputs, refresh, &cancel, &tx, &ctx));
        }
        if revoked && self.live.station.as_ref().is_some_and(|s| s.kind == kind) {
            self.stop_channel(ctx);
        }
    }

    pub(super) fn poll_channel_catalog(&mut self, ctx: &egui::Context) {
        if self.live.guides.is_empty() {
            return;
        }
        let now = Instant::now();
        let revision = self.search_index.as_ref().map_or(0, |i| i.revision());
        if self.live.revision != revision || self.live.next_check.is_none_or(|next| next <= now) {
            self.live.revision = revision;
            self.live.next_check = Some(now + Duration::from_secs(1));
            for kind in [ChannelKind::Tv, ChannelKind::Radio] {
                if self.live.guides.contains_key(&kind) {
                    self.sync_channel_guide(kind, ctx);
                }
            }
        }
        // Publish the same adjusted timeline to both the guide and the player.
        // A pending tune already belongs to its new programme at rollover.
        let until = self.live.tuned_until(
            now_ms(),
            self.playback.live.as_ref().map(|p| p.ends_at_unix_ms),
        );
        let tuned = self.live.station.as_deref().zip(until);
        for guide in self.live.guides.values_mut() {
            while let Some(rx) = &guide.pending {
                match rx.try_recv() {
                    Ok(Update::Preview(channels)) => {
                        if guide.listing.channels.is_empty() {
                            guide.listing.channels = accept_channels(channels, tuned);
                        }
                    }
                    Ok(Update::Chapters(i, cache, changed)) => {
                        let input = &mut guide.inputs[i];
                        if !input.preview
                            && changed
                            && let Some(index) = &mut self.search_index
                        {
                            index.save_chapters(&input.source, &input.library, cache.clone());
                        }
                        input.unsaved_preview = input.preview && changed;
                        input.chapters = Some(cache);
                    }
                    Ok(Update::Complete(channels, errors)) => {
                        guide.listing = Listing {
                            channels: accept_channels(channels, tuned),
                            errors,
                        };
                        guide.pending = None;
                        self.live.next_check = None;
                        ctx.request_repaint();
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        guide
                            .listing
                            .errors
                            .push("Channel loading stopped. Refresh to try again.".into());
                        guide.pending = None;
                    }
                }
            }
        }
    }

    pub(super) fn cancel_channel_tune(&mut self) {
        self.live.tune = None;
        self.live.station = None;
    }

    pub(super) fn tune_channel(&mut self, ctx: &egui::Context, channel: Arc<Channel>) {
        self.stop_channel(ctx);
        self.live.station = Some(channel);
        self.request_station_program(ctx, now_ms());
    }

    fn channel_source(
        &self,
        kind: ChannelKind,
        program: &perfuse::channels::Programme,
    ) -> Option<Source> {
        let input = self.live.guides.get(&kind)?.inputs.iter().find(|i| {
            i.online
                && !i.unavailable
                && i.server_key == program.server_key.as_ref()
                && i.library.id == program.library_id.as_ref()
        })?;
        self.servers
            .iter()
            .any(|s| {
                s.online
                    && Arc::ptr_eq(&s.source, &input.source)
                    && s.sections.iter().any(|l| l.id == input.library.id)
                    && !s.prefs.hidden.contains(&input.library.id)
            })
            .then(|| input.source.clone())
    }

    pub(super) fn advance_channel(&mut self, ctx: &egui::Context, ends_at_unix_ms: u64) {
        if self.live.tune.is_some() {
            return;
        }
        // Finish the current programme before adopting a more complete guide.
        if let Some(old) = &self.live.station {
            if let Some(latest) = self
                .live
                .channels(old.kind)
                .iter()
                .find(|c| c.name == old.name)
            {
                self.live.station = Some(latest.clone());
            } else if !self.live.loading(old.kind) {
                self.channel_tune_failed(ctx, "This station is no longer available.".into());
                return;
            }
        }
        self.request_station_program(ctx, now_ms().max(ends_at_unix_ms));
    }

    fn request_station_program(&mut self, ctx: &egui::Context, at_ms: u64) {
        let Some(station) = &self.live.station else {
            return;
        };
        let airing = station.at(at_ms);
        let Some(source) = self.channel_source(station.kind, airing.current) else {
            self.channel_tune_failed(ctx, "The scheduled library is unavailable.".into());
            return;
        };
        let (tx, reply) = mpsc::channel();
        self.live.tune = Some(Tune {
            source: source.clone(),
            item: airing.current.item.clone(),
            at_ms,
            ends_at_ms: airing.ends_at_ms,
            reply,
        });
        let id = airing.current.item.id.clone();
        let ctx = ctx.clone();
        tasks::spawn(move || {
            let _ = tx.send(source.item(&id));
            ctx.request_repaint();
        });
    }

    fn channel_tune_failed(&mut self, ctx: &egui::Context, error: String) {
        if self.playback.live.is_some() {
            self.stop_channel(ctx);
        } else {
            self.cancel_channel_tune();
        }
        self.error = Some(error);
    }

    pub(super) fn poll_channel_tune(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(pending) = &self.live.tune else {
            return;
        };
        if self.playback.live.is_none()
            && (self.live.guide != self.live.station.as_ref().map(|s| s.kind)
                || self.connection_open)
        {
            self.cancel_channel_tune();
            return;
        }
        let result = match pending.reply.try_recv() {
            Ok(item) => item,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Could not load the scheduled programme.".into())
            }
        };
        let pending = self.live.tune.take().unwrap();
        let Some(station) = &self.live.station else {
            return;
        };
        let now = now_ms().max(pending.at_ms);
        if now >= pending.ends_at_ms {
            self.advance_channel(ctx, now);
            return;
        }
        let airing = station.at(now);
        if !self
            .channel_source(station.kind, airing.current)
            .is_some_and(|source| Arc::ptr_eq(&source, &pending.source))
        {
            self.channel_tune_failed(ctx, "The scheduled library is unavailable.".into());
            return;
        }
        match result {
            Ok(item)
                if item.id == pending.item.id
                    && item.kind == pending.item.kind
                    && item
                        .library_id
                        .as_deref()
                        .is_none_or(|id| id == airing.current.library_id.as_ref()) =>
            {
                let program = player::LiveProgram {
                    position_ms: airing.offset_ms,
                    end_ms: airing.current.end_ms(),
                    ends_at_unix_ms: airing.ends_at_ms,
                    station: station.name.into(),
                };
                self.start_channel_program(ctx, frame, pending.source, item, program);
            }
            Ok(_) => {
                self.channel_tune_failed(ctx, "The server returned a different programme.".into())
            }
            Err(e) => {
                self.channel_tune_failed(ctx, format!("Could not tune to {}. {e}", station.name))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclassified_airing_reserves_its_series_until_the_playing_station_ends() {
        let kind = ChannelKind::Tv;
        let schedule = |genre: &str| {
            build_channels(
                kind,
                vec![CatalogLibrary {
                    server_key: "server".into(),
                    library_id: "library".into(),
                    items: [1, 2]
                        .map(|i| Item {
                            id: format!("episode-{i}"),
                            title: format!("Episode {i}"),
                            kind: Kind::Episode,
                            series_title: Some("One series".into()),
                            index: Some(i),
                            season_number: Some(1),
                            genres: vec![genre.into()],
                            duration_ms: Some(60_000),
                            ..Default::default()
                        })
                        .into(),
                }],
            )
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>()
        };
        let old = schedule("Comedy")
            .into_iter()
            .find(|s| s.name == "Comedy")
            .unwrap();
        let end = old.at(10_000).ends_at_ms;
        let mut live = Live::default();
        live.set_guide_fixture(kind, schedule("Drama"));
        live.station = Some(old.clone());
        let rows: Vec<_> = live.guide_rows(kind, end - 1, Some(end)).collect();
        let playing = rows.iter().find(|r| !r.held).unwrap();
        assert!(Arc::ptr_eq(playing.station, &old));
        assert!(playing.upcoming.is_none());
        assert!(
            rows.iter()
                .find(|r| r.station.name == "Drama")
                .unwrap()
                .held
        );
        assert_eq!(rows.iter().filter(|r| !r.held).count(), 1);
        let mut rows = live.guide_rows(kind, end, Some(end));
        let drama = rows.find(|r| r.station.name == "Drama").unwrap();
        assert!(!drama.held);
        assert!(Arc::ptr_eq(drama.station, &live.channels(kind)[0]));
    }

    #[test]
    fn refreshed_station_hands_over_without_repeating_the_outgoing_programme() {
        for kind in [Kind::Movie, Kind::Episode] {
            let schedule_with_art = |count: u32, art: &str| {
                let items = (1..=count)
                    .map(|i| Item {
                        id: i.to_string(),
                        title: format!("Programme {i}"),
                        art: Some(art.into()),
                        kind,
                        series_title: (kind == Kind::Episode).then(|| "One series".into()),
                        index: Some(i),
                        season_number: Some(1),
                        duration_ms: Some(1000),
                        ..Default::default()
                    })
                    .collect();
                build_channels(
                    ChannelKind::Tv,
                    vec![CatalogLibrary {
                        server_key: "server".into(),
                        library_id: "library".into(),
                        items,
                    }],
                )
            };
            let schedule = |count| schedule_with_art(count, "original");
            let old = schedule(2).remove(0);
            let canonical = schedule(3).remove(0);
            let handover = |collision: bool| {
                // The two- and three-slot schedules align again every six seconds.
                (0..6)
                    .map(|i| old.at(0).ends_at_ms + 1000 * i)
                    .find(|&boundary| {
                        old.at(boundary - 1)
                            .current
                            .same_programme(canonical.at(boundary).current)
                            == collision
                    })
                    .unwrap()
            };
            let boundary = handover(true);
            let outgoing = old.at(boundary - 1).current;
            let updated = accept_channels(schedule(3), Some((&old, boundary))).remove(0);
            let next = updated.at(boundary);
            assert!(!outgoing.same_programme(next.current));
            assert_eq!(next.offset_ms, next.current.start_ms());
            // Publishing new artwork for an unchanged rotation preserves the
            // previously adjusted station clock through subsequent broadcasts.
            let refreshed = accept_channels(
                schedule_with_art(3, "revised"),
                Some((&updated, next.ends_at_ms)),
            )
            .remove(0);
            for i in 0..6 {
                let time = next.ends_at_ms + i * 1000 + 263;
                let before = updated.at(time);
                let after = refreshed.at(time);
                assert!(after.current.same_programme(before.current));
                assert_eq!(after.offset_ms, before.offset_ms);
                assert_eq!(after.ends_at_ms, before.ends_at_ms);
                assert_eq!(after.current.item.art.as_deref(), Some("revised"));
            }
            // A compatible handover keeps the catalogue's original timestamp.
            let boundary = handover(false);
            let compatible = accept_channels(schedule(3), Some((&old, boundary))).remove(0);
            assert_eq!(
                compatible.at(boundary).offset_ms,
                canonical.at(boundary).offset_ms
            );
            assert!(
                compatible
                    .at(boundary)
                    .current
                    .same_programme(canonical.at(boundary).current)
            );
        }
    }
}
