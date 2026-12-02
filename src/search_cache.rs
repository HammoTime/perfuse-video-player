//! One background page at a time across every server. A complete snapshot stays
//! searchable until its replacement finishes; a cold library exposes each page.
use super::{Server, egui, tasks};
use perfuse::{
    media::{Item, Library, LibraryKind, Source},
    metadata::{
        Saved,
        search::{File, Title},
    },
};
use std::{
    collections::{BinaryHeap, HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const FRESH: Duration = Duration::from_secs(60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);
const PACE: Duration = Duration::from_millis(300);

#[derive(Clone)]
pub struct Hit {
    pub server: usize,
    pub item: Item,
}

#[derive(Default, Clone)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub total: usize,
    pub pending: usize,
    pub unavailable: usize,
}

#[derive(Default)]
struct Scan {
    rows: Vec<Title>,
    seen: HashSet<String>,
    episodes: bool,
    offset: usize,
    bytes: usize,
    started_in: Option<u64>,
    total: Option<usize>,
}

impl Scan {
    fn append(
        &mut self,
        rows: Vec<Title>,
        next: Option<usize>,
        total: Option<usize>,
        tv: bool,
    ) -> Result<bool, ()> {
        // A broken server may claim advancing offsets while repeating the same
        // items. Never publish an incomplete scan or let an endless listing grow.
        if (self.total.is_some() && self.total != total)
            || (self.started_in.is_some() && rows.is_empty() && next.is_some() && total.is_none())
        {
            return Err(());
        }
        self.total = total;
        for row in rows {
            self.bytes += std::mem::size_of::<Title>()
                + 2 * row.id.len()
                + row.title.len()
                + row.folded.len()
                + row.author.len()
                + row.thumb.as_ref().map_or(0, String::len)
                + row.series.as_ref().map_or(0, String::len);
            if self.bytes > 128 * 1024 * 1024 || !self.seen.insert(row.id.clone()) {
                return Err(());
            }
            self.rows.push(row);
        }
        if let Some(next) = next {
            self.offset = next;
        } else if tv && !self.episodes {
            self.episodes = true;
            self.offset = 0;
            self.total = None;
        } else {
            return Ok(true);
        }
        Ok(false)
    }
}

#[derive(Default)]
struct Live {
    scan: Scan,
    complete: bool,
    failed: bool,
    use_catalog: bool,
}

struct Section {
    generation: u64,
    source: Source,
    server: usize,
    library: Library,
    online: bool,
    file: Option<File>,
    load: bool,
    saved: Option<Arc<Vec<Title>>>,
    saved_in: Option<u64>,
    building: Scan,
    live: Live,
    due: Instant,
    failed: bool,
    denied: bool,
    unreachable_until: Option<Instant>,
}

impl Section {
    fn titles(&self) -> &[Title] {
        self.saved.as_deref().unwrap_or(&self.building.rows)
    }
}

enum Response {
    Loaded(Option<Saved<Vec<Title>>>),
    Page(Option<u64>, Vec<Title>, Option<usize>, Option<usize>),
    LiveFailed(u64),
    NeedCatalog(u64),
    Denied { whole_server: bool },
    Unreachable,
    Failed,
    Written,
}

enum Write {
    Save(File, Arc<Vec<Title>>, u64),
    Remove(File),
}

#[derive(Default)]
pub struct Catalog {
    sections: Vec<Section>,
    configuration: Option<u64>,
    revision: u64,
    generation: u64,
    job: Option<(u64, Receiver<Response>)>,
    writes: VecDeque<Write>,
    next_request: Option<Instant>,
    cursor: usize,
    query: String,
    query_generation: u64,
    query_due: Option<Instant>,
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Catalog {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set_query(&mut self, value: &str) {
        let value = value.trim();
        if value == self.query {
            return;
        }
        self.query = value.to_owned();
        self.query_generation += 1;
        self.query_due = (!value.is_empty()).then(|| Instant::now() + Duration::from_millis(450));
        for section in &mut self.sections {
            section.live = Live::default();
        }
        self.revision += 1;
    }

    pub fn refresh(&mut self, server: Option<usize>) {
        for section in self
            .sections
            .iter_mut()
            .filter(|s| server.is_none_or(|id| id == s.server))
        {
            self.generation += 1;
            section.generation = self.generation;
            section.due = Instant::now();
            section.failed = false;
            section.denied = false;
            section.unreachable_until = None;
            section.building = Scan::default();
            section.live = Live::default();
        }
        self.revision += 1;
    }

    fn configure(&mut self, servers: &[Server]) {
        let mut hash = DefaultHasher::new();
        for server in servers {
            Arc::as_ptr(&server.source).cast::<()>().hash(&mut hash);
            (
                server.online,
                server.expired,
                server.remembered,
                server.checking,
            )
                .hash(&mut hash);
            server.prefs.hidden.hash(&mut hash);
            for lib in &server.sections {
                (&lib.id, lib.kind).hash(&mut hash);
            }
        }
        let key = Some(hash.finish());
        if self.configuration == key {
            return;
        }
        self.configuration = key;
        self.revision += 1;
        let mut old = std::mem::take(&mut self.sections);
        for (server_id, server) in servers.iter().enumerate().filter(|(_, s)| !s.expired) {
            for library in server
                .sections
                .iter()
                .filter(|l| !server.prefs.hidden.contains(&l.id))
            {
                let file = (server.remembered && !cfg!(test))
                    .then(|| server.store.search_file(&server.session, library))
                    .flatten();
                let pos = old.iter().position(|s| {
                    Arc::ptr_eq(&s.source, &server.source)
                        && s.library.id == library.id
                        && s.library.kind == library.kind
                        && s.file == file
                });
                let mut section = if let Some(pos) = pos {
                    old.swap_remove(pos)
                } else {
                    self.generation += 1;
                    Section {
                        generation: self.generation,
                        source: server.source.clone(),
                        server: server_id,
                        library: library.clone(),
                        online: server.online,
                        load: file.is_some(),
                        file,
                        saved: None,
                        saved_in: None,
                        building: Scan::default(),
                        live: Live::default(),
                        due: Instant::now(),
                        failed: false,
                        denied: false,
                        unreachable_until: None,
                    }
                };
                if !section.online && server.online {
                    section.unreachable_until = None;
                    section.due = Instant::now();
                    section.failed = false;
                    section.live = Live::default();
                }
                section.server = server_id;
                section.online = server.online;
                self.sections.push(section);
            }
        }
        // Jobs carry a generation, so a late reply from an old login cannot be applied.
        // File writes/removals share one queue to order a forget after any active save.
        for section in old {
            if let Some(file) = section.file
                && !self.sections.iter().any(|s| s.file.as_ref() == Some(&file))
            {
                self.writes.push_back(Write::Remove(file));
            }
        }
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        work: impl FnOnce() -> Response + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.job = Some((generation, rx));
        let ctx = ctx.clone();
        tasks::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn accept(&mut self, generation: u64, response: Response, now: Instant) {
        let Some(section) = self
            .sections
            .iter_mut()
            .find(|s| s.generation == generation)
        else {
            return;
        };
        match response {
            Response::Loaded(Some(saved)) => {
                let at = now_seconds();
                let age = if saved.saved_at > at {
                    FRESH
                } else {
                    Duration::from_secs(at - saved.saved_at)
                };
                section.due = now + FRESH.saturating_sub(age);
                section.saved = Some(Arc::new(saved.value));
            }
            Response::Page(Some(epoch), rows, next, total) => {
                if epoch != self.query_generation {
                    return;
                }
                match section.live.scan.append(
                    rows,
                    next,
                    total,
                    section.library.kind == LibraryKind::Shows,
                ) {
                    Ok(done) => section.live.complete = done,
                    Err(()) => section.live.failed = true,
                }
            }
            Response::LiveFailed(epoch) => {
                if epoch != self.query_generation {
                    return;
                }
                section.live.failed = true;
            }
            Response::NeedCatalog(epoch) => {
                if epoch != self.query_generation {
                    return;
                }
                section.live.use_catalog = true;
                if section.saved_in == Some(epoch) {
                    section.live.complete = true;
                    section.live.scan = Scan::default();
                } else {
                    // Keep a bulk refresh already started for this query. If an
                    // older one is partway through, its first page may be stale.
                    if section.building.started_in != Some(epoch) {
                        section.building = Scan::default();
                    }
                    section.due = now;
                    section.failed = false;
                }
            }
            Response::Denied { whole_server } => {
                // Never display a saved title after this sign-in is explicitly rejected.
                let source = section.source.clone();
                for s in self.sections.iter_mut().filter(|s| {
                    s.generation == generation || (whole_server && Arc::ptr_eq(&s.source, &source))
                }) {
                    s.denied = true;
                    s.saved = None;
                    s.building = Scan::default();
                    s.live = Live::default();
                    s.load = false;
                    if let Some(file) = &s.file {
                        self.writes.push_back(Write::Remove(file.clone()));
                    }
                }
            }
            Response::Unreachable => {
                // One timeout means every library on that connection should back off.
                let source = section.source.clone();
                for s in self
                    .sections
                    .iter_mut()
                    .filter(|s| Arc::ptr_eq(&s.source, &source))
                {
                    s.unreachable_until = Some(now + RETRY);
                }
            }
            Response::Page(None, rows, next, total) => {
                section.failed = false;
                match section.building.append(
                    rows,
                    next,
                    total,
                    section.library.kind == LibraryKind::Shows,
                ) {
                    Err(()) => {
                        let rows = std::mem::take(&mut section.building).rows;
                        if section.saved.is_none() {
                            section.saved = Some(Arc::new(rows));
                        }
                        section.failed = true;
                        section.due = now + RETRY;
                    }
                    Ok(false) => {}
                    Ok(true) => {
                        let scan = std::mem::take(&mut section.building);
                        let titles = Arc::new(scan.rows);
                        if let Some(file) = section.file.clone() {
                            self.writes
                                .push_back(Write::Save(file, titles.clone(), now_seconds()));
                        }
                        section.saved = Some(titles);
                        section.saved_in = scan.started_in;
                        if section.live.use_catalog
                            && section.saved_in == Some(self.query_generation)
                        {
                            section.live.complete = true;
                            section.live.scan = Scan::default();
                        }
                        section.due = now + FRESH;
                    }
                }
            }
            Response::Failed => {
                section.failed = true;
                section.due = now + RETRY;
            }
            Response::Loaded(None) | Response::Written => {}
        }
        self.revision += 1;
    }

    pub fn poll(&mut self, servers: &[Server], ctx: &egui::Context) {
        self.configure(servers);
        let now = Instant::now();
        if let Some((id, rx)) = &self.job {
            let response = match rx.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Response::Failed,
            };
            self.accept(*id, response, now);
            self.job = None;
        }
        if let Some(write) = self.writes.pop_front() {
            self.start(ctx, 0, move || {
                match write {
                    Write::Save(file, titles, time) => file.save(&titles, time),
                    Write::Remove(file) => file.remove(),
                }
                Response::Written
            });
            return;
        }
        // Restore every remembered library from disk before spending time on network I/O.
        if let Some(section) = self.sections.iter_mut().find(|s| s.load) {
            section.load = false;
            let file = section.file.clone();
            let generation = section.generation;
            self.start(ctx, generation, move || {
                Response::Loaded(file.and_then(|f| f.load()))
            });
            return;
        }
        let count = self.sections.len();
        for section in &mut self.sections {
            if let Some(until) = section.unreachable_until {
                if until <= now {
                    section.unreachable_until = None;
                    self.revision += 1;
                } else {
                    ctx.request_repaint_after(until - now);
                }
            }
        }
        let indices = (0..count).map(|i| (i + self.cursor) % count).filter(|&i| {
            let s = &self.sections[i];
            s.online && !s.denied && s.unreachable_until.is_none()
        });
        let live = self.query_due.is_some_and(|due| now >= due);
        let urgent = indices.clone().find(|&i| {
            let s = &self.sections[i];
            live && !s.live.complete && !s.live.failed && (!s.live.use_catalog || s.due <= now)
        });
        if let Some(due) = self.query_due
            && now < due
        {
            ctx.request_repaint_after(due - now);
        }
        let Some(i) = urgent.or_else(|| indices.clone().find(|&i| self.sections[i].due <= now))
        else {
            if let Some(due) = self
                .sections
                .iter()
                .filter(|s| s.online && !s.denied && s.unreachable_until.is_none())
                .map(|s| s.due)
                .min()
            {
                ctx.request_repaint_after(due.saturating_duration_since(now));
            }
            return;
        };
        if let Some(due) = self.next_request
            && now < due
        {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.cursor = (i + 1) % count;
        self.next_request = Some(now + PACE);
        let section = &mut self.sections[i];
        let (source, lib) = (section.source.clone(), section.library.clone());
        let (scan, query, epoch) = if urgent.is_some() && !section.live.use_catalog {
            (
                &section.live.scan,
                self.query.clone(),
                Some(self.query_generation),
            )
        } else {
            section
                .building
                .started_in
                .get_or_insert(self.query_generation);
            (&section.building, String::new(), None)
        };
        let (offset, episodes) = (scan.offset, scan.episodes);
        let generation = section.generation;
        self.start(ctx, generation, move || {
            match source.index_page(&lib, &query, episodes, offset) {
                Ok(page) if page.offset == offset && page.next.is_none_or(|next| next > offset) => {
                    Response::Page(
                        epoch,
                        page.items.into_iter().map(Title::from).collect(),
                        page.next,
                        page.total,
                    )
                }
                Err(error) if error.is_unauthorized() => Response::Denied { whole_server: true },
                Err(error) if error.is_unreachable() => Response::Unreachable,
                Err(perfuse::media::SourceError::Forbidden(_)) => Response::Denied {
                    whole_server: false,
                },
                Err(perfuse::media::SourceError::Unsupported(_)) => {
                    epoch.map_or(Response::Failed, Response::NeedCatalog)
                }
                _ => epoch.map_or(Response::Failed, Response::LiveFailed),
            }
        });
        // Coverage goes from current to refreshing when a snapshot ages out.
        self.revision += 1;
    }

    pub fn search(&self, servers: &[Server], query: &str, limit: usize) -> Results {
        let live = !query.trim().is_empty() && self.query == query.trim();
        let query = query.trim().to_lowercase();
        let mut results = Results::default();
        let mut best = BinaryHeap::new();
        let now = Instant::now();
        results.pending = servers
            .iter()
            .filter(|s| s.checking && !s.expired && s.sections.is_empty())
            .count();
        results.unavailable = servers
            .iter()
            .filter(|s| s.expired || (!s.online && s.sections.is_empty()))
            .count();
        for (i, section) in self.sections.iter().enumerate() {
            let Some(server) = servers.get(section.server) else {
                continue;
            };
            if server.expired
                || !Arc::ptr_eq(&server.source, &section.source)
                || server.prefs.hidden.contains(&section.library.id)
            {
                continue;
            }
            if section.denied {
                results.unavailable += 1;
                continue;
            }
            let (failed, pending) = if live {
                (
                    section.live.failed || (section.live.use_catalog && section.failed),
                    !section.live.complete,
                )
            } else {
                (
                    section.failed,
                    section.saved.is_none() || section.due <= now,
                )
            };
            if !server.online || failed || section.unreachable_until.is_some() {
                results.unavailable += 1;
            } else if pending {
                results.pending += 1;
            }
            if query.is_empty() {
                continue;
            }
            let cached = if live && section.live.complete && !section.live.use_catalog {
                &[]
            } else {
                section.titles()
            };
            let verified = if live {
                section.live.scan.rows.as_slice()
            } else {
                &[]
            };
            for (from_live, rows) in [(false, cached), (true, verified)] {
                for (j, row) in rows.iter().enumerate() {
                    let Some(pos) = row.folded.find(&query) else {
                        continue;
                    };
                    if live && !from_live && section.live.scan.seen.contains(&row.id) {
                        continue;
                    }
                    results.total += 1;
                    // Exact title, prefix, then substring; alphabetical ties remain stable.
                    let rank = (
                        row.folded != query,
                        pos != 0,
                        row.folded.as_str(),
                        i,
                        from_live,
                        j,
                    );
                    if best.len() < limit {
                        best.push(rank);
                    } else if best.peek().is_some_and(|worst| rank < *worst) {
                        best.pop();
                        best.push(rank);
                    }
                }
            }
        }
        results.hits = best
            .into_sorted_vec()
            .into_iter()
            .map(|(_, _, _, i, from_live, j)| {
                let section = &self.sections[i];
                let row = if from_live {
                    &section.live.scan.rows[j]
                } else {
                    &section.titles()[j]
                };
                Hit {
                    server: section.server,
                    item: row.item(&section.library.id),
                }
            })
            .collect();
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session;
    use perfuse::plugins::ServerKind;

    fn fixture(address: &str) -> Server {
        let session = session::Session {
            kind: ServerKind::Plex,
            server: address.into(),
            token: "test-token".into(),
            client_id: "index-test".into(),
        };
        let source = session::open(&session).unwrap();
        Server::new(
            session,
            source,
            vec![Library {
                id: "7".into(),
                kind: LibraryKind::Movies,
                title: "Films".into(),
            }],
            false,
        )
    }

    fn title(id: &str, name: &str) -> Title {
        Title::from(Item {
            id: id.into(),
            title: name.into(),
            ..Item::default()
        })
    }

    #[test]
    fn live_confirmation_replaces_stale_matches_only_when_complete() {
        let mut servers = vec![fixture("http://localhost:32400")];
        let mut catalog = Catalog::default();
        catalog.configure(&servers);
        let library = catalog.sections[0].generation;
        let now = Instant::now();
        catalog.accept(
            library,
            Response::Page(None, vec![title("1", "Quiet Old")], None, None),
            now,
        );
        catalog.set_query("quiet");
        let epoch = Some(catalog.query_generation);
        catalog.accept(
            library,
            Response::Page(epoch, vec![title("2", "Quiet Night")], Some(1), None),
            now,
        );
        let partial = catalog.search(&servers, "quiet", 8);
        assert_eq!((partial.total, partial.pending), (2, 1));
        catalog.accept(library, Response::Page(epoch, vec![], None, None), now);
        let complete = catalog.search(&servers, "quiet", 8);
        assert_eq!((complete.total, complete.pending), (1, 0));
        assert_eq!(complete.hits[0].item.id, "2");
        catalog.set_query("other");
        catalog.accept(
            library,
            Response::Page(epoch, vec![title("3", "Other")], None, None),
            now,
        );
        let changed = catalog.search(&servers, "other", 8);
        assert_eq!((changed.total, changed.pending), (0, 1));
        catalog.set_query("quiet");
        catalog.accept(library, Response::LiveFailed(catalog.query_generation), now);
        let fallback = catalog.search(&servers, "quiet", 8);
        assert_eq!((fallback.total, fallback.unavailable), (1, 1));
        catalog.accept(library, Response::Denied { whole_server: true }, now);
        let denied = catalog.search(&servers, "quiet", 8);
        assert_eq!((denied.total, denied.unavailable), (0, 1));
        servers[0].prefs.hidden.push("7".into());
        catalog.configure(&servers);
        assert!(catalog.sections.is_empty());
    }

    #[test]
    fn typing_then_settling_sends_one_confirming_request_for_a_warm_library() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            thread,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let servers = vec![fixture(&format!(
            "http://{}",
            listener.local_addr().unwrap()
        ))];
        let ctx = egui::Context::default();
        let mut catalog = Catalog::default();
        catalog.configure(&servers);
        catalog.accept(
            catalog.sections[0].generation,
            Response::Page(None, Vec::new(), None, None),
            Instant::now(),
        );
        for query in ["q", "qu", "quie", "quiet"] {
            catalog.set_query(query);
            catalog.poll(&servers, &ctx);
            assert!(catalog.job.is_none());
        }
        catalog.query_due = Some(Instant::now());
        catalog.poll(&servers, &ctx);
        assert!(catalog.job.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("title=quiet"));
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        let body = r#"{"MediaContainer":{"totalSize":0,"Metadata":[]}}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        while catalog.job.is_some() {
            catalog.poll(&servers, &ctx);
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(catalog.search(&servers, "quiet", 8).pending, 0);
        for _ in 0..3 {
            catalog.poll(&servers, &ctx);
        }
        assert!(catalog.job.is_none());
        assert!(listener.accept().is_err());
    }

    #[test]
    fn repeated_server_pages_never_certify_the_index() {
        let mut scan = Scan::default();
        assert_eq!(
            scan.append(vec![title("one", "Quiet")], Some(1), None, false),
            Ok(false)
        );
        assert_eq!(
            scan.append(vec![title("one", "Quiet")], Some(2), None, false),
            Err(())
        );
    }

    #[test]
    fn broad_query_confirms_every_title_via_one_bulk_scan() {
        let servers = [fixture("http://localhost:32400")];
        let mut catalog = Catalog::default();
        catalog.configure(&servers);
        let id = catalog.sections[0].generation;
        let now = Instant::now();
        catalog.sections[0].saved = Some(Arc::new(vec![title("stale", "Quiet removed")]));
        catalog.sections[0].building.started_in = Some(0);
        catalog.sections[0]
            .building
            .rows
            .push(title("old", "Quiet renamed"));
        catalog.set_query("quiet");
        let epoch = catalog.query_generation;
        catalog.accept(
            id,
            Response::Page(Some(epoch), vec![title("0", "Quiet new")], Some(1), None),
            now,
        );
        catalog.accept(id, Response::NeedCatalog(epoch), now);
        assert!(catalog.sections[0].building.rows.is_empty());
        assert_eq!(catalog.search(&servers, "quiet", 8).pending, 1);
        // A single paged library refresh supplies both the persisted catalogue and
        // complete results, including books outside the prefix accepted by ABS.
        catalog.sections[0].building.started_in = Some(epoch);
        for start in (0..2001).step_by(200) {
            let end = (start + 200).min(2001);
            let rows = (start..end)
                .map(|n| title(&n.to_string(), &format!("Quiet {n}")))
                .collect();
            catalog.accept(
                id,
                Response::Page(None, rows, (end < 2001).then_some(end), Some(2001)),
                now,
            );
        }
        let found = catalog.search(&servers, "quiet", 2001);
        assert_eq!(
            (found.pending, found.unavailable, found.total),
            (0, 0, 2001)
        );
        assert!(found.hits.iter().any(|hit| hit.item.id == "2000"));
        assert!(!found.hits.iter().any(|hit| hit.item.id == "stale"));
        catalog.accept(id, Response::NeedCatalog(epoch), now);
        catalog.query_due = Some(now);
        catalog.poll(&servers, &egui::Context::default());
        assert!(catalog.job.is_none());
    }

    #[test]
    fn one_transport_failure_backs_off_sibling_libraries_across_queries() {
        let mut server = fixture("http://localhost:32400");
        server.sections.push(Library {
            id: "8".into(),
            title: "TV".into(),
            kind: LibraryKind::Shows,
        });
        let servers = [server];
        let mut catalog = Catalog::default();
        catalog.configure(&servers);
        catalog.accept(
            catalog.sections[0].generation,
            Response::Unreachable,
            Instant::now(),
        );
        catalog.set_query("quiet");
        catalog.query_due = Some(Instant::now());
        catalog.poll(&servers, &egui::Context::default());
        assert!(catalog.job.is_none());
        assert_eq!(catalog.search(&servers, "quiet", 3).unavailable, 2);
    }
}
