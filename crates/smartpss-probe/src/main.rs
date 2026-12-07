use chrono::{Local, NaiveDate, NaiveDateTime};
use nvr_proto::discovery::discover_nvrs;
use nvr_proto::{NvrClient, NvrConfig, NvrError, StreamSubtype};
use serde_json::json;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Debug)]
struct GlobalOpts {
    host: String,
    http_port: u16,
    rtsp_port: u16,
    username: String,
    password_env: String,
    password_cli: Option<String>,
    json: bool,
}

impl Default for GlobalOpts {
    fn default() -> Self {
        Self {
            host: std::env::var("NVR_HOST").unwrap_or_else(|_| "192.168.1.100".into()),
            http_port: std::env::var("NVR_HTTP_PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(80),
            rtsp_port: std::env::var("NVR_RTSP_PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(554),
            username: std::env::var("NVR_USER").unwrap_or_else(|_| "admin".into()),
            password_env: "NVR_PASSWORD".into(),
            password_cli: None,
            json: false,
        }
    }
}

#[derive(Debug)]
enum Command {
    Discover {
        subnet: Option<String>,
    },
    Info,
    Channels,
    Storage,
    Timeline {
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
    },
    Rtsp {
        channel: u8,
        subtype: StreamSubtype,
    },
    Snapshot {
        channel: u8,
        out: PathBuf,
    },
    Export {
        channel: u8,
        start: NaiveDateTime,
        end: NaiveDateTime,
        out: PathBuf,
        subtype: StreamSubtype,
    },
    All {
        channel: u8,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(io::stderr)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let (opts, cmd) = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(msg) => {
            eprintln!("error: {msg}\n");
            print_usage();
            return ExitCode::from(2);
        }
    };

    if let Err(err) = run(opts, cmd).await {
        eprintln!("error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(opts: GlobalOpts, cmd: Command) -> Result<(), String> {
    if let Command::Discover { subnet } = cmd {
        let found = discover_nvrs(subnet.as_deref(), Duration::from_secs(2)).await;
        if opts.json {
            println!("{}", serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?);
        } else if found.is_empty() {
            println!("No Dahua NVRs discovered.");
        } else {
            println!("Discovered {} NVR(s):", found.len());
            for nvr in &found {
                println!(
                    "  - {} | model={} | http={} rtsp={} tcp={} | via {}",
                    nvr.ip,
                    nvr.device_type.as_deref().unwrap_or("unknown"),
                    nvr.http_port,
                    nvr.rtsp_port,
                    nvr.tcp_port,
                    nvr.source
                );
            }
        }
        return Ok(());
    }

    let password = resolve_password(&opts)?;
    let client = NvrClient::new(NvrConfig {
        host: opts.host.clone(),
        http_port: opts.http_port,
        rtsp_port: opts.rtsp_port,
        username: opts.username.clone(),
        password,
    });

    match cmd {
        Command::Discover { .. } => unreachable!(),
        Command::Info => {
            let info = client.system_info().await.map_err(fmt_err)?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "web_ui_url": client.web_ui_url(),
                        "system_info": info
                    }))
                    .map_err(|e| e.to_string())?
                );
            } else {
                println!("Web UI URL:       {}", client.web_ui_url());
                println!(
                    "Device Type:      {}",
                    info.device_type.as_deref().unwrap_or("unknown")
                );
                println!(
                    "Serial Number:    {}",
                    info.serial_number.as_deref().unwrap_or("unknown")
                );
                println!(
                    "Hardware Version: {}",
                    info.hardware_version.as_deref().unwrap_or("unknown")
                );
                println!(
                    "Software Version: {}",
                    info.software_version.as_deref().unwrap_or("unknown")
                );
            }
        }
        Command::Channels => {
            let channels = client.channels().await.map_err(fmt_err)?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&channels).map_err(|e| e.to_string())?
                );
            } else {
                println!("Found {} channel(s):", channels.len());
                for ch in &channels {
                    println!("  [{}] {}", ch.channel, ch.name);
                    if let Some(m) = &ch.main_stream {
                        println!("      Main: {}  ({})", fmt_profile(m), ch.live_main_rtsp);
                    } else {
                        println!("      Main: ({})", ch.live_main_rtsp);
                    }
                    if let Some(s) = &ch.sub_stream {
                        println!("      Sub:  {}  ({})", fmt_profile(s), ch.live_sub_rtsp);
                    } else {
                        println!("      Sub:  ({})", ch.live_sub_rtsp);
                    }
                }
            }
        }
        Command::Storage => {
            let drives = client.storage_info().await.map_err(fmt_err)?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&drives).map_err(|e| e.to_string())?
                );
            } else {
                println!("Storage drives ({}):", drives.len());
                for d in &drives {
                    println!(
                        "  {} | state={} | used={} / {}",
                        d.name,
                        d.state,
                        fmt_bytes(d.used_bytes),
                        fmt_bytes(d.total_bytes)
                    );
                }
            }
        }
        Command::Timeline {
            channel,
            start,
            end,
        } => {
            let segs = client
                .query_recordings(channel, start, end)
                .await
                .map_err(fmt_err)?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&segs).map_err(|e| e.to_string())?
                );
            } else {
                print_timeline_summary(channel, start, end, &segs);
            }
        }
        Command::Rtsp { channel, subtype } => {
            let info = client
                .probe_live_rtsp(channel, subtype)
                .await
                .map_err(fmt_err)?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?
                );
            } else {
                println!("URI:         {}", info.uri_redacted);
                println!(
                    "Video codec: {} ({} Hz)",
                    info.video_codec.as_deref().unwrap_or("none"),
                    info.video_clock_rate
                        .map(|r| r.to_string())
                        .unwrap_or_else(|| "-".into())
                );
                println!(
                    "Audio codec: {} ({} Hz)",
                    info.audio_codec.as_deref().unwrap_or("none"),
                    info.audio_clock_rate
                        .map(|r| r.to_string())
                        .unwrap_or_else(|| "-".into())
                );
            }
        }
        Command::Snapshot { channel, out } => {
            let bytes = client.snapshot(channel).await.map_err(fmt_err)?;
            tokio::fs::write(&out, &bytes)
                .await
                .map_err(|e| format!("failed to write {}: {e}", out.display()))?;
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "channel": channel,
                        "output": out,
                        "bytes": bytes.len()
                    }))
                    .map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Saved channel {channel} snapshot ({}) to {}",
                    fmt_bytes(bytes.len() as u64),
                    out.display()
                );
            }
        }
        Command::Export {
            channel,
            start,
            end,
            out,
            subtype,
        } => {
            let res = client
                .export_clip_mp4(channel, start, end, subtype, &out, |done, total| {
                    if !opts.json {
                        if let Some(t) = total {
                            eprint!("\rDownloading clip: {} / {}", fmt_bytes(done), fmt_bytes(t));
                        } else {
                            eprint!("\rDownloading clip: {}", fmt_bytes(done));
                        }
                    }
                })
                .await
                .map_err(fmt_err)?;
            if !opts.json {
                eprintln!();
                println!(
                    "Exported {} ({}, source={}, remuxed={})",
                    res.output_path.display(),
                    fmt_bytes(res.bytes_downloaded),
                    res.source_format,
                    res.remuxed
                );
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
                );
            }
        }
        Command::All { channel } => {
            let today = Local::now().date_naive();
            let start = today.and_hms_opt(0, 0, 0).expect("valid start");
            let end = today.and_hms_opt(23, 59, 59).expect("valid end");

            let info = client.system_info().await.map_err(fmt_err)?;
            let channels = client.channels().await.map_err(fmt_err)?;
            let storage = client.storage_info().await.map_err(fmt_err)?;
            let rtsp_sub = client
                .probe_live_rtsp(channel, StreamSubtype::Sub)
                .await
                .map_err(fmt_err)?;
            let rtsp_main = client
                .probe_live_rtsp(channel, StreamSubtype::Main)
                .await
                .map_err(fmt_err)?;
            let timeline = client
                .query_recordings(channel, start, end)
                .await
                .map_err(fmt_err)?;

            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "web_ui_url": client.web_ui_url(),
                        "system_info": info,
                        "channels": channels,
                        "storage": storage,
                        "rtsp_sub": rtsp_sub,
                        "rtsp_main": rtsp_main,
                        "timeline_today": timeline,
                    }))
                    .map_err(|e| e.to_string())?
                );
            } else {
                println!("=== SmartPSS-Linux Phase 1 Probe ===");
                println!("Web UI:  {}", client.web_ui_url());
                println!(
                    "Model:   {} | FW: {} | S/N: {}",
                    info.device_type.as_deref().unwrap_or("unknown"),
                    info.software_version.as_deref().unwrap_or("unknown"),
                    info.serial_number.as_deref().unwrap_or("unknown")
                );
                println!("\n--- Channels ({}) ---", channels.len());
                for ch in &channels {
                    let main_desc = ch
                        .main_stream
                        .as_ref()
                        .map(fmt_profile)
                        .unwrap_or_else(|| "n/a".into());
                    let sub_desc = ch
                        .sub_stream
                        .as_ref()
                        .map(fmt_profile)
                        .unwrap_or_else(|| "n/a".into());
                    println!("  Ch {}: {} | Main: {} | Sub: {}", ch.channel, ch.name, main_desc, sub_desc);
                }
                println!("\n--- Storage ({}) ---", storage.len());
                for d in &storage {
                    println!(
                        "  {} | state={} | used={} / {}",
                        d.name,
                        d.state,
                        fmt_bytes(d.used_bytes),
                        fmt_bytes(d.total_bytes)
                    );
                }
                println!("\n--- RTSP Probe (Ch {channel}) ---");
                println!(
                    "  Sub:  video={} audio={}",
                    rtsp_sub.video_codec.as_deref().unwrap_or("none"),
                    rtsp_sub.audio_codec.as_deref().unwrap_or("none")
                );
                println!(
                    "  Main: video={} audio={}",
                    rtsp_main.video_codec.as_deref().unwrap_or("none"),
                    rtsp_main.audio_codec.as_deref().unwrap_or("none")
                );
                println!();
                print_timeline_summary(channel, start, end, &timeline);
            }
        }
    }

    Ok(())
}

