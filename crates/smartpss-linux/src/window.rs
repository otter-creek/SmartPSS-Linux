//! Main GTK4/Libadwaita window with ViewSwitcher, NVR Connect dialog, and Open Web UI shortcut.

use crate::credentials::{self, ConnectionProfile};
use crate::live_view::LiveView;
use crate::playback_view::PlaybackView;
use adw::prelude::*;
use gtk::glib;
use nvr_proto::discovery::discover_nvrs;
use nvr_proto::{ChannelInfo, NvrClient, NvrConfig};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub fn build_window(app: &adw::Application, rt: Arc<tokio::runtime::Runtime>) -> adw::ApplicationWindow {
    let toast_overlay = adw::ToastOverlay::new();
    let toast_overlay_cb = toast_overlay.clone();
    let on_toast: Rc<dyn Fn(&str)> = Rc::new(move |msg: &str| {
        toast_overlay_cb.add_toast(adw::Toast::new(msg));
    });

    let view_stack = adw::ViewStack::new();
    let playback_view = PlaybackView::new(Arc::clone(&rt), Rc::clone(&on_toast));

    let pv_jump = playback_view.clone();
    let stack_jump = view_stack.clone();
    let live_view = LiveView::new(
        Arc::clone(&rt),
        Rc::clone(&on_toast),
        Rc::new(move |ch| {
            pv_jump.select_channel(ch);
            stack_jump.set_visible_child_name("playback");
        }),
    );

    view_stack
        .add_titled(live_view.widget(), Some("live"), "Live Wall")
        .set_icon_name(Some("camera-video-symbolic"));
    view_stack
        .add_titled(playback_view.widget(), Some("playback"), "Playback & Export")
        .set_icon_name(Some("media-playback-start-symbolic"));

    let switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    let connect_btn = gtk::Button::with_label("Connect NVR");
    let webui_btn = gtk::Button::with_label("Open NVR Web UI");
    webui_btn.set_sensitive(false);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&switcher));
    header.pack_start(&connect_btn);
    header.pack_end(&webui_btn);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&view_stack));
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(format!("SmartPSS-Linux v{}", env!("CARGO_PKG_VERSION")))
        .default_width(1360)
        .default_height(840)
        .content(&toast_overlay)
        .build();

    let web_url: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Open NVR Web UI in default system browser (Flatpak OpenURI portal compatible)
    {
        let web_url_ref = Rc::clone(&web_url);
        let win_weak = window.downgrade();
        webui_btn.connect_clicked(move |_| {
            let Some(url) = web_url_ref.borrow().clone() else {
                return;
            };
            let launcher = gtk::UriLauncher::new(&url);
            let win = win_weak.upgrade();
            launcher.launch(win.as_ref(), gtk::gio::Cancellable::NONE, |_| {});
        });
    }

    // Stop GStreamer pipelines cleanly on window close
    {
        let lv = live_view.clone();
        let pv = playback_view.clone();
        window.connect_close_request(move |_| {
            lv.stop_all();
            pv.stop();
            glib::Propagation::Proceed
        });
    }

    let open_connect_dialog: Rc<dyn Fn()> = {
        let win_weak = window.downgrade();
        let rt = Arc::clone(&rt);
        let lv = live_view.clone();
        let pv = playback_view.clone();
        let web_url_ref = Rc::clone(&web_url);
        let webui_btn = webui_btn.clone();
        let on_toast = Rc::clone(&on_toast);

        Rc::new(move || {
            let Some(parent) = win_weak.upgrade() else {
                return;
            };
            show_connect_dialog(
                &parent,
                Arc::clone(&rt),
                lv.clone(),
                pv.clone(),
                Rc::clone(&web_url_ref),
                webui_btn.clone(),
                Rc::clone(&on_toast),
            );
        })
    };

    {
        let open_cb = Rc::clone(&open_connect_dialog);
        connect_btn.connect_clicked(move |_| open_cb());
    }

    // Prompt for NVR connection on startup
    {
        let open_cb = Rc::clone(&open_connect_dialog);
        glib::idle_add_local_once(move || open_cb());
    }

    window
}

