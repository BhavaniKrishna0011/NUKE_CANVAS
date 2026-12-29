//! Drawing for the chart and compare cards.

use crate::theme;
use egui::{
    Color32, ColorImage, Context, FontId, Painter, Pos2, Rect, Rounding, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use nuke_desktop::cards::{ChartStyle, Series};
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const SERIES_COLORS: [Color32; 3] = [
    Color32::from_rgb(0x33, 0x8c, 0xed),
    Color32::from_rgb(0xe7, 0x66, 0x24),
    Color32::from_rgb(0x00, 0xa8, 0x88),
];

const PLOT_HEIGHT: f32 = 120.0;
const BAR_GAP: f32 = 2.0;
const BAR_RADIUS: f32 = 4.0;
const LINE_WIDTH: f32 = 2.0;
const DOT_RADIUS: f32 = 3.0;

const COMPARE_GAP: f32 = 8.0;
const COMPARE_MAX_HEIGHT: f32 = 220.0;
const MAX_THUMB_SIDE: u32 = 640;
const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 16_384;
const MAX_IMAGE_ALLOC: u64 = 128 * 1024 * 1024;
const MTIME_CHECK_INTERVAL: Duration = Duration::from_secs(2);

struct Decoded {
    path: String,
    mtime: Option<SystemTime>,
    image: Option<ColorImage>,
}

struct PictureEntry {
    texture: Option<TextureHandle>,
    failed: bool,
    mtime: Option<SystemTime>,
    in_flight: bool,
    last_checked: Instant,
}

/// Loaded compare images.
pub struct Pictures {
    entries: HashMap<String, PictureEntry>,
    tx: Sender<Decoded>,
    rx: Receiver<Decoded>,
}

impl Default for Pictures {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { entries: HashMap::new(), tx, rx }
    }
}

impl Pictures {
    /// Forgets the images of paths no card shows any more.
    pub fn keep(&mut self, paths: &[&str]) {
        self.entries.retain(|path, _| paths.contains(&path.as_str()));
    }

    fn drain_decoded(&mut self, ctx: &Context) {
        while let Ok(decoded) = self.rx.try_recv() {
            let Some(entry) = self.entries.get_mut(&decoded.path) else {
                continue;
            };
            entry.in_flight = false;
            entry.mtime = decoded.mtime;
            entry.last_checked = Instant::now();
            match decoded.image {
                Some(img) => {
                    let tex = ctx.load_texture(&decoded.path, img, TextureOptions::LINEAR);
                    entry.texture = Some(tex);
                    entry.failed = false;
                }
                None => {
                    entry.texture = None;
                    entry.failed = true;
                }
            }
        }
    }

    fn spawn_decode(&self, ctx: &Context, path: String) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let p = Path::new(&path);
            let mtime = file_mtime(p);
            let image = decode_image(p);
            let _ = tx.send(Decoded { path, mtime, image });
            ctx.request_repaint();
        });
    }

    fn ensure(&mut self, ctx: &Context, path: &str) {
        if let Some(entry) = self.entries.get_mut(path) {
            if !entry.in_flight && entry.last_checked.elapsed() >= MTIME_CHECK_INTERVAL {
                entry.last_checked = Instant::now();
                let current_mtime = file_mtime(Path::new(path));
                if current_mtime != entry.mtime {
                    entry.in_flight = true;
                    self.spawn_decode(ctx, path.to_string());
                }
            }
            return;
        }

        self.entries.insert(
            path.to_string(),
            PictureEntry {
                texture: None,
                failed: false,
                mtime: None,
                in_flight: true,
                last_checked: Instant::now(),
            },
        );
        self.spawn_decode(ctx, path.to_string());
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
}

