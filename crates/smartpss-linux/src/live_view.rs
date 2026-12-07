//! 8-camera live video wall (sub-stream default) and focused single-camera HD/SD view.

use adw::prelude::*;
use chrono::Local;
use gtk::glib;
use nvr_media::{LiveRecorder, RtspPlayer, StreamState};
use nvr_proto::{ChannelInfo, NvrClient, StreamSubtype};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

struct CameraTile {
    channel: ChannelInfo,
    container: gtk::Overlay,
    status_label: gtk::Label,
    player: Rc<RefCell<Option<RtspPlayer>>>,
}

#[derive(Clone)]
pub struct LiveView {
    root: gtk::Stack,
    wall_grid: gtk::Grid,
    tiles: Rc<RefCell<Vec<CameraTile>>>,
    client: Rc<RefCell<Option<Arc<NvrClient>>>>,
    focus_channel: Rc<RefCell<Option<ChannelInfo>>>,
    focus_subtype: Rc<RefCell<StreamSubtype>>,
    focus_player: Rc<RefCell<Option<RtspPlayer>>>,
    focus_picture: gtk::Picture,
    focus_title: gtk::Label,
    focus_status: gtk::Label,
    hd_toggle: gtk::ToggleButton,
    mute_toggle: gtk::ToggleButton,
    rec_toggle: gtk::ToggleButton,
    recorder: Rc<RefCell<Option<LiveRecorder>>>,
    rt: Arc<tokio::runtime::Runtime>,
    on_toast: Rc<dyn Fn(&str)>,
    on_open_playback: Rc<dyn Fn(u8)>,
}

