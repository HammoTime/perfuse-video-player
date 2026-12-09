use super::*;
use perfuse::{
    channels::{ChannelKind, now_ms},
    media::{Capabilities, MediaSource, Playback, Progress, SourceResult},
};
use std::sync::{Mutex, atomic::AtomicUsize};

// Both providers use the same origin, library ID and movie ID. Only the source differs.
struct ChannelSource {
    kind: ServerKind,
    details: Sender<(ServerKind, String, Sender<()>)>,
    library_reads: AtomicUsize,
    book_revision: AtomicU64,
    chapter_batches: Mutex<Vec<Vec<String>>>,
    warmup_gate: Mutex<Option<Receiver<()>>>,
}

impl ChannelSource {
    fn attach(
        app: &mut App,
        kind: ServerKind,
        details: Sender<(ServerKind, String, Sender<()>)>,
    ) -> Arc<Self> {
        let source = Arc::new(Self {
            kind,
            details,
            library_reads: AtomicUsize::new(0),
            book_revision: AtomicU64::new(1),
            chapter_batches: Mutex::default(),
            warmup_gate: Mutex::default(),
        });
        let session = session::Session {
            kind,
            server: source.address().into(),
            token: "synthetic".into(),
            client_id: "guide-test".into(),
        };
        let mut server = Server::new(session, source.clone(), source.libraries().unwrap(), false);
        server.prefs.hidden.push("hidden".into());
        app.servers.push(server);
        source
    }

