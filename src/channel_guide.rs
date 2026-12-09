use super::*;
use live::GuideRow;
use perfuse::channels::{ChannelKind, Programme};

const SLANT: f32 = 44.0;

impl App {
    pub(super) fn channel_guide(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        kind: ChannelKind,
    ) {
        let (title, description, empty) = match kind {
            ChannelKind::Tv => (
                "TV",
                "Live channels from your movie and TV libraries.",
                "Channels need movies or episodes with a known running time in your visible libraries.",
            ),
            ChannelKind::Radio => (
                "Radio",
                "Live stations playing chapters from your audiobook libraries.",
                "Stations need audiobooks with timed chapters in your visible libraries.",
            ),
        };
        let now = perfuse::channels::now_ms();
        #[cfg(test)]
        let now = ctx
            .data(|d| d.get_temp(egui::Id::new("channel-guide-fixture-time")))
            .unwrap_or(now);
        let loading = self.live.loading(kind);
        let player_end = self.playback.live.as_ref().map(|p| p.ends_at_unix_ms);
        let artwork: HashMap<_, _> = self
            .servers
            .iter()
            .map(|server| (prefs::preference_scope(&server.session), &server.artwork))
            .collect();
        let mut tune = None;
        let mut refresh = false;
        egui::ScrollArea::vertical()
            .id_salt(("channel-guide", title))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(30.0).strong());
                    refresh = ui
                        .add_enabled(!loading, IconButton::new(Icon::Refresh, "Refresh guide"))
                        .clicked();
                });
                ui.colored_label(MUTED, description);
                ui.add_space(8.0);
                if loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.live.channels(kind).is_empty() {
                            "Loading libraries…"
                        } else {
                            "Updating guide…"
                        });
                    });
                }
                if let Some(station) = self.live.tuning_station(kind) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Tuning to {station}…"));
                    });
                }
                for error in self.live.errors(kind) {
                    ui.colored_label(ERROR_TEXT, error);
                }
                let mut listed = false;
                for row in self.live.guide_rows(kind, now, player_end) {
                    let remaining = row.ends_at_ms.saturating_sub(now);
                    // Hidden stations can return as soon as their conflicting slot ends.
                    let wake = if row.held {
                        remaining
                    } else {
                        remaining.saturating_sub(1) % 60_000 + 1
                    };
                    ctx.request_repaint_after(Duration::from_millis(wake));
                    if !row.held {
                        listed = true;
                        if channel_row(ui, &row, remaining, &artwork) {
                            tune = Some(Arc::clone(row.station));
                        }
                    }
                }
                if !listed && !loading && self.live.errors(kind).is_empty() {
                    ui.heading(if kind == ChannelKind::Tv {
                        "No channels available"
                    } else {
                        "No stations available"
                    });
                    ui.colored_label(MUTED, empty);
                }
            });
        if refresh {
            self.reload_channel_guide(kind, ctx);
        }
        if let Some(channel) = tune {
            self.tune_channel(ctx, channel);
        }
    }
}