fn print_timeline_summary(
    channel: u8,
    start: NaiveDateTime,
    end: NaiveDateTime,
    segs: &[nvr_proto::RecordingSegment],
) {
    let total_secs: i64 = segs
        .iter()
        .map(|s| (s.end_time - s.start_time).num_seconds().max(0))
        .sum();
    let total_bytes: u64 = segs.iter().map(|s| s.length_bytes).sum();
    println!(
        "Timeline Ch {channel} ({} .. {}): {} segment(s), {} total duration, {}",
        start.format("%Y-%m-%d %H:%M:%S"),
        end.format("%Y-%m-%d %H:%M:%S"),
        segs.len(),
        fmt_duration(total_secs),
        fmt_bytes(total_bytes)
    );
    let show = |s: &nvr_proto::RecordingSegment| {
        println!(
            "  {} -> {} | {:?} | {} | {}",
            s.start_time.format("%H:%M:%S"),
            s.end_time.format("%H:%M:%S"),
            s.kind,
            fmt_bytes(s.length_bytes),
            s.file_type
        );
    };
    if segs.len() <= 6 {
        for s in segs {
            show(s);
        }
    } else {
        for s in &segs[..3] {
            show(s);
        }
        println!("  ... ({} more segment(s)) ...", segs.len() - 6);
        for s in &segs[segs.len() - 3..] {
            show(s);
        }
    }
}

