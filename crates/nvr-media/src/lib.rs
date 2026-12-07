//! GStreamer RTSP playback engine (`gtk4paintablesink`) and live `.mp4` recorder.

use gst::prelude::*;
use gtk::gdk;
use gtk::glib;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use thiserror::Error;

static GST_INIT: OnceLock<Result<(), String>> = OnceLock::new();

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("GStreamer initialization failed: {0}")]
    Init(String),

    #[error("missing GStreamer element '{0}' (ensure GStreamer plugins and codecs-extra are installed)")]
    MissingElement(&'static str),

    #[error("pipeline error: {0}")]
    Pipeline(String),

    #[error("state change error: {0}")]
    StateChange(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamState {
    Stopped,
    Connecting,
    Playing,
    Paused,
    Error(String),
}

/// Initialize GStreamer and statically register `gtk4paintablesink`.
pub fn init() -> Result<(), MediaError> {
    let res = GST_INIT.get_or_init(|| {
        gst::init().map_err(|e| e.to_string())?;
        gstgtk4::plugin_register_static().map_err(|e| e.to_string())?;
        Ok(())
    });
    match res {
        Ok(()) => Ok(()),
        Err(msg) => Err(MediaError::Init(msg.clone())),
    }
}

/// Manages a single RTSP video/audio GStreamer pipeline bound to a `gdk::Paintable`.
pub struct RtspPlayer {
    low_latency: bool,
    pipeline: Option<gst::Pipeline>,
    sink: gst::Element,
    volume: Arc<Mutex<Option<gst::Element>>>,
    bus_watch: Option<gst::bus::BusWatchGuard>,
    muted: Arc<Mutex<bool>>,
    state: Arc<Mutex<StreamState>>,
}

impl RtspPlayer {
    /// Create a new idle player with a persistent `gdk::Paintable` suitable for `gtk::Picture`.
    pub fn new(low_latency: bool) -> Result<Self, MediaError> {
        init()?;
        let sink = gst::ElementFactory::make("gtk4paintablesink")
            .build()
            .map_err(|_| MediaError::MissingElement("gtk4paintablesink"))?;
        Ok(Self {
            low_latency,
            pipeline: None,
            sink,
            volume: Arc::new(Mutex::new(None)),
            bus_watch: None,
            muted: Arc::new(Mutex::new(true)),
            state: Arc::new(Mutex::new(StreamState::Stopped)),
        })
    }

    /// Paintable texture updated directly by GStreamer (`gtk4paintablesink`).
    pub fn paintable(&self) -> gdk::Paintable {
        self.sink.property::<gdk::Paintable>("paintable")
    }

    pub fn state(&self) -> StreamState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(StreamState::Stopped)
    }

    /// Start streaming from `rtsp_uri` (TCP interleaved, hardware decode via `decodebin3`).
    pub fn play_uri<F>(&mut self, rtsp_uri: &str, on_state: F) -> Result<(), MediaError>
    where
        F: Fn(StreamState) + 'static,
    {
        self.stop();

        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("rtspsrc")
            .property("location", rtsp_uri)
            .property_from_str("protocols", "tcp")
            .property("latency", if self.low_latency { 200u32 } else { 500u32 })
            .property("drop-on-latency", self.low_latency)
            .property("retry", 5u32)
            .property("tcp-timeout", 10_000_000u64)
            .build()
            .map_err(|_| MediaError::MissingElement("rtspsrc"))?;

        let decodebin = gst::ElementFactory::make("decodebin3")
            .build()
            .map_err(|_| MediaError::MissingElement("decodebin3"))?;
        let vqueue = gst::ElementFactory::make("queue")
            .property("max-size-buffers", 4u32)
            .property_from_str("leaky", if self.low_latency { "downstream" } else { "no" })
            .build()
            .map_err(|_| MediaError::MissingElement("queue"))?;
        let vconv = gst::ElementFactory::make("videoconvert")
            .build()
            .map_err(|_| MediaError::MissingElement("videoconvert"))?;

        self.sink.set_property("sync", !self.low_latency);

        pipeline
            .add_many([&src, &decodebin, &vqueue, &vconv, &self.sink])
            .map_err(|e| MediaError::Pipeline(e.to_string()))?;

        gst::Element::link_many([&vqueue, &vconv, &self.sink])
            .map_err(|e| MediaError::Pipeline(e.to_string()))?;

        // Link dynamic RTP pads from rtspsrc -> decodebin3.
        let decode_weak = decodebin.downgrade();
        src.connect_pad_added(move |_, src_pad| {
            let Some(dec) = decode_weak.upgrade() else {
                return;
            };
            if let Some(sink_pad) = dec
                .request_pad_simple("sink_%u")
                .or_else(|| dec.static_pad("sink"))
            {
                if !sink_pad.is_linked() {
                    let _ = src_pad.link(&sink_pad);
                }
            }
        });

        // Link decoded video/audio pads from decodebin3.
        // Audio branch is added dynamically so video-only cameras never stall preroll.
        let vq_weak = vqueue.downgrade();
        let pipe_weak_audio = pipeline.downgrade();
        let vol_slot = Arc::clone(&self.volume);
        let muted_flag = Arc::clone(&self.muted);
        decodebin.connect_pad_added(move |_, pad| {
            let Some(caps) = pad.current_caps().or_else(|| Some(pad.query_caps(None))) else {
                return;
            };
            let Some(structure) = caps.structure(0) else {
                return;
            };
            let name = structure.name();
            if name.starts_with("video/") {
                if let Some(vq) = vq_weak.upgrade() {
                    if let Some(sink_pad) = vq.static_pad("sink") {
                        if !sink_pad.is_linked() {
                            let _ = pad.link(&sink_pad);
                        }
                    }
                }
            } else if name.starts_with("audio/") {
                let Some(pipe) = pipe_weak_audio.upgrade() else {
                    return;
                };
                if vol_slot.lock().ok().and_then(|g| g.clone()).is_some() {
                    return;
                }
                let is_muted = muted_flag.lock().map(|g| *g).unwrap_or(true);
                let (Ok(aq), Ok(ac), Ok(ar), Ok(vol), Ok(asink)) = (
                    gst::ElementFactory::make("queue").build(),
                    gst::ElementFactory::make("audioconvert").build(),
                    gst::ElementFactory::make("audioresample").build(),
                    gst::ElementFactory::make("volume")
                        .property("mute", is_muted)
                        .build(),
                    gst::ElementFactory::make("autoaudiosink").build(),
                ) else {
                    return;
                };
                if pipe.add_many([&aq, &ac, &ar, &vol, &asink]).is_err() {
                    return;
                }
                if gst::Element::link_many([&aq, &ac, &ar, &vol, &asink]).is_err() {
                    return;
                }
                for elem in [&aq, &ac, &ar, &vol, &asink] {
                    let _ = elem.sync_state_with_parent();
                }
                if let Some(sink_pad) = aq.static_pad("sink") {
                    if pad.link(&sink_pad).is_ok() {
                        if let Ok(mut g) = vol_slot.lock() {
                            *g = Some(vol);
                        }
                    }
                }
            }
        });

        let state_ref = Arc::clone(&self.state);
        if let Ok(mut g) = state_ref.lock() {
            *g = StreamState::Connecting;
        }
        on_state(StreamState::Connecting);

        let bus = pipeline
            .bus()
            .ok_or_else(|| MediaError::Pipeline("pipeline has no bus".into()))?;
        let pipeline_weak = pipeline.downgrade();
        let guard = bus
            .add_watch_local(move |_, msg| {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Error(err) => {
                        let text = err.error().to_string();
                        tracing::warn!("RTSP stream error: {text}");
                        let next = StreamState::Error(text);
                        if let Ok(mut g) = state_ref.lock() {
                            *g = next.clone();
                        }
                        on_state(next);
                    }
                    MessageView::Eos(_) => {
                        if let Ok(mut g) = state_ref.lock() {
                            *g = StreamState::Stopped;
                        }
                        on_state(StreamState::Stopped);
                    }
                    MessageView::StateChanged(sc) => {
                        let is_root = pipeline_weak
                            .upgrade()
                            .zip(msg.src())
                            .map(|(p, s)| p.upcast_ref::<gst::Object>() == s)
                            .unwrap_or(false);
                        if is_root {
                            let next = match sc.current() {
                                gst::State::Playing => Some(StreamState::Playing),
                                gst::State::Paused => Some(StreamState::Paused),
                                _ => None,
                            };
                            if let Some(st) = next {
                                if let Ok(mut g) = state_ref.lock() {
                                    *g = st.clone();
                                }
                                on_state(st);
                            }
                        }
                    }
                    _ => {}
                }
                glib::ControlFlow::Continue
            })
            .map_err(|e| MediaError::Pipeline(e.to_string()))?;

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| MediaError::StateChange(e.to_string()))?;

        self.bus_watch = Some(guard);
        self.pipeline = Some(pipeline);
        Ok(())
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), MediaError> {
        if let Some(p) = &self.pipeline {
            let target = if paused {
                gst::State::Paused
            } else {
                gst::State::Playing
            };
            p.set_state(target)
                .map_err(|e| MediaError::StateChange(e.to_string()))?;
        }
        Ok(())
    }

    pub fn set_muted(&mut self, muted: bool) {
        if let Ok(mut m) = self.muted.lock() {
            *m = muted;
        }
        if let Ok(g) = self.volume.lock() {
            if let Some(v) = g.as_ref() {
                v.set_property("mute", muted);
            }
        }
    }

    pub fn stop(&mut self) {
        self.bus_watch = None;
        if let Ok(mut g) = self.volume.lock() {
            *g = None;
        }
        if let Some(p) = self.pipeline.take() {
            let _ = p.set_state(gst::State::Null);
            let _ = p.remove(&self.sink);
        }
        if let Ok(mut g) = self.state.lock() {
            *g = StreamState::Stopped;
        }
    }
}