fn decode_image(path: &Path) -> Option<ColorImage> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    reader.limits(limits);

    let img = reader.decode().ok()?;
    let img = if img.width() > MAX_THUMB_SIDE || img.height() > MAX_THUMB_SIDE {
        img.thumbnail(MAX_THUMB_SIDE, MAX_THUMB_SIDE)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn series_name(series: &Series, index: usize) -> String {
    if series.name.trim().is_empty() {
        format!("Series {}", index + 1)
    } else {
        series.name.clone()
    }
}

fn value_range(style: ChartStyle, series: &[Series]) -> (f64, f64) {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for s in series {
        for &v in &s.values {
            if v.is_finite() {
                min = min.min(v);
                max = max.max(v);
            }
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return (0.0, 1.0);
    }
    if style == ChartStyle::Bar {
        min = min.min(0.0);
        max = max.max(0.0);
        if min == max {
            return (0.0, 1.0);
        }
        return (min, max);
    }
    if min == max {
        let pad = if min == 0.0 { 1.0 } else { (min.abs() * 0.1).max(1e-6) };
        return (min - pad, max + pad);
    }
    (min, max)
}

fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "—".to_string();
    }
    let abs = v.abs();
    let (scaled, suffix) = if abs >= 1_000_000.0 {
        (v / 1_000_000.0, "M")
    } else if abs > 10_000.0 {
        (v / 1_000.0, "k")
    } else {
        (v, "")
    };
    let mut s = format!("{scaled:.2}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s.push_str(suffix);
    s
}

fn truncate_galley(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> Arc<egui::Galley> {
    if max_w <= 0.0 {
        return painter.layout_no_wrap(String::new(), font, color);
    }
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_w {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let candidate: String = chars[..mid].iter().chain(std::iter::once(&'…')).collect();
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let trimmed: String = if lo == 0 {
        "…".to_string()
    } else {
        chars[..lo].iter().chain(std::iter::once(&'…')).collect()
    };
    painter.layout_no_wrap(trimmed, font, color)
}

fn draw_legend(ui: &mut Ui, style: ChartStyle, series: &[Series], avail_w: f32) {
    let font = FontId::proportional(12.0);
    let mark_w = 10.0;
    let mark_gap = 4.0;
    let item_gap = 10.0;
    let row_gap = 2.0;
    let max_text_w = (avail_w - mark_w - mark_gap).max(1.0);

    struct Item {
        color: Color32,
        galley: Arc<egui::Galley>,
        x: f32,
        y: f32,
        h: f32,
    }

    let mut items = Vec::with_capacity(series.len());
    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    let mut row_h = 0.0_f32;

    for (i, s) in series.iter().enumerate() {
        let name = series_name(s, i);
        let galley = truncate_galley(ui.painter(), &name, font.clone(), theme::TEXT_2, max_text_w);
        let item_w = mark_w + mark_gap + galley.size().x;
        let item_h = galley.size().y.max(12.0);
        if x > 0.0 && x + item_w > avail_w {
            x = 0.0;
            y += row_h + row_gap;
            row_h = 0.0;
        }
        items.push(Item {
            color: SERIES_COLORS[i % SERIES_COLORS.len()],
            galley,
            x,
            y,
            h: item_h,
        });
        x += item_w + item_gap;
        row_h = row_h.max(item_h);
    }

    let total_h = y + row_h;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::hover());
    let painter = ui.painter();
    for item in items {
        let origin = Pos2::new(rect.left() + item.x, rect.top() + item.y);
        let cy = origin.y + item.h * 0.5;
        match style {
            ChartStyle::Bar => {
                let mark = Rect::from_center_size(Pos2::new(origin.x + 4.0, cy), Vec2::splat(8.0));
                painter.rect_filled(mark, Rounding::same(2.0), item.color);
            }
            ChartStyle::Line => {
                let p0 = Pos2::new(origin.x, cy);
                let p1 = Pos2::new(origin.x + mark_w, cy);
                painter.line_segment([p0, p1], Stroke::new(LINE_WIDTH, item.color));
                painter.circle_filled(Pos2::new(origin.x + mark_w * 0.5, cy), 2.5, item.color);
            }
        }
        let text_y = origin.y + (item.h - item.galley.size().y) * 0.5;
        painter.galley(Pos2::new(origin.x + mark_w + mark_gap, text_y), item.galley, theme::TEXT_2);
    }
}

pub fn chart(ui: &mut Ui, style: ChartStyle, labels: &[String], series: &[Series]) {
    let avail_w = ui.available_width().max(1.0);
    if series.len() > 1 {
        draw_legend(ui, style, series, avail_w);
    }

    let (y_min, y_max) = value_range(style, series);
    let y_span = (y_max - y_min).max(f64::EPSILON);
    let axis_font = FontId::proportional(12.0);
    let max_galley = ui.painter().layout_no_wrap(format_number(y_max), axis_font.clone(), theme::TEXT_3);
    let min_galley = ui.painter().layout_no_wrap(format_number(y_min), axis_font.clone(), theme::TEXT_3);

    let y_gap = 6.0;
    let y_label_w = max_galley.size().x.max(min_galley.size().x).min(avail_w * 0.35);
    let x_label_h = if labels.is_empty() { 0.0 } else { 18.0 };
    let total_h = PLOT_HEIGHT + x_label_h;

    let (full_rect, response) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::hover());
    let plot_left = (full_rect.left() + y_label_w + y_gap).min(full_rect.right() - 1.0);
    let plot_rect = Rect::from_min_max(
        Pos2::new(plot_left, full_rect.top()),
        Pos2::new(full_rect.right(), full_rect.top() + PLOT_HEIGHT),
    );

    let pad_y = if style == ChartStyle::Line { DOT_RADIUS + 1.0 } else { 2.0 };
    let inner_top = plot_rect.top() + pad_y;
    let inner_bottom = (plot_rect.bottom() - pad_y).max(inner_top + 1.0);
    let map_y = |v: f64| -> f32 {
        let t = ((v - y_min) / y_span).clamp(0.0, 1.0) as f32;
        egui::lerp(inner_bottom..=inner_top, t)
    };

    let n_labels = labels.len();
    let hovered_col = response.hover_pos().and_then(|pos| {
        if n_labels == 0 || !plot_rect.contains(pos) {
            return None;
        }
        let slot_w = plot_rect.width() / n_labels as f32;
        let idx = ((pos.x - plot_rect.left()) / slot_w).floor() as isize;
        Some(idx.clamp(0, n_labels as isize - 1) as usize)
    });

    {
        let painter = ui.painter();

        // Y-axis max & min labels.
        let max_pos = Pos2::new((plot_rect.left() - y_gap - max_galley.size().x).max(full_rect.left()), plot_rect.top());
        let min_pos = Pos2::new(
            (plot_rect.left() - y_gap - min_galley.size().x).max(full_rect.left()),
            plot_rect.bottom() - min_galley.size().y,
        );
        painter.galley(max_pos, max_galley, theme::TEXT_3);
        painter.galley(min_pos, min_galley, theme::TEXT_3);

        // Zero / base line.
        let base_y = if y_min <= 0.0 && y_max >= 0.0 { map_y(0.0) } else { inner_bottom };
        painter.line_segment(
            [Pos2::new(plot_rect.left(), base_y), Pos2::new(plot_rect.right(), base_y)],
            Stroke::new(1.0_f32, theme::SEPARATOR),
        );

        if n_labels > 0 {
            let slot_w = plot_rect.width() / n_labels as f32;
            if let Some(col) = hovered_col {
                let cx = plot_rect.left() + (col as f32 + 0.5) * slot_w;
                painter.line_segment(
                    [Pos2::new(cx, plot_rect.top()), Pos2::new(cx, plot_rect.bottom())],
                    Stroke::new(1.0_f32, theme::tint(theme::TEXT_3, 70)),
                );
            }

            match style {
                ChartStyle::Bar => {
                    let n_series = series.len().max(1);
                    let group_pad = (slot_w * 0.16).clamp(2.0, 8.0).min(slot_w * 0.4);
                    let inner_w = (slot_w - group_pad).max(1.0);
                    let gap = if n_series > 1 {
                        BAR_GAP.min(((inner_w * 0.4) / (n_series - 1) as f32).max(0.0))
                    } else {
                        0.0
                    };
                    let bar_w = ((inner_w - gap * (n_series - 1) as f32) / n_series as f32).max(1.0);
                    let group_w = bar_w * n_series as f32 + gap * (n_series - 1) as f32;
                    let zero_y = map_y(0.0);

                    for col in 0..n_labels {
                        let group_left = plot_rect.left() + col as f32 * slot_w + (slot_w - group_w) * 0.5;
                        for (s_idx, s) in series.iter().enumerate() {
                            let Some(&val) = s.values.get(col) else { continue };
                            if !val.is_finite() || val == 0.0 {
                                continue;
                            }
                            let x0 = group_left + s_idx as f32 * (bar_w + gap);
                            let val_y = map_y(val);
                            let (top, bottom) = if val >= 0.0 {
                                let t = val_y.min(zero_y - 1.0);
                                (t, zero_y)
                            } else {
                                let b = val_y.max(zero_y + 1.0);
                                (zero_y, b)
                            };
                            let bar_h = (bottom - top).max(1.0);
                            let r = BAR_RADIUS.min(bar_w * 0.5).min(bar_h * 0.5);
                            let rounding = if val >= 0.0 {
                                Rounding { nw: r, ne: r, sw: 0.0, se: 0.0 }
                            } else {
                                Rounding { nw: 0.0, ne: 0.0, sw: r, se: r }
                            };
                            let bar_rect = Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + bar_w, bottom));
                            painter.rect_filled(bar_rect, rounding, SERIES_COLORS[s_idx % SERIES_COLORS.len()]);
                        }
                    }
                }
                ChartStyle::Line => {
                    for (s_idx, s) in series.iter().enumerate() {
                        let color = SERIES_COLORS[s_idx % SERIES_COLORS.len()];
                        let points: Vec<Pos2> = (0..n_labels)
                            .filter_map(|col| {
                                let &val = s.values.get(col)?;
                                val.is_finite().then(|| {
                                    Pos2::new(plot_rect.left() + (col as f32 + 0.5) * slot_w, map_y(val))
                                })
                            })
                            .collect();
                        if points.len() >= 2 {
                            painter.add(Shape::line(points.clone(), Stroke::new(LINE_WIDTH, color)));
                        }
                        for p in points {
                            painter.circle_filled(p, DOT_RADIUS, color);
                        }
                    }
                }
            }

            // Every x label if each fits under its column, else the first and last.
            let label_y = plot_rect.bottom() + 4.0;
            let all: Vec<_> = labels
                .iter()
                .map(|l| painter.layout_no_wrap(l.clone(), axis_font.clone(), theme::TEXT_3))
                .collect();
            if n_labels > 1 && all.windows(2).all(|w| (w[0].size().x + w[1].size().x) * 0.5 + 4.0 <= slot_w) {
                for (col, g) in all.into_iter().enumerate() {
                    let x = plot_rect.left() + (col as f32 + 0.5) * slot_w - g.size().x * 0.5;
                    let x = x.min(plot_rect.right() - g.size().x);
                    painter.galley(Pos2::new(x, label_y), g, theme::TEXT_3);
                }
            } else if n_labels == 1 {
                let g = truncate_galley(painter, &labels[0], axis_font, theme::TEXT_3, plot_rect.width());
                let x = (plot_rect.center().x - g.size().x * 0.5).max(plot_rect.left());
                painter.galley(Pos2::new(x, label_y), g, theme::TEXT_3);
            } else {
                let gap = 8.0;
                let avail = (plot_rect.width() - gap).max(0.0);
                let first_full = painter.layout_no_wrap(labels[0].clone(), axis_font.clone(), theme::TEXT_3);
                let last_full = painter.layout_no_wrap(labels[n_labels - 1].clone(), axis_font.clone(), theme::TEXT_3);
                let (w0, w1) = (first_full.size().x, last_full.size().x);
                let (first_g, last_g) = if w0 + w1 <= avail {
                    (first_full, last_full)
                } else {
                    let half = avail * 0.5;
                    let (max0, max1) = if w0 <= half {
                        (w0, avail - w0)
                    } else if w1 <= half {
                        (avail - w1, w1)
                    } else {
                        (half, half)
                    };
                    (
                        truncate_galley(painter, &labels[0], axis_font.clone(), theme::TEXT_3, max0),
                        truncate_galley(painter, &labels[n_labels - 1], axis_font, theme::TEXT_3, max1),
                    )
                };
                painter.galley(Pos2::new(plot_rect.left(), label_y), first_g, theme::TEXT_3);
                let last_x = (plot_rect.right() - last_g.size().x).max(plot_rect.left());
                painter.galley(Pos2::new(last_x, label_y), last_g, theme::TEXT_3);
            }
        }
    }

    // Painted on the card itself: egui's tooltips do not show on a zoomed layer.
    if let Some(col) = hovered_col {
        hover_box(ui.painter(), plot_rect, col, labels, series);
    }
}

