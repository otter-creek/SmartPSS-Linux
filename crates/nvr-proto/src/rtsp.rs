//! RTSP URL helpers and Digest-authenticated `DESCRIBE` SDP probing.

use crate::digest::{build_authorization, parse_www_authenticate, random_cnonce};
use crate::error::NvrError;
use crate::types::{RtspMediaInfo, StreamSubtype};
use chrono::NaiveDateTime;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// Build a Dahua live RTSP URL with percent-encoded userinfo.
pub fn rtsp_live_url(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    channel: u8,
    subtype: StreamSubtype,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let pass = utf8_percent_encode(password, NON_ALPHANUMERIC);
    format!(
        "rtsp://{user}:{pass}@{host}:{port}{}",
        rtsp_live_path(channel, subtype)
    )
}

/// Build a redacted live RTSP URL (password masked with `***`) safe for logs and UI.
pub fn rtsp_live_url_redacted(
    host: &str,
    port: u16,
    username: &str,
    channel: u8,
    subtype: StreamSubtype,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    format!(
        "rtsp://{user}:***@{host}:{port}{}",
        rtsp_live_path(channel, subtype)
    )
}

/// Build a Dahua playback RTSP URL using `YYYY_MM_DD_HH_MM_SS` timestamps (no `subtype` param).
pub fn rtsp_playback_url(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    channel: u8,
    start: NaiveDateTime,
    end: NaiveDateTime,
    _subtype: StreamSubtype,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let pass = utf8_percent_encode(password, NON_ALPHANUMERIC);
    format!(
        "rtsp://{user}:{pass}@{host}:{port}{}",
        rtsp_playback_path(channel, start, end, StreamSubtype::Main)
    )
}

/// Build a Dahua playback RTSP URL with `subtype` placed before `starttime`.
pub fn rtsp_playback_url_with_subtype(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    channel: u8,
    start: NaiveDateTime,
    end: NaiveDateTime,
    subtype: StreamSubtype,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let pass = utf8_percent_encode(password, NON_ALPHANUMERIC);
    format!(
        "rtsp://{user}:{pass}@{host}:{port}/cam/playback?channel={channel}&subtype={}&starttime={}&endtime={}",
        subtype.as_u8(),
        start.format("%Y_%m_%d_%H_%M_%S"),
        end.format("%Y_%m_%d_%H_%M_%S"),
    )
}

/// Build a direct segment-file RTSP URL using the `FilePath` returned by `mediaFileFind.cgi`
/// (matches the NVR's own HTML5 player).
pub fn rtsp_playback_file_url(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    file_path: &str,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let pass = utf8_percent_encode(password, NON_ALPHANUMERIC);
    let clean = file_path.trim_start_matches('/');
    format!("rtsp://{user}:{pass}@{host}:{port}/{clean}")
}

/// Build a redacted playback RTSP URL (password masked with `***`).
pub fn rtsp_playback_url_redacted(
    host: &str,
    port: u16,
    username: &str,
    channel: u8,
    start: NaiveDateTime,
    end: NaiveDateTime,
    subtype: StreamSubtype,
) -> String {
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    format!(
        "rtsp://{user}:***@{host}:{port}{}",
        rtsp_playback_path(channel, start, end, subtype)
    )
}

pub fn rtsp_live_path(channel: u8, subtype: StreamSubtype) -> String {
    format!("/cam/realmonitor?channel={channel}&subtype={}", subtype.as_u8())
}

pub fn rtsp_playback_path(
    channel: u8,
    start: NaiveDateTime,
    end: NaiveDateTime,
    _subtype: StreamSubtype,
) -> String {
    format!(
        "/cam/playback?channel={channel}&starttime={}&endtime={}",
        start.format("%Y_%m_%d_%H_%M_%S"),
        end.format("%Y_%m_%d_%H_%M_%S"),
    )
}

