use super::*;
use perfuse::downloads::{self, Saved};

pub(super) const LIST_DOWNLOAD_SIZE: f32 = 28.0;

pub(super) fn list_download_enabled(server: &Server, item: &Item, busy: bool) -> Option<bool> {
    (!item.id.is_empty()
        && (item.playable() || matches!(item.kind, Kind::Series | Kind::Season))
        && server.source.capabilities().downloads)
        .then_some(server.online && !busy)
}

pub(super) fn list_download_button(
    ui: &mut egui::Ui,
    item: &Item,
    enabled: bool,
) -> egui::Response {
    let label = match item.kind {
        Kind::Series => format!("Download show · {}", item.title),
        Kind::Season => format!("Download season · {}", item.title),
        _ => format!("Download {}", item.title),
    };
    ui.add_enabled(
        enabled,
        IconButton::new(Icon::Download, &label).size(LIST_DOWNLOAD_SIZE),
    )
    .on_disabled_hover_text("Connect to this server and finish or cancel any current download.")
}

impl App {
    pub(super) fn show_downloads_nav(&self) -> bool {
        self.downloads_open
            || !self.downloads.saved().is_empty()
            || self.downloads.active().is_some()
            || self
                .servers
                .iter()
                .any(|s| s.source.capabilities().downloads)
    }

    pub(super) fn open_downloads(&mut self) {
        self.book.full = false;
        self.connection_open = false;
        self.downloads_open = true;
        self.removing_download = None;
    }

    // No remembered server is needed to reach media already on this Windows account.
    pub(super) fn open_offline_downloads_button(&mut self, ui: &mut egui::Ui) {
        if (!self.downloads.saved().is_empty() || self.downloads.active().is_some())
            && ui
                .add(Pill::secondary(Icon::Server, "Open downloads"))
                .clicked()
        {
            self.open_downloads();
        }
    }

