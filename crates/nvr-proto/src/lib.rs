//! Pure-Rust Dahua NVR HTTP CGI & RTSP protocol library for SmartPSS-Linux.

pub mod digest;
pub mod discovery;
pub mod error;
pub mod http;
pub mod kv;
pub mod md5;
pub mod remux;
pub mod rtsp;
pub mod types;

pub use error::NvrError;
pub use remux::ExportResult;
pub use types::*;

use crate::http::DigestHttpClient;
use crate::kv::{collect_indexed_list, parse_dahua_bool, parse_dahua_u64, parse_flat_kv, parse_indexed_table};
use bytes::Bytes;
use chrono::NaiveDateTime;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_EXPORT_TIMEOUT: Duration = Duration::from_secs(120);

/// High-level async client for interacting with a Dahua NVR over LAN.
pub struct NvrClient {
    config: NvrConfig,
    http: DigestHttpClient,
    export_http: DigestHttpClient,
}

impl NvrClient {
    /// Create a new client from an [`NvrConfig`].
    pub fn new(config: NvrConfig) -> Self {
        let http = DigestHttpClient::new(
            config.host.clone(),
            config.http_port,
            config.username.clone(),
            config.password.clone(),
            DEFAULT_HTTP_TIMEOUT,
        );
        let export_http = DigestHttpClient::new(
            config.host.clone(),
            config.http_port,
            config.username.clone(),
            config.password.clone(),
            DEFAULT_EXPORT_TIMEOUT,
        );
        Self {
            config,
            http,
            export_http,
        }
    }

    pub fn config(&self) -> &NvrConfig {
        &self.config
    }

    /// URL for the NVR's built-in Web UI (used for deep system administration).
    pub fn web_ui_url(&self) -> String {
        if self.config.http_port == 80 {
            format!("http://{}/", self.config.host)
        } else {
            format!("http://{}:{}/", self.config.host, self.config.http_port)
        }
    }

