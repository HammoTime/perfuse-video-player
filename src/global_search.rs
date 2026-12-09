use super::*;
use crate::search_cache::{Hit, Results};

const PAGE: usize = 40;

#[derive(Default)]
pub(super) struct Search {
    pub(super) query: String,
    pub(super) results: Results,
    revision: Option<u64>,
    selected: usize,
    limit: usize,
}

impl App {
    pub(super) fn search_field_rect(
        &self,
        ctx: &egui::Context,
        bar: egui::Rect,
    ) -> Option<egui::Rect> {
        if self.servers.is_empty() || self.video_playing() {
            return None;
        }
        let width = (ctx.content_rect().width() * 0.32).clamp(276.0, 352.0);
        let right = bar.right() - 4.0 * CaptionButton::WIDTH;
        Some(egui::Rect::from_center_size(
            egui::pos2(right - width * 0.5, bar.center().y),
            egui::vec2(width, 38.0),
        ))
    }

    pub(super) fn title_search(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let ctx = ui.ctx().clone();
        let id = egui::Id::new("global search field");
        let download_busy = self.list_download_busy();
        let search = &mut self.global_search;
        let enabled = !self.adding && self.removing.is_none() && self.runtime.prompt.is_none();
        if !enabled {
            *search = Search::default();
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::K)) {
            ctx.memory_mut(|m| m.request_focus(id));
            if let Some(mut state) = egui::TextEdit::load_state(&ctx, id) {
                use egui::text::{CCursor, CCursorRange};
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(search.query.chars().count()),
                )));
                egui::TextEdit::store_state(&ctx, id, state);
            }
        }

        let focused = ctx.memory(|m| m.has_focus(id));
        let open = !search.query.trim().is_empty();
        let key =
            |key| focused && open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let escape = open && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let down = key(egui::Key::ArrowDown);
        let up = key(egui::Key::ArrowUp);
        let enter = key(egui::Key::Enter);
        ui.painter().rect(
            rect,
            0,
            SIDEBAR,
            egui::Stroke::new(
                1.0_f32,
                if focused || open {
                    ACCENT
                } else {
                    CONTROL_HOVER
                },
            ),
            egui::StrokeKind::Inside,
        );
        Icon::Search.paint(ui, rect.left_center() + egui::vec2(20.0, 0.0), 17.0, MUTED);
        let hint = egui::Rect::from_center_size(
            rect.right_center() - egui::vec2(34.0, 0.0),
            egui::vec2(45.0, 21.0),
        );
        ui.painter()
            .rect_stroke(hint, 0, (1.0, CONTROL_HOVER), egui::StrokeKind::Inside);
        ui.painter().text(
            hint.center(),
            egui::Align2::CENTER_CENTER,
            "Ctrl K",
            egui::FontId::proportional(12.0),
            MUTED,
        );
        let response = ui
            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.put(
                    rect,
                    egui::TextEdit::singleline(&mut search.query)
                        .id(id)
                        .frame(false)
                        .hint_text("Search all libraries")
                        .margin(egui::Margin {
                            left: 38,
                            right: 65,
                            top: 8,
                            bottom: 8,
                        })
                        .desired_width(f32::INFINITY),
                )
            })
            .inner;
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, enabled, "Search all libraries")
        });
        if escape {
            *search = Search::default();
            response.surrender_focus();
            return;
        }
        if search.query.trim().is_empty() {
            search.results = Results::default();
            search.revision = None;
            return;
        }
        if response.changed() {
            search.limit = PAGE;
            search.selected = 0;
            search.results = Results::default();
            search.revision = None;
            ctx.request_repaint();
        }
        if down
            && search.selected + 1 == search.results.hits.len()
            && search.results.hits.len() < search.results.total
        {
            search.limit = search.results.hits.len() + PAGE;
            search.revision = None;
        }
        if let Some(index) = &mut self.search_index {
            index.set_query(&search.query);
            if search.revision != Some(index.revision()) {
                let results = index.search(&self.servers, &search.query, search.limit.max(PAGE));
                search.selected = search
                    .results
                    .hits
                    .get(search.selected)
                    .and_then(|old| {
                        results
                            .hits
                            .iter()
                            .position(|h| h.server == old.server && h.item.id == old.item.id)
                    })
                    .unwrap_or_default();
                search.results = results;
                search.revision = Some(index.revision());
            }
        }
        let len = search.results.hits.len();
        if down {
            search.selected = (search.selected + 1).min(len.saturating_sub(1));
        }
        if up {
            search.selected = search.selected.saturating_sub(1);
        }
        let mut chosen = enter.then_some(search.selected);
        let mut download = None;
        let popup = egui::Area::new(id.with("matches"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 5.0))
            .default_width(rect.width())
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke((1.0, CONTROL_HOVER))
                    .show(ui, |ui| {
                        ui.set_width(rect.width() - 2.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(13, 10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("All libraries").size(13.0));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let n = search.results.total;
                                            if n == 0
                                                && (search.results.pending > 0
                                                    || search.results.unavailable > 0)
                                            {
                                                return;
                                            }
                                            ui.label(
                                                RichText::new(format!(
                                                    "{n} {}",
                                                    if n == 1 { "match" } else { "matches" }
                                                ))
                                                .size(13.0)
                                                .color(MUTED),
                                            );
                                        },
                                    );
                                });
                            });
                        let coverage =
                            match (search.results.pending > 0, search.results.unavailable > 0) {
                                (true, true) => Some("Checking libraries… Some are unavailable."),
                                (true, false) => Some("Checking libraries…"),
                                (false, true) => Some(
                                    "Some libraries are unavailable. Results may be incomplete.",
                                ),
                                (false, false) if len == 0 => Some("No matching titles."),
                                _ => None,
                            };
                        if let Some(status) = coverage {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(13, 6))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(status).size(13.0).color(MUTED));
                                });
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("global matches")
                            .max_height((ctx.content_rect().height() - 202.0).clamp(100.0, 376.0))
                            .show(ui, |ui| {
                                for (i, hit) in search.results.hits.iter().enumerate() {
                                    let Some(server) = self.servers.get(hit.server) else {
                                        continue;
                                    };
                                    let (row, download_clicked) = ui
                                        .push_id((hit.server, &hit.item.id), |ui| {
                                            result_row(
                                                ui,
                                                hit,
                                                server,
                                                i == search.selected,
                                                download_busy,
                                            )
                                        })
                                        .inner;
                                    if i == search.selected && (up || down || response.changed()) {
                                        row.scroll_to_me(None);
                                    }
                                    if download_clicked {
                                        download = Some(hit.clone());
                                    } else if row.clicked() {
                                        chosen = Some(i);
                                    }
                                }
                                if len < search.results.total
                                    && ui.button("Show more matches").clicked()
                                {
                                    search.limit = len + PAGE;
                                    search.revision = None;
                                    response.request_focus();
                                }
                            });
                        if len > 0 {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(13, 9))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(
                                            "Up/Down  Select      Enter  Open      Esc  Close",
                                        )
                                        .size(12.0)
                                        .color(MUTED),
                                    );
                                });
                        }
                    });
            });
        let hit = chosen.and_then(|i| search.results.hits.get(i)).cloned();
        if hit.is_some()
            || download.is_some()
            || (popup.response.clicked_elsewhere() && !response.hovered())
        {
            *search = Search::default();
            response.surrender_focus();
        }
        if let Some(hit) = download {
            self.request_list_download(&ctx, hit.server, &hit.item);
        } else if let Some(hit) = hit {
            self.downloads_open = false;
            if self.active != Some(hit.server) || self.overview || self.live.guide.is_some() {
                self.activate(hit.server);
            }
            self.book.full = false;
            self.overview = false;
            self.connection_open = false;
            if self.servers[hit.server].online {
                self.open_item(&hit.item, &ctx);
            }
        }
    }
}

