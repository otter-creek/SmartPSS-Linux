//! Custom GTK4 `DrawingArea` 24-hour / zoomable recording timeline with click-to-seek and In/Out markers.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use gtk::prelude::*;
use nvr_proto::{RecordingKind, RecordingSegment};
use std::cell::RefCell;
use std::rc::Rc;

const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Clone)]
struct TimelineState {
    date: NaiveDate,
    segments: Vec<RecordingSegment>,
    /// Visible window `[view_start_sec, view_end_sec]` within `0.0..=86400.0`.
    view_start_sec: f64,
    view_end_sec: f64,
    playhead_sec: Option<f64>,
    snip_in_sec: Option<f64>,
    snip_out_sec: Option<f64>,
}

/// Interactive per-camera recording timeline widget.
#[derive(Clone)]
pub struct TimelineWidget {
    drawing_area: gtk::DrawingArea,
    state: Rc<RefCell<TimelineState>>,
}

impl TimelineWidget {
    pub fn new<F>(date: NaiveDate, on_seek: F) -> Self
    where
        F: Fn(NaiveDateTime) + 'static,
    {
        let state = Rc::new(RefCell::new(TimelineState {
            date,
            segments: Vec::new(),
            view_start_sec: 0.0,
            view_end_sec: SECONDS_PER_DAY,
            playhead_sec: None,
            snip_in_sec: None,
            snip_out_sec: None,
        }));

        let drawing_area = gtk::DrawingArea::builder()
            .hexpand(true)
            .content_height(76)
            .build();
        drawing_area.add_css_class("timeline-canvas");

        let draw_state = Rc::clone(&state);
        drawing_area.set_draw_func(move |_area, cr, width, height| {
            let st = draw_state.borrow();
            draw_timeline(cr, width as f64, height as f64, &st);
        });

        let click = gtk::GestureClick::new();
        let click_state = Rc::clone(&state);
        let area_weak = drawing_area.downgrade();
        click.connect_pressed(move |_, _, x, _| {
            let Some(area) = area_weak.upgrade() else {
                return;
            };
            let w = area.width().max(1) as f64;
            let dt = {
                let mut st = click_state.borrow_mut();
                let frac = (x / w).clamp(0.0, 1.0);
                let sec = st.view_start_sec + frac * (st.view_end_sec - st.view_start_sec);
                let clamped = sec.clamp(0.0, SECONDS_PER_DAY - 1.0);
                st.playhead_sec = Some(clamped);
                sec_to_datetime(st.date, clamped)
            };
            area.queue_draw();
            on_seek(dt);
        });
        drawing_area.add_controller(click);

        Self {
            drawing_area,
            state,
        }
    }

    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.drawing_area
    }

    pub fn set_recordings(&self, date: NaiveDate, segments: Vec<RecordingSegment>) {
        {
            let mut st = self.state.borrow_mut();
            st.date = date;
            st.segments = segments;
            st.snip_in_sec = None;
            st.snip_out_sec = None;
            if let Some(first) = st.segments.first() {
                st.playhead_sec = Some(datetime_to_sec(first.start_time));
            } else {
                st.playhead_sec = None;
            }
        }
        self.drawing_area.queue_draw();
    }

    pub fn set_zoom_hours(&self, hours: f64) {
        {
            let mut st = self.state.borrow_mut();
            let span = (hours * 3600.0).clamp(900.0, SECONDS_PER_DAY);
            let center = st
                .playhead_sec
                .unwrap_or((st.view_start_sec + st.view_end_sec) * 0.5);
            let mut start = center - span * 0.5;
            let mut end = center + span * 0.5;
            if start < 0.0 {
                end = (end - start).min(SECONDS_PER_DAY);
                start = 0.0;
            }
            if end > SECONDS_PER_DAY {
                start = (start - (end - SECONDS_PER_DAY)).max(0.0);
                end = SECONDS_PER_DAY;
            }
            st.view_start_sec = start;
            st.view_end_sec = end;
        }
        self.drawing_area.queue_draw();
    }

    pub fn playhead(&self) -> Option<NaiveDateTime> {
        let st = self.state.borrow();
        st.playhead_sec.map(|s| sec_to_datetime(st.date, s))
    }

    pub fn set_snip_in(&self, dt: NaiveDateTime) {
        self.state.borrow_mut().snip_in_sec = Some(datetime_to_sec(dt));
        self.drawing_area.queue_draw();
    }

    pub fn set_snip_out(&self, dt: NaiveDateTime) {
        self.state.borrow_mut().snip_out_sec = Some(datetime_to_sec(dt));
        self.drawing_area.queue_draw();
    }

    /// Find the recorded segment containing `dt` (or the nearest segment starting after `dt`),
    /// along with the latest recorded end timestamp on the loaded day.
    pub fn segment_context(&self, dt: NaiveDateTime) -> (Option<RecordingSegment>, Option<NaiveDateTime>) {
        let st = self.state.borrow();
        let latest_end = st.segments.iter().map(|s| s.end_time).max();
        let exact = st
            .segments
            .iter()
            .find(|s| dt >= s.start_time && dt <= s.end_time)
            .cloned();
        let seg = exact.or_else(|| {
            st.segments
                .iter()
                .find(|s| s.start_time >= dt)
                .cloned()
                .or_else(|| st.segments.last().cloned())
        });
        (seg, latest_end)
    }
}

