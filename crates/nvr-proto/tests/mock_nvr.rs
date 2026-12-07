use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use chrono::NaiveDateTime;
use nvr_proto::md5::md5_hex;
use nvr_proto::{NvrClient, NvrConfig, NvrError, RecordingKind, StreamSubtype};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;

const MOCK_USER: &str = "tester";
const MOCK_PASS: &str = "s3cr3t-pass";
const REALM: &str = "Login to mocknvr";
const HTTP_NONCE: &str = "mocknonce123456";

#[derive(Default)]
struct MockState {
    next_finder_id: u64,
    active_finders: HashMap<String, usize>,
    closed_finders: Vec<String>,
    destroyed_finders: Vec<String>,
    ts_clip_bytes: Vec<u8>,
}

fn parse_auth_kv(header_val: &str) -> Option<HashMap<String, String>> {
    let trimmed = header_val.trim();
    if trimmed.len() < 7 || !trimmed[..6].eq_ignore_ascii_case("digest") {
        return None;
    }
    let rest = trimmed[6..].trim();
    let mut map = HashMap::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        let key = rest[k_start..i].trim().to_ascii_lowercase();
        if i >= bytes.len() {
            break;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let s = rest[v_start..i].to_string();
            if i < bytes.len() {
                i += 1;
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            rest[v_start..i].trim().to_string()
        };
        map.insert(key, val);
    }
    Some(map)
}

fn verify_digest(
    auth_header: Option<&str>,
    method: &str,
    expected_uri: &str,
    nonce: &str,
    require_qop: bool,
) -> bool {
    let Some(hdr) = auth_header else {
        return false;
    };
    let Some(params) = parse_auth_kv(hdr) else {
        return false;
    };
    if params.get("username").map(String::as_str) != Some(MOCK_USER) {
        return false;
    }
    if params.get("realm").map(String::as_str) != Some(REALM) {
        return false;
    }
    if params.get("nonce").map(String::as_str) != Some(nonce) {
        return false;
    }
    if params.get("uri").map(String::as_str) != Some(expected_uri) {
        return false;
    }

    let ha1 = md5_hex(format!("{MOCK_USER}:{REALM}:{MOCK_PASS}").as_bytes());
    let ha2 = md5_hex(format!("{method}:{expected_uri}").as_bytes());
    let expected = if require_qop {
        let (Some(qop), Some(nc), Some(cnonce)) =
            (params.get("qop"), params.get("nc"), params.get("cnonce"))
        else {
            return false;
        };
        md5_hex(format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}").as_bytes())
    } else {
        md5_hex(format!("{ha1}:{nonce}:{ha2}").as_bytes())
    };

    params.get("response").map(String::as_str) == Some(expected.as_str())
}

fn unauthorized_http() -> axum::response::Response {
    let challenge = format!(
        r#"Digest realm="{REALM}", qop="auth", nonce="{HTTP_NONCE}", opaque="""#
    );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        "",
    )
        .into_response()
}

fn check_http_auth(headers: &HeaderMap, uri: &Uri) -> bool {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(uri.path());
    verify_digest(auth, "GET", path_and_query, HTTP_NONCE, true)
}

async fn handle_magic_box(
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    match q.get("action").map(String::as_str) {
        Some("getSystemInfo") => (
            StatusCode::OK,
            "deviceType=DHI-NVR4108HS-8P-AI/ANZ\r\nserialNumber=MOCKSN123456\r\nhardwareVersion=1.00\r\n",
        )
            .into_response(),
        Some("getSoftwareVersion") => (
            StatusCode::OK,
            "version=V4.002.0000000.5,build:2024-10-28\r\n",
        )
            .into_response(),
        _ => (StatusCode::BAD_REQUEST, "unknown action").into_response(),
    }
}