    fn book(&self, id: &str) -> Item {
        let revision = if id == "1" {
            self.book_revision.load(Ordering::Relaxed)
        } else {
            1
        };
        Item {
            id: id.into(),
            title: format!("Book {id}"),
            kind: Kind::Audiobook,
            library_id: Some("shared".into()),
            duration_ms: Some(60_000),
            book: Book {
                updated_at: Some(revision),
                num_chapters: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn wait_at_gate(&self) {
        let gate = self.warmup_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.recv_timeout(Duration::from_secs(15)).unwrap();
        }
    }
}

impl MediaSource for ChannelSource {
    fn address(&self) -> &str {
        "http://media.example.test"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn libraries(&self) -> SourceResult<Vec<Library>> {
        Ok(["shared", "hidden"]
            .map(|id| Library {
                id: id.into(),
                title: id.into(),
                kind: if self.kind == ServerKind::Audiobookshelf {
                    LibraryKind::Audiobooks
                } else {
                    LibraryKind::Movies
                },
            })
            .to_vec())
    }
    fn browse(&self, scope: &Browse, _: &str, offset: usize) -> SourceResult<Page> {
        let Browse::Library(library) = scope else {
            return Ok(Page::default());
        };
        self.library_reads.fetch_add(1, Ordering::Relaxed);
        if library.id != "shared" {
            return Err("A hidden library was scanned".into());
        }
        let slow = self.warmup_gate.lock().unwrap().is_some();
        if self.kind == ServerKind::Audiobookshelf {
            let count = if slow { 13 } else { 2 };
            return Ok(Page::new(
                (1..=count).map(|id| self.book(&id.to_string())).collect(),
                offset,
                Some(count),
            ));
        }
        if offset > 0 {
            self.wait_at_gate();
        }
        // A cold preview can form a rotation from the first two films while the last page waits.
        let count = if slow && offset == 0 { 2 } else { 1 };
        Ok(Page::new(
            (1 + offset..=count + offset)
                .map(|id| Item {
                    id: id.to_string(),
                    title: if id == 1 {
                        self.kind.plugin().name.into()
                    } else {
                        format!("Film {id}")
                    },
                    kind: Kind::Movie,
                    duration_ms: Some(3_600_000),
                    ..Default::default()
                })
                .collect(),
            offset,
            Some(if slow { 3 } else { 1 }),
        ))
    }
    fn chapter_batch(&self, _: &Library, ids: &[&str]) -> SourceResult<Vec<Item>> {
        let batch_number = {
            let mut batches = self.chapter_batches.lock().unwrap();
            batches.push(ids.iter().map(|id| (*id).to_owned()).collect());
            batches.len()
        };
        if batch_number == 2 {
            self.wait_at_gate();
        }
        Ok(ids
            .iter()
            .map(|id| {
                let mut item = self.book(id);
                item.book.chapters.push(Chapter {
                    start_ms: 0,
                    end_ms: 60_000,
                    title: format!("Chapter {id} revision {}", item.book.updated_at.unwrap()),
                });
                item
            })
            .collect())
    }
    fn item(&self, id: &str) -> SourceResult<Item> {
        let (release, wait) = mpsc::channel();
        self.details
            .send((self.kind, id.to_owned(), release))
            .unwrap();
        wait.recv_timeout(Duration::from_secs(10)).unwrap();
        Ok(Item {
            id: id.into(),
            kind: Kind::Movie,
            library_id: Some("hidden".into()),
            ..Default::default()
        })
    }
    fn cached_artwork(&self, _: &str) -> Option<image::RgbaImage> {
        None
    }
    fn artwork(&self, _: &str) -> SourceResult<image::RgbaImage> {
        unreachable!("station items have no artwork")
    }
    fn playback(&self, _: &Item, _: &Version, _: usize) -> SourceResult<Playback> {
        unreachable!("test replies stop before native playback")
    }
    fn report(&self, _: &Item, _: &Version, _: Progress) -> SourceResult<()> {
        unreachable!("live playback must not change watched progress")
    }
}

fn wait_for(harness: &mut Harness<'_, App>, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        harness.step();
        if ready(harness.state()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the fixture timed out waiting for the catalog"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn live_guide_resolves_colliding_ids_on_the_scheduled_source_and_drops_cancelled_tunes() {
    let mut harness = app_harness([860.0, 620.0], 1.0 / 60.0);
    let ctx = harness.ctx.clone();
    let (details, requests) = mpsc::channel();
    let app = harness.state_mut();
    let sources = [ServerKind::Plex, ServerKind::Jellyfin]
        .map(|kind| ChannelSource::attach(app, kind, details.clone()));
    app.activate(0);
    app.search_index = Some(Default::default());
    // Let global search finish its normal background indexing before the first guide open.
    wait_for(&mut harness, |app| {
        let index = app.search_index.as_ref().unwrap();
        ["Plex", "Jellyfin"]
            .iter()
            .all(|query| index.search(&app.servers, query, 1).total == 1)
    });
    harness
        .state_mut()
        .open_channel_guide(ChannelKind::Tv, &ctx);
    wait_for(&mut harness, |app| !app.live.loading(ChannelKind::Tv));

    let app = harness.state_mut();
    assert!(app.live.errors(ChannelKind::Tv).is_empty());
    let channel = app.live.channels(ChannelKind::Tv)[0].clone();
    let now = now_ms();
    let airing = channel.at(now);
    assert_ne!(airing.current.item.title, airing.next.item.title);
    assert_eq!(airing.current.item.id, airing.next.item.id);
    let previous = if airing.current.item.title == "Plex" {
        1
    } else {
        0
    };
    app.activate(previous);
    app.open_channel_guide(ChannelKind::Tv, &ctx);
    let expect_request = |earliest| {
        let (source, id, release) = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(id, "1");
        // Both ends of the observation window are valid if the clock crossed a slot boundary.
        assert!(
            [earliest, now_ms()]
                .iter()
                .any(|&time| channel.at(time).current.item.title == source.plugin().name)
        );
        release
    };
    app.tune_channel(&ctx, channel.clone());
    let release = expect_request(now);
    app.back(&ctx);
    harness.step();
    assert!(harness.state().live.station.is_none());
    release.send(()).unwrap();

    // Mimic a worker finishing the preceding slot at the scheduled boundary.
    let app = harness.state_mut();
    app.live.station = Some(channel.clone());
    app.playback.live = Some(player::LiveProgram {
        position_ms: 0,
        end_ms: 3_600_000,
        ends_at_unix_ms: now - airing.offset_ms,
        station: channel.name.into(),
    });
    let mut player = player::Player::test_stub();
    let (finished, events) = mpsc::channel();
    player.events = events;
    app.playback.player = Some(player);
    finished.send(player::Event::Finished(Ok(()))).unwrap();
    let sample = now_ms();
    harness.step();
    let release = expect_request(sample);
    assert!(harness.state().error.is_none());
    release.send(()).unwrap();
    wait_for(&mut harness, |app| app.error.is_some());
    assert_eq!(
        harness.state().error.as_deref(),
        Some("The server returned a different programme.")
    );
    assert!(harness.state().playback.player.is_none());
    assert!(harness.state().live.station.is_none());
    assert_eq!(harness.state().active, Some(previous));
    for source in &sources {
        assert_eq!(
            source.library_reads.load(Ordering::Relaxed),
            1,
            "opening TV, tuning and rolling over must reuse the shared index"
        );
    }
}

#[test]
fn radio_refresh_fetches_chapters_only_for_new_or_changed_books() {
    let kind = ChannelKind::Radio;
    let mut harness = app_harness([860.0, 620.0], 1.0 / 60.0);
    let ctx = harness.ctx.clone();
    let (details, _requests) = mpsc::channel();
    let app = harness.state_mut();
    let source = ChannelSource::attach(app, ServerKind::Audiobookshelf, details);
    app.activate(0);
    app.open_channel_guide(kind, &ctx);
    wait_for(&mut harness, |app| {
        !app.live.loading(kind) && !app.live.channels(kind).is_empty()
    });
    assert_eq!(source.library_reads.load(Ordering::Relaxed), 1);
    {
        let batches = source.chapter_batches.lock().unwrap();
        assert_eq!(batches.len(), 1);
        let mut ids = batches[0].clone();
        ids.sort();
        assert_eq!(ids, ["1", "2"]);
    }

    harness.state_mut().back(&ctx);
    harness.state_mut().open_channel_guide(kind, &ctx);
    wait_for(&mut harness, |app| !app.live.loading(kind));
    assert_eq!(source.library_reads.load(Ordering::Relaxed), 1);
    assert_eq!(source.chapter_batches.lock().unwrap().len(), 1);

    for revision in [1, 2] {
        source.book_revision.store(revision, Ordering::Relaxed);
        let before = source.library_reads.load(Ordering::Relaxed);
        let app = harness.state_mut();
        app.reload_channel_guide(kind, &ctx);
        app.reload_channel_guide(kind, &ctx);
        wait_for(&mut harness, |app| {
            let Some(station) = app.live.channels(kind).first() else {
                return false;
            };
            let airing = station.at(now_ms());
            let expected = format!("Chapter 1 revision {revision}");
            let server = &app.servers[0];
            let indexed = app
                .search_index
                .as_ref()
                .unwrap()
                .channel_index(&server.source, &server.sections[0]);
            source.library_reads.load(Ordering::Relaxed) > before
                && !app.live.loading(kind)
                && matches!(indexed, search_cache::ChannelIndex::Ready(_, false))
                && [airing.current, airing.next]
                    .iter()
                    .any(|p| p.title() == expected)
        });
        assert_eq!(source.library_reads.load(Ordering::Relaxed), before + 1);
        assert_eq!(
            source.chapter_batches.lock().unwrap().len(),
            revision as usize
        );
    }
    assert_eq!(source.chapter_batches.lock().unwrap()[1], ["1"]);
}

#[test]
fn cold_guides_can_tune_while_the_next_page_or_chapter_batch_is_blocked() {
    for (provider, kind) in [
        (ServerKind::Plex, ChannelKind::Tv),
        (ServerKind::Audiobookshelf, ChannelKind::Radio),
    ] {
        let mut harness = app_harness([860.0, 620.0], 1.0 / 60.0);
        let ctx = harness.ctx.clone();
        let (details, requests) = mpsc::channel();
        let app = harness.state_mut();
        let source = ChannelSource::attach(app, provider, details);
        let (resume_scan, gate) = mpsc::channel();
        *source.warmup_gate.lock().unwrap() = Some(gate);
        app.activate(0);
        app.open_channel_guide(kind, &ctx);
        wait_for(&mut harness, |app| {
            // The second page (TV) or second batch (Radio) has started and is waiting.
            source.warmup_gate.lock().unwrap().is_none() && !app.live.channels(kind).is_empty()
        });
        let station = harness.state().live.channels(kind)[0].clone();
        assert!(harness.state().live.loading(kind));
        harness
            .get_by_label(&format!("Tune to {}", station.name))
            .click();
        harness.step();
        let (actual_provider, _, release_detail) =
            requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(actual_provider, provider);
        // Leave playback pending while the guide receives the full catalog.
        resume_scan.send(()).unwrap();
        wait_for(&mut harness, |app| !app.live.loading(kind));
        assert!(harness.state().live.station.is_some());
        harness.state_mut().cancel_channel_tune();
        release_detail.send(()).unwrap();
    }
}