/// Connect to the NVR's RTSP server, handle Digest auth (with or without `qop`),
/// send `DESCRIBE`, and parse the returned SDP media tracks.
pub async fn probe_rtsp_describe(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    path_and_query: &str,
    timeout: Duration,
) -> Result<RtspMediaInfo, NvrError> {
    let rtsp_uri = format!("rtsp://{host}:{port}{path_and_query}");
    let user = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let uri_redacted = format!("rtsp://{user}:***@{host}:{port}{path_and_query}");
    let addr = format!("{host}:{port}");

    let stream = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| NvrError::Timeout(format!("connecting to RTSP {addr}")))??;
    let mut reader = BufReader::new(stream);

    let (status, headers, body) = tokio::time::timeout(
        timeout,
        send_describe(&mut reader, &rtsp_uri, 1, None),
    )
    .await
    .map_err(|_| NvrError::Timeout(format!("RTSP DESCRIBE to {addr}")))??;

    let sdp = if status == 401 {
        let auth_hdr = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("www-authenticate"))
            .map(|(_, v)| v.as_str())
            .ok_or(NvrError::Unauthorized)?;
        let challenge = parse_www_authenticate(auth_hdr).ok_or(NvrError::Unauthorized)?;
        let cnonce = random_cnonce();
        let auth_val = build_authorization(
            &challenge,
            username,
            password,
            "DESCRIBE",
            &rtsp_uri,
            1,
            &cnonce,
        );

        let second = tokio::time::timeout(
            timeout,
            send_describe(&mut reader, &rtsp_uri, 2, Some(&auth_val)),
        )
        .await
        .map_err(|_| NvrError::Timeout(format!("authenticated RTSP DESCRIBE to {addr}")))?;

        let (st2, _, b2) = match second {
            Ok(res) => res,
            Err(_) => {
                // Reconnect once if the RTSP server closed the socket after 401.
                let stream2 = tokio::time::timeout(timeout, TcpStream::connect(&addr))
                    .await
                    .map_err(|_| NvrError::Timeout(format!("reconnecting RTSP {addr}")))??;
                let mut reader2 = BufReader::new(stream2);
                tokio::time::timeout(
                    timeout,
                    send_describe(&mut reader2, &rtsp_uri, 2, Some(&auth_val)),
                )
                .await
                .map_err(|_| NvrError::Timeout(format!("reconnected RTSP DESCRIBE to {addr}")))??
            }
        };

        if st2 == 401 {
            return Err(NvrError::Unauthorized);
        }
        if st2 != 200 {
            return Err(NvrError::Rtsp(format!("RTSP DESCRIBE returned status {st2}")));
        }
        b2
    } else if status == 200 {
        body
    } else {
        return Err(NvrError::Rtsp(format!(
            "RTSP DESCRIBE returned status {status}"
        )));
    };

    Ok(parse_sdp_media_info(&uri_redacted, &sdp))
}

async fn send_describe(
    reader: &mut BufReader<TcpStream>,
    rtsp_uri: &str,
    cseq: u32,
    authorization: Option<&str>,
) -> Result<(u16, Vec<(String, String)>, String), NvrError> {
    let mut req = format!(
        "DESCRIBE {rtsp_uri} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: SmartPSS-Linux/0.1\r\nAccept: application/sdp\r\n"
    );
    if let Some(auth) = authorization {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");

    reader.get_mut().write_all(req.as_bytes()).await?;

    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line).await?;
    if n == 0 {
        return Err(NvrError::Rtsp("RTSP server closed connection".into()));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| NvrError::Rtsp(format!("invalid RTSP status line: {}", status_line.trim())))?;

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let read_n = reader.read_line(&mut line).await?;
        if read_n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }

    let body = if content_length > 0 {
        let mut buf = vec![0u8; content_length.min(512 * 1024)];
        reader.read_exact(&mut buf).await?;
        String::from_utf8_lossy(&buf).into_owned()
    } else {
        String::new()
    };

    Ok((status, headers, body))
}