fn channel_row(
    ui: &mut egui::Ui,
    row: &GuideRow<'_>,
    remaining: u64,
    artwork: &HashMap<String, &Artwork>,
) -> bool {
    let channel = row.station;
    let current_programme = Some(row.current);
    let upcoming = row.upcoming;
    let left = remaining.div_ceil(60_000);
    let on_now = format!("On now · {left} min left");
    let width = ui.available_width();
    let compact = width < 860.0;
    let side = if compact { 112.0 } else { 128.0 };
    let height = if compact { side + 76.0 } else { side };
    let (row, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let (station, current, next, panorama) = if compact {
        let (header, listings) = row.split_top_bottom_at_y(row.top() + side);
        let (current, next) = listings.split_left_right_at_fraction(0.5);
        (header, current, next, row)
    } else {
        let (panorama, next) = row.split_left_right_at_fraction(0.746);
        let (station, current) = panorama.split_left_right_at_fraction(0.565);
        (
            station,
            current,
            next,
            panorama.with_max_x(next.left() + SLANT),
        )
    };
    let (square, heading) = station.split_left_right_at_x(station.left() + side);
    let play_fill =
        backdrop(ui, panorama, current_programme, artwork, 0.47, 0.0).unwrap_or(CONTROL);
    backdrop(ui, next, upcoming, artwork, 0.36, SLANT);

    let rule = egui::Stroke::new(1.0_f32, Color32::from_white_alpha(58));
    let slant = Vec2::new(SLANT, 0.0);
    let current_text = if compact {
        current
    } else {
        ui.painter()
            .line_segment([current.left_top() + slant, current.left_bottom()], rule);
        current.with_min_x(current.left() + SLANT)
    };
    ui.painter()
        .line_segment([next.left_top() + slant, next.left_bottom()], rule);
    programme(ui, current_text, &on_now, current_programme);
    programme(
        ui,
        next.with_min_x(next.left() + SLANT),
        "Up next",
        upcoming,
    );

    let heading_text = heading
        - egui::Margin {
            left: 34,
            right: 14,
            top: 0,
            bottom: 0,
        };
    // Carry the solid button tint through the inset, fading to the panorama at the text.
    let fade = heading
        .with_min_x(square.right() - 1.0)
        .with_max_x(heading_text.left());
    let mut blend = egui::Mesh::default();
    blend.colored_vertex(fade.left_top(), play_fill);
    blend.colored_vertex(fade.left_bottom(), play_fill);
    blend.colored_vertex(fade.right_top(), Color32::TRANSPARENT);
    blend.colored_vertex(fade.right_bottom(), Color32::TRANSPARENT);
    blend.add_triangle(0, 1, 2);
    blend.add_triangle(2, 1, 3);
    ui.painter().add(blend);
    let mut nameplate = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(heading_text)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    station_heading(&mut nameplate, channel.name);
    let play = ui.interact(
        square,
        ui.id().with(("tune", channel.name)),
        egui::Sense::click(),
    );
    let action = format!("Tune to {}", channel.name);
    play.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &action));
    ui.painter().rect_filled(square, 0.0, play_fill);
    let highlight = Color32::from_rgb(140, 200, 255);
    if play.has_focus() {
        ui.painter().rect_stroke(
            square,
            0.0,
            egui::Stroke::new(2.0_f32, highlight),
            egui::StrokeKind::Inside,
        );
    }
    let ink = if play.hovered() || play.has_focus() {
        highlight
    } else {
        Color32::WHITE
    };
    Icon::Play.paint(ui, square.center(), side * 0.58, ink);
    play.on_hover_text(action)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn backdrop(
    ui: &egui::Ui,
    rect: egui::Rect,
    programme: Option<&Programme>,
    artwork: &HashMap<String, &Artwork>,
    strength: f32,
    left_slant: f32,
) -> Option<Color32> {
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let corners = [
        rect.left_top() + Vec2::new(left_slant, 0.0),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    ui.painter().add(egui::Shape::convex_polygon(
        corners.to_vec(),
        PANEL,
        egui::Stroke::NONE,
    ));
    let programme = programme?;
    let cache = artwork.get(programme.server_key.as_ref())?;
    let item = &programme.item;
    let (preferred, alternate) = if item.kind == Kind::Movie {
        (item.art.as_deref(), item.thumb.as_deref())
    } else {
        (item.thumb.as_deref(), item.art.as_deref())
    };
    let path = preferred.or(alternate)?;
    cache.observe(ui, rect, path);
    let mut image = cache.get_with_tint(path);
    if image.is_none()
        && let Some(other) = alternate.filter(|other| *other != path)
    {
        image = cache.get_with_tint(other);
        if image.is_some() || cache.failed(path) {
            cache.observe(ui, rect, other);
        }
    }
    let (texture, opacity, tint) = image?;
    // Map the whole backdrop to the row before cutting the angled edge.
    let uv = egui::emath::RectTransform::from_to(rect, cropped_cover_uv(rect, &texture));
    let mut image = egui::Mesh::with_texture(texture.id());
    let color = Color32::WHITE.gamma_multiply(opacity * strength);
    for pos in corners {
        image.vertices.push(egui::epaint::Vertex {
            pos,
            uv: uv * pos,
            color,
        });
    }
    image.add_triangle(0, 1, 2);
    image.add_triangle(0, 2, 3);
    ui.painter().add(image);
    // Keep the text legible on bright posters while letting the scene open out to the right.
    let mut scrim = egui::Mesh::default();
    for (point, shade) in corners.into_iter().zip([90, 45, 45, 90]) {
        scrim.colored_vertex(point, Color32::from_black_alpha(shade));
    }
    scrim.add_triangle(0, 1, 2);
    scrim.add_triangle(0, 2, 3);
    ui.painter().add(scrim);
    Some(CONTROL.lerp_to_gamma(tint, opacity))
}

fn station_heading(ui: &mut egui::Ui, name: &str) {
    let heading = ui.add(
        egui::Label::new(
            RichText::new(name.to_uppercase())
                .size(28.0)
                .strong()
                .color(Color32::WHITE),
        )
        .wrap(),
    );
    ui.ctx().accesskit_node_builder(heading.id, |node| {
        node.set_role(egui::accesskit::Role::Heading);
        node.set_level(1);
        node.clear_value();
        node.set_label(name);
    });
}

fn programme(ui: &mut egui::Ui, rect: egui::Rect, caption: &str, programme: Option<&Programme>) {
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(14.0, (rect.height() - 58.0) / 2.0)))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.label(RichText::new(caption).size(13.0).color(Color32::WHITE));
    ui.add(
        egui::Label::new(
            RichText::new(programme.map_or("Off air", Programme::title))
                .size(17.0)
                .strong()
                .color(Color32::WHITE),
        )
        .truncate(),
    );
    let Some(programme) = programme else { return };
    let context = if programme.item.is_book() {
        programme.item.title.clone()
    } else {
        programme.item.subtitle()
    };
    ui.add(
        egui::Label::new(
            RichText::new(context)
                .color(Color32::from_gray(246))
                .size(13.0),
        )
        .truncate(),
    );
}