async fn handle_config_manager(
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    match q.get("name").map(String::as_str) {
        Some("ChannelTitle") => {
            let mut body = String::new();
            for i in 0..8 {
                body.push_str(&format!("table.ChannelTitle[{i}].Name=Cam {}\r\n", i + 1));
            }
            (StatusCode::OK, body).into_response()
        }
        Some("Encode") => {
            let mut body = String::new();
            for i in 0..8 {
                body.push_str(&format!(
                    "table.Encode[{i}].MainFormat[0].Video.Compression=H.265\r\n\
                     table.Encode[{i}].MainFormat[0].Video.Width=2560\r\n\
                     table.Encode[{i}].MainFormat[0].Video.Height=1440\r\n\
                     table.Encode[{i}].MainFormat[0].Video.FPS=20\r\n\
                     table.Encode[{i}].MainFormat[0].Video.BitRate=4096\r\n\
                     table.Encode[{i}].MainFormat[0].AudioEnable=true\r\n\
                     table.Encode[{i}].MainFormat[0].Audio.Compression=PCMU\r\n\
                     table.Encode[{i}].ExtraFormat[0].Video.Compression=H.264\r\n\
                     table.Encode[{i}].ExtraFormat[0].Video.Width=704\r\n\
                     table.Encode[{i}].ExtraFormat[0].Video.Height=576\r\n\
                     table.Encode[{i}].ExtraFormat[0].Video.FPS=15\r\n\
                     table.Encode[{i}].ExtraFormat[0].Video.BitRate=512\r\n"
                ));
            }
            (StatusCode::OK, body).into_response()
        }
        _ => (StatusCode::BAD_REQUEST, "unknown config").into_response(),
    }
}

async fn handle_storage(headers: HeaderMap, uri: Uri) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    let body = "\
list.info[0].Name=/dev/sda\r\n\
list.info[0].Detail[0].Path=/mnt/dvr/sda0\r\n\
list.info[0].Detail[0].TotalBytes=4000787030016.000000\r\n\
list.info[0].Detail[0].UsedBytes=1200000000000.000000\r\n\
list.info[0].State=Normal\r\n";
    (StatusCode::OK, body).into_response()
}

async fn handle_media_find(
    State(state): State<Arc<Mutex<MockState>>>,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    match q.get("action").map(String::as_str) {
        Some("factory.create") => {
            let mut st = state.lock().unwrap();
            st.next_finder_id += 1;
            let id = format!("obj_{}", st.next_finder_id);
            st.active_finders.insert(id.clone(), 0);
            (StatusCode::OK, format!("result={id}\r\n")).into_response()
        }
        Some("findFile") => (StatusCode::OK, "OK\r\n").into_response(),
        Some("findNextFile") => {
            let obj = q.get("object").cloned().unwrap_or_default();
            let count: usize = q
                .get("count")
                .and_then(|c| c.parse().ok())
                .unwrap_or(100);

            let mut st = state.lock().unwrap();
            let cursor = st.active_finders.get_mut(&obj).expect("active finder");
            let total = 120usize;
            let remaining = total.saturating_sub(*cursor);
            let batch = remaining.min(count);
            let start_idx = *cursor;
            *cursor += batch;

            let mut body = format!("found={batch}\r\n");
            for i in 0..batch {
                let abs = start_idx + i;
                let hour = abs / 60;
                let min = abs % 60;
                let end_min = (min + 1) % 60;
                let end_hour = hour + usize::from(min + 1 == 60);
                let flag = if abs == 5 { "Event" } else { "Timing" };
                body.push_str(&format!(
                    "items[{i}].Channel=1\r\n\
                     items[{i}].StartTime=2026-11-23 {hour:02}:{min:02}:00\r\n\
                     items[{i}].EndTime=2026-11-23 {end_hour:02}:{end_min:02}:00\r\n\
                     items[{i}].FilePath=/mnt/dvr/clip_{abs}.dav\r\n\
                     items[{i}].Length=1048576\r\n\
                     items[{i}].Type=dav\r\n\
                     items[{i}].VideoStream=Main\r\n\
                     items[{i}].Flags[0]={flag}\r\n"
                ));
                if abs == 5 {
                    body.push_str(&format!("items[{i}].Events[0]=VideoMotion\r\n"));
                }
            }
            (StatusCode::OK, body).into_response()
        }
        Some("close") => {
            let obj = q.get("object").cloned().unwrap_or_default();
            state.lock().unwrap().closed_finders.push(obj);
            (StatusCode::OK, "OK\r\n").into_response()
        }
        Some("destroy") => {
            let obj = q.get("object").cloned().unwrap_or_default();
            let mut st = state.lock().unwrap();
            st.active_finders.remove(&obj);
            st.destroyed_finders.push(obj);
            (StatusCode::OK, "OK\r\n").into_response()
        }
        _ => (StatusCode::BAD_REQUEST, "unknown mediaFileFind action").into_response(),
    }
}

async fn handle_snapshot(headers: HeaderMap, uri: Uri) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    let jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0xFF, 0xD9];
    (StatusCode::OK, jpeg).into_response()
}