    /// Query NVR device model, serial number, and software/hardware versions.
    pub async fn system_info(&self) -> Result<SystemInfo, NvrError> {
        let sys_text = self
            .http
            .get_text("/cgi-bin/magicBox.cgi?action=getSystemInfo")
            .await?;
        let mut raw = parse_flat_kv(&sys_text);

        if let Ok(ver_text) = self
            .http
            .get_text("/cgi-bin/magicBox.cgi?action=getSoftwareVersion")
            .await
        {
            for (k, v) in parse_flat_kv(&ver_text) {
                raw.entry(k).or_insert(v);
            }
        }

        let mut device_type = first_key(&raw, &["deviceType", "DeviceType"]);
        // Some Dahua firmware (e.g. NVR4108HS-8P-AI/ANZ) returns a numeric code like "31"
        // from magicBox.cgi; fall back to unauthenticated /cap.js for the readable model name.
        if device_type
            .as_deref()
            .map(|s| s.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(true)
        {
            if let Some(cap) =
                discovery::fetch_cap_js(&self.config.host, self.config.http_port, DEFAULT_HTTP_TIMEOUT)
                    .await
            {
                if let Some(model) = cap.device_type {
                    device_type = Some(model);
                }
            }
        }

        Ok(SystemInfo {
            device_type,
            serial_number: first_key(&raw, &["serialNumber", "SerialNumber", "sn"]),
            hardware_version: first_key(&raw, &["hardwareVersion", "HardwareVersion"]),
            software_version: first_key(
                &raw,
                &["version", "softwareVersion", "SoftwareVersion", "buildDate"],
            ),
            raw,
        })
    }

    /// Enumerate NVR channels, names, main/sub encoding profiles, and live RTSP URLs.
    pub async fn channels(&self) -> Result<Vec<ChannelInfo>, NvrError> {
        let title_text = self
            .http
            .get_text("/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle")
            .await?;
        let title_rows = parse_indexed_table(&title_text, "table.ChannelTitle");

        let encode_rows = match self
            .http
            .get_text("/cgi-bin/configManager.cgi?action=getConfig&name=Encode")
            .await
        {
            Ok(enc_text) => parse_indexed_table(&enc_text, "table.Encode"),
            Err(e) => {
                tracing::debug!("Encode config unavailable ({e}); returning titles only");
                BTreeMap::new()
            }
        };

        let mut indices: BTreeSet<usize> = title_rows.keys().copied().collect();
        indices.extend(encode_rows.keys().copied());

        let mut channels = Vec::with_capacity(indices.len());
        for idx in indices {
            let ch_num = u8::try_from(idx + 1)
                .map_err(|_| NvrError::Parse(format!("channel index {idx} out of range")))?;
            let name = title_rows
                .get(&idx)
                .and_then(|m| m.get("Name"))
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Channel {ch_num}"));

            let enc_fields = encode_rows.get(&idx);
            let main_stream = enc_fields.and_then(|m| parse_encode_profile(m, "MainFormat[0]."));
            let sub_stream = enc_fields.and_then(|m| parse_encode_profile(m, "ExtraFormat[0]."));

            let live_main_rtsp = rtsp::rtsp_live_url_redacted(
                &self.config.host,
                self.config.rtsp_port,
                &self.config.username,
                ch_num,
                StreamSubtype::Main,
            );
            let live_sub_rtsp = rtsp::rtsp_live_url_redacted(
                &self.config.host,
                self.config.rtsp_port,
                &self.config.username,
                ch_num,
                StreamSubtype::Sub,
            );

            channels.push(ChannelInfo {
                channel: ch_num,
                name,
                main_stream,
                sub_stream,
                live_main_rtsp,
                live_sub_rtsp,
            });
        }

        Ok(channels)
    }

    /// Query installed NVR hard drives and storage capacity.
    pub async fn storage_info(&self) -> Result<Vec<StorageDrive>, NvrError> {
        let text = self
            .http
            .get_text("/cgi-bin/storageDevice.cgi?action=getDeviceAllInfo")
            .await?;

        let rows = {
            let info_rows = parse_indexed_table(&text, "list.info");
            if info_rows.is_empty() {
                parse_indexed_table(&text, "table.Storage")
            } else {
                info_rows
            }
        };

        let mut drives = Vec::with_capacity(rows.len());
        for (idx, fields) in rows {
            let name = first_key(&fields, &["Name", "Detail[0].Path", "Path"])
                .unwrap_or_else(|| format!("Drive {}", idx + 1));
            let total_bytes = first_key(&fields, &["Detail[0].TotalBytes", "TotalBytes"])
                .and_then(|s| parse_dahua_u64(&s))
                .unwrap_or(0);
            let used_bytes = first_key(&fields, &["Detail[0].UsedBytes", "UsedBytes"])
                .and_then(|s| parse_dahua_u64(&s))
                .unwrap_or(0);
            let state = first_key(&fields, &["State", "Detail[0].State", "Detail[0].Type"])
                .unwrap_or_else(|| "Unknown".into());

            drives.push(StorageDrive {
                name,
                total_bytes,
                used_bytes,
                state,
            });
        }

        Ok(drives)
    }

    /// Query recorded segments on `channel` (1-based) within `[start, end]`.
    pub async fn query_recordings(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
    ) -> Result<Vec<RecordingSegment>, NvrError> {
        if channel == 0 {
            return Err(NvrError::InvalidArg("channel must be >= 1".into()));
        }
        if end < start {
            return Err(NvrError::InvalidArg("end time must be >= start time".into()));
        }

        let create_text = self
            .http
            .get_text("/cgi-bin/mediaFileFind.cgi?action=factory.create")
            .await?;
        let create_kv = parse_flat_kv(&create_text);
        let object_id = first_key(&create_kv, &["result", "object"])
            .ok_or_else(|| NvrError::Parse(format!("missing finder object id in: {create_text}")))?;

        let enc_obj = encode_query_component(&object_id);
        let res = self
            .run_find_session(channel, start, end, &enc_obj)
            .await;

        // Always close and destroy the server-side finder object to prevent NVR session leaks.
        let _ = self
            .http
            .get_text(&format!(
                "/cgi-bin/mediaFileFind.cgi?action=close&object={enc_obj}"
            ))
            .await;
        let _ = self
            .http
            .get_text(&format!(
                "/cgi-bin/mediaFileFind.cgi?action=destroy&object={enc_obj}"
            ))
            .await;

        res
    }

    async fn run_find_session(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        enc_obj: &str,
    ) -> Result<Vec<RecordingSegment>, NvrError> {
        let start_str = start.format("%Y-%m-%d %H:%M:%S").to_string();
        let end_str = end.format("%Y-%m-%d %H:%M:%S").to_string();
        let find_url = format!(
            "/cgi-bin/mediaFileFind.cgi?action=findFile&object={enc_obj}&condition.Channel={channel}&condition.StartTime={}&condition.EndTime={}",
            encode_query_component(&start_str),
            encode_query_component(&end_str),
        );
        self.http.get_text(&find_url).await?;

        let mut segments = Vec::new();
        const PAGE_SIZE: usize = 100;
        loop {
            let next_url = format!(
                "/cgi-bin/mediaFileFind.cgi?action=findNextFile&object={enc_obj}&count={PAGE_SIZE}"
            );
            let page_text = self.http.get_text(&next_url).await?;
            let flat = parse_flat_kv(&page_text);
            let found = flat
                .get("found")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if found == 0 {
                break;
            }

            let items = parse_indexed_table(&page_text, "items");
            if items.is_empty() {
                break;
            }
            for (_idx, fields) in items {
                if let Some(seg) = parse_recording_segment(channel, &fields)? {
                    segments.push(seg);
                }
            }

            if found < PAGE_SIZE {
                break;
            }
        }

        segments.sort_by_key(|s| s.start_time);
        Ok(segments)
    }

    /// Capture a JPEG snapshot for `channel` (1-based).
    pub async fn snapshot(&self, channel: u8) -> Result<Bytes, NvrError> {
        if channel == 0 {
            return Err(NvrError::InvalidArg("channel must be >= 1".into()));
        }
        self.http
            .get_bytes(&format!("/cgi-bin/snapshot.cgi?channel={channel}"))
            .await
    }

    /// Build an authenticated live RTSP URL for media pipelines (do not log this URL).
    pub fn live_rtsp_url(&self, channel: u8, subtype: StreamSubtype) -> String {
        rtsp::rtsp_live_url(
            &self.config.host,
            self.config.rtsp_port,
            &self.config.username,
            &self.config.password,
            channel,
            subtype,
        )
    }

    /// Build an authenticated playback RTSP URL for `[start, end]` (do not log this URL).
    pub fn playback_rtsp_url(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        subtype: StreamSubtype,
    ) -> String {
        rtsp::rtsp_playback_url(
            &self.config.host,
            self.config.rtsp_port,
            &self.config.username,
            &self.config.password,
            channel,
            start,
            end,
            subtype,
        )
    }

    /// Build ordered candidate playback RTSP URLs for firmware compatibility:
    /// 1. `/cam/playback?channel=N&starttime=...&endtime=...` (no `subtype`)
    /// 2. `/cam/playback?channel=N&subtype=0&starttime=...&endtime=...`
    /// 3. Direct `FilePath` from `mediaFileFind.cgi` (if available)
    pub fn playback_rtsp_candidates(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        subtype: StreamSubtype,
        file_path: Option<&str>,
    ) -> Vec<String> {
        let mut urls = vec![
            rtsp::rtsp_playback_url(
                &self.config.host,
                self.config.rtsp_port,
                &self.config.username,
                &self.config.password,
                channel,
                start,
                end,
                subtype,
            ),
            rtsp::rtsp_playback_url_with_subtype(
                &self.config.host,
                self.config.rtsp_port,
                &self.config.username,
                &self.config.password,
                channel,
                start,
                end,
                subtype,
            ),
        ];
        if let Some(fp) = file_path.filter(|s| !s.is_empty()) {
            urls.push(rtsp::rtsp_playback_file_url(
                &self.config.host,
                self.config.rtsp_port,
                &self.config.username,
                &self.config.password,
                fp,
            ));
        }
        urls
    }

    /// Probe live RTSP SDP stream codecs for `channel` (1-based) and `subtype`.
    pub async fn probe_live_rtsp(
        &self,
        channel: u8,
        subtype: StreamSubtype,
    ) -> Result<RtspMediaInfo, NvrError> {
        if channel == 0 {
            return Err(NvrError::InvalidArg("channel must be >= 1".into()));
        }
        let path = rtsp::rtsp_live_path(channel, subtype);
        rtsp::probe_rtsp_describe(
            &self.config.host,
            self.config.rtsp_port,
            &self.config.username,
            &self.config.password,
            &path,
            DEFAULT_HTTP_TIMEOUT,
        )
        .await
    }

    /// Probe playback RTSP SDP stream codecs for `channel` (1-based) over `[start, end]`.
    pub async fn probe_playback_rtsp(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        subtype: StreamSubtype,
    ) -> Result<RtspMediaInfo, NvrError> {
        if channel == 0 {
            return Err(NvrError::InvalidArg("channel must be >= 1".into()));
        }
        let path = rtsp::rtsp_playback_path(channel, start, end, subtype);
        rtsp::probe_rtsp_describe(
            &self.config.host,
            self.config.rtsp_port,
            &self.config.username,
            &self.config.password,
            &path,
            DEFAULT_HTTP_TIMEOUT,
        )
        .await
    }

    /// Download `[start, end]` from `channel` (1-based) via `loadfile.cgi` and export a playable `.mp4`.
    pub async fn export_clip_mp4<F>(
        &self,
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        subtype: StreamSubtype,
        dest_mp4: &Path,
        on_progress: F,
    ) -> Result<ExportResult, NvrError>
    where
        F: FnMut(u64, Option<u64>),
    {
        if channel == 0 {
            return Err(NvrError::InvalidArg("channel must be >= 1".into()));
        }
        if end <= start {
            return Err(NvrError::InvalidArg(
                "end time must be strictly after start time".into(),
            ));
        }

        let start_str = start.format("%Y-%m-%d %H:%M:%S").to_string();
        let end_str = end.format("%Y-%m-%d %H:%M:%S").to_string();
        let url = format!(
            "/cgi-bin/loadfile.cgi?action=startLoad&channel={channel}&startTime={}&endTime={}&subtype={}",
            encode_query_component(&start_str),
            encode_query_component(&end_str),
            subtype.as_u8()
        );

        let parent = dest_mp4
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let stem = dest_mp4
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("clip");
        let temp_raw = parent.join(format!(".{stem}.tmp.{}.dav", std::process::id()));

        let dl_res = self
            .export_http
            .download_to_file(&url, &temp_raw, on_progress)
            .await;

        let bytes_downloaded = match dl_res {
            Ok(n) => n,
            Err(e) => {
                let _ = tokio::fs::remove_file(&temp_raw).await;
                return Err(e);
            }
        };

        let remux_res = remux::finalize_mp4(&temp_raw, dest_mp4, bytes_downloaded).await;
        let _ = tokio::fs::remove_file(&temp_raw).await;
        remux_res
    }
}

const QUERY_SAFE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b':');

