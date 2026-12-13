//! The POTA spots list.

use std::time::{Duration, Instant};

use egui::{RichText, Sense, Ui};
use egui_extras::{Column, TableBuilder};

use super::panadapter::spot_color;
use super::theme;
use crate::bandplan::LicenceClass;
use crate::config::PotaSettings;
use crate::pota::{FeedState, ModeGroup, Spot};

pub struct SpotsState {
    pub newest_first: bool,
}

impl Default for SpotsState {
    fn default() -> Self {
        SpotsState { newest_first: true }
    }
}

/// Spots passing the user's filters.
pub fn filtered<'a>(spots: &'a [Spot], settings: &PotaSettings, dial_hz: u64) -> Vec<&'a Spot> {
    let band = crate::bands::band_for(dial_hz);
    spots
        .iter()
        .filter(|s| settings.modes.is_empty() || settings.modes.contains(&s.mode_group()))
        .filter(|s| !settings.hide_qrt || !s.is_qrt())
        .filter(|s| !settings.current_band_only || (band.is_some() && s.band() == band))
        .collect()
}

fn age(secs: i64) -> String {
    if secs < 60 {
        "<1m".into()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

/// "40 s" or "3 min".
fn ago(d: Duration) -> String {
    let s = d.as_secs();
    if s < 90 { format!("{s} s") } else { format!("{} min", (s + 30) / 60) }
}

/// Draws the panel. Returns the id of a spot the user clicked.
pub fn show(
    ui: &mut Ui,
    feed: &FeedState,
    settings: &mut PotaSettings,
    state: &mut SpotsState,
    dial_hz: u64,
    licence: Option<LicenceClass>,
    on_refresh: impl FnOnce(),
) -> Option<u64> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.heading("POTA spots");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(!feed.fetching, egui::Button::new("⟳").small()).on_hover_text("Refresh now").clicked() {
                on_refresh();
            }
            let status = if feed.fetching {
                RichText::new("updating…").color(theme::TEXT_DIM)
            } else if let Some(e) = &feed.error {
                let offline = e.contains("internet connection");
                RichText::new(if offline { "offline" } else { "update failed" }).color(theme::WARN)
            } else if let Some(t) = feed.updated {
                RichText::new(format!("{}s ago", t.elapsed().as_secs())).color(theme::TEXT_DIM)
            } else {
                RichText::new("")
            };
            ui.label(status.small());
        });
    });

    ui.horizontal_wrapped(|ui| {
        for group in [ModeGroup::Ssb, ModeGroup::Cw, ModeGroup::Data] {
            let mut on = settings.modes.contains(&group);
            let text = RichText::new(group.label()).color(if on { spot_color(group) } else { theme::TEXT_DIM });
            if ui.toggle_value(&mut on, text).changed() {
                if on {
                    settings.modes.push(group);
                } else {
                    settings.modes.retain(|g| *g != group);
                }
            }
        }
        ui.separator();
        ui.toggle_value(&mut settings.current_band_only, "Band")
            .on_hover_text("Only spots on the band you're tuned to");
        ui.toggle_value(&mut settings.hide_qrt, "No QRT").on_hover_text("Hide activators who have signed off");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if state.newest_first { "Newest ▾" } else { "Freq ▾" };
            if ui.button(label).on_hover_text("Sort order").clicked() {
                state.newest_first = !state.newest_first;
            }
        });
    });
    if let Some(e) = &feed.error {
        let mut text = e.clone();
        if let Some(t) = feed.updated.filter(|_| !feed.spots.is_empty()) {
            text.push_str(&format!(". These spots are from {} ago", ago(t.elapsed())));
        }
        if feed.fetching {
            text.push_str("; trying again…");
        } else if let Some(next) = feed.next_try {
            text.push_str(&format!("; trying again in {} s", next.saturating_duration_since(Instant::now()).as_secs()));
        }
        ui.label(RichText::new(text).small().color(theme::WARN)).on_hover_text("The details are in Seventy3's log");
    }
    ui.add_space(2.0);

    let mut rows = filtered(&feed.spots, settings, dial_hz);
    if state.newest_first {
        rows.sort_by_key(|s| std::cmp::Reverse(s.time_unix));
    }
    let now = crate::pota::now_unix();
    if rows.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(if feed.spots.is_empty() { "No spots yet" } else { "No spots match the filters" })
                    .color(theme::TEXT_DIM),
            );
        });
        return None;
    }

    let row_h = 34.0;
    TableBuilder::new(ui)
        .striped(true)
        .sense(Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(64.0))
        .column(Column::exact(92.0))
        .column(Column::remainder().clip(true))
        .column(Column::exact(30.0))
        .header(18.0, |mut h| {
            for title in ["kHz", "Activator", "Park", "Age"] {
                h.col(|ui| {
                    ui.label(RichText::new(title).small().color(theme::TEXT_DIM));
                });
            }
        })
        .body(|body| {
            body.rows(row_h, rows.len(), |mut row| {
                let s = rows[row.index()];
                let tuned = (s.freq_hz as i64 - dial_hz as i64).abs() < 300;
                row.set_selected(tuned);
                let outside = s.outside(licence);
                let color = spot_color(s.mode_group());
                let dim = if s.is_qrt() || outside.is_some() { 0.45 } else { 1.0 };
                row.col(|ui| {
                    let khz = RichText::new(format!("{:.1}", s.freq_hz as f64 / 1000.0)).monospace();
                    ui.label(if outside.is_some() {
                        khz.color(theme::TX).strikethrough()
                    } else {
                        khz.color(theme::TEXT.gamma_multiply(dim))
                    });
                });
                row.col(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(&s.activator).strong().color(color.gamma_multiply(dim)));
                        ui.label(RichText::new(&s.mode).small().color(theme::TEXT_DIM));
                    });
                });
                row.col(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(
                            RichText::new(format!("{} {}", s.reference, s.location))
                                .color(theme::TEXT.gamma_multiply(dim)),
                        );
                        ui.label(RichText::new(&s.park_name).small().color(theme::TEXT_DIM));
                    });
                });
                row.col(|ui| {
                    ui.label(RichText::new(age(s.age_secs(now))).small().color(theme::TEXT_DIM));
                });
                let resp = row.response().on_hover_cursor(egui::CursorIcon::PointingHand);
                let mut hover = Vec::new();
                if let Some(why) = &outside {
                    hover.push(format!("You can't answer this one: {why}"));
                }
                if !s.comments.is_empty() {
                    hover.push(format!("“{}” — {}", s.comments, s.spotter));
                }
                let resp = if hover.is_empty() { resp } else { resp.on_hover_text(hover.join("\n\n")) };
                if resp.clicked() {
                    clicked = Some(s.id);
                }
            });
        });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, pos2, vec2};

    fn spot() -> Spot {
        Spot {
            id: 7,
            activator: "K4TEST".into(),
            freq_hz: 14_285_000,
            mode: "SSB".into(),
            reference: "US-1234".into(),
            park_name: "Somewhere State Park".into(),
            location: "US-TN".into(),
            spotter: "W1AW".into(),
            comments: "QRV".into(),
            time_unix: crate::pota::now_unix(),
        }
    }

    /// Runs frames of the panel with the given pointer events; returns the
    /// spot clicked, if any, and the cursor shown at the end.
    fn run(events: &[Vec<Event>]) -> (Option<u64>, egui::CursorIcon) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let feed = FeedState { spots: vec![spot()], ..FeedState::default() };
        let mut settings = PotaSettings::default();
        settings.modes.clear();
        let mut state = SpotsState::default();
        let mut clicked = None;
        let mut cursor = egui::CursorIcon::Default;
        for ev in events.iter().chain(std::iter::repeat_n(&Vec::new(), 2)) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 400.0))),
                events: ev.clone(),
                ..RawInput::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(id) = show(ui, &feed, &mut settings, &mut state, 14_200_000, None, || {}) {
                    clicked = Some(id);
                }
            });
            out.textures_delta.clear();
            cursor = out.platform_output.cursor_icon;
        }
        (clicked, cursor)
    }

    /// Clicking right on a spot's text (the callsign) must tune to it; the
    /// text mustn't swallow the click by being selectable.
    #[test]
    fn clicking_the_text_of_a_spot_selects_it() {
        // The callsign, top line of the second column of the first row
        // (the row spans y 78-124 at this panel size).
        let p = pos2(64.0 + 30.0, 88.0);
        let press = |pressed| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (clicked, cursor) =
            run(&[vec![Event::PointerMoved(p)], vec![Event::PointerMoved(p)], vec![press(true)], vec![press(false)]]);
        assert_eq!(clicked, Some(7), "the click on the callsign didn't reach the spot");
        assert_eq!(cursor, egui::CursorIcon::PointingHand, "hovering a spot should show a pointing hand");
    }
}