async fn handle_loadfile(
    State(state): State<Arc<Mutex<MockState>>>,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if !check_http_auth(&headers, &uri) {
        return unauthorized_http();
    }
    match q.get("channel").map(String::as_str) {
        Some("1") => {
            // Minimal valid MP4 ftyp box to verify direct passthrough without remuxing.
            let mp4 = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2mp41".to_vec();
            (StatusCode::OK, mp4).into_response()
        }
        _ => {
            let bytes = state.lock().unwrap().ts_clip_bytes.clone();
            (StatusCode::OK, bytes).into_response()
        }
    }
}

async fn start_mock_http(ts_clip_bytes: Vec<u8>) -> (u16, Arc<Mutex<MockState>>) {
    let state = Arc::new(Mutex::new(MockState {
        ts_clip_bytes,
        ..Default::default()
    }));

    let app = Router::new()
        .route("/cgi-bin/magicBox.cgi", get(handle_magic_box))
        .route("/cgi-bin/configManager.cgi", get(handle_config_manager))
        .route("/cgi-bin/storageDevice.cgi", get(handle_storage))
        .route("/cgi-bin/mediaFileFind.cgi", get(handle_media_find))
        .route("/cgi-bin/snapshot.cgi", get(handle_snapshot))
        .route("/cgi-bin/loadfile.cgi", get(handle_loadfile))
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (port, state)
}

async fn start_mock_rtsp() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let rtsp_nonce = "mockrtspnonce123";
    let sdp = "\
v=0\r\n\
o=- 1 1 IN IP4 127.0.0.1\r\n\
s=Mock Dahua Stream\r\n\
m=video 0 RTP/AVP 98\r\n\
a=rtpmap:98 H265/90000\r\n\
m=audio 0 RTP/AVP 0\r\n\
a=rtpmap:0 PCMU/8000\r\n";

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let sdp = sdp.to_string();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                loop {
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let uri = parts.next().unwrap_or("").to_string();

                    let mut cseq = "1".to_string();
                    let mut auth_hdr = None;
                    loop {
                        let mut hline = String::new();
                        if reader.read_line(&mut hline).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let t = hline.trim_end_matches(&['\r', '\n'][..]);
                        if t.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = t.split_once(':') {
                            if k.eq_ignore_ascii_case("cseq") {
                                cseq = v.trim().to_string();
                            } else if k.eq_ignore_ascii_case("authorization") {
                                auth_hdr = Some(v.trim().to_string());
                            }
                        }
                    }

                    // Match Dahua RTSP Digest behavior (no qop).
                    if verify_digest(auth_hdr.as_deref(), &method, &uri, rtsp_nonce, false) {
                        let resp = format!(
                            "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",
                            sdp.len()
                        );
                        let _ = reader.get_mut().write_all(resp.as_bytes()).await;
                    } else {
                        let resp = format!(
                            "RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"{REALM}\", nonce=\"{rtsp_nonce}\"\r\n\r\n"
                        );
                        let _ = reader.get_mut().write_all(resp.as_bytes()).await;
                    }
                }
            });
        }
    });
    port
}

async fn make_sample_mpegts() -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=0.4",
            "-c:v",
            "mpeg2video",
            "-f",
            "mpegts",
            "pipe:1",
        ])
        .output()
        .await
        .expect("ffmpeg sample stream generation");
    assert!(out.status.success(), "ffmpeg failed generating sample ts");
    out.stdout
}

