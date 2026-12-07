# SmartPSS-Linux User Manual

**SmartPSS-Linux** is a native Linux desktop client for Dahua NVRs (built for Fedora and Debian/Ubuntu via Flatpak). It provides an 8-camera live video wall, single-camera HD focus view, per-camera recording timelines, `.mp4` clip snipping/export, and one-click access to your NVR's Web UI.

---

## 1. Launching & Connecting to Your NVR

1. Open **SmartPSS-Linux** from your application menu (or run `flatpak run org.smartpss.SmartPSSLinux`).
2. When the **Connect to Dahua NVR** dialog appears:
   * Click **Auto-Discover on LAN** to scan your local network and automatically fill in the NVR IP and ports, **or** enter the **NVR IP** manually (e.g., `192.168.1.100`, HTTP Port `80`, RTSP Port `554`).
   * Enter your NVR **Username** and **Password**.
   * Leave **Save password in system keyring** checked to store your password securely in your desktop's system keyring (GNOME Keyring / KWallet) so you don't have to re-type it next time.
   * Click **Connect**.
3. You can reconnect or switch NVRs at any time using the **Connect NVR** button in the top-left header bar.

---

## 2. Live Video Wall & Single-Camera HD View

### Live Wall (Up to 8 Cameras)
* The **Live Wall** tab automatically loads your cameras using each camera's **Sub-stream** (lower resolution) so all feeds stay smooth with low CPU/network usage.
* Use the grid layout dropdown in the top-right (`2×2`, `3×2 (6)`, `4×2 (8)`, `3×3`) to choose how many tiles are shown per row.
* Click **Reconnect All** if your network drops temporarily and you want to refresh every tile.

### Enlarged Single-Camera View
* **Click any camera tile** on the Live Wall to open it full-window.
* Available controls along the top bar:
  * **← Video Wall** — Return to the multi-camera grid.
  * **HD Main Stream** — Toggle on to switch to the camera's full-resolution main stream (e.g., 6MP `3072×2048`), or toggle off to return to the sub-stream.
  * **Audio Muted / Audio On** — Unmute live audio on cameras equipped with a microphone.
  * **Snapshot** — Capture and save a JPEG still image of the current live feed.
  * **Record MP4 / Stop Recording** — Record a **live** clip directly from the currently viewed stream to a local `.mp4` file until you click **Stop Recording**.
  * **Timeline / Export** — Jump straight to the **Playback & Export** tab with this camera pre-selected.

---

## 3. Viewing Recordings & Exporting Snippets (`.mp4`)

This is the main workflow for finding recorded footage on your NVR's hard drive and saving a trimmed `.mp4` snippet to your computer.

### Step 1 — Open the Camera's Timeline
1. Switch to the **Playback & Export** tab in the top center of the window (or click **Timeline / Export** while viewing a camera in Focused Live View).
2. Select the desired camera from the **channel dropdown** (top-left, e.g., `Ch 1 • FRONT DOOR`).
3. Pick the date:
   * Use the **`◀`** and **`▶`** buttons to move backward or forward by one day, **or** type a date in `YYYY-MM-DD` format.
   * Click **Load Timeline**.

### Step 2 — Read & Zoom the Timeline
The horizontal timeline bar below the video shows all recordings stored on the NVR for that camera and day:

| Bar Color | Recording Type |
| :--- | :--- |
| **Blue** | Continuous / scheduled (loop) recording |
| **Orange** | Motion-triggered recording *(if enabled on the NVR)* |
| **Red** | Event / alarm recording |
| **Green** | Manual recording |

* Use the zoom buttons (**`24h`**, **`6h`**, **`1h`**, **`15m`**) at the top to zoom in around the red playhead line so you can pinpoint exact minutes and seconds.

### Step 3 — Seek & Review Footage
* **Click anywhere on the timeline** to move the red playhead to that time and start playing recorded footage from the NVR.
* Use **Pause / Resume** (bottom-left) to freeze or resume playback while finding the exact start/end moment.
* Check or uncheck **HD Main** to choose between full camera resolution (checked) and sub-stream (unchecked) for playback and export.

### Step 4 — Mark Your Snippet (`Set In` and `Set Out`)
1. Click the timeline at the moment you want your snippet to **begin**, then click **Set In**.
   * The start time box (`HH:MM:SS`) updates automatically.
2. Click the timeline at the moment you want your snippet to **end**, then click **Set Out**.
   * The end time box (`HH:MM:SS`) updates automatically, and a **green highlight band** appears on the timeline showing the exact range you selected.
3. *(Optional)* You can also type exact `HH:MM:SS` start and end times directly into the two time boxes next to **Set In** and **Set Out**.

### Step 5 — Export the Snippet to `.mp4`
1. Confirm **HD Main** is checked if you want full resolution (uncheck it if you prefer a smaller file size).
2. Click **Export Snip (.mp4)**.
3. Pick a folder and filename in the Save dialog (default name: `ch<N>_YYYYMMDD_HHMMSS-HHMMSS.mp4`) and click **Save**.
4. A progress bar appears at the bottom-right while the clip downloads from the NVR and is converted to a standard `.mp4`:
   * **Video** is copied losslessly (no re-encoding / no quality loss).
   * **Audio** (if the camera has a microphone) is automatically converted from Dahua's `G.711A` format into standard `AAC` so the `.mp4` plays in VLC, GNOME Videos, Windows, macOS, and phones.
5. A notification toast confirms when the `.mp4` file is ready.

> **Good to know about clip lengths:**
> * Dahua NVRs snap exported clips to video keyframe boundaries, so your saved `.mp4` may include a few extra seconds before your **In** time or after your **Out** time. This is normal and ensures the start of the clip isn't cut off.
> * Full-resolution 6MP main-stream footage is roughly **1.3 GiB per hour** (~22 MiB per minute). Keeping snippets to the specific few minutes you need makes downloads and exports much faster.

---

## 4. NVR System Settings (Web UI)

For system administration tasks (changing passwords, adjusting recording schedules, managing users, checking/formatting hard drives, or firmware updates), click **Open NVR Web UI** in the top-right corner of the header bar. This opens your NVR's built-in web interface in your default browser.

---

## 5. Quick Troubleshooting

* **Black tiles or playback won't decode (H.265 cameras):** Ensure the Flatpak codec extension is installed on the computer:
  ```bash
  flatpak install --user flathub org.freedesktop.Platform.codecs-extra//26.08-extra
  ```
  *(On Intel GPUs, also install `org.freedesktop.Platform.VAAPI.Intel//26.08` for hardware-accelerated decoding.)*
* **No recordings shown on a date:** Verify the date format is `YYYY-MM-DD`, click **Load Timeline**, and remember that loop recording overwrites the oldest days once the NVR hard drive fills up.
* **"Out time must be after In time":** Make sure your **Set Out** timestamp is later than your **Set In** timestamp (exports currently span within a single calendar day; for an event crossing midnight, export two clips: up to `23:59:59` and from `00:00:00`).
* **Collecting diagnostic logs:** Launch from a terminal to see live status and error details:
  ```bash
  RUST_LOG=info flatpak run org.smartpss.SmartPSSLinux
  ```
