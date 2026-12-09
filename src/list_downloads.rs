use super::*;
use perfuse::downloads::{self, Downloads};
use std::{collections::VecDeque, sync::atomic::AtomicBool};

mod resolve;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct ListDownloads {
    confirm: Option<(Target, Item, Option<egui::Id>)>,
    run: Option<Run>,
}

struct Target {
    source: Source,
    scope: String,
    server_name: String,
    resolution: prefs::Resolution,
}

struct Run {
    target: Target,
    title: String,
    group: bool,
    queue: VecDeque<Item>,
    waiting: Option<Receiver<Result<Prepared, String>>>,
    current: String,
    total: Option<usize>,
    saved: usize,
    skipped: usize,
    unavailable: usize,
    cancelled: Arc<AtomicBool>,
}

enum Prepared {
    Episodes(Vec<Item>),
    Original(Box<Item>, usize),
    Unavailable,
    AlreadySaved,
}

impl Run {
    fn new(target: Target, item: Item) -> Self {
        let group = matches!(item.kind, Kind::Series | Kind::Season);
        Self {
            target,
            title: item.title.clone(),
            group,
            current: item.title.clone(),
            queue: VecDeque::from([item]),
            waiting: None,
            total: (!group).then_some(1),
            saved: 0,
            skipped: 0,
            unavailable: 0,
            cancelled: Default::default(),
        }
    }

    fn progress(&self) -> String {
        match (self.group, self.total) {
            (true, Some(total)) => format!(
                "{} · {} of {total} episodes ready",
                self.title,
                self.saved + self.skipped
            ),
            _ => format!("Preparing {}…", self.title),
        }
    }

    fn finish(&self) -> String {
        if self.group {
            format!(
                "{} · {} downloaded, {} already saved{}.",
                self.title,
                self.saved,
                self.skipped,
                self.unavailable_note()
            )
        } else if self.skipped > 0 {
            format!("{} is already in Downloads.", self.title)
        } else {
            format!("{} is ready in Downloads.", self.title)
        }
    }

    fn unavailable_note(&self) -> String {
        if self.unavailable == 0 {
            String::new()
        } else {
            format!(", {} unavailable", self.unavailable)
        }
    }

    fn prepare(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(&AtomicBool) -> Result<Prepared, String> + Send + 'static,
    ) {
        let cancelled = self.cancelled.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.waiting = Some(rx);
        tasks::spawn(move || {
            if !cancelled.load(Ordering::Acquire) {
                let _ = tx.send(work(&cancelled));
                ctx.request_repaint();
            }
        });
    }

