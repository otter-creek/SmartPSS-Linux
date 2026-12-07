# SmartPSS-Linux

Native Rust, GTK4, and GStreamer desktop client for Dahua NVRs (tested live on `DHI-NVR4108HS-8P-AI/ANZ`), packaged as an `x86_64` **Flatpak** for **Fedora** and **Debian/Ubuntu**.

## Features

* **8-Camera Live Video Wall:** Displays up to 8 cameras (`2×2`, `3×2`, `4×2`, `3×3`) using low-bandwidth sub-streams (`subtype=1`) with hardware-accelerated GStreamer decoding (`gtk4paintablesink`).
* **Focused Single-Camera View:** Click any camera tile to enlarge it, toggle **HD Main Stream (`subtype=0`)**, unmute audio, capture JPEG snapshots, or record a live `.mp4` clip.
* **Per-Camera Playback Timeline & Seeking:** Zoomable 24-hour recording timeline (`24h` / `6h` / `1h` / `15m`) querying NVR recordings via `mediaFileFind.cgi` with click-to-seek RTSP playback.
* **Snip & Export to `.mp4`:** Mark **In / Out** timestamps directly on the timeline, download the selected segment via `loadfile.cgi`, and losslessly remux H.265/H.264 `.dav` footage (+ G.711A → AAC audio) into a standard `.mp4`.
* **One-Click NVR Web UI:** Opens `http://<nvr_ip>:<port>/` in your browser for deep system administration.
* **Secure Credentials:** Saves NVR passwords in the Flatpak Secret Portal / system keyring (`oo7`), never plaintext files.

## Workspace Layout

* `crates/nvr-proto` — Pure-Rust async Dahua HTTP Digest CGI, RTSP Digest SDP, LAN discovery, timeline query, and MP4 export library.
* `crates/smartpss-probe` — CLI verification tool (`discover`, `info`, `channels`, `storage`, `timeline`, `rtsp`, `snapshot`, `export`, `all`).
* `crates/nvr-media` — GStreamer RTSP player (`gtk4paintablesink`) and live `.mp4` recorder.
* `crates/smartpss-linux` — GTK4 + Libadwaita desktop GUI application.
* `flatpak/`, `data/`, `scripts/build-flatpak.sh` — `x86_64` Flatpak manifest, desktop entry, AppStream metadata, icon, and one-command builder.
* `USER_MANUAL.md` / `USER_MANUAL.pdf` — End-user guide covering Live Wall and Playback/Export.

---

## Configuration

* **Desktop GUI (`smartpss-linux`):** Uses XDG config (`~/.config/smartpss-linux/profile.json`) for non-secret host/port/username and stores passwords in your desktop keyring via the Secret Portal.
* **CLI (`smartpss-probe`):** Copy `config.example.toml` for reference or set environment variables:

```bash
cp config.example.toml config.toml   # optional local reference (gitignored)
export NVR_HOST="192.168.1.100"
export NVR_USER="admin"
export NVR_PASSWORD="your-password"
```

---

## Building & Testing the Protocol Library and CLI

Prerequisites: Rust toolchain (`rustc` / `cargo`) and `ffmpeg` (for `.dav` → `.mp4` remuxing in `export`).

```bash
cargo test --workspace
cargo build --release --workspace
```

### Example `smartpss-probe` Usage

```bash
# Discover Dahua NVRs on the local subnet (no auth required)
./target/release/smartpss-probe discover --subnet 192.168.1

# Run full read-only diagnostics against your NVR
NVR_PASSWORD='your-password' ./target/release/smartpss-probe \
  --host 192.168.1.100 --user admin all --channel 1

# Export a 1-minute recorded snippet to .mp4
NVR_PASSWORD='your-password' ./target/release/smartpss-probe \
  --host 192.168.1.100 --user admin export --channel 1 \
  --start "2026-01-15 12:00:00" --end "2026-01-15 12:01:00" \
  --out ./clip.mp4
```

---

## Building the `x86_64` Flatpak (Fedora / Debian / Ubuntu)

Prerequisites:
* **Fedora:** `sudo dnf install flatpak flatpak-builder`
* **Debian / Ubuntu:** `sudo apt install flatpak flatpak-builder`

Run the build script (do **not** run as `root`/`sudo`):

```bash
chmod +x scripts/build-flatpak.sh
./scripts/build-flatpak.sh
```

This installs **SmartPSS-Linux** into your user Flatpak apps (`flatpak run org.smartpss.SmartPSSLinux`) and exports a portable `SmartPSS-Linux-v<version>-x86_64.flatpak` bundle.

On another target `x86_64` machine:

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user -y flathub org.gnome.Platform//51 org.freedesktop.Platform.codecs-extra//26.08-extra
flatpak install --user --reinstall -y SmartPSS-Linux-v0.2.0-x86_64.flatpak
```

## License

Licensed under the [MIT License](LICENSE).