#[tokio::test]
async fn end_to_end_mock_nvr_client_and_rtsp() {
    let ts_clip = make_sample_mpegts().await;
    let (http_port, state) = start_mock_http(ts_clip).await;
    let rtsp_port = start_mock_rtsp().await;

    let cfg = NvrConfig {
        host: "127.0.0.1".into(),
        http_port,
        rtsp_port,
        username: MOCK_USER.into(),
        password: MOCK_PASS.into(),
    };
    let debug_str = format!("{cfg:?}");
    assert!(!debug_str.contains(MOCK_PASS));
    assert!(debug_str.contains("***"));

    let client = NvrClient::new(cfg);
    assert_eq!(client.web_ui_url(), format!("http://127.0.0.1:{http_port}/"));

    // 1. System Info
    let sys = client.system_info().await.unwrap();
    assert_eq!(sys.device_type.as_deref(), Some("DHI-NVR4108HS-8P-AI/ANZ"));
    assert_eq!(sys.serial_number.as_deref(), Some("MOCKSN123456"));
    assert_eq!(
        sys.software_version.as_deref(),
        Some("V4.002.0000000.5,build:2024-10-28")
    );

    // 2. Channels (all 8 + Main/Sub encode profiles)
    let channels = client.channels().await.unwrap();
    assert_eq!(channels.len(), 8);
    assert_eq!(channels[0].channel, 1);
    assert_eq!(channels[0].name, "Cam 1");
    assert_eq!(
        channels[0].main_stream.as_ref().unwrap().compression.as_deref(),
        Some("H.265")
    );
    assert_eq!(
        channels[0].sub_stream.as_ref().unwrap().width,
        Some(704)
    );
    assert!(!channels[0].live_main_rtsp.contains(MOCK_PASS));

    // 3. Storage
    let drives = client.storage_info().await.unwrap();
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].total_bytes, 4_000_787_030_016);
    assert_eq!(drives[0].state, "Normal");

    // 4. Paginated timeline query + guaranteed close/destroy cleanup
    let start = NaiveDateTime::parse_from_str("2026-11-23 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
    let end = NaiveDateTime::parse_from_str("2026-11-23 23:59:59", "%Y-%m-%d %H:%M:%S").unwrap();
    let segs = client.query_recordings(1, start, end).await.unwrap();
    assert_eq!(segs.len(), 120);
    assert_eq!(segs[0].kind, RecordingKind::Continuous);
    assert_eq!(segs[5].kind, RecordingKind::Motion);
    {
        let st = state.lock().unwrap();
        assert_eq!(st.closed_finders, vec!["obj_1"]);
        assert_eq!(st.destroyed_finders, vec!["obj_1"]);
        assert!(st.active_finders.is_empty());
    }

    // 5. Snapshot
    let snap = client.snapshot(1).await.unwrap();
    assert!(snap.starts_with(&[0xFF, 0xD8]));

    // 6. Export MP4 passthrough (channel 1) + ffmpeg remux (channel 2)
    let tmp_dir = std::env::temp_dir().join(format!("smartpss_test_{}", std::process::id()));
    tokio::fs::create_dir_all(&tmp_dir).await.unwrap();

    let mp4_pass = tmp_dir.join("pass.mp4");
    let exp1 = client
        .export_clip_mp4(1, start, end, StreamSubtype::Main, &mp4_pass, |_, _| {})
        .await
        .unwrap();
    assert_eq!(exp1.source_format, "mp4");
    assert!(!exp1.remuxed);
    assert!(tokio::fs::metadata(&mp4_pass).await.unwrap().len() > 8);

    let mp4_remux = tmp_dir.join("remux.mp4");
    let mut saw_progress = false;
    let exp2 = client
        .export_clip_mp4(2, start, end, StreamSubtype::Main, &mp4_remux, |d, _| {
            if d > 0 {
                saw_progress = true;
            }
        })
        .await
        .unwrap();
    assert!(saw_progress);
    assert!(exp2.remuxed);
    let remux_bytes = tokio::fs::read(&mp4_remux).await.unwrap();
    assert!(remux_bytes.len() > 32);
    assert_eq!(&remux_bytes[4..8], b"ftyp");

    // 7. RTSP DESCRIBE with no-qop Digest auth
    let rtsp_info = client
        .probe_live_rtsp(1, StreamSubtype::Main)
        .await
        .unwrap();
    assert_eq!(rtsp_info.video_codec.as_deref(), Some("H265"));
    assert_eq!(rtsp_info.video_clock_rate, Some(90000));
    assert_eq!(rtsp_info.audio_codec.as_deref(), Some("PCMU"));
    assert!(!rtsp_info.uri_redacted.contains(MOCK_PASS));

    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;

    // 8. Wrong password rejected cleanly on both HTTP and RTSP
    let bad_client = NvrClient::new(NvrConfig {
        host: "127.0.0.1".into(),
        http_port,
        rtsp_port,
        username: MOCK_USER.into(),
        password: "wrong-password".into(),
    });
    assert!(matches!(
        bad_client.system_info().await,
        Err(NvrError::Unauthorized)
    ));
    assert!(matches!(
        bad_client.probe_live_rtsp(1, StreamSubtype::Sub).await,
        Err(NvrError::Unauthorized)
    ));
}
