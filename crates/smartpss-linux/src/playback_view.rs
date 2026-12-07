//! Per-camera playback timeline, RTSP seeking, and MP4 snip/export view.

use crate::timeline::TimelineWidget;
use chrono::{Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use gtk::glib;
use gtk::prelude::*;
use nvr_media::{RtspPlayer, StreamState};
use nvr_proto::{ChannelInfo, NvrClient, RecordingSegment, StreamSubtype};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct PlaybackView {
    root: gtk::Box,
    client: Rc<RefCell<Option<Arc<NvrClient>>>>,
    channels: Rc<RefCell<Vec<ChannelInfo>>>,
    channel_dd: gtk::DropDown,
    date_entry: gtk::Entry,
    status_label: gtk::Label,
    player: Rc<RefCell<Option<RtspPlayer>>>,
    timeline: TimelineWidget,
    in_entry: gtk::Entry,
    out_entry: gtk::Entry,
    hd_check: gtk::CheckButton,
    export_progress: gtk::ProgressBar,
    pause_btn: gtk::ToggleButton,
    rt: Arc<tokio::runtime::Runtime>,
    on_toast: Rc<dyn Fn(&str)>,
}

impl PlaybackView {
    pub fn new(rt: Arc<tokio::runtime::Runtime>, on_toast: Rc<dyn Fn(&str)>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.set_margin_start(8);
        root.set_margin_end(8);
        root.set_margin_top(6);
        root.set_margin_bottom(8);

        // --- Top Controls: Channel + Date + Load + Zoom ---
        let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let channel_dd = gtk::DropDown::from_strings(&["Connect to NVR first"]);
        let prev_day_btn = gtk::Button::with_label("◀");
        let date_entry = gtk::Entry::builder()
            .text(Local::now().format("%Y-%m-%d").to_string())
            .width_chars(11)
            .build();
        let next_day_btn = gtk::Button::with_label("▶");
        let load_btn = gtk::Button::with_label("Load Timeline");

        let zoom_24h = gtk::Button::with_label("24h");
        let zoom_6h = gtk::Button::with_label("6h");
        let zoom_1h = gtk::Button::with_label("1h");
        let zoom_15m = gtk::Button::with_label("15m");

        let status_label = gtk::Label::new(Some("Select a channel and load timeline"));
        status_label.add_css_class("dim-label");
        status_label.set_hexpand(true);
        status_label.set_xalign(1.0);

        top_bar.append(&channel_dd);
        top_bar.append(&prev_day_btn);
        top_bar.append(&date_entry);
        top_bar.append(&next_day_btn);
        top_bar.append(&load_btn);
        top_bar.append(&zoom_24h);
        top_bar.append(&zoom_6h);
        top_bar.append(&zoom_1h);
        top_bar.append(&zoom_15m);
        top_bar.append(&status_label);

        // --- Video Playback Surface ---
        let picture = gtk::Picture::builder()
            .hexpand(true)
            .vexpand(true)
            .can_shrink(true)
            .build();
        picture.add_css_class("video-surface");

        let player_init = match RtspPlayer::new(false) {
            Ok(p) => {
                picture.set_paintable(Some(&p.paintable()));
                Some(p)
            }
            Err(e) => {
                status_label.set_text(&format!("GStreamer error: {e}"));
                None
            }
        };

        // --- Snip & Export Bar ---
        let export_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let pause_btn = gtk::ToggleButton::with_label("Pause");
        let hd_check = gtk::CheckButton::with_label("HD Main");
        hd_check.set_active(true);
        let set_in_btn = gtk::Button::with_label("Set In");
        let in_entry = gtk::Entry::builder()
            .text("00:00:00")
            .width_chars(9)
            .build();
        let set_out_btn = gtk::Button::with_label("Set Out");
        let out_entry = gtk::Entry::builder()
            .text("00:05:00")
            .width_chars(9)
            .build();
        let export_btn = gtk::Button::with_label("Export Snip (.mp4)");
        export_btn.add_css_class("suggested-action");

        let export_progress = gtk::ProgressBar::new();
        export_progress.set_hexpand(true);
        export_progress.set_show_text(true);
        export_progress.set_visible(false);

        export_bar.append(&pause_btn);
        export_bar.append(&hd_check);
        export_bar.append(&set_in_btn);
        export_bar.append(&in_entry);
        export_bar.append(&set_out_btn);
        export_bar.append(&out_entry);
        export_bar.append(&export_btn);
        export_bar.append(&export_progress);

        let seek_slot: Rc<RefCell<Option<Rc<dyn Fn(NaiveDateTime)>>>> = Rc::new(RefCell::new(None));
        let seek_slot_cb = Rc::clone(&seek_slot);
        let timeline = TimelineWidget::new(Local::now().date_naive(), move |dt| {
            if let Some(cb) = seek_slot_cb.borrow().as_ref() {
                cb(dt);
            }
        });

        root.append(&top_bar);
        root.append(&picture);
        root.append(timeline.widget());
        root.append(&export_bar);

        let view = Self {
            root,
            client: Rc::new(RefCell::new(None)),
            channels: Rc::new(RefCell::new(Vec::new())),
            channel_dd,
            date_entry,
            status_label,
            player: Rc::new(RefCell::new(player_init)),
            timeline,
            in_entry,
            out_entry,
            hd_check,
            export_progress,
            pause_btn: pause_btn.clone(),
            rt,
            on_toast,
        };

        // Wire click-to-seek callback
        {
            let v = view.clone();
            *seek_slot.borrow_mut() = Some(Rc::new(move |dt| {
                v.seek_to(dt);
            }));
        }

        // Load button & date navigation
        {
            let v = view.clone();
            load_btn.connect_clicked(move |_| v.load_timeline());
        }
        {
            let v = view.clone();
            prev_day_btn.connect_clicked(move |_| {
                v.shift_date(-1);
                v.load_timeline();
            });
        }
        {
            let v = view.clone();
            next_day_btn.connect_clicked(move |_| {
                v.shift_date(1);
                v.load_timeline();
            });
        }

        // Zoom controls
        for (btn, hours) in [
            (zoom_24h, 24.0),
            (zoom_6h, 6.0),
            (zoom_1h, 1.0),
            (zoom_15m, 0.25),
        ] {
            let tl = view.timeline.clone();
            btn.connect_clicked(move |_| tl.set_zoom_hours(hours));
        }

        // Pause / Resume
        {
            let v = view.clone();
            pause_btn.connect_toggled(move |btn| {
                let paused = btn.is_active();
                btn.set_label(if paused { "Resume" } else { "Pause" });
                if let Some(p) = v.player.borrow().as_ref() {
                    let _ = p.set_paused(paused);
                }
            });
        }

        // Set In / Set Out markers from timeline playhead
        {
            let v = view.clone();
            set_in_btn.connect_clicked(move |_| {
                if let Some(dt) = v.timeline.playhead() {
                    v.in_entry.set_text(&dt.format("%H:%M:%S").to_string());
                    v.timeline.set_snip_in(dt);
                }
            });
        }
        {
            let v = view.clone();
            set_out_btn.connect_clicked(move |_| {
                if let Some(dt) = v.timeline.playhead() {
                    v.out_entry.set_text(&dt.format("%H:%M:%S").to_string());
                    v.timeline.set_snip_out(dt);
                }
            });
        }

        // Export MP4 snip
        {
            let v = view.clone();
            export_btn.connect_clicked(move |_| v.export_snip());
        }

        view
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn set_nvr(&self, client: Arc<NvrClient>, channels: Vec<ChannelInfo>) {
        *self.client.borrow_mut() = Some(client);
        let labels: Vec<String> = channels
            .iter()
            .map(|c| format!("Ch {} • {}", c.channel, c.name))
            .collect();
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let model = gtk::StringList::new(&refs);
        self.channel_dd.set_model(Some(&model));
        *self.channels.borrow_mut() = channels;
        if !refs.is_empty() {
            self.channel_dd.set_selected(0);
            self.load_timeline();
        }
    }

    pub fn select_channel(&self, channel: u8) {
        let channels = self.channels.borrow();
        if let Some(pos) = channels.iter().position(|c| c.channel == channel) {
            self.channel_dd.set_selected(pos as u32);
            drop(channels);
            self.load_timeline();
        }
    }

    fn selected_channel(&self) -> Option<u8> {
        let idx = self.channel_dd.selected() as usize;
        self.channels.borrow().get(idx).map(|c| c.channel)
    }

    fn selected_date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(self.date_entry.text().trim(), "%Y-%m-%d").ok()
    }

    fn shift_date(&self, delta_days: i64) {
        let base = self.selected_date().unwrap_or_else(|| Local::now().date_naive());
        let next = base + ChronoDuration::days(delta_days);
        self.date_entry.set_text(&next.format("%Y-%m-%d").to_string());
    }

    pub fn load_timeline(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let Some(channel) = self.selected_channel() else {
            return;
        };
        let Some(date) = self.selected_date() else {
            (self.on_toast)("Invalid date (expected YYYY-MM-DD)");
            return;
        };

        let start = date.and_hms_opt(0, 0, 0).expect("valid");
        let end = date.and_hms_opt(23, 59, 59).expect("valid");
        self.status_label.set_text("Loading timeline…");

        let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<RecordingSegment>, String>>();
        self.rt.spawn(async move {
            let res = client
                .query_recordings(channel, start, end)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
        });

        let v = self.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
            match rx.try_recv() {
                Ok(Ok(segs)) => {
                    let count = segs.len();
                    v.timeline.set_recordings(date, segs);
                    v.status_label.set_text(&format!(
                        "Ch {channel} • {count} segment(s) — click timeline to seek"
                    ));
                    glib::ControlFlow::Break
                }
                Ok(Err(e)) => {
                    v.status_label.set_text(&format!("Timeline error: {e}"));
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => glib::ControlFlow::Break,
            }
        });
    }

    fn seek_to(&self, requested_dt: NaiveDateTime) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let Some(channel) = self.selected_channel() else {
            return;
        };

        let (seg_opt, latest_end) = self.timeline.segment_context(requested_dt);
        let Some(seg) = seg_opt else {
            self.status_label.set_text("No recording found on this date");
            return;
        };

        // Clamp start/end to actual recorded footage on the NVR (future timestamps trigger 404).
        let start_dt = if requested_dt < seg.start_time || requested_dt > seg.end_time {
            seg.start_time
        } else {
            requested_dt
        };
        let end_dt = latest_end
            .unwrap_or(seg.end_time)
            .min(start_dt + ChronoDuration::hours(1))
            .max(seg.end_time);

        let subtype = if self.hd_check.is_active() {
            StreamSubtype::Main
        } else {
            StreamSubtype::Sub
        };
        let candidates = client.playback_rtsp_candidates(
            channel,
            start_dt,
            end_dt,
            subtype,
            Some(seg.file_path.as_str()),
        );
        self.play_candidates(start_dt, candidates, 0);
    }

    fn play_candidates(&self, start_dt: NaiveDateTime, candidates: Vec<String>, idx: usize) {
        let Some(uri) = candidates.get(idx).cloned() else {
            self.status_label
                .set_text("Playback error: no compatible RTSP playback URL");
            return;
        };

        self.pause_btn.set_active(false);
        let lbl = self.status_label.clone();
        let ts = start_dt.format("%H:%M:%S").to_string();
        let view_fallback = self.clone();
        let candidates_next = candidates.clone();
        let fallback_triggered = Rc::new(RefCell::new(false));

        if let Some(p) = self.player.borrow_mut().as_mut() {
            p.set_muted(false);
            if let Err(e) = p.play_uri(&uri, move |st| match st {
                StreamState::Playing => lbl.set_text(&format!("Playing from {ts}")),
                StreamState::Connecting => lbl.set_text(&format!("Seeking {ts}…")),
                StreamState::Paused => lbl.set_text(&format!("Paused ({ts})")),
                StreamState::Stopped => lbl.set_text("Playback stopped"),
                StreamState::Error(err) => {
                    let is_not_found = err.to_ascii_lowercase().contains("not found")
                        || err.contains("404");
                    if is_not_found && idx + 1 < candidates_next.len() {
                        let mut already = fallback_triggered.borrow_mut();
                        if !*already {
                            *already = true;
                            let v = view_fallback.clone();
                            let cands = candidates_next.clone();
                            glib::idle_add_local_once(move || {
                                v.play_candidates(start_dt, cands, idx + 1);
                            });
                            return;
                        }
                    }
                    lbl.set_text(&format!("Playback error: {err}"));
                }
            }) {
                self.status_label.set_text(&format!("Seek failed: {e}"));
            }
        }
    }

    fn export_snip(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let Some(channel) = self.selected_channel() else {
            return;
        };
        let Some(date) = self.selected_date() else {
            (self.on_toast)("Invalid date (expected YYYY-MM-DD)");
            return;
        };
        let Ok(t_in) = NaiveTime::parse_from_str(self.in_entry.text().trim(), "%H:%M:%S") else {
            (self.on_toast)("Invalid In time (expected HH:MM:SS)");
            return;
        };
        let Ok(t_out) = NaiveTime::parse_from_str(self.out_entry.text().trim(), "%H:%M:%S") else {
            (self.on_toast)("Invalid Out time (expected HH:MM:SS)");
            return;
        };
        let start = date.and_time(t_in);
        let end = date.and_time(t_out);
        if end <= start {
            (self.on_toast)("Out time must be after In time");
            return;
        }
        let subtype = if self.hd_check.is_active() {
            StreamSubtype::Main
        } else {
            StreamSubtype::Sub
        };

        let dialog = gtk::FileDialog::builder()
            .title("Export Recorded Snip (.mp4)")
            .initial_name(format!(
                "ch{}_{}_{}-{}.mp4",
                channel,
                date.format("%Y%m%d"),
                t_in.format("%H%M%S"),
                t_out.format("%H%M%S")
            ))
            .build();
        let parent = self
            .root
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        let v = self.clone();

        dialog.save(parent.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(path) = file.path() else { return };

            v.export_progress.set_visible(true);
            v.export_progress.set_fraction(0.0);
            v.export_progress.set_text(Some("Downloading…"));

            enum Msg {
                Progress(u64, Option<u64>),
                Done(Result<String, String>),
            }
            let (tx, rx) = std::sync::mpsc::channel::<Msg>();
            let tx_prog = tx.clone();
            let client_bg = Arc::clone(&client);
            v.rt.spawn(async move {
                let res = client_bg
                    .export_clip_mp4(channel, start, end, subtype, &path, move |d, t| {
                        let _ = tx_prog.send(Msg::Progress(d, t));
                    })
                    .await
                    .map(|r| {
                        format!(
                            "Exported {} ({:.2} MiB)",
                            r.output_path.display(),
                            r.bytes_downloaded as f64 / (1024.0 * 1024.0)
                        )
                    })
                    .map_err(|e| e.to_string());
                let _ = tx.send(Msg::Done(res));
            });

            let v_poll = v.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        Msg::Progress(done, total) => {
                            if let Some(t) = total.filter(|&x| x > 0) {
                                v_poll.export_progress.set_fraction((done as f64 / t as f64).min(1.0));
                                v_poll.export_progress.set_text(Some(&format!(
                                    "{:.1} / {:.1} MiB",
                                    done as f64 / (1024.0 * 1024.0),
                                    t as f64 / (1024.0 * 1024.0)
                                )));
                            } else {
                                v_poll.export_progress.pulse();
                            }
                        }
                        Msg::Done(Ok(msg)) => {
                            v_poll.export_progress.set_visible(false);
                            (v_poll.on_toast)(&msg);
                            return glib::ControlFlow::Break;
                        }
                        Msg::Done(Err(err)) => {
                            v_poll.export_progress.set_visible(false);
                            (v_poll.on_toast)(&format!("Export failed: {err}"));
                            return glib::ControlFlow::Break;
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
        });
    }

    pub fn stop(&self) {
        if let Some(p) = self.player.borrow_mut().as_mut() {
            p.stop();
        }
    }
}