fn show_connect_dialog(
    parent: &adw::ApplicationWindow,
    rt: Arc<tokio::runtime::Runtime>,
    live_view: LiveView,
    playback_view: PlaybackView,
    web_url: Rc<RefCell<Option<String>>>,
    webui_btn: gtk::Button,
    on_toast: Rc<dyn Fn(&str)>,
) {
    let profile = credentials::load_profile();

    let dialog = gtk::Window::builder()
        .title("Connect to Dahua NVR")
        .transient_for(parent)
        .modal(true)
        .default_width(420)
        .resizable(false)
        .build();

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 10);
    vbox.set_margin_start(16);
    vbox.set_margin_end(16);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(16);

    let host_entry = gtk::Entry::builder()
        .text(&profile.host)
        .placeholder_text("192.168.1.100")
        .build();
    let http_entry = gtk::Entry::builder()
        .text(profile.http_port.to_string())
        .width_chars(6)
        .build();
    let rtsp_entry = gtk::Entry::builder()
        .text(profile.rtsp_port.to_string())
        .width_chars(6)
        .build();
    let user_entry = gtk::Entry::builder().text(&profile.username).build();
    let pass_entry = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .build();
    let remember_chk = gtk::CheckButton::with_label("Save password in system keyring");
    remember_chk.set_active(true);

    let discover_btn = gtk::Button::with_label("Auto-Discover on LAN");
    let status_lbl = gtk::Label::new(Some(""));
    status_lbl.add_css_class("dim-label");

    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(10)
        .build();
    grid.attach(&gtk::Label::new(Some("NVR IP:")), 0, 0, 1, 1);
    grid.attach(&host_entry, 1, 0, 1, 1);
    grid.attach(&gtk::Label::new(Some("HTTP Port:")), 0, 1, 1, 1);
    grid.attach(&http_entry, 1, 1, 1, 1);
    grid.attach(&gtk::Label::new(Some("RTSP Port:")), 0, 2, 1, 1);
    grid.attach(&rtsp_entry, 1, 2, 1, 1);
    grid.attach(&gtk::Label::new(Some("Username:")), 0, 3, 1, 1);
    grid.attach(&user_entry, 1, 3, 1, 1);
    grid.attach(&gtk::Label::new(Some("Password:")), 0, 4, 1, 1);
    grid.attach(&pass_entry, 1, 4, 1, 1);
    host_entry.set_hexpand(true);

    let btn_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk::Align::End);
    let cancel_btn = gtk::Button::with_label("Cancel");
    let ok_btn = gtk::Button::with_label("Connect");
    ok_btn.add_css_class("suggested-action");
    btn_row.append(&discover_btn);
    btn_row.append(&cancel_btn);
    btn_row.append(&ok_btn);

    vbox.append(&grid);
    vbox.append(&remember_chk);
    vbox.append(&status_lbl);
    vbox.append(&btn_row);
    dialog.set_child(Some(&vbox));

    // Pre-fill saved password from keyring if available
    {
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        let h = profile.host.clone();
        let u = profile.username.clone();
        rt.spawn(async move {
            let _ = tx.send(credentials::load_password(&h, &u).await);
        });
        let pe = pass_entry.clone();
        glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
            Ok(Some(pw)) => {
                if pe.text().is_empty() {
                    pe.set_text(&pw);
                }
                glib::ControlFlow::Break
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        });
    }

    // Auto-discover on LAN
    {
        let rt_disc = Arc::clone(&rt);
        let host_e = host_entry.clone();
        let http_e = http_entry.clone();
        let rtsp_e = rtsp_entry.clone();
        let st_lbl = status_lbl.clone();
        discover_btn.connect_clicked(move |_| {
            st_lbl.set_text("Scanning LAN for Dahua NVRs…");
            let (tx, rx) = std::sync::mpsc::channel();
            rt_disc.spawn(async move {
                let found = discover_nvrs(None, Duration::from_secs(2)).await;
                let _ = tx.send(found);
            });
            let host_e = host_e.clone();
            let http_e = http_e.clone();
            let rtsp_e = rtsp_e.clone();
            let st_lbl = st_lbl.clone();
            glib::timeout_add_local(Duration::from_millis(100), move || match rx.try_recv() {
                Ok(found) => {
                    if let Some(nvr) = found.first() {
                        host_e.set_text(&nvr.ip);
                        http_e.set_text(&nvr.http_port.to_string());
                        rtsp_e.set_text(&nvr.rtsp_port.to_string());
                        st_lbl.set_text(&format!(
                            "Found {} ({})",
                            nvr.ip,
                            nvr.device_type.as_deref().unwrap_or("Dahua NVR")
                        ));
                    } else {
                        st_lbl.set_text("No NVR found automatically — enter IP manually.");
                    }
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => glib::ControlFlow::Break,
            });
        });
    }

    {
        let dlg = dialog.clone();
        cancel_btn.connect_clicked(move |_| dlg.close());
    }

    {
        let dlg = dialog.clone();
        let st_lbl = status_lbl.clone();
        ok_btn.connect_clicked(move |btn| {
            let host = host_entry.text().trim().to_string();
            let http_port: u16 = http_entry.text().trim().parse().unwrap_or(80);
            let rtsp_port: u16 = rtsp_entry.text().trim().parse().unwrap_or(554);
            let username = user_entry.text().trim().to_string();
            let password = pass_entry.text().to_string();
            if host.is_empty() || username.is_empty() {
                st_lbl.set_text("Host and username are required.");
                return;
            }

            btn.set_sensitive(false);
            st_lbl.set_text("Connecting to NVR…");

            let cfg = NvrConfig {
                host: host.clone(),
                http_port,
                rtsp_port,
                username: username.clone(),
                password,
            };
            let remember = remember_chk.is_active();
            let (tx, rx) = std::sync::mpsc::channel::<
                Result<(Arc<NvrClient>, String, Vec<ChannelInfo>), String>,
            >();
            let rt_conn = Arc::clone(&rt);
            rt_conn.spawn(async move {
                let client = Arc::new(NvrClient::new(cfg.clone()));
                let sys = client.system_info().await.map_err(|e| e.to_string());
                let chs = client.channels().await.map_err(|e| e.to_string());
                match (sys, chs) {
                    (Ok(info), Ok(channels)) => {
                        credentials::save_profile(&ConnectionProfile {
                            host: cfg.host.clone(),
                            http_port: cfg.http_port,
                            rtsp_port: cfg.rtsp_port,
                            username: cfg.username.clone(),
                        });
                        if remember {
                            let _ = credentials::store_password(&cfg).await;
                        }
                        let model = info
                            .device_type
                            .unwrap_or_else(|| "Dahua NVR".into());
                        let _ = tx.send(Ok((client, model, channels)));
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        let _ = tx.send(Err(e));
                    }
                }
            });

            let dlg_c = dlg.clone();
            let btn_c = btn.clone();
            let st_c = st_lbl.clone();
            let lv = live_view.clone();
            let pv = playback_view.clone();
            let web_url_c = Rc::clone(&web_url);
            let webui_btn_c = webui_btn.clone();
            let on_toast_c = Rc::clone(&on_toast);
            glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
                Ok(Ok((client, model, channels))) => {
                    *web_url_c.borrow_mut() = Some(client.web_ui_url());
                    webui_btn_c.set_sensitive(true);
                    lv.load_channels(Arc::clone(&client), channels.clone());
                    pv.set_nvr(client, channels);
                    on_toast_c(&format!("Connected to {model}"));
                    dlg_c.close();
                    glib::ControlFlow::Break
                }
                Ok(Err(e)) => {
                    btn_c.set_sensitive(true);
                    st_c.set_text(&format!("Connection failed: {e}"));
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(_) => glib::ControlFlow::Break,
            });
        });
    }

    dialog.present();
}
