//! Ember EQ editor: frequency graph with live spectrum, response curve and
//! draggable band points.
//!
//! Double-click empty space: add a band there · drag a point: frequency/gain ·
//! scroll over a point: width (Q) · right-click a point: switch the band off.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke, StrokeKind};
use ember_dsp::effects::ember_eq::{band_response_db, response_db, BandKind, EmberEqParams, EqBand, SpectrumTap, BANDS, SPECTRUM_BINS};

use crate::theme;
use crate::widgets::{param, param_log, toggle};

const LO: f32 = 20.0;
const HI: f32 = 20000.0;
const DB_RANGE: f32 = 18.0;
const SPEC_FLOOR: f32 = -90.0;

const BAND_COLORS: [Color32; BANDS] = [
    Color32::from_rgb(255, 106, 43),
    Color32::from_rgb(240, 190, 60),
    Color32::from_rgb(140, 210, 90),
    Color32::from_rgb(86, 196, 206),
    Color32::from_rgb(110, 150, 255),
    Color32::from_rgb(190, 120, 255),
    Color32::from_rgb(255, 110, 180),
    Color32::from_rgb(230, 230, 230),
];

#[derive(Clone, Default)]
struct View {
    selected: usize,
    /// Smoothed spectrum (falls slowly, rises at once).
    spec: Vec<f32>,
}