fn fmt_profile(p: &nvr_proto::EncodeProfile) -> String {
    let codec = p.compression.as_deref().unwrap_or("?");
    let res = match (p.width, p.height) {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "?x?".into(),
    };
    let fps = p
        .fps
        .map(|f| format!("{f:.0}fps"))
        .unwrap_or_else(|| "?fps".into());
    let audio = match (p.audio_enabled, p.audio_compression.as_deref()) {
        (Some(true), Some(ac)) => format!(" +audio({ac})"),
        (Some(true), None) => " +audio".into(),
        _ => String::new(),
    };
    format!("{codec} {res} {fps}{audio}")
}

fn fmt_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let v = b as f64;
    if v >= TB {
        format!("{:.2} TiB", v / TB)
    } else if v >= GB {
        format!("{:.2} GiB", v / GB)
    } else if v >= MB {
        format!("{:.2} MiB", v / MB)
    } else if v >= KB {
        format!("{:.1} KiB", v / KB)
    } else {
        format!("{b} B")
    }
}

fn fmt_duration(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}h:{m:02}m:{s:02}s")
}

fn fmt_err(err: NvrError) -> String {
    err.to_string()
}

fn resolve_password(opts: &GlobalOpts) -> Result<String, String> {
    if let Some(p) = &opts.password_cli {
        return Ok(p.clone());
    }
    if let Ok(p) = std::env::var(&opts.password_env) {
        if !p.is_empty() {
            return Ok(p);
        }
    }
    if io::stdin().is_terminal() {
        eprint!(
            "Enter NVR password for {}@{} (note: input will be visible; prefer {}=...): ",
            opts.username, opts.host, opts.password_env
        );
    }
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("failed reading password from stdin: {e}"))?;
    let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_string();
    if trimmed.is_empty() {
        return Err(format!(
            "missing password; set {} or pass --password",
            opts.password_env
        ));
    }
    Ok(trimmed)
}

