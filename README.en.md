# Scan Station

[简体中文](./README.md) · **English**

[![PR Tests](https://github.com/luffyzhao/scan-station/actions/workflows/pr-tests.yml/badge.svg)](https://github.com/luffyzhao/scan-station/actions/workflows/pr-tests.yml)
[![Latest Release](https://img.shields.io/github/v/release/luffyzhao/scan-station?display_name=tag)](https://github.com/luffyzhao/scan-station/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey)](#quick-start)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

A multi-camera vision workstation built with **Vue 3, TypeScript, Tauri 2, and Rust**, featuring 1D barcode monitoring, reliable uploads, independent multi-channel recording, network stream ingestion, and offline Chinese voice announcements.

> The fixed monitor channel `a` handles live preview, barcode recognition, and uploads. Recorder channels can be added or removed dynamically, each with its own source, preview, and recording state. Monitoring and recording are independent and can be started or stopped separately.

## Features

- **Multi-channel video**: Local cameras and RTSP/RTMP/HLS/HTTP-FLV network streams, with independent MJPEG previews and connection states.
- **1D barcode monitoring**: YOLO detection, track management, adaptive ROI correction, and zedbar decoding for common 1D barcode formats.
- **Segmented multi-channel recording**: Independent H.264/fMP4 output for each recorder, rotated every 30 minutes. Completed fragments remain readable after an abnormal exit.
- **Reliable uploads**: Persistent SQLite tasks, crash recovery, idempotency keys, exponential backoff, dead-letter replay, and consecutive duplicate suppression.
- **Device request signing**: Machine registration, HMAC-SHA256 signatures, timestamp windows, and nonce-based replay protection, with Bearer Token compatibility.
- **Offline speech and observability**: sherpa-onnx Chinese TTS for upload results, an in-memory log drawer, and rotating file logs.
- **Desktop distribution**: Windows MSI and Linux DEB/AppImage packages, automatically built for GitHub Releases from version tags.

## Screenshots

| Main window | Recorders | Runtime logs |
| --- | --- | --- |
| ![Main window with channel A live preview, a 1280×1280 detection area, YOLO/ROI status, and upload activity](./static/screenshots/main-live.png) | ![Recorder drawer with independent previews, source settings, recorder management, and multi-channel recording](./static/screenshots/recorders-drawer.png) | ![Runtime log drawer with level counts, millisecond timestamps, modules, and incremental updates](./static/screenshots/logs-drawer.png) |

| Monitor source | Upload settings |
| --- | --- |
| ![Monitor source settings for local devices or network streams, capture formats, and manual parameters](./static/screenshots/modal-source.png) | ![Upload settings with hot-reloadable URL and uploaded, failed, skipped, queued, and dead-letter counts](./static/screenshots/modal-upload.png) |

## Contents

- [Quick Start](#quick-start)
- [Usage](#usage)
- [Camera Pipeline](#camera-pipeline)
- [Barcode Monitoring](#barcode-monitoring)
- [Barcode Uploads](#barcode-uploads)
- [Configuration](#configuration)
- [Runtime Logs](#runtime-logs)
- [Build and Release](#build-and-release)
- [Tauri API](#tauri-api)
- [Development and Verification](#development-and-verification)
- [Current Limitations](#current-limitations)
- [Open-Source Licenses](#open-source-licenses)

## Quick Start

### Requirements

- Rust stable, Node.js 24, and pnpm 10.
- System dependencies required by Tauri 2. Windows requires WebView2 and the MSVC C++ build tools.
- Windows or Ubuntu 24.04+. Other Linux distributions may require adjusting the system dependencies.
- A barcode model and Chinese TTS model. Missing models only produce warnings during development, but all model assets are required before packaging.

### Windows

Run the following in PowerShell:

```powershell
git clone https://github.com/luffyzhao/scan-station.git
cd scan-station
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

`setup-rust.ps1` detects and installs Rustup with the stable toolchain and the Visual Studio 2022 Build Tools C++ workload, skipping components that are already installed. `setup-ffmpeg.ps1` prepares FFmpeg 8.0 GPL shared libraries and libclang under `.vendor`, then generates a local `.cargo/config.toml`. It prefers an existing LLVM/libclang installation and otherwise uses libclang from the project-local wheel.

Neither `.vendor` nor the generated Cargo configuration is committed. Rerun the dependency scripts on a new machine or before CI packaging. The build script copies FFmpeg DLLs into the target directory, so development and tests do not require changes to the global `PATH`. The build-override optimization in `src-tauri/Cargo.toml` prevents stack overflows in unoptimized Windows bindgen build scripts.

### Ubuntu / Debian

```bash
git clone https://github.com/luffyzhao/scan-station.git
cd scan-station
pnpm install
bash scripts/setup-rust.sh
bash scripts/setup-ffmpeg.sh
pnpm tauri dev
```

- `setup-rust.sh` installs Rustup, Tauri 2 system dependencies such as WebKitGTK, `libasound2-dev` for rodio, and adds the current user to the `video` group. **Log out and back in** for the group change to take effect; otherwise, cameras may not open.
- `setup-ffmpeg.sh` downloads BtbN's FFmpeg 8.0 linux64-gpl-shared build into `.vendor/ffmpeg` and generates `src-tauri/.cargo/config.toml`. Ubuntu's FFmpeg 6.1 is incompatible with `ffmpeg-next 9.1`.
- The `cuda` feature is compiled only on Windows; Linux uses CPU inference. sherpa-onnx and rodio are enabled on both Windows and Linux for offline Chinese announcements.
- Platform packaging configuration is merged automatically: `tauri.windows.conf.json` (MSI + FFmpeg DLLs) and `tauri.linux.conf.json` (DEB / AppImage).

### Model Assets

The `models/` directory is not committed by default. The expected local layout is:

```text
models/
├─ barcode-yolo-1280.onnx
└─ sherpa-onnx-vits-zh-ll/
   ├─ model.onnx
   ├─ tokens.txt
   ├─ lexicon.txt
   └─ dict/
```

The barcode model takes 1280×1280 input. You can train and export an object-detection ONNX model with the [Ultralytics Platform](https://platform.ultralytics.com/):

```bash
yolo export model=your-barcode-model.pt format=onnx
```

Chinese speech uses a sherpa-onnx VITS model. Set `ttsModelDir` in `config.json` to use another model directory, `ttsSid` to select a speaker, and `ttsSpeed` to adjust the speaking rate. Missing models, initialization failures, or unavailable audio devices disable announcements without affecting recognition, uploads, or recording.

See [GitHub Tag Releases](#github-tag-releases) for the model archive and repository secrets required by release builds.

## Usage

### Startup and Initialization

The application uses a single window: the frameless main window is visible from startup, and the frontend `InitOverlay` covers it during initialization instead of opening a second window. The self-check reports four steps through `init-progress` events:

1. **Environment and dependencies**: Create and verify that the recording directory is writable, and check FFmpeg runtime libraries (missing libraries only produce a warning).
2. **Resource warmup**: Detect available H.264 encoders, then load and cache the barcode model.
3. **Configuration recovery**: Read `config.json`, replacing and persisting invalid values with their defaults.
4. **Device enumeration**: Enumerate and cache local cameras for the main window.

A failed self-check leaves the initialization overlay open with an error and offers retry or skip actions. Missing models or devices only produce warnings and do not block startup. Once initialization finishes, the overlay switches to the main window. AGPL-3.0 / GPL dependency notices are shown during initialization.

### Monitoring and Recording

- The main window shows channel A's preview, detection boxes, and upload results. The **Source** dialog configures either a local device or a network stream.
- The **Recorders** drawer in the top bar adds, configures, and removes recorder channels. Each channel can independently open or close its camera, start or stop recording, and open its recording directory.
- **Upload Settings** and **Runtime Logs** are also available from the top bar. The top-bar status summarizes active and recording channels.
- Channel A requests `1280×720 @ 30 FPS` by default, while recorders request `1920×1080 @ 30 FPS`. Actual output depends on the format returned by the device.
- Select a supported capture format or enter manual parameters. Changes take effect the next time the camera is opened. MJPEG is preferred under equivalent conditions and decoded to RGB24 by nokhwa.
- Recorder IDs, network stream URLs, and RTSP transports are persisted. Local device selections and manual capture parameters are not restored across restarts.

Each channel writes to a separate directory, rotating to a new fMP4 file every 30 minutes:

```text
Videos/ScanStation/recordings/recording-<channelId>-<timestamp>/
├─ segment-0001.mp4
├─ segment-0002.mp4
└─ ...
```

Segment rotation does not stop the capture or encoder threads. It finalizes the old file and rebuilds the encoding context so each new file starts with a keyframe. Every encoded packet becomes an independent fragment. Timestamps are based on capture time, so dropped frames do not shorten the recording. A normal stop drains remaining packets and writes the trailer. After an abnormal exit, completed fragments remain readable without a trailer, although unfinished trailing data may be lost.

## Camera Pipeline

![Camera capture and distribution pipeline](./static/camera-pipeline.svg)

State is represented by a `channels[]` list with stable `channelId` and `role` values. Recorder IDs are persisted in `recorderIds`. Each capture callback performs only a `try_send`, never decoding: callbacks run on the device capture thread, and NV12/YUYV-to-RGB24 conversion is millisecond-scale CPU work that would slow frame retrieval and cause device-side drops. A separate worker for each channel centralizes RGB decoding and reuses its own buffers. Network frames are already decoded on their reader thread and pass directly through the worker.

Each preview is published at approximately 5 fps to a channel-specific frame slot on a random local `127.0.0.1` port at `/preview/{channelId}.mjpeg`; the frontend connects directly with an `<img>`. Resizing and JPEG encoding run on each client's own push thread, and no encoding occurs without a connected client. `camera-preview` events carry the `channelId`, dimensions, and timestamp.

Only recorder channels create a persistent `video-encoder`; only monitor channels submit samples to the YOLO queue, which has a capacity of one. Channel A sends detection boxes to the frontend SVG overlay through `camera-detections`. Preview streams always contain clean video, and detection boxes are never burned into MP4 recordings.

Network streams support RTSP(S), the RTMP family, and HTTP(S), including HLS and HTTP-FLV. avformat options are selected automatically by protocol:

- RTSP transport can be TCP (the default and most compatible), UDP, or UDP multicast. `rtsps://` forces TCP.
- Hardware decoding is attempted first (cuvid → qsv → amf). Any candidate that cannot open or fails at runtime falls back to software decoding.
- The reader thread uses an interrupt callback for immediate cancellation. After a disconnect, it retries with 3-to-30-second backoff, up to five automatic reconnections. A recovered stream resets the counter and backoff. After five failures, automatic reconnection stops and manual action is requested.
- A 15-second interrupt watchdog guards the first frame of every reconnection, including connection setup and stream probing.
- Passwords and query-string values such as tokens are redacted in logs and UI state.
- Resolution comes from the stream. The UI's recording frame-rate baseline only configures the encoder; recording timestamps use actual capture times.
- Network disconnects immediately display **Reconnect / Close** through `camera-connection`; the first recovered frame refreshes the preview. Five consecutive seconds without a valid frame is the fallback disconnect condition for local cameras. Manual reconnection reuses the original source parameters.

The backend lives in `src-tauri/src`:

- `commands/`: Thin Tauri command adapters.
- `services/`: Business orchestration, including `camera_manager` (channel registration and independent operation locks), `camera_session` (per-channel state machine), `preview_stream` (per-channel MJPEG), `recorder`, `bootstrap` (startup checks), and monitor subsystems such as `monitor_worker`, `inference`, `roi_decoder`, `track_manager`, and `yolo_scheduler`.
- `data/`: Device enumeration, configuration and DTOs, network readers, model pools, encoders, and frame/state access.
- `core/`: Pure algorithms for track management, ROI correction, and rotation.

## Barcode Monitoring

The default model path is `models/barcode-yolo-1280.onnx`. Inference uses `ultralytics-inference`: Windows enables the `cuda` feature at compile time and automatically uses CUDA when an NVIDIA GPU is available, otherwise it uses the CPU. Linux uses CPU inference. The model is warmed up once during startup checks and remains cached for monitor threads.

The recognition area is fixed and centered. Cropping occurs only when either dimension exceeds 1280 pixels—for example, 2560×1440 is center-cropped to 1280×1280—so no additional configuration is needed. YOLO is gated by a time cooldown, empty-result backoff, scene-change interruption, and an inference budget rather than running on every Nth frame. Detection boxes, classes, confidence values, and decoded text are overlaid on the preview with SVG.

The decoder enables only 1D formats: EAN-13/8, I25, DataBar/Expanded, Codabar, and Code39/93/128. QR and SQCode are disabled. Quiet zones are treated as horizontal left/right padding, and each track is decoded independently:

- **Cold start without bounds**: Expand the YOLO bounding box by 15% on every side.
- **After a successful decode**: Save zedbar's returned bounds as `tight_bounds`; subsequent ROIs use `tight_bounds + 10% horizontal quiet zone + 4% vertical padding`.
- **On failure**: Expand the ROI by 30% on every side, then return to cold start. Two consecutive failures only request YOLO relocation.
- **Adaptive scaling**: Scale 1D barcodes horizontally only (1×/2×/4×, targeting 120px width). Blurry frames skip scaled retries.

Track creation and deletion depend only on YOLO association. A track is deleted after three consecutive misses or three consecutive excursions outside the recognition area. Decode failures merely mark the track `stale` and retain its previous text. Deduplication uses `Track id + text + format`, suppressing duplicates for one second.

> `ultralytics-inference` is licensed under AGPL-3.0. Commercial deployments must evaluate the corresponding open-source obligations or obtain an Ultralytics commercial license.

## Barcode Uploads

Successfully decoded barcodes can be POSTed to a business system. The pipeline has two stages: the monitor thread performs only a `try_send` into an in-memory event queue (default capacity 256; overflow is counted and dropped without blocking recognition), while a persistent `upload-worker` thread consumes events serially. For each event, it checks persistent idempotency in SQLite history (each text is sent only once), sends the POST, and writes the result to the database.

The SQLite task table is stored at `app config directory/uploads.sqlite3` with WAL enabled for crash recovery. If the process is killed mid-delivery, in-flight tasks are reset and retried on the next startup. The worker also remembers the last submitted barcode text. An identical adjacent candidate is dropped and counted as `dropped` without a database query or POST. In A→B→A, the third A is retained. This consecutive-duplicate state resets on restart; persistent idempotency still handles deduplication across restarts.

- **At-least-once delivery**: Network errors, timeouts, HTTP 5xx, and 429 responses use exponential backoff, with three attempts by default including the initial request. Any HTTP 2xx response is successful. A business-level `status=error` only affects UI coloring and announcements; it is not retried. Other 4xx responses become terminal failures. Exhausted retries move the task to the dead-letter queue, where `replay_dead_uploads` can replay it with a newly generated `eventId`.
- **End-to-end idempotency**: Requests carry `Idempotency-Key: base64(barcode text)`. Barcode text may contain GS1 control characters, so it must be encoded before being placed in a header. Both client retries and server-side deduplication use this key.
- **Response display**: The response `message` is truncated to 50 characters, synthesized with offline sherpa-onnx Chinese VITS TTS, and played through rodio. A dedicated thread serializes announcements; set `voiceEnabled=false` to disable them.
- **Terminal-state announcements**: Success speaks the response `message`, an idempotent hit speaks `uploadedMessage`, terminal failure speaks `uploadFailedMessage`, and dead-lettering after exhausted retries speaks `uploadDeadMessage`. Intermediate retries are not announced.
- **Tips**: Arrays in `data` (`Record<string,string[]>`) are collected in key order into at most five tips shown in the monitor panel.
- **Hot URL updates**: Saving **Upload URL** in the monitor panel takes effect immediately without a restart, including for queued tasks. Other advanced options are edited manually in `config.json`, require a restart, and are never returned to the frontend or written to logs.
- **Statistics**: Uploaded, failed, skipped, queued, and dead-letter counts are included in the `upload` field returned by `get_workbench_status` and refreshed by status polling.

### Device Request Signing

Device signing binds upload requests to a specific machine, preventing a copied static Bearer Token from being reused on other devices. To enable it:

1. Open **Upload Settings** and copy the **local machine code** (`get_device_auth_info`, formatted as `XXXX-XXXX-XXXX-XXXX`). Windows combines the SMBIOS UUID (`Win32_ComputerSystemProduct.UUID`) with the system-volume serial number (`Win32_LogicalDisk` C: `VolumeSerialNumber`), hashes them with SHA-256, and takes the first 8 bytes. Linux uses `/sys/class/dmi/id/product_uuid` + `/etc/machine-id`; macOS uses `IOPlatformUUID`. The result is cached at `app config directory/device_id`. Only the hash is stored, never the plaintext hardware identifiers. The machine code identifies a device; it is not a secret.
2. An administrator registers the machine code on the server and issues a device-specific `deviceSecret`.
3. Write the secret to `uploadDeviceSecret` in `config.json` and restart. The dialog displays either **Device signing enabled** or **Saved · Enabled after restart**.

Once enabled, every POST includes `X-Device-Id` (machine code), `X-Timestamp` (Unix milliseconds), `X-Nonce` (unique per request), and `X-Signature` (64 lowercase hexadecimal characters). The signature covers the exact body bytes sent. The canonical string is separated by `\n`:

```text
POST
<path+query>
<timestamp>
<nonce>
<Idempotency-Key>
<sha256_hex(rawBody)>
```

The signature is `HMAC-SHA256(deviceSecret, canonical string)`. The server looks up the registered `deviceSecret` by `X-Device-Id` and verifies the signature, device allowlist, ±5-minute timestamp window, and nonce uniqueness. The canonical string binds `path+query`, the idempotency key, and the body hash to prevent tampering. HTTP 401/403 responses are terminal failures and are not retried.

Python standard-library verification example (`raw_body` must contain the exact request bytes; do not deserialize and reserialize the JSON):

```python
import hashlib, hmac, time

DEVICE_SECRETS = {"B7E0-F573-DAF7-A9D6": "deviceSecret issued by the administrator"}
MAX_SKEW_MS = 5 * 60 * 1000
seen_nonces = set()  # Use Redis SETNX or a DB unique index in production, with TTL >= 10 minutes

def verify(method, path_and_query, headers, raw_body, now_ms=None):
    secret = DEVICE_SECRETS.get(headers.get("X-Device-Id", ""))
    ts, nonce, sig = headers.get("X-Timestamp", ""), headers.get("X-Nonce", ""), headers.get("X-Signature", "")
    if not secret or not ts.isdigit() or not nonce or len(sig) != 64:
        return False
    now_ms = now_ms if now_ms is not None else int(time.time() * 1000)
    if abs(now_ms - int(ts)) > MAX_SKEW_MS or nonce in seen_nonces:
        return False
    canonical = "\n".join([
        method, path_and_query, ts, nonce,
        headers.get("Idempotency-Key", ""),
        hashlib.sha256(raw_body).hexdigest(),
    ])
    expected = hmac.new(secret.encode(), canonical.encode(), hashlib.sha256).hexdigest()
    if not hmac.compare_digest(expected, sig):
        return False
    seen_nonces.add(nonce)  # Register only after verification to avoid nonce-table poisoning
    return True
```

Node.js / Express example (install `express.raw({ type: "application/json" })` before reading `req.body`):

```js
import crypto from "node:crypto";

const DEVICE_SECRETS = new Map([["B7E0-F573-DAF7-A9D6", "deviceSecret issued by the administrator"]]);
const MAX_SKEW_MS = 5 * 60 * 1000;
const seenNonces = new Set(); // Use Redis SETNX in production, with TTL >= 10 minutes

export function verify(req, rawBody) {
  const h = req.headers;
  const secret = DEVICE_SECRETS.get(h["x-device-id"]);
  const ts = String(h["x-timestamp"] ?? "");
  const nonce = String(h["x-nonce"] ?? "");
  const sig = String(h["x-signature"] ?? "");
  if (!secret || !/^\d+$/.test(ts) || !nonce || !/^[0-9a-f]{64}$/.test(sig)) return false;
  if (Math.abs(Date.now() - Number(ts)) > MAX_SKEW_MS || seenNonces.has(nonce)) return false;
  const canonical = [
    req.method, req.originalUrl, ts, nonce, h["idempotency-key"] ?? "",
    crypto.createHash("sha256").update(rawBody).digest("hex"),
  ].join("\n");
  const expected = crypto.createHmac("sha256", secret).update(canonical).digest("hex");
  if (!crypto.timingSafeEqual(Buffer.from(expected), Buffer.from(sig))) return false;
  seenNonces.add(nonce);
  return true;
}
```

Important notes:

- `path+query` is the original client-visible request path. FastAPI can use `request.url.path + ("?" + request.url.query if request.url.query else "")`; Express uses `req.originalUrl`. If a reverse proxy rewrites paths, align verification with the path visible to the client.
- Use constant-time signature comparison, and record a nonce only after successful verification.
- When `uploadDeviceSecret` is empty, requests use `Authorization: Bearer <uploadToken>`. Both mechanisms can be configured together, with Bearer providing static coarse filtering and signing providing device binding. After device registration, clear `uploadToken` to reduce exposure of the shared secret.
- Edit both secrets only in `config.json`; they are never returned to the frontend or written to logs.

## Configuration

Configuration is persisted in `config.json` under the application configuration directory. On the first launch after upgrading from the legacy version, the old configuration directory is moved as a whole to the new application-identifier directory, including `config.json`, `device_id`, and `uploads.sqlite3`. Existing files are never overwritten, and existing recordings are not moved.

| Field | Default | Description |
| --- | --- | --- |
| `modelPath` | `models/barcode-yolo-1280.onnx` | Model path. Relative paths are resolved from the project root, `models/`, then `src-tauri`. If not found, ultralytics-inference treats the value as an official model name. |
| `confidence` | — | Detection confidence threshold |
| `iou` | — | NMS IoU threshold |
| `rtspUrls` | `{}` | Network stream URLs keyed by `channelId`; legacy `rtspUrl` is migrated automatically to `a` |
| `rtspTransports` | `{}` | RTSP transport keyed by `channelId`: `tcp`, `udp`, or `udp_multicast`; defaults to `tcp` |
| `recorderIds` | `["b"]` | Persisted recorder IDs; an explicit empty array means no recorders are configured |
| `previewWidth` | `1280` | MJPEG preview width; `0` publishes the original size. Read once at startup; changes require a restart. |
| `uploadUrl` | Empty | Upload URL, updated by the frontend input. Empty disables uploads. Only HTTP/HTTPS is accepted. |
| `uploadTimeoutMs` | `5000` | Timeout for each POST |
| `uploadMaxAttempts` | `3` | Maximum delivery attempts including the first; exhausted tasks become dead letters |
| `uploadRetryBaseMs` | `1000` | Exponential-backoff base |
| `uploadRetryMaxMs` | `60000` | Backoff upper limit |
| `uploadQueueCapacity` | `256` | In-memory event queue capacity |
| `uploadToken` | Empty | Bearer Token compatibility mode. Can coexist with `uploadDeviceSecret`, but should be cleared after device registration. Edit this file manually; never returned to the frontend or logged. |
| `uploadDeviceSecret` | Empty | Device signing secret issued by the server for this machine code. A nonempty value enables HMAC-SHA256 signing after restart. |
| `uploadedMessage` | `已上传` | Announcement for an idempotent hit (≤50 characters) |
| `uploadFailedMessage` | `上传失败` | Announcement for terminal upload failure, including 4xx and direct-delivery failure (≤50 characters) |
| `uploadDeadMessage` | `上传失败，已转死信` | Announcement when retries are exhausted and the task becomes a dead letter (≤50 characters) |
| `uploadDbFailOpen` | `true` | Whether to continue POSTing after a database write failure; `false` pauses consumption until the database recovers |
| `voiceEnabled` | `true` | TTS announcement switch |
| `ttsModelDir` | `models/sherpa-onnx-vits-zh-ll` | sherpa-onnx Chinese VITS model directory containing `model.onnx`, `tokens.txt`, `lexicon.txt`, and `dict`; empty uses the default directory |
| `ttsSid` | `0` | sherpa-onnx speaker ID |
| `ttsSpeed` | `1.0` | Speaking rate, clamped to `[0.5, 2.0]` |

Monitor parameters (model path, confidence, and IoU) and advanced upload settings are read only from this file. They are not exposed to or accepted from the frontend, and changes require a restart. `uploadUrl` is the exception and is hot-reloaded when saved. Invalid numeric values are replaced with defaults and persisted at startup. The machine code is cached separately as `device_id` in the same directory; deleting it derives the same result again from the hardware.

## Runtime Logs

Rust uses `tracing` for both console and file output. Log files are stored in the application log directory (typically `%APPDATA%/com.luffy.scan-station/logs` on Windows) and named `scan-station-YYYY-MM-DD-NNN.log`. The date rotates daily, the sequence number increments when a file reaches 10 MiB, and every application restart creates a new sequence number to prevent multiple processes from appending to the same file.

The top-bar **Runtime Logs** drawer incrementally reads the current process's in-memory cache through `get_logs(after)`, displaying millisecond timestamps, levels, modules, and messages. It caches up to 500 entries, refreshes once per second while open, and stops polling when closed. Historical files are written to disk but are not read directly by the frontend.

## Build and Release

### Windows MSI

```powershell
pnpm tauri build
```

`bundle.targets` is fixed to `msi`. The installer uses the custom WiX template `src-tauri/wix/main.wxs` with `wix/images/banner.bmp` and `dialog.bmp`. Its language is `zh-CN`; the executable has the Chinese name `视觉检测工作台.exe`, while the installation directory remains the English `Scan Station` to avoid runtime-library compatibility issues with non-ASCII paths.

The **Select Additional Tasks** page lets users choose a **desktop shortcut** and **start after login** (HKCU `Run` key). Both are selected by default. Silent/passive installation uses these defaults, and uninstall removes the selected components. The completion page retains the launch-application checkbox. A fixed upgrade code prevents duplicate entries during upgrades.

A full interactive uninstall offers separate options to remove the current user's resource cache (`%LOCALAPPDATA%/com.luffy.scan-station`) or user configuration and upload history (`%APPDATA%/com.luffy.scan-station`). **Both are preserved by default.** Recordings and other Windows users' data are unaffected. Upgrade uninstalls neither show this page nor clean these directories. Silent uninstall also preserves them by default; use `msiexec /x {product code} REMOVE_RESOURCES=1 REMOVE_USER_CONFIG=1` to opt in explicitly.

Windows resource mappings:

- `models/barcode-yolo-1280.onnx` → `models/` under the installation directory.
- `models/sherpa-onnx-vits-zh-ll/` → A directory with the same name under the installation directory.
- Seven runtime DLLs from `.vendor/ffmpeg/bin` → The executable directory. `build.rs` marks them with `/DELAYLOAD`, so they load on first use.

### Linux DEB / AppImage

```bash
pnpm tauri build
```

Linux packaging targets DEB and AppImage. To start the application after login when installed from a DEB, use the included user-service template:

```bash
cp scripts/scan-station.service ~/.config/systemd/user/
# Adjust ExecStart for the actual installation path, especially for AppImage
systemctl --user daemon-reload
systemctl --user enable --now scan-station.service
```

This is a user service rather than a system service because cameras and audio devices depend on the user's graphical session.

### GitHub Releases

[release-please.yml](./.github/workflows/release-please.yml) combines version management and installer builds in one workflow. It can only be triggered manually against `main` from **Actions → Version and Release → Run workflow**. All releases go through release-please; do not edit version numbers or push `v*` tags manually. A manual run uses Conventional Commits to create or update a release PR. After merging that PR, run the workflow manually again to create the tag and GitHub Release, then start parallel Windows and Ubuntu 24.04 builds that upload MSI, DEB, and AppImage artifacts. Version tags containing a hyphen, such as `v0.2.0-rc.1`, are marked as prereleases.

Use `fix:` for patch releases and `feat:` for minor releases. Commits such as `docs:`, `ci:`, and `chore:` normally do not trigger a release by themselves. While the version is below 1.0.0, the configuration limits breaking changes such as `feat!:` to a minor-version bump. To release:

1. Merge feature or fix commits into `main`.
2. Run the **Version and Release** workflow manually to create or update the release PR.
3. Review the release PR's version and `CHANGELOG.md`, then merge it.
4. Run **Version and Release** manually again to create the `vX.Y.Z` tag and Release, then build and upload the installers.

[release-please-config.json](./release-please-config.json) keeps the versions in `package.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json` synchronized. [.release-please-manifest.json](./.release-please-manifest.json) records the current released version. Under repository **Settings → Actions → General**, allow GitHub Actions to create and approve pull requests.

Because models are not currently committed, package the required files into a `.tar.gz` archive first:

```bash
tar -czf models.tar.gz \
  models/barcode-yolo-1280.onnx \
  models/sherpa-onnx-vits-zh-ll
```

Upload the archive to an HTTPS URL that the build environment can access without additional authentication, then configure the following under repository **Settings → Secrets and variables → Actions**:

- `MODELS_ARCHIVE_URL`: Full HTTPS download URL for the archive.
- `MODELS_ARCHIVE_SHA256` (optional): SHA-256 digest used to verify the download.

The archive can contain `models/` at its root or directly contain `barcode-yolo-1280.onnx` and `sherpa-onnx-vits-zh-ll/`. If these models are added to version control later, the workflow uses the repository files and skips the download.

Built installers are available from [GitHub Releases](https://github.com/luffyzhao/scan-station/releases).

## Tauri API

| Command | Description |
| --- | --- |
| `initialize` | Run the four startup checks and return warnings and the cached snapshot |
| `is_initialized` | Check whether startup checks have completed |
| `get_initial_snapshot` | Retrieve the configuration and device list cached during startup |
| `save_rtsp_url(channelId,url,transport?)` | Save a channel's network stream URL and, when provided, update `rtspTransports` |
| `finish_initialization` | Release the initialization gate; also used by **Skip Checks** after failure |
| `restart_app` | Restart the application |
| `list_cameras` | Enumerate devices and supported formats |
| `get_preview_stream_url(channelId)` | Return the channel's independent MJPEG stream URL |
| `open_camera(channelId,request)` | Open a channel with a request containing `source/width/height/fps` |
| `close_camera(channelId)` | Close only the specified channel, finalizing recording before releasing the device and threads |
| `add_recorder` | Allocate and register the next recorder channel, persisting it in `recorderIds` |
| `remove_recorder(channelId)` | Finalize and close a recorder, then unregister its preview and state channels |
| `start_recording(channelId)` | Start segmented fMP4 recording on a recorder channel; rejects the monitor role |
| `stop_recording(channelId)` | Finalize the recording and return its directory, segment count, frame count, dropped frames, and duration |
| `get_workbench_status` | Return `channels[]` and the global `upload` aggregate snapshot in one call |
| `start_monitoring(channelId)` | Start monitoring from `config.json` on a monitor channel; rejects recorder roles |
| `stop_monitoring(channelId)` | Stop the specified monitor and clear its detection boxes |
| `get_logs(after)` | Incrementally read in-process tracing logs; returns `reset` after cache wraparound |
| `save_upload_url(url)` | Validate and save the upload URL, hot-reload the worker, and return a redacted configuration snapshot |
| `replay_dead_uploads` | Replay dead-letter tasks by sending a control message to the serial upload worker |
| `get_device_auth_info` | Return the local machine code and device-signing status without exposing secrets |

Events:

- `init-progress`: `step/total/label/status/detail`, where status is `running`, `done`, `warn`, or `error`.
- `init-finished`: Initialization has finished.
- `camera-preview`: `channelId/width/height/capturedAtMs`; image data is delivered through the channel's MJPEG stream.
- `camera-connection`: `channelId/disconnected/lastError`, pushed immediately on disconnect and the first recovered frame.
- `camera-detections`: Channel A's detection-box array.

## Development and Verification

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

CI runs Rust tests on Windows and Ubuntu 24.04 and performs frontend type checking and builds. See [pr-tests.yml](./.github/workflows/pr-tests.yml).

Unit tests do not require real cameras or barcode models. Synthetic recording tests invoke ffmpeg-next to generate fMP4. Additional coverage includes channel registration, role restrictions, local-device ownership, and MJPEG frame isolation across channels.

Recommended manual acceptance checks:

1. Open A and at least two recorder channels. Verify that every preview updates continuously and timestamps do not cross channels.
2. Run A monitoring and multi-channel recording together, then stop, close, or remove individual channels and verify that the others are unaffected.
3. Record for 5–10 seconds, then stop or close a recorder directly. Open its directory and verify duration, segmentation, and video content, including the absence of detection boxes.
4. Open the runtime log drawer and verify level counts and incremental refresh.
5. Before release, build MSI and DEB/AppImage packages and perform installation regression checks.

## Current Limitations

- Only recorder IDs, network stream URLs, and RTSP transports are persisted. Local device indices and capture parameters remain session-local drafts.
- Recordings contain video only, with no audio.
- Barcode monitoring decodes 1D barcodes only; QR codes are not recognized.
- FFmpeg is dynamically linked from a GPL build; distribution must comply with the corresponding license.
- The closest supported device format is selected for each request. MJPEG is preferred under equivalent conditions and decoded to RGB24 by nokhwa.

## Open-Source Licenses

The project's own code is licensed under [MIT](./LICENSE). Third-party dependencies retain their own licenses, which are not changed by this project's MIT license:

- `ultralytics-inference` is AGPL-3.0. Commercial deployments must evaluate open-source obligations or obtain an Ultralytics commercial license.
- FFmpeg / libx264 use GPL builds. Distributed dynamic libraries must be accompanied by the corresponding license files.
- The sherpa-onnx engine is Apache-2.0, but model weights have their own licenses. Some Chinese models use CC-BY-NC and prohibit commercial use; check the LICENSE for the exact model before commercial deployment.