pub fn show(ui: &mut egui::Ui, p: &mut EmberEqParams, spectrum: Option<[f32; SPECTRUM_BINS]>, sr: f32) -> bool {
    let id = ui.make_persistent_id("ember_eq_view");
    let mut view: View = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let mut changed = false;

    if let Some(s) = spectrum {
        if view.spec.len() != SPECTRUM_BINS {
            view.spec = vec![SPEC_FLOOR; SPECTRUM_BINS];
        }
        for (v, n) in view.spec.iter_mut().zip(s) {
            *v = if n > *v { n } else { (*v - 0.6).max(n) };
        }
    }

    let w = ui.available_width().max(200.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 180.0), Sense::click_and_drag());
    let pnt = ui.painter_at(rect);
    let x_of = |f: f32| rect.left() + (f / LO).ln() / (HI / LO).ln() * rect.width();
    let f_of = |x: f32| LO * (HI / LO).powf(((x - rect.left()) / rect.width()).clamp(0.0, 1.0));
    let y_of = |db: f32| rect.center().y - db / DB_RANGE * rect.height() * 0.5;
    let db_of = |y: f32| ((rect.center().y - y) / (rect.height() * 0.5) * DB_RANGE).clamp(-DB_RANGE, DB_RANGE);
    let spec_y = |db: f32| rect.bottom() - ((db - SPEC_FLOOR) / -SPEC_FLOOR).clamp(0.0, 1.0) * rect.height();

    pnt.rect_filled(rect, 4.0, theme::BG);
    for f in [50.0f32, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0] {
        let x = x_of(f);
        pnt.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, theme::GRID));
        let label = if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") };
        pnt.text(Pos2::new(x + 2.0, rect.bottom() - 2.0), Align2::LEFT_BOTTOM, label, FontId::proportional(9.0), theme::TEXT_DIM);
    }
    for db in [-12.0f32, -6.0, 0.0, 6.0, 12.0] {
        let y = y_of(db);
        pnt.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0, if db == 0.0 { theme::GRID_BAR } else { theme::GRID }));
        pnt.text(Pos2::new(rect.left() + 2.0, y - 1.0), Align2::LEFT_BOTTOM, format!("{db:+}"), FontId::proportional(9.0), theme::TEXT_DIM);
    }

    // Live spectrum (filled).
    if view.spec.len() == SPECTRUM_BINS {
        let mut pts = vec![Pos2::new(rect.left(), rect.bottom())];
        for (i, db) in view.spec.iter().enumerate() {
            pts.push(Pos2::new(x_of(SpectrumTap::freq(i)), spec_y(*db)));
        }
        pts.push(Pos2::new(rect.right(), rect.bottom()));
        for w2 in pts.windows(2) {
            let (a, b) = (w2[0], w2[1]);
            let quad = vec![a, b, Pos2::new(b.x, rect.bottom()), Pos2::new(a.x, rect.bottom())];
            pnt.add(egui::Shape::convex_polygon(quad, Color32::from_rgba_unmultiplied(86, 196, 206, 28), Stroke::NONE));
        }
        pnt.add(egui::Shape::line(pts[1..pts.len() - 1].to_vec(), Stroke::new(1.0, Color32::from_rgba_unmultiplied(86, 196, 206, 120))));
    }

    // Per-band curves (faint) and the total (bright).
    let n = (rect.width() / 2.0) as usize;
    for (bi, b) in p.bands.iter().enumerate().filter(|(_, b)| b.on) {
        let pts: Vec<Pos2> = (0..=n)
            .map(|k| {
                let x = rect.left() + k as f32 * 2.0;
                Pos2::new(x, y_of(band_response_db(b, sr, f_of(x)).clamp(-DB_RANGE * 1.2, DB_RANGE * 1.2)))
            })
            .collect();
        pnt.add(egui::Shape::line(pts, Stroke::new(1.0, BAND_COLORS[bi].gamma_multiply(0.35))));
    }
    let total: Vec<Pos2> = (0..=n)
        .map(|k| {
            let x = rect.left() + k as f32 * 2.0;
            Pos2::new(x, y_of(response_db(p, sr, f_of(x)).clamp(-DB_RANGE * 1.2, DB_RANGE * 1.2)))
        })
        .collect();
    pnt.add(egui::Shape::line(total, Stroke::new(2.0, theme::TEXT)));

    // Band points.
    let node = |b: &EqBand| Pos2::new(x_of(b.freq), y_of(if b.kind.has_gain() { b.gain } else { 0.0 }));
    for (bi, b) in p.bands.iter().enumerate().filter(|(_, b)| b.on) {
        let c = node(b);
        let sel = view.selected == bi;
        pnt.circle_filled(c, if sel { 7.0 } else { 5.5 }, BAND_COLORS[bi]);
        if b.dynamic && b.kind.has_gain() {
            pnt.circle_stroke(c, 10.0, Stroke::new(1.0, BAND_COLORS[bi]));
        }
        pnt.text(c, Align2::CENTER_CENTER, format!("{}", bi + 1), FontId::proportional(9.0), Color32::BLACK);
    }
    pnt.rect_stroke(rect, 4.0, Stroke::new(1.0, theme::GRID_BAR), StrokeKind::Inside);

    let bands = p.bands;
    let hit = |pt: Pos2| (0..BANDS).filter(|&i| bands[i].on).find(|&i| node(&bands[i]).distance(pt) < 10.0);
    let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
    if resp.drag_started() || resp.clicked() {
        if let Some(i) = pointer.and_then(hit) {
            view.selected = i;
        }
    }
    if resp.dragged() {
        if let Some(pt) = resp.interact_pointer_pos() {
            let b = &mut p.bands[view.selected];
            if b.on {
                b.freq = f_of(pt.x).clamp(LO, HI);
                if b.kind.has_gain() {
                    b.gain = (db_of(pt.y) * 10.0).round() / 10.0;
                }
                changed = true;
            }
        }
    }
    if resp.double_clicked() {
        if let Some(pt) = pointer {
            if hit(pt).is_none() {
                if let Some(i) = (0..BANDS).find(|&i| !p.bands[i].on) {
                    p.bands[i] = EqBand { on: true, kind: BandKind::Bell, freq: f_of(pt.x), gain: db_of(pt.y), q: 1.0, ..p.bands[i] };
                    view.selected = i;
                    changed = true;
                }
            }
        }
    }
    if resp.secondary_clicked() {
        if let Some(i) = pointer.and_then(hit) {
            p.bands[i].on = false;
            changed = true;
        }
    }
    if let Some(pt) = resp.hover_pos() {
        if let Some(i) = hit(pt) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            let scroll = ui.input(|inp| inp.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let b = &mut p.bands[i];
                b.q = (b.q * 1.1f32.powf(scroll / 20.0)).clamp(0.1, 18.0);
                changed = true;
            }
            let b = &p.bands[i];
            let tip = if b.kind.has_gain() { format!("{} · {:.0} Hz · {:+.1} dB · Q {:.2}", b.kind.name(), b.freq, b.gain, b.q) } else { format!("{} · {:.0} Hz", b.kind.name(), b.freq) };
            resp.clone().on_hover_text(tip);
        }
    }
    ui.label(RichText::new("Double-click: add band · drag point · scroll on point: width · right-click: off").small().color(theme::TEXT_DIM));

    // Band selector + selected band controls.
    ui.horizontal_wrapped(|ui| {
        for i in 0..BANDS {
            let on = p.bands[i].on;
            let txt = RichText::new(format!("{}", i + 1)).color(if on { BAND_COLORS[i] } else { theme::TEXT_DIM });
            if ui.selectable_label(view.selected == i, txt).clicked() {
                view.selected = i;
            }
        }
    });
    let b = &mut p.bands[view.selected];
    ui.horizontal(|ui| {
        changed |= ui.checkbox(&mut b.on, "on").changed();
        egui::ComboBox::from_id_salt(id.with("kind")).selected_text(b.kind.name()).width(90.0).show_ui(ui, |ui| {
            for k in BandKind::ALL {
                changed |= ui.selectable_value(&mut b.kind, k, k.name()).changed();
            }
        });
        if b.kind.is_cut() {
            egui::ComboBox::from_id_salt(id.with("slope")).selected_text(format!("{} dB/oct", b.slope)).width(80.0).show_ui(ui, |ui| {
                for s in [12u8, 24, 48] {
                    changed |= ui.selectable_value(&mut b.slope, s, format!("{s} dB/oct")).changed();
                }
            });
        }
    });
    changed |= param_log(ui, "Freq", &mut b.freq, LO..=HI, " Hz");
    if b.kind.has_gain() {
        changed |= param(ui, "Gain", &mut b.gain, -DB_RANGE..=DB_RANGE, " dB");
    }
    if !b.kind.is_cut() || b.slope == 12 {
        changed |= param_log(ui, "Q", &mut b.q, 0.1..=18.0, "");
    }
    if b.kind.has_gain() {
        changed |= toggle(ui, "Dynamic (only when loud)", &mut b.dynamic);
        if b.dynamic {
            changed |= param(ui, "Threshold", &mut b.threshold, -60.0..=0.0, " dB");
        }
    }
    changed |= param(ui, "Output", &mut p.output, -18.0..=18.0, " dB");
    ui.data_mut(|d| d.insert_temp(id, view));
    changed
}