fn parse_args(args: &[String]) -> Result<(GlobalOpts, Command), String> {
    let mut opts = GlobalOpts::default();
    let mut positional: Vec<String> = Vec::new();
    let mut sub_opts: Vec<(String, String)> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--json" => {
                opts.json = true;
                i += 1;
            }
            "--host" => {
                opts.host = next_val(args, &mut i, "--host")?;
            }
            "--http-port" => {
                let v = next_val(args, &mut i, "--http-port")?;
                opts.http_port = v.parse().map_err(|_| format!("invalid --http-port '{v}'"))?;
            }
            "--rtsp-port" => {
                let v = next_val(args, &mut i, "--rtsp-port")?;
                opts.rtsp_port = v.parse().map_err(|_| format!("invalid --rtsp-port '{v}'"))?;
            }
            "--user" => {
                opts.username = next_val(args, &mut i, "--user")?;
            }
            "--password-env" => {
                opts.password_env = next_val(args, &mut i, "--password-env")?;
            }
            "--password" => {
                opts.password_cli = Some(next_val(args, &mut i, "--password")?);
            }
            "--subnet" | "--channel" | "--date" | "--start" | "--end" | "--out" | "--subtype" => {
                let key = a.clone();
                let val = next_val(args, &mut i, &key)?;
                sub_opts.push((key, val));
            }
            _ if a.starts_with('-') => {
                return Err(format!("unknown option: {a}"));
            }
            _ => {
                positional.push(a.clone());
                i += 1;
            }
        }
    }

    let sub = positional
        .first()
        .ok_or_else(|| "missing subcommand".to_string())?
        .as_str();
    if positional.len() > 1 {
        return Err(format!("unexpected positional argument: {}", positional[1]));
    }

    let find_opt = |name: &str| -> Option<String> {
        sub_opts
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let parse_channel = |default: Option<u8>| -> Result<u8, String> {
        match find_opt("--channel") {
            Some(v) => v
                .parse::<u8>()
                .ok()
                .filter(|c| *c >= 1)
                .ok_or_else(|| format!("invalid --channel '{v}' (expected >= 1)")),
            None => default.ok_or_else(|| "missing required --channel".to_string()),
        }
    };
    let parse_subtype = || -> Result<StreamSubtype, String> {
        match find_opt("--subtype").as_deref() {
            None | Some("sub") => Ok(StreamSubtype::Sub),
            Some("main") => Ok(StreamSubtype::Main),
            Some(other) => Err(format!("invalid --subtype '{other}' (expected main|sub)")),
        }
    };

    let cmd = match sub {
        "discover" => Command::Discover {
            subnet: find_opt("--subnet"),
        },
        "info" => Command::Info,
        "channels" => Command::Channels,
        "storage" => Command::Storage,
        "timeline" => {
            let channel = parse_channel(None)?;
            let (start, end) = if let Some(date_str) = find_opt("--date") {
                let d = NaiveDate::parse_from_str(&date_str, "%Y-%m-%d")
                    .map_err(|_| format!("invalid --date '{date_str}' (expected YYYY-MM-DD)"))?;
                (
                    d.and_hms_opt(0, 0, 0).expect("valid"),
                    d.and_hms_opt(23, 59, 59).expect("valid"),
                )
            } else if find_opt("--start").is_some() || find_opt("--end").is_some() {
                let s = parse_dt(&find_opt("--start").ok_or("missing --start")?, "--start")?;
                let e = parse_dt(&find_opt("--end").ok_or("missing --end")?, "--end")?;
                (s, e)
            } else {
                let d = Local::now().date_naive();
                (
                    d.and_hms_opt(0, 0, 0).expect("valid"),
                    d.and_hms_opt(23, 59, 59).expect("valid"),
                )
            };
            Command::Timeline {
                channel,
                start,
                end,
            }
        }
        "rtsp" => Command::Rtsp {
            channel: parse_channel(None)?,
            subtype: parse_subtype()?,
        },
        "snapshot" => Command::Snapshot {
            channel: parse_channel(None)?,
            out: PathBuf::from(find_opt("--out").ok_or("missing required --out")?),
        },
        "export" => {
            let channel = parse_channel(None)?;
            let start = parse_dt(&find_opt("--start").ok_or("missing --start")?, "--start")?;
            let end = parse_dt(&find_opt("--end").ok_or("missing --end")?, "--end")?;
            let out = PathBuf::from(find_opt("--out").ok_or("missing required --out")?);
            let subtype = match find_opt("--subtype").as_deref() {
                None | Some("main") => StreamSubtype::Main,
                Some("sub") => StreamSubtype::Sub,
                Some(other) => return Err(format!("invalid --subtype '{other}' (expected main|sub)")),
            };
            Command::Export {
                channel,
                start,
                end,
                out,
                subtype,
            }
        }
        "all" => Command::All {
            channel: parse_channel(Some(1))?,
        },
        other => return Err(format!("unknown subcommand: {other}")),
    };

    Ok((opts, cmd))
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    let val = args
        .get(*i + 1)
        .ok_or_else(|| format!("missing value for {flag}"))?
        .clone();
    *i += 2;
    Ok(val)
}