    pub(super) fn poll_downloads(&mut self, ctx: &egui::Context) {
        if self.poll_list_downloads(ctx) {
            return;
        }
        if let Some(result) = self.downloads.poll() {
            match result {
                Ok(()) => self.notice = Some("Download ready to play on this PC.".into()),
                Err(message) if message == "Download cancelled." => self.notice = Some(message),
                Err(message) => self.error = Some(message),
            }
        }
        if self.downloads.active().is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    pub(super) fn download_action(&mut self, ui: &mut egui::Ui, item: &Item) {
        let Some(server) = self.active.and_then(|index| self.servers.get(index)) else {
            return;
        };
        let Some(version) = item.versions.get(self.version) else {
            return;
        };
        if !item.playable()
            || !server.source.capabilities().downloads
            || !matches!(version.stream, Stream::Direct(_) | Stream::Audiobook(_))
            || version.tracks() == 0
        {
            return;
        }
        let scope = || {
            downloads::account_scope(
                &prefs::preference_scope(&server.session),
                &server.session.token,
            )
        };
        if !self.downloads.saved().is_empty() || self.downloads.active().is_some() {
            let key = downloads::key(&scope(), item, self.version);
            if self.downloads.saved().iter().any(|saved| saved.key == key)
                || self
                    .downloads
                    .active()
                    .is_some_and(|transfer| transfer.key == key)
            {
                if ui
                    .add(Pill::secondary(Icon::Server, "View download"))
                    .clicked()
                {
                    self.open_downloads();
                }
                return;
            }
        }
        let label = version.label();
        let hint = if label.is_empty() {
            "Save the original on this PC for offline playback.".to_owned()
        } else {
            format!("Save {label} on this PC for offline playback.")
        };
        if ui
            .add_enabled(
                server.online && !self.list_download_busy(),
                Pill::secondary(Icon::Download, "Download"),
            )
            .on_hover_text(hint)
            .on_disabled_hover_text(if server.online {
                "Finish or cancel the current download before starting another."
            } else {
                "Reconnect to this server to download the title."
            })
            .clicked()
        {
            match self.downloads.start(
                &scope(),
                &server.name(),
                server.source.clone(),
                item,
                self.version,
            ) {
                Ok(()) => self.open_downloads(),
                Err(message) => self.error = Some(message),
            }
        }
    }

    pub(super) fn downloads_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        frame: &eframe::Frame,
    ) {
        let mut play = None;
        egui::ScrollArea::vertical()
            .id_salt("downloads_page")
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Downloads").heading().size(34.0).strong());
                if let Some(status) = self.list_download_status() {
                    ui.label(status);
                    if self.downloads.active().is_none()
                        && ui
                            .add(Pill::secondary(Icon::Cancel, "Cancel download"))
                            .clicked()
                    {
                        self.cancel_download_queue();
                    }
                }
                if let Some(transfer) = self.downloads.active() {
                    ui.add_space(4.0);
                    let cancelling = transfer.cancelling();
                    let cancel = egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(20)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(&transfer.title).size(20.0).strong());
                            if !transfer.version_label.is_empty() {
                                ui.colored_label(MUTED, &transfer.version_label);
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spinner();
                                ui.label(if cancelling {
                                    "Cancelling download…".into()
                                } else {
                                    format!(
                                        "Downloading · {} received",
                                        byte_size(transfer.bytes())
                                    )
                                });
                            });
                            ui.add_enabled(
                                !cancelling,
                                Pill::secondary(Icon::Cancel, "Cancel download"),
                            )
                            .clicked()
                        })
                        .inner;
                    if cancel {
                        self.cancel_download_queue();
                    }
                }
                if self.downloads.saved().is_empty() {
                    if !self.list_download_busy() {
                        ui.add_space(16.0);
                        ui.label(RichText::new("No downloads yet").size(22.0));
                        ui.colored_label(
                            MUTED,
                            "Choose Download on a title from a server that allows downloads.",
                        );
                    }
                    return;
                }
                ui.colored_label(MUTED, "Available offline on this PC until you remove them.");
                for saved in self.downloads.saved() {
                    let in_use = self.download_in_use(&saved.key);
                    let (start, remove) = ui
                        .push_id(&saved.key, |ui| download_row(ui, saved, in_use))
                        .inner;
                    if start {
                        play = Some(saved.clone());
                    }
                    if let Some(trigger) = remove {
                        self.removing_download = Some((saved.key.clone(), trigger));
                    }
                }
            });
        if let Some(saved) = play {
            self.play_download(ctx, frame, &saved);
        }
        self.remove_download_dialog(ctx);
    }

    fn remove_download_dialog(&mut self, ctx: &egui::Context) {
        let Some((key, trigger)) = &self.removing_download else {
            return;
        };
        let Some(saved) = self.downloads.saved().iter().find(|s| &s.key == key) else {
            self.removing_download = None;
            return;
        };
        let dialog = egui::Modal::new("remove_download".into())
            .frame(popover_frame())
            .show(ctx, |ui| {
                ui.set_width(400.0_f32.min(ctx.content_rect().width() - 80.0));
                ui.label(RichText::new("Remove download?").size(22.0).strong());
                ui.label(format!("Remove the offline copy of {} from this PC? The original stays on your server.", saved.item.title));
                ui.separator();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (cancel, remove) = Pill::pair(ui, Pill::secondary(Icon::Cancel, "Cancel"), Pill::danger(Icon::Forget, "Remove download"));
                    ui.add_space((ui.available_width() - cancel.width(ui) - remove.width(ui) - 8.0).max(0.0));
                    let cancel = ui.add(cancel);
                    if ui.memory(|m| m.focused().is_none() || m.has_focus(*trigger)) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        ui.close();
                    }
                    ui.add_enabled(!self.download_in_use(key), remove).clicked()
                }).inner
            });
        if dialog.inner {
            if let Err(message) = self.downloads.remove(key) {
                self.error = Some(message);
            }
            self.removing_download = None;
        } else if dialog.should_close() {
            ctx.memory_mut(|m| m.request_focus(*trigger));
            self.removing_download = None;
        }
    }
}

fn download_row(ui: &mut egui::Ui, saved: &Saved, in_use: bool) -> (bool, Option<egui::Id>) {
    egui::Frame::new()
        .fill(PANEL)
        .inner_margin(20)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new(&saved.item.title).size(20.0).strong());
            let mut detail = vec![saved.server_label.clone()];
            if saved.item.playable() {
                detail.push(saved.item.subtitle());
            }
            if let Some(version) = saved.item.versions.first() {
                detail.push(version.label());
            }
            if saved.item.playable() {
                detail.push(byte_size(saved.bytes));
            } else {
                detail.push("Remove this copy to download the title again.".into());
            }
            detail.retain(|text| !text.is_empty());
            ui.colored_label(MUTED, detail.join(" · "));
            ui.horizontal_wrapped(|ui| {
                let play = ui
                    .add_enabled(saved.item.playable(), Pill::primary(Icon::Play, "Play"))
                    .on_hover_text("Play this copy from its saved position.");
                let remove = ui
                    .add_enabled(!in_use, Pill::secondary(Icon::Forget, "Remove"))
                    .on_disabled_hover_text("Close this player before removing its download.");
                (play.clicked(), remove.clicked().then_some(remove.id))
            })
            .inner
        })
        .inner
}

fn byte_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