impl LiveView {
    pub fn new(
        rt: Arc<tokio::runtime::Runtime>,
        on_toast: Rc<dyn Fn(&str)>,
        on_open_playback: Rc<dyn Fn(u8)>,
    ) -> Self {
        let root = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hexpand(true)
            .vexpand(true)
            .build();

        // --- Page 1: 8-camera video wall ---
        let wall_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let wall_toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        wall_toolbar.set_margin_start(10);
        wall_toolbar.set_margin_end(10);
        wall_toolbar.set_margin_top(6);

        let wall_hint = gtk::Label::new(Some(
            "Video Wall (Sub-stream) — Click any camera to enlarge & switch to HD",
        ));
        wall_hint.set_hexpand(true);
        wall_hint.set_xalign(0.0);
        wall_hint.add_css_class("dim-label");

        let cols_combo = gtk::DropDown::from_strings(&["2×2", "3×2 (6)", "4×2 (8)", "3×3"]);
        cols_combo.set_selected(2); // Default 4x2 for up to 8 cameras

        let refresh_btn = gtk::Button::with_label("Reconnect All");
        wall_toolbar.append(&wall_hint);
        wall_toolbar.append(&cols_combo);
        wall_toolbar.append(&refresh_btn);

        let wall_grid = gtk::Grid::builder()
            .row_homogeneous(true)
            .column_homogeneous(true)
            .row_spacing(4)
            .column_spacing(4)
            .hexpand(true)
            .vexpand(true)
            .margin_start(6)
            .margin_end(6)
            .margin_bottom(6)
            .build();

        wall_box.append(&wall_toolbar);
        wall_box.append(&wall_grid);
        root.add_named(&wall_box, Some("wall"));

        // --- Page 2: Focused single-camera view ---
        let focus_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let focus_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        focus_bar.set_margin_start(10);
        focus_bar.set_margin_end(10);
        focus_bar.set_margin_top(6);

        let back_btn = gtk::Button::with_label("← Video Wall");
        let focus_title = gtk::Label::new(Some("Camera"));
        focus_title.add_css_class("heading");
        let focus_status = gtk::Label::new(Some("Idle"));
        focus_status.add_css_class("dim-label");
        focus_status.set_hexpand(true);
        focus_status.set_xalign(0.0);

        let hd_toggle = gtk::ToggleButton::with_label("HD Main Stream");
        let mute_toggle = gtk::ToggleButton::with_label("Audio Muted");
        mute_toggle.set_active(true);
        let snap_btn = gtk::Button::with_label("Snapshot");
        let rec_toggle = gtk::ToggleButton::with_label("Record MP4");
        let playback_btn = gtk::Button::with_label("Timeline / Export");

        focus_bar.append(&back_btn);
        focus_bar.append(&focus_title);
        focus_bar.append(&focus_status);
        focus_bar.append(&hd_toggle);
        focus_bar.append(&mute_toggle);
        focus_bar.append(&snap_btn);
        focus_bar.append(&rec_toggle);
        focus_bar.append(&playback_btn);

        let focus_picture = gtk::Picture::builder()
            .hexpand(true)
            .vexpand(true)
            .can_shrink(true)
            .build();
        focus_picture.add_css_class("video-surface");

        focus_box.append(&focus_bar);
        focus_box.append(&focus_picture);
        root.add_named(&focus_box, Some("focus"));
        root.set_visible_child_name("wall");

        let view = Self {
            root,
            wall_grid,
            tiles: Rc::new(RefCell::new(Vec::new())),
            client: Rc::new(RefCell::new(None)),
            focus_channel: Rc::new(RefCell::new(None)),
            focus_subtype: Rc::new(RefCell::new(StreamSubtype::Sub)),
            focus_player: Rc::new(RefCell::new(None)),
            focus_picture,
            focus_title,
            focus_status,
            hd_toggle: hd_toggle.clone(),
            mute_toggle: mute_toggle.clone(),
            rec_toggle: rec_toggle.clone(),
            recorder: Rc::new(RefCell::new(None)),
            rt,
            on_toast,
            on_open_playback,
        };

        // Grid layout switcher
        {
            let v = view.clone();
            cols_combo.connect_selected_notify(move |dd| {
                let cols = match dd.selected() {
                    0 => 2,
                    1 => 3,
                    2 => 4,
                    _ => 3,
                };
                v.relayout_grid(cols);
            });
        }

        // Reconnect all tiles
        {
            let v = view.clone();
            refresh_btn.connect_clicked(move |_| {
                v.start_all_wall_streams();
            });
        }

        // Back to wall
        {
            let v = view.clone();
            back_btn.connect_clicked(move |_| {
                v.return_to_wall();
            });
        }

        // HD Main / Sub toggle
        {
            let v = view.clone();
            hd_toggle.connect_toggled(move |btn| {
                let target = if btn.is_active() {
                    StreamSubtype::Main
                } else {
                    StreamSubtype::Sub
                };
                *v.focus_subtype.borrow_mut() = target;
                v.restart_focus_stream();
            });
        }

        // Audio mute toggle
        {
            let v = view.clone();
            mute_toggle.connect_toggled(move |btn| {
                let muted = btn.is_active();
                btn.set_label(if muted { "Audio Muted" } else { "Audio On" });
                if let Some(player) = v.focus_player.borrow_mut().as_mut() {
                    player.set_muted(muted);
                }
            });
        }

        // Snapshot
        {
            let v = view.clone();
            snap_btn.connect_clicked(move |_| {
                v.capture_snapshot();
            });
        }

        // Live MP4 record toggle
        {
            let v = view.clone();
            rec_toggle.connect_toggled(move |btn| {
                if btn.is_active() {
                    v.start_live_recording();
                } else {
                    v.stop_live_recording();
                }
            });
        }

        // Jump to Playback tab for focused channel
        {
            let v = view.clone();
            playback_btn.connect_clicked(move |_| {
                if let Some(ch) = v.focus_channel.borrow().as_ref() {
                    let ch_num = ch.channel;
                    v.return_to_wall();
                    (v.on_open_playback)(ch_num);
                }
            });
        }

        view
    }

    pub fn widget(&self) -> &gtk::Stack {
        &self.root
    }

    pub fn load_channels(&self, client: Arc<NvrClient>, channels: Vec<ChannelInfo>) {
        self.stop_all();
        *self.client.borrow_mut() = Some(client);

        while let Some(child) = self.wall_grid.first_child() {
            self.wall_grid.remove(&child);
        }
        self.tiles.borrow_mut().clear();

        // Limit wall to at most 8 cameras per requirements.
        for ch in channels.into_iter().take(8) {
            let picture = gtk::Picture::builder()
                .hexpand(true)
                .vexpand(true)
                .can_shrink(true)
                .build();
            picture.add_css_class("video-surface");

            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&picture));
            overlay.add_css_class("camera-tile");