impl Drop for RtspPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Records a live RTSP stream directly to a local `.mp4` file (lossless H.265/H.264 video copy).
pub struct LiveRecorder {
    pipeline: gst::Pipeline,
}

impl LiveRecorder {
    pub fn start(rtsp_uri: &str, dest_mp4: &Path) -> Result<Self, MediaError> {
        init()?;
        let out_str = dest_mp4
            .to_str()
            .ok_or_else(|| MediaError::Pipeline("non-UTF-8 destination path".into()))?;

        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("rtspsrc")
            .property("location", rtsp_uri)
            .property_from_str("protocols", "tcp")
            .property("latency", 300u32)
            .build()
            .map_err(|_| MediaError::MissingElement("rtspsrc"))?;
        let parsebin = gst::ElementFactory::make("parsebin")
            .build()
            .map_err(|_| MediaError::MissingElement("parsebin"))?;
        let mux = gst::ElementFactory::make("mp4mux")
            .property("faststart", true)
            .build()
            .map_err(|_| MediaError::MissingElement("mp4mux"))?;
        let sink = gst::ElementFactory::make("filesink")
            .property("location", out_str)
            .build()
            .map_err(|_| MediaError::MissingElement("filesink"))?;

        pipeline
            .add_many([&src, &parsebin, &mux, &sink])
            .map_err(|e| MediaError::Pipeline(e.to_string()))?;
        mux.link(&sink)
            .map_err(|e| MediaError::Pipeline(e.to_string()))?;

        let parse_weak = parsebin.downgrade();
        src.connect_pad_added(move |_, pad| {
            let Some(pb) = parse_weak.upgrade() else {
                return;
            };
            let caps = pad.current_caps().or_else(|| Some(pad.query_caps(None)));
            let is_video = caps
                .and_then(|c| c.structure(0).map(|s| s.get::<String>("media").ok()))
                .flatten()
                .map(|m| m == "video")
                .unwrap_or(false);
            if is_video {
                if let Some(sink_pad) = pb.static_pad("sink") {
                    if !sink_pad.is_linked() {
                        let _ = pad.link(&sink_pad);
                    }
                }
            }
        });

        let mux_weak = mux.downgrade();
        parsebin.connect_pad_added(move |_, pad| {
            let Some(m) = mux_weak.upgrade() else {
                return;
            };
            if let Some(sink_pad) = m.request_pad_simple("video_%u") {
                let _ = pad.link(&sink_pad);
            }
        });

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| MediaError::StateChange(e.to_string()))?;

        Ok(Self { pipeline })
    }

    /// Gracefully finalize the MP4 container by sending EOS and waiting briefly before teardown.
    pub fn stop(self) {
        self.pipeline.send_event(gst::event::Eos::new());
        if let Some(bus) = self.pipeline.bus() {
            let _ = bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(3),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
