mod credentials;
mod live_view;
mod playback_view;
mod timeline;
mod window;

use adw::prelude::*;
use gtk::gdk;
use std::sync::Arc;

const APP_ID: &str = "org.smartpss.SmartPSSLinux";

const APP_CSS: &str = r#"
.video-surface {
    background-color: #0e1014;
    border-radius: 6px;
}
.camera-tile {
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 6px;
}
.tile-badge {
    background-color: rgba(15, 18, 24, 0.78);
    color: #f4f6fa;
    padding: 3px 8px;
    border-radius: 5px;
    font-size: 12px;
}
.timeline-canvas {
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 6px;
}
"#;

fn main() -> gtk::glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to start Tokio runtime"),
    );

    let app = adw::Application::builder().application_id(APP_ID).build();

    app.connect_startup(|_| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(APP_CSS);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        // Prefer dark surveillance chrome by default.
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::PreferDark);
    });

    app.connect_activate(move |app| {
        let win = window::build_window(app, Arc::clone(&rt));
        win.present();
    });

    app.run()
}