            let badge = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            badge.set_halign(gtk::Align::Start);
            badge.set_valign(gtk::Align::Start);
            badge.set_margin_start(8);
            badge.set_margin_top(8);
            badge.add_css_class("tile-badge");

            let title = gtk::Label::new(Some(&format!("Ch {} • {}", ch.channel, ch.name)));
            let status_label = gtk::Label::new(Some("Idle"));
            status_label.add_css_class("dim-label");
            badge.append(&title);
            badge.append(&status_label);
            overlay.add_overlay(&badge);

            let player = match RtspPlayer::new(true) {
                Ok(p) => {
                    picture.set_paintable(Some(&p.paintable()));
                    Some(p)
                }
                Err(e) => {
                    status_label.set_text(&format!("Media err: {e}"));
                    None
                }
            };

            let click = gtk::GestureClick::new();
            let v = self.clone();
            let ch_clone = ch.clone();
            click.connect_pressed(move |_, _, _, _| {
                v.open_focus(ch_clone.clone());
            });
            overlay.add_controller(click);

            self.tiles.borrow_mut().push(CameraTile {
                channel: ch,
                container: overlay,
                status_label,
                player: Rc::new(RefCell::new(player)),
            });
        }

        self.relayout_grid(4);
        self.start_all_wall_streams();
    }

    fn relayout_grid(&self, cols: i32) {
        while let Some(child) = self.wall_grid.first_child() {
            self.wall_grid.remove(&child);
        }
        let tiles = self.tiles.borrow();
        for (idx, tile) in tiles.iter().enumerate() {
            let col = (idx as i32) % cols;
            let row = (idx as i32) / cols;
            self.wall_grid.attach(&tile.container, col, row, 1, 1);
        }
    }

    fn start_all_wall_streams(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let tiles = self.tiles.borrow();
        for tile in tiles.iter() {
            let uri = client.live_rtsp_url(tile.channel.channel, StreamSubtype::Sub);
            let lbl = tile.status_label.clone();
            if let Some(player) = tile.player.borrow_mut().as_mut() {
                if let Err(e) = player.play_uri(&uri, move |st| {
                    lbl.set_text(&format_state(&st));
                }) {
                    tile.status_label.set_text(&format!("Err: {e}"));
                }
            }
        }
    }

    fn open_focus(&self, ch: ChannelInfo) {
        self.focus_title
            .set_text(&format!("Ch {} • {}", ch.channel, ch.name));
        *self.focus_channel.borrow_mut() = Some(ch);
        *self.focus_subtype.borrow_mut() = StreamSubtype::Sub;
        self.hd_toggle.set_active(false);
        self.root.set_visible_child_name("focus");
        self.restart_focus_stream();
    }

    fn restart_focus_stream(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let Some(ch) = self.focus_channel.borrow().clone() else {
            return;
        };
        let subtype = *self.focus_subtype.borrow();
        let uri = client.live_rtsp_url(ch.channel, subtype);

        let mut player_slot = self.focus_player.borrow_mut();
        if player_slot.is_none() {
            match RtspPlayer::new(true) {
                Ok(p) => {
                    self.focus_picture.set_paintable(Some(&p.paintable()));
                    *player_slot = Some(p);
                }
                Err(e) => {
                    self.focus_status.set_text(&format!("Media error: {e}"));
                    return;
                }
            }
        }
        if let Some(p) = player_slot.as_mut() {
            p.set_muted(self.mute_toggle.is_active());
            let lbl = self.focus_status.clone();
            let quality = match subtype {
                StreamSubtype::Main => "HD Main",
                StreamSubtype::Sub => "SD Sub",
            };
            if let Err(e) = p.play_uri(&uri, move |st| {
                lbl.set_text(&format!("{quality} • {}", format_state(&st)));
            }) {
                self.focus_status.set_text(&format!("Error: {e}"));
            }
        }
    }

    fn return_to_wall(&self) {
        self.stop_live_recording();
        if let Some(p) = self.focus_player.borrow_mut().as_mut() {
            p.stop();
        }
        self.root.set_visible_child_name("wall");
    }

    fn capture_snapshot(&self) {
        let Some(client) = self.client.borrow().clone() else {
            return;
        };
        let Some(ch) = self.focus_channel.borrow().clone() else {
            return;
        };
        let dialog = gtk::FileDialog::builder()
            .title("Save Camera Snapshot")
            .initial_name(format!(
                "ch{}_{}.jpg",
                ch.channel,
                Local::now().format("%Y%m%d_%H%M%S")
            ))
            .build();
        let parent = self
            .root
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        let rt = Arc::clone(&self.rt);
        let on_toast = Rc::clone(&self.on_toast);
        dialog.save(parent.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(path) = file.path() else { return };
            let (tx, rx) = std::sync::mpsc::channel::<Result<usize, String>>();
            rt.spawn(async move {
                let r = match client.snapshot(ch.channel).await {
                    Ok(bytes) => tokio::fs::write(&path, &bytes)
                        .await
                        .map(|_| bytes.len())
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                let _ = tx.send(r);
            });
            let toast_cb = Rc::clone(&on_toast);
            glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                match rx.try_recv() {
                    Ok(Ok(n)) => {
                        toast_cb(&format!("Saved snapshot ({} KiB)", n / 1024));
                        glib::ControlFlow::Break
                    }
                    Ok(Err(e)) => {
                        toast_cb(&format!("Snapshot failed: {e}"));
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(_) => glib::ControlFlow::Break,
                }
            });
        });
    }

    fn start_live_recording(&self) {
        let Some(client) = self.client.borrow().clone() else {
            self.rec_toggle.set_active(false);
            return;
        };
        let Some(ch) = self.focus_channel.borrow().clone() else {
            self.rec_toggle.set_active(false);
            return;
        };
        let subtype = *self.focus_subtype.borrow();
        let uri = client.live_rtsp_url(ch.channel, subtype);

        let dialog = gtk::FileDialog::builder()
            .title("Save Live Clip (.mp4)")
            .initial_name(format!(
                "live_ch{}_{}.mp4",
                ch.channel,
                Local::now().format("%Y%m%d_%H%M%S")
            ))
            .build();
        let parent = self
            .root
            .root()
            .and_then(|r| r.downcast::<gtk::Window>().ok());
        let v = self.clone();
        dialog.save(parent.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else {
                v.rec_toggle.set_active(false);
                return;
            };
            let Some(path) = file.path() else {
                v.rec_toggle.set_active(false);
                return;
            };
            match LiveRecorder::start(&uri, &path) {
                Ok(rec) => {
                    *v.recorder.borrow_mut() = Some(rec);
                    v.rec_toggle.set_label("Stop Recording");
                    (v.on_toast)(&format!("Recording live clip to {}", path.display()));
                }
                Err(e) => {
                    v.rec_toggle.set_active(false);
                    (v.on_toast)(&format!("Live record failed: {e}"));
                }
            }
        });
    }

    fn stop_live_recording(&self) {
        if let Some(rec) = self.recorder.borrow_mut().take() {
            rec.stop();
            self.rec_toggle.set_label("Record MP4");
            self.rec_toggle.set_active(false);
            (self.on_toast)("Live MP4 recording saved.");
        }
    }

    pub fn stop_all(&self) {
        self.stop_live_recording();
        if let Some(p) = self.focus_player.borrow_mut().as_mut() {
            p.stop();
        }
        for tile in self.tiles.borrow().iter() {
            if let Some(p) = tile.player.borrow_mut().as_mut() {
                p.stop();
            }
        }
    }
}

fn format_state(st: &StreamState) -> String {
    match st {
        StreamState::Stopped => "Stopped".into(),
        StreamState::Connecting => "Connecting…".into(),
        StreamState::Playing => "Live".into(),
        StreamState::Paused => "Paused".into(),
        StreamState::Error(e) => format!("Error: {e}"),
    }
}