/// The hovered column's label and values, over the half of the plot away from it.
fn hover_box(painter: &Painter, plot: Rect, col: usize, labels: &[String], series: &[Series]) {
    let font = FontId::proportional(12.0);
    let max_w = (plot.width() * 0.6).max(1.0);
    let mut lines = vec![(None, truncate_galley(painter, &labels[col], theme::semibold(12.0), theme::TEXT, max_w))];
    for (i, s) in series.iter().enumerate() {
        let Some(&val) = s.values.get(col) else { continue };
        let text = format!("{}: {}", series_name(s, i), format_number(val));
        let color = SERIES_COLORS[i % SERIES_COLORS.len()];
        lines.push((Some(color), truncate_galley(painter, &text, font.clone(), theme::TEXT_2, max_w)));
    }
    let width = lines.iter().map(|(_, g)| g.size().x).fold(0.0, f32::max) + 28.0;
    let height = lines.iter().map(|(_, g)| g.size().y).sum::<f32>() + 8.0;
    let right_half = (col as f32 + 0.5) / labels.len() as f32 > 0.5;
    let left = if right_half { plot.left() } else { plot.right() - width };
    let frame = Rect::from_min_size(Pos2::new(left, plot.top()), Vec2::new(width, height));
    painter.rect_filled(frame, Rounding::same(8.0), theme::SURFACE_RAISED);
    painter.rect_stroke(frame, Rounding::same(8.0), Stroke::new(1.0_f32, theme::BORDER));
    let mut y = frame.top() + 4.0;
    for (color, galley) in lines {
        let h = galley.size().y;
        if let Some(color) = color {
            painter.circle_filled(Pos2::new(frame.left() + 11.0, y + h * 0.5), 3.5, color);
        }
        let x = frame.left() + if color.is_some() { 20.0 } else { 8.0 };
        painter.galley(Pos2::new(x, y), galley, theme::TEXT_2);
        y += h;
    }
}