fn result_row(
    ui: &mut egui::Ui,
    hit: &Hit,
    server: &Server,
    selected: bool,
    download_busy: bool,
) -> (egui::Response, bool) {
    let item = &hit.item;
    let (kind, icon) = match item.kind {
        Kind::Movie => ("Movie", Icon::Movies),
        Kind::Series => ("TV show", Icon::TvShows),
        Kind::Season => ("Season", Icon::TvShows),
        Kind::Episode => ("Episode", Icon::TvShows),
        Kind::Audiobook => ("Audiobook", Icon::Audiobooks),
        Kind::Other => ("Title", Icon::Movies),
    };
    let mut parts = vec![kind.to_owned()];
    if item.kind == Kind::Episode {
        parts.push(item.subtitle());
    }
    if let Some(year) = item.year {
        parts.push(year.to_string());
    }
    parts.push(server.name());
    if !server.online {
        parts.push("Offline".to_owned());
    }
    let detail = parts.join(" · ");
    let (id, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 62.0));
    let download_enabled = list_download_enabled(server, item, download_busy);
    let mut title_rect = rect;
    if download_enabled.is_some() {
        title_rect.max.x -= LIST_DOWNLOAD_SIZE + 12.0;
    }
    let response = ui
        .interact(title_rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{} · {detail}", item.title),
        )
    });
    if selected || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            0,
            if selected {
                Color32::from_rgb(27, 45, 64)
            } else {
                CONTROL_HOVER
            },
        );
        if selected {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
                0,
                ACCENT,
            );
        }
    }
    let tile = egui::Rect::from_min_size(rect.min + egui::vec2(16.0, 11.0), egui::vec2(36.0, 40.0));
    ui.painter().rect_filled(tile, 0, CONTROL);
    let thumbnail = item.thumb.as_deref().and_then(|path| {
        server
            .artwork
            .search_texture(ui, tile, &server.source, path)
    });
    if let Some(texture) = thumbnail {
        paint_cropped_cover(ui, tile, &texture, 1.0, 0);
    } else {
        icon.paint(ui, tile.center(), 18.0, TEXT);
    }
    for (text, size, y, color) in [
        (item.title.as_str(), 16.0, 10.0, TEXT),
        (detail.as_str(), 13.0, 33.0, MUTED),
    ] {
        let galley = egui::WidgetText::from(RichText::new(text).size(size).color(color))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                title_rect.width() - 77.0,
                egui::FontId::proportional(size),
            );
        ui.painter()
            .galley(rect.min + egui::vec2(64.0, y), galley, color);
    }
    let download_clicked = download_enabled.is_some_and(|enabled| {
        let bounds = egui::Rect::from_center_size(
            egui::pos2(
                title_rect.right() + LIST_DOWNLOAD_SIZE / 2.0,
                rect.center().y,
            ),
            egui::Vec2::splat(LIST_DOWNLOAD_SIZE),
        );
        ui.place(bounds, |ui: &mut egui::Ui| {
            list_download_button(ui, item, enabled)
        })
        .clicked()
    });
    (
        response.on_hover_text(format!("{}\n{detail}", item.title)),
        download_clicked,
    )
}