fn parse_dt(raw: &str, flag: &str) -> Result<NaiveDateTime, String> {
    NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S"))
        .map_err(|_| format!("invalid {flag} '{raw}' (expected \"YYYY-MM-DD HH:MM:SS\")"))
}

fn print_usage() {
    println!(
        "smartpss-probe - Phase 1 Dahua NVR verification CLI (SmartPSS-Linux)

USAGE:
  smartpss-probe [GLOBAL OPTIONS] <SUBCOMMAND> [SUBCOMMAND OPTIONS]

GLOBAL OPTIONS:
  --host <IP>            NVR IP or hostname (default: $NVR_HOST or 192.168.1.100)
  --http-port <PORT>     HTTP port (default: $NVR_HTTP_PORT or 80)
  --rtsp-port <PORT>     RTSP port (default: $NVR_RTSP_PORT or 554)
  --user <USER>          NVR username (default: $NVR_USER or admin)
  --password-env <VAR>   Env var containing password (default: NVR_PASSWORD)
  --password <PASS>      Password literal (prefer --password-env)
  --json                 Emit structured JSON output
  -h, --help             Print this help message

SUBCOMMANDS:
  discover [--subnet 192.168.1]
      Discover Dahua NVRs via DHIP multicast + optional /24 scan (no auth)

  info
      Query NVR model, serial number, firmware version, and Web UI URL

  channels
      List channels (1..N), names, Main/Sub encode settings, and redacted RTSP URLs

  storage
      List NVR hard drives, capacity, used space, and status

  timeline --channel <1..8> [--date YYYY-MM-DD | --start \"YYYY-MM-DD HH:MM:SS\" --end \"YYYY-MM-DD HH:MM:SS\"]
      Query recording timeline segments for a channel (defaults to today)

  rtsp --channel <1..8> [--subtype main|sub]
      Run RTSP DESCRIBE with Digest auth and print SDP video/audio codecs

  snapshot --channel <1..8> --out <file.jpg>
      Download a live JPEG snapshot for a channel

  export --channel <1..8> --start \"YYYY-MM-DD HH:MM:SS\" --end \"YYYY-MM-DD HH:MM:SS\" --out <clip.mp4> [--subtype main|sub]
      Download a recorded clip via loadfile.cgi and export a playable .mp4

  all [--channel 1]
      Run info, channels, storage, rtsp (sub + main), and today's timeline in one pass"
    );
}