pub fn compare(ui: &mut Ui, pictures: &mut Pictures, before: &str, after: &str, captions: &[String]) {
    let ctx = ui.ctx().clone();
    pictures.drain_decoded(&ctx);
    pictures.ensure(&ctx, before);
    pictures.ensure(&ctx, after);
    ctx.request_repaint_after(MTIME_CHECK_INTERVAL);

    let cap_before = captions.first().map(String::as_str).filter(|s| !s.is_empty()).unwrap_or("Before");
    let cap_after = captions.get(1).map(String::as_str).filter(|s| !s.is_empty()).unwrap_or("After");

    let avail_w = ui.available_width().max(1.0);
    let col_w = ((avail_w - COMPARE_GAP) * 0.5).max(1.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = COMPARE_GAP;
        for (path, caption) in [(before, cap_before), (after, cap_after)] {
            ui.vertical(|ui| {
                ui.set_width(col_w);
                ui.set_max_width(col_w);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(egui::Label::new(egui::RichText::new(caption).size(12.0).color(theme::TEXT_2)).wrap());
                match pictures.entries.get(path) {
                    Some(entry) if entry.texture.is_some() => {
                        let tex = entry.texture.as_ref().expect("checked is_some");
                        let size = tex.size_vec2();
                        let scale = (col_w / size.x.max(1.0)).min(COMPARE_MAX_HEIGHT / size.y.max(1.0)).min(1.0);
                        ui.add(egui::Image::new((tex.id(), size * scale)).rounding(Rounding::same(8.0)));
                    }
                    Some(entry) if entry.failed => {
                        let name = Path::new(path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.to_string());
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Cannot read image {name}"))
                                    .size(12.0)
                                    .color(theme::WAIT_TEXT),
                            )
                            .wrap(),
                        );
                    }
                    _ => {
                        ui.label(egui::RichText::new("Loading…").size(12.0).color(theme::TEXT_3));
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn series(values: Vec<f64>) -> Series {
        Series { name: String::new(), values }
    }

    #[test]
    fn value_range_handles_negatives_all_equal_all_zero_and_bar_zero() {
        assert_eq!(value_range(ChartStyle::Bar, &[series(vec![-10.0, -2.0])]), (-10.0, 0.0));
        assert_eq!(value_range(ChartStyle::Line, &[series(vec![-10.0, -2.0])]), (-10.0, -2.0));
        assert_eq!(value_range(ChartStyle::Bar, &[series(vec![3.0, 8.0])]), (0.0, 8.0));
        assert_eq!(value_range(ChartStyle::Line, &[series(vec![3.0, 8.0])]), (3.0, 8.0));
        assert_eq!(value_range(ChartStyle::Bar, &[series(vec![-4.0, 6.0])]), (-4.0, 6.0));

        // All-equal
        assert_eq!(value_range(ChartStyle::Bar, &[series(vec![5.0, 5.0])]), (0.0, 5.0));
        let (lmin, lmax) = value_range(ChartStyle::Line, &[series(vec![5.0, 5.0])]);
        assert!(lmin < 5.0 && 5.0 < lmax);

        // All-zero
        let (bmin, bmax) = value_range(ChartStyle::Bar, &[series(vec![0.0, 0.0])]);
        assert!(bmin <= 0.0 && 0.0 <= bmax && bmin < bmax);
        let (zmin, zmax) = value_range(ChartStyle::Line, &[series(vec![0.0, 0.0])]);
        assert!(zmin <= 0.0 && 0.0 <= zmax && zmin < zmax);
    }

    #[test]
    fn format_number_is_compact() {
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(3.5), "3.5");
        assert_eq!(format_number(3.14159), "3.14");
        assert_eq!(format_number(-12.3), "-12.3");
        assert_eq!(format_number(10_000.0), "10000");
        assert_eq!(format_number(12_500.0), "12.5k");
        assert_eq!(format_number(-25_000.0), "-25k");
        assert_eq!(format_number(1_500_000.0), "1.5M");
        assert_eq!(format_number(2_000_000.0), "2M");
    }

    #[test]
    fn keep_drops_unused_entries() {
        let mut pics = Pictures::default();
        for p in ["/tmp/a.png", "/tmp/b.png", "/tmp/c.png"] {
            pics.entries.insert(
                p.to_string(),
                PictureEntry {
                    texture: None,
                    failed: false,
                    mtime: None,
                    in_flight: false,
                    last_checked: Instant::now(),
                },
            );
        }
        pics.keep(&["/tmp/b.png"]);
        assert_eq!(pics.entries.len(), 1);
        assert!(pics.entries.contains_key("/tmp/b.png"));
    }

    #[test]
    fn decode_handles_missing_and_downscales_large_without_upscaling_small() {
        let dir = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-cards-draw"));
        fs::create_dir_all(&dir).unwrap();

        assert!(decode_image(&dir.join("missing.png")).is_none());
        assert!(decode_image(&dir).is_none());

        let large_path = dir.join("large.png");
        image::RgbaImage::new(1200, 800).save(&large_path).unwrap();
        let large = decode_image(&large_path).expect("large image should decode");
        assert_eq!(large.size, [640, 427]);

        let small_path = dir.join("small.png");
        image::RgbaImage::new(120, 80).save(&small_path).unwrap();
        let small = decode_image(&small_path).expect("small image should decode");
        assert_eq!(small.size, [120, 80]);

        let _ = fs::remove_dir_all(&dir);
    }
}
