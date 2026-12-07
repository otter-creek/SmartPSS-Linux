//! Public data types for Dahua NVR metadata, channels, recordings, and RTSP probes.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Connection configuration for a Dahua NVR.
#[derive(Clone, Serialize, Deserialize)]
pub struct NvrConfig {
    pub host: String,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub username: String,
    pub password: String,
}

impl fmt::Debug for NvrConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NvrConfig")
            .field("host", &self.host)
            .field("http_port", &self.http_port)
            .field("rtsp_port", &self.rtsp_port)
            .field("username", &self.username)
            .field("password", &"***")
            .finish()
    }
}

/// Dahua RTSP / recording stream quality selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum StreamSubtype {
    /// High-resolution main stream (`subtype=0`).
    Main = 0,
    /// Lower-resolution sub-stream (`subtype=1`), suitable for multi-camera grid views.
    Sub = 1,
}

impl StreamSubtype {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Basic NVR hardware and firmware metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemInfo {
    pub device_type: Option<String>,
    pub serial_number: Option<String>,
    pub hardware_version: Option<String>,
    pub software_version: Option<String>,
    pub raw: BTreeMap<String, String>,
}

/// Video/audio encoding configuration for a single stream profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EncodeProfile {
    pub compression: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f32>,
    pub bitrate_kbps: Option<u32>,
    pub audio_enabled: Option<bool>,
    pub audio_compression: Option<String>,
}

/// A camera channel on the NVR (1-based channel numbering for RTSP/UI).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelInfo {
    pub channel: u8,
    pub name: String,
    pub main_stream: Option<EncodeProfile>,
    pub sub_stream: Option<EncodeProfile>,
    pub live_main_rtsp: String,
    pub live_sub_rtsp: String,
}

/// Storage drive / partition capacity reported by the NVR.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageDrive {
    pub name: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub state: String,
}

/// Classification of how a recording segment was triggered.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RecordingKind {
    Continuous,
    Motion,
    Event,
    Manual,
    Other(String),
}

/// A recorded clip/segment returned by `mediaFileFind.cgi`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordingSegment {
    pub channel: u8,
    pub start_time: NaiveDateTime,
    pub end_time: NaiveDateTime,
    pub file_path: String,
    pub length_bytes: u64,
    pub file_type: String,
    pub stream_type: String,
    pub flags: Vec<String>,
    pub events: Vec<String>,
    pub kind: RecordingKind,
}

/// Media codec details extracted from an RTSP `DESCRIBE` SDP payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RtspMediaInfo {
    pub uri_redacted: String,
    pub video_codec: Option<String>,
    pub video_clock_rate: Option<u32>,
    pub audio_codec: Option<String>,
    pub audio_clock_rate: Option<u32>,
    pub raw_sdp: String,
}

/// A Dahua NVR candidate found via LAN discovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredNvr {
    pub ip: String,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub tcp_port: u16,
    pub device_type: Option<String>,
    pub source: String,
}