    // Resolve and transfer one original at a time. The store owns the transfer and
    // publishes each completed episode independently, including when a later one fails.
    fn poll(&mut self, store: &mut Downloads, ctx: &egui::Context) -> Result<bool, String> {
        if let Some(result) = store.poll() {
            result?;
            self.saved += 1;
        }
        if store.active().is_some() {
            return Ok(false);
        }
        if let Some(rx) = &self.waiting {
            let step = match rx.try_recv() {
                Ok(result) => result?,
                Err(mpsc::TryRecvError::Empty) => return Ok(false),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("The download request stopped unexpectedly.".into());
                }
            };
            self.waiting = None;
            match step {
                Prepared::Episodes(items) => {
                    if items.is_empty() {
                        return Err("The server returned no episodes to download.".into());
                    }
                    self.total = Some(items.len());
                    self.queue = items.into();
                }
                Prepared::Original(item, version) => {
                    let key = downloads::key(&self.target.scope, &item, version);
                    if let Some(saved) = store.saved().iter().find(|s| s.key == key).cloned() {
                        self.prepare(ctx, move |_| {
                            saved.paths()?;
                            Ok(Prepared::AlreadySaved)
                        });
                    } else {
                        store.start(
                            &self.target.scope,
                            &self.target.server_name,
                            self.target.source.clone(),
                            &item,
                            version,
                        )?;
                    }
                    return Ok(false);
                }
                Prepared::AlreadySaved => self.skipped += 1,
                Prepared::Unavailable if self.group => self.unavailable += 1,
                Prepared::Unavailable => {
                    return Err("This title has no original file to download.".into());
                }
            }
        }
        let Some(item) = self.queue.pop_front() else {
            return Ok(true);
        };
        self.current.clone_from(&item.title);
        let source = self.target.source.clone();
        let resolution = self.target.resolution;
        self.prepare(ctx, move |cancelled| {
            if matches!(item.kind, Kind::Series | Kind::Season) {
                resolve::collect_episodes(source.as_ref(), &item, cancelled).map(Prepared::Episodes)
            } else {
                resolve::resolve_original(source.as_ref(), item, resolution).map(|result| {
                    match result {
                        Some((item, version)) => Prepared::Original(Box::new(item), version),
                        None => Prepared::Unavailable,
                    }
                })
            }
        });
        Ok(false)
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl App {
    pub(super) fn list_download_busy(&self) -> bool {
        self.list_downloads.confirm.is_some()
            || self.list_downloads.run.is_some()
            || self.downloads.active().is_some()
    }

    pub(super) fn request_list_download(
        &mut self,
        ctx: &egui::Context,
        server_index: usize,
        item: &Item,
    ) {
        let Some(server) = self.servers.get(server_index) else {
            return;
        };
        if download_ui::list_download_enabled(server, item, self.list_download_busy()) != Some(true)
        {
            return;
        }
        let group = matches!(item.kind, Kind::Series | Kind::Season);
        let target = Target {
            scope: downloads::account_scope(
                &prefs::preference_scope(&server.session),
                &server.session.token,
            ),
            server_name: server.name(),
            source: server.source.clone(),
            resolution: self.playback.preferences.resolution,
        };
        if group {
            self.list_downloads.confirm = Some((target, item.clone(), ctx.memory(|m| m.focused())));
        } else {
            self.begin_list_download(target, item.clone());
        }
        ctx.request_repaint();
    }

    fn begin_list_download(&mut self, target: Target, item: Item) {
        self.error = None;
        self.notice = Some(format!(
            "Download requested for {}. See Downloads for progress.",
            item.title
        ));
        self.list_downloads.run = Some(Run::new(target, item));
    }

    pub(super) fn confirm_list_download(&mut self, ctx: &egui::Context) {
        let Some((_, item, focus)) = &self.list_downloads.confirm else {
            return;
        };
        let kind = if item.kind == Kind::Series {
            "show"
        } else {
            "season"
        };
        let modal = egui::Modal::new("download_episodes".into()).frame(popover_frame()).show(ctx, |ui| {
            ui.set_width(400.0_f32.min(ctx.content_rect().width() - 80.0));
            ui.label(RichText::new(format!("Download this {kind}?")).strong().size(22.0));
            ui.label(format!("Save all episodes of {} on this PC? Original video files can take up substantial space. Versions already saved will be skipped.", item.title));
            ui.separator();
            ui.horizontal(|ui| {
                let button = format!("Download {kind}");
                let (cancel, start) = Pill::pair(ui, Pill::secondary(Icon::Cancel, "Cancel"), Pill::primary(Icon::Download, &button));
                ui.add_space((ui.available_width() - cancel.width(ui) - start.width(ui) - ui.spacing().item_spacing.x).max(0.0));
                let cancel = ui.add(cancel);
                if ui.memory(|m| m.focused().is_none() || focus.is_some_and(|id| m.has_focus(id))) {
                    cancel.request_focus();
                }
                if cancel.clicked() { ui.close(); }
                ui.add(start).clicked()
            }).inner
        });
        if modal.inner || modal.should_close() {
            let (target, item, focus) = self
                .list_downloads
                .confirm
                .take()
                .expect("open download confirmation");
            if let Some(id) = focus {
                ctx.memory_mut(|m| m.request_focus(id));
            }
            if modal.inner {
                self.begin_list_download(target, item);
            }
        }
    }

    /// Returns true while this queue owns the transfer (including the last poll).
    pub(super) fn poll_list_downloads(&mut self, ctx: &egui::Context) -> bool {
        let Some(run) = &mut self.list_downloads.run else {
            return false;
        };
        let connected = self
            .servers
            .iter()
            .any(|s| Arc::ptr_eq(&s.source, &run.target.source));
        let result = if connected {
            run.poll(&mut self.downloads, ctx)
        } else {
            self.downloads.cancel();
            Err("The connected server was removed.".into())
        };
        match result {
            Ok(false) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                return true;
            }
            Ok(true) => self.notice = Some(run.finish()),
            Err(message) => {
                self.notice = None;
                self.error = Some(if run.group {
                    format!(
                        "{} stopped at {}. {message} {} downloaded, {} already saved{}.",
                        run.title,
                        run.current,
                        run.saved,
                        run.skipped,
                        run.unavailable_note()
                    )
                } else {
                    format!("{}: {message}", run.title)
                });
            }
        }
        self.list_downloads.run = None;
        true
    }

    pub(super) fn list_download_status(&self) -> Option<String> {
        self.list_downloads
            .run
            .as_ref()
            .filter(|r| r.group || self.downloads.active().is_none())
            .map(Run::progress)
    }

    pub(super) fn cancel_download_queue(&mut self) {
        if let Some(run) = self.list_downloads.run.take() {
            self.notice = Some(format!("Cancelled download of {}.", run.title));
        }
        self.downloads.cancel();
    }
}