fn datetime_to_sec(dt: NaiveDateTime) -> f64 {
    dt.time().num_seconds_from_midnight() as f64
}

fn sec_to_datetime(date: NaiveDate, sec: f64) -> NaiveDateTime {
    let s = (sec.round() as u32).min(86_399);
    let time = NaiveTime::from_num_seconds_from_midnight_opt(s, 0).unwrap_or(NaiveTime::MIN);
    date.and_time(time)
}

fn draw_timeline(cr: &gtk::cairo::Context, width: f64, height: f64, st: &TimelineState) {
    // Background
    cr.set_source_rgb(0.11, 0.12, 0.14);
    let _ = cr.paint();

    let span = (st.view_end_sec - st.view_start_sec).max(1.0);
    let to_x = |sec: f64| ((sec - st.view_start_sec) / span) * width;

    let bar_top = 24.0;
    let bar_h = (height - 34.0).max(16.0);

    // Track trough
    cr.set_source_rgb(0.18, 0.19, 0.22);
    cr.rectangle(0.0, bar_top, width, bar_h);
    let _ = cr.fill();

    // Recording segments
    for seg in &st.segments {
        let s0 = if seg.start_time.date() < st.date {
            0.0
        } else {
            datetime_to_sec(seg.start_time)
        };
        let s1 = if seg.end_time.date() > st.date {
            SECONDS_PER_DAY
        } else {
            datetime_to_sec(seg.end_time)
        };
        if s1 < st.view_start_sec || s0 > st.view_end_sec {
            continue;
        }
        let x0 = to_x(s0).max(0.0);
        let x1 = to_x(s1).min(width);
        let w = (x1 - x0).max(1.5);

        match seg.kind {
            RecordingKind::Continuous => cr.set_source_rgba(0.21, 0.52, 0.89, 0.90),
            RecordingKind::Motion => cr.set_source_rgba(0.95, 0.55, 0.15, 0.95),
            RecordingKind::Event => cr.set_source_rgba(0.90, 0.30, 0.25, 0.95),
            RecordingKind::Manual => cr.set_source_rgba(0.20, 0.78, 0.45, 0.90),
            RecordingKind::Other(_) => cr.set_source_rgba(0.55, 0.55, 0.70, 0.90),
        }
        cr.rectangle(x0, bar_top + 2.0, w, bar_h - 4.0);
        let _ = cr.fill();
    }

    // Snip selection band (In..Out)
    if let (Some(in_s), Some(out_s)) = (st.snip_in_sec, st.snip_out_sec) {
        let (a, b) = if in_s <= out_s { (in_s, out_s) } else { (out_s, in_s) };
        let x0 = to_x(a).clamp(0.0, width);
        let x1 = to_x(b).clamp(0.0, width);
        cr.set_source_rgba(0.18, 0.80, 0.44, 0.35);
        cr.rectangle(x0, bar_top, (x1 - x0).max(2.0), bar_h);
        let _ = cr.fill();
    }

    // Hour/minute ruler ticks
    let tick_step = if span > 12.0 * 3600.0 {
        3600.0 * 2.0
    } else if span > 3.0 * 3600.0 {
        3600.0
    } else if span > 1800.0 {
        600.0
    } else {
        120.0
    };
    let first_tick = (st.view_start_sec / tick_step).ceil() * tick_step;
    cr.set_source_rgb(0.72, 0.75, 0.80);
    cr.set_font_size(11.0);
    let mut t = first_tick;
    while t <= st.view_end_sec {
        let x = to_x(t);
        cr.set_line_width(1.0);
        cr.move_to(x, 16.0);
        cr.line_to(x, bar_top + bar_h);
        let _ = cr.stroke();

        let secs = (t as u32) % 86_400;
        let label = format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60);
        cr.move_to((x + 3.0).min(width - 34.0), 13.0);
        let _ = cr.show_text(&label);
        t += tick_step;
    }

    // Playhead cursor
    if let Some(ph) = st.playhead_sec {
        if ph >= st.view_start_sec && ph <= st.view_end_sec {
            let x = to_x(ph);
            cr.set_source_rgb(0.98, 0.25, 0.25);
            cr.set_line_width(2.0);
            cr.move_to(x, 0.0);
            cr.line_to(x, height);
            let _ = cr.stroke();
        }
    }
}
