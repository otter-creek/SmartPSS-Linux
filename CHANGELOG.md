# Changelog

All notable changes to **SmartPSS-Linux** are documented in this file.
Versioning follows [Semantic Versioning (SemVer)](https://semver.org/): `MAJOR.MINOR.PATCH`.

## [0.2.0] - 2026-12-07
### Added
- First public GitHub release under the MIT License (`LICENSE`).
- Added `config.example.toml` configuration template and expanded `.gitignore` for local configs, secrets, logs, databases, and build artifacts.
- Added `NVR_HOST`, `NVR_HTTP_PORT`, `NVR_RTSP_PORT`, and `NVR_USER` environment variable fallbacks to `smartpss-probe`.
- Sanitized example IP addresses (`192.168.1.100`), test realm/nonce fixtures, and regenerated `USER_MANUAL.pdf`.

## [0.1.3] - 2026-11-27
### Fixed
- Replaced deprecated `gtk4::CssProvider::load_from_data` with `load_from_string` in `crates/smartpss-linux/src/main.rs`.
- Removed unused `picture` struct field warning in `crates/smartpss-linux/src/playback_view.rs`.

## [0.1.2] - 2026-11-27
### Fixed
- Added `--disable-rofiles-fuse` to `scripts/build-flatpak.sh` to prevent `bwrap` / `rofiles-fuse` `Permission denied` build errors.

## [0.1.1] - 2026-11-27
### Fixed
- Fixed `SIGABRT` crash on Connect caused by passing an integer to GStreamer `queue`'s `GstQueueLeaky` enum property (`leaky`).
- Attached the GStreamer audio pipeline branch dynamically only when a camera provides an audio stream, preventing preroll stalls on video-only channels.
- Fixed `"Playback error: Not Found"` (RTSP `404`) when seeking on the timeline by clamping `starttime`/`endtime` to actual recorded footage and adding automatic fallback across Dahua RTSP playback URL variants (no-`subtype`, `subtype` before `starttime`, and direct `FilePath`).

### Added
- Formatted User Manual (`USER_MANUAL.md` and `USER_MANUAL.pdf`).
- Versioned window title (`SmartPSS-Linux vX.Y.Z`) and versioned Flatpak bundle filenames (`SmartPSS-Linux-vX.Y.Z-x86_64.flatpak`).

## [0.1.0] - 2026-11-24
### Added
- Initial release of `nvr-proto`, `smartpss-probe`, `nvr-media`, `smartpss-linux` (GTK4 + Libadwaita + GStreamer), and `x86_64` Flatpak packaging.
- 8-camera live video wall (sub-stream default), focused single-camera view with HD Main stream toggle, snapshots, live MP4 recording, per-camera playback timeline, `.mp4` snip/export, keyring credential storage, and one-click Open NVR Web UI.