/// Extract primary video and audio codecs + RTP clock rates from an SDP description.
pub fn parse_sdp_media_info(uri_redacted: &str, sdp: &str) -> RtspMediaInfo {
    #[derive(Clone, Copy)]
    enum Section {
        Session,
        Video,
        Audio,
        Other,
    }

    let mut section = Section::Session;
    let mut video_pts: Vec<String> = Vec::new();
    let mut audio_pts: Vec<String> = Vec::new();
    let mut video_rtpmap: HashMap<String, (String, Option<u32>)> = HashMap::new();
    let mut audio_rtpmap: HashMap<String, (String, Option<u32>)> = HashMap::new();

    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if let Some(m) = line.strip_prefix("m=") {
            let mut parts = m.split_whitespace();
            let media_type = parts.next().unwrap_or("");
            let _port = parts.next();
            let _proto = parts.next();
            let fmts: Vec<String> = parts.map(str::to_string).collect();
            match media_type {
                "video" => {
                    section = Section::Video;
                    video_pts.extend(fmts);
                }
                "audio" => {
                    section = Section::Audio;
                    audio_pts.extend(fmts);
                }
                _ => section = Section::Other,
            }
        } else if let Some(attr) = line.strip_prefix("a=rtpmap:") {
            if let Some((pt, encoding)) = attr.split_once(' ') {
                let mut enc_parts = encoding.trim().split('/');
                let codec = enc_parts.next().unwrap_or("").trim().to_string();
                let clock = enc_parts.next().and_then(|r| r.trim().parse::<u32>().ok());
                match section {
                    Section::Video => {
                        video_rtpmap.insert(pt.trim().to_string(), (codec, clock));
                    }
                    Section::Audio => {
                        audio_rtpmap.insert(pt.trim().to_string(), (codec, clock));
                    }
                    _ => {}
                }
            }
        }
    }

    let (video_codec, video_clock_rate) = pick_codec(&video_pts, &video_rtpmap, true);
    let (audio_codec, audio_clock_rate) = pick_codec(&audio_pts, &audio_rtpmap, false);

    RtspMediaInfo {
        uri_redacted: uri_redacted.to_string(),
        video_codec,
        video_clock_rate,
        audio_codec,
        audio_clock_rate,
        raw_sdp: sdp.to_string(),
    }
}

fn pick_codec(
    pts: &[String],
    rtpmap: &HashMap<String, (String, Option<u32>)>,
    is_video: bool,
) -> (Option<String>, Option<u32>) {
    for pt in pts {
        if let Some((codec, rate)) = rtpmap.get(pt) {
            return (Some(codec.clone()), *rate);
        }
    }
    if let Some((codec, rate)) = rtpmap.values().next() {
        return (Some(codec.clone()), *rate);
    }
    if !is_video {
        for pt in pts {
            match pt.as_str() {
                "0" => return (Some("PCMU".into()), Some(8000)),
                "8" => return (Some("PCMA".into()), Some(8000)),
                _ => {}
            }
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_h265_and_pcmu_sdp() {
        let sdp = "\
v=0\r\n\
o=- 2251938844 2251938844 IN IP4 192.168.1.100\r\n\
s=Media Server\r\n\
m=video 0 RTP/AVP 98\r\n\
a=rtpmap:98 H265/90000\r\n\
a=control:trackID=0\r\n\
m=audio 0 RTP/AVP 0\r\n\
a=rtpmap:0 PCMU/8000\r\n\
a=control:trackID=1\r\n";

        let info = parse_sdp_media_info("rtsp://admin:***@192.168.1.100:554/cam/realmonitor", sdp);
        assert_eq!(info.video_codec.as_deref(), Some("H265"));
        assert_eq!(info.video_clock_rate, Some(90000));
        assert_eq!(info.audio_codec.as_deref(), Some("PCMU"));
        assert_eq!(info.audio_clock_rate, Some(8000));
    }

    #[test]
    fn redacted_url_never_contains_password() {
        let url = rtsp_live_url_redacted("192.168.1.100", 554, "admin", 3, StreamSubtype::Sub);
        assert_eq!(
            url,
            "rtsp://admin:***@192.168.1.100:554/cam/realmonitor?channel=3&subtype=1"
        );
    }
}