fn first_key(map: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| map.get(*k))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn encode_query_component(s: &str) -> String {
    utf8_percent_encode(s, QUERY_SAFE).to_string()
}

fn parse_encode_profile(fields: &BTreeMap<String, String>, prefix: &str) -> Option<EncodeProfile> {
    let get = |suffix: &str| -> Option<&str> {
        fields
            .get(&format!("{prefix}{suffix}"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    };

    let compression = get("Video.Compression").map(str::to_string);
    let mut width = get("Video.Width").and_then(|s| s.parse::<u32>().ok());
    let mut height = get("Video.Height").and_then(|s| s.parse::<u32>().ok());
    if width.is_none() || height.is_none() {
        if let Some(res) = get("Video.resolution") {
            if let Some((w, h)) = res.split_once(['x', 'X', '*']) {
                width = width.or_else(|| w.trim().parse().ok());
                height = height.or_else(|| h.trim().parse().ok());
            }
        }
    }
    let fps = get("Video.FPS").and_then(|s| s.parse::<f32>().ok());
    let bitrate_kbps = get("Video.BitRate").and_then(|s| s.parse::<u32>().ok());
    let audio_enabled = get("AudioEnable").and_then(parse_dahua_bool);
    let audio_compression = get("Audio.Compression").map(str::to_string);

    if compression.is_none()
        && width.is_none()
        && height.is_none()
        && fps.is_none()
        && bitrate_kbps.is_none()
        && audio_enabled.is_none()
        && audio_compression.is_none()
    {
        return None;
    }

    Some(EncodeProfile {
        compression,
        width,
        height,
        fps,
        bitrate_kbps,
        audio_enabled,
        audio_compression,
    })
}

fn parse_recording_segment(
    requested_channel: u8,
    fields: &BTreeMap<String, String>,
) -> Result<Option<RecordingSegment>, NvrError> {
    let Some(start_raw) = fields.get("StartTime") else {
        return Ok(None);
    };
    let Some(end_raw) = fields.get("EndTime") else {
        return Ok(None);
    };
    let start_time = NaiveDateTime::parse_from_str(start_raw.trim(), "%Y-%m-%d %H:%M:%S")
        .map_err(|e| NvrError::Parse(format!("invalid StartTime '{start_raw}': {e}")))?;
    let end_time = NaiveDateTime::parse_from_str(end_raw.trim(), "%Y-%m-%d %H:%M:%S")
        .map_err(|e| NvrError::Parse(format!("invalid EndTime '{end_raw}': {e}")))?;

    let flags = collect_indexed_list(fields, "Flags");
    let events = collect_indexed_list(fields, "Events");
    let kind = classify_recording_kind(&flags, &events);

    let file_path = fields.get("FilePath").cloned().unwrap_or_default();
    let length_bytes = fields
        .get("Length")
        .and_then(|s| parse_dahua_u64(s))
        .unwrap_or(0);
    let file_type = fields.get("Type").cloned().unwrap_or_default();
    let stream_type = fields.get("VideoStream").cloned().unwrap_or_default();

    Ok(Some(RecordingSegment {
        channel: requested_channel,
        start_time,
        end_time,
        file_path,
        length_bytes,
        file_type,
        stream_type,
        flags,
        events,
        kind,
    }))
}

fn classify_recording_kind(flags: &[String], events: &[String]) -> RecordingKind {
    if events
        .iter()
        .any(|e| e.eq_ignore_ascii_case("VideoMotion") || e.starts_with("SmartMotion"))
    {
        return RecordingKind::Motion;
    }
    if flags.iter().any(|f| f.eq_ignore_ascii_case("Event")) {
        return RecordingKind::Event;
    }
    if flags.iter().any(|f| f.eq_ignore_ascii_case("Manual")) {
        return RecordingKind::Manual;
    }
    if flags.is_empty() || flags.iter().any(|f| f.eq_ignore_ascii_case("Timing")) {
        return RecordingKind::Continuous;
    }
    RecordingKind::Other(flags[0].clone())
}
