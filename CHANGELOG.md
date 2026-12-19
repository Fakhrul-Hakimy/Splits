# Changelog

All notable changes to **Splits** will be documented in this file.

## [0.7.4] - 2026-12-20
### Fixed & Added
- **Start Automatically with Windows (Enabled by Default)**: Registered `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Splits` (`Splits.exe --minimized`) automatically via the Windows installer (`hooks.nsh`) and app startup so Splits launches quietly in the system tray whenever your PC boots. Added a **Start Splits automatically when Windows starts** toggle in **Settings**.
- **Fixed `.exe` Downloads Getting Stuck at 100%**:
  - Added 20–25s HTTP read & per-chunk timeouts so a stalled tail TCP connection never hangs indefinitely at 99–100% (it now drops and retries cleanly).
  - Fixed a work-stealing overlap bug (raised steal threshold to 2 MB with a 256 KB write buffer) that previously spawned 70–80+ excess connections and over-counted downloaded bytes above 100% while the final chunk was still running.
  - Hardened `.splits.part` → `.exe` finalization off the async runtime (`spawn_blocking`) with automatic retry backoff and copy fallback so Windows Defender / OneDrive temporary scan locks never stall or fail `.exe` completion.

## [0.7.3] - 2026-12-06
### Fixed & Improved
- **Full Source Video Download for HLS (`.m3u8`) Streams (No More 814 B Playlist Files!)**:
  - **Iframe `Origin` & `Referer` Preservation**: The browser extension now captures the exact `Origin` and `Referer` headers from embedded player requests (instead of overwriting `Referer` with the top-level webpage URL or dropping headers after 30 seconds), preventing streaming CDN 403 rejections.
  - **Automatic `#EXTM3U` Content Sniffing**: Splits now peeks the first 16 bytes during probing to detect disguised HLS playlists (even when served as `.txt` or `application/octet-stream` without `.m3u8` in the URL) so it never saves the tiny playlist file instead of the video.
  - **16-Connection HLS → Full Playable `.mp4` Engine**: Downloads all video segments concurrently (plus `#EXT-X-MAP` fMP4 init headers, separate `#EXT-X-MEDIA:TYPE=AUDIO` tracks, fake PNG/GIF header stripping for disguised anime segments, and automatic `AES-128` decryption via auto-managed `ffmpeg`), displays live estimated MB size/speed/ETA instead of the playlist's byte size, and losslessly remuxes into a single seekable `.mp4` file.

## [0.7.2] - 2026-12-06
### Improved & Added
- **Cleaner Toolbar & Button Placement**: Streamlined the top header bar to focus on **Add URL**, **Bulk Download**, and clean ghost-style app utilities (**Extension**, **Updates**, **Settings**, **About**), while moving download controls (**Resume**, **Pause**, **Folder**, **SHA-256**, **Refresh URL**, **Delete**, **Pause All**, **Resume All**) into a dedicated action bar directly above the download table.
- **Larger Default Window Size**: Increased default window dimensions to **1240×760** (min **960×600**) for a roomier, less cramped desktop layout on startup.
- **Bug Report & Contact Info**: Added a **Report a Bug** card (`fakhrulhakimy93@gmail.com` with clickable email link and 1-click Copy button) to the sidebar footer, **About Splits** modal, and bottom status bar.

## [0.7.1] - 2026-12-05
### Improved & Fixed
- **Unified Browser Extension Selector (Brave, Edge, Chrome, Opera & Opera GX)**: Replaced multiple per-browser buttons with a clean **Choose Your Browser** dropdown (always listing Brave, Microsoft Edge, Google Chrome, Opera, and Opera GX, plus Windows Registry `App Paths` detection) paired with a single **Open Extension Setup** button and 1-click copy buttons for both the extensions URL and extension folder path.
- **Fixed Edge / Chrome Opening a Blank New Tab**: Chromium browsers block external apps from opening internal `edge://extensions` / `chrome://extensions` / `opera://extensions` URLs via command-line arguments. Clicking **Open Extension Setup** now opens Splits' local interactive setup page (`http://127.0.0.1:<port>/setup`) directly inside the selected browser with 1-click Copy buttons for the extensions URL and extension folder path.
- **Bulk Download Concurrency Control**: Added a **Concurrent Downloads** selector inside the Bulk Download modal (from **1 — Sequential** for 100% speed on one file at a time up to **8 — Parallel**) and made concurrency updates take effect immediately without restarting Splits.

## [0.7.0] - 2026-12-05
### Added
- **Bulk Download Mode**: Queue multiple downloads at once via **+ Bulk Download** — paste URL lists, import `.txt` files, expand numbered multi-part ranges (e.g. `archive.part[01-10].rar`), or grab all downloadable / highlighted links directly from a browser tab via the Splits extension popup or right-click menu.
- **Opera & Opera GX Extension Support**: Added Native Messaging Host registration (`Software\Opera Software\NativeMessagingHosts`), automatic Opera & Opera GX browser detection, 1-click `opera://extensions` setup helper, and Opera-safe MV3 request header handling.
- **Remember Last Selected Download Folder**: Automatically remembers the last folder you downloaded to across single downloads, browser capture popups, bulk downloads, and app restarts — so multi-part downloads don't require re-selecting the save folder every time (configurable in **Settings**).
- **1-Click Inline Pause / Resume / Open Row Buttons**: Added quick action buttons directly on every download row alongside the top toolbar controls.

### Fixed
- **Pause Button Unclickable & Pause Reliability**: Refactored the desktop UI to perform surgical in-place DOM updates during live 5 Hz progress updates instead of re-rendering the whole DOM (which previously dropped clicks mid-press and reset open modals/menus). Hardened backend pause/cancel handling across segmented HTTP, single-stream, HLS, and `yt-dlp` downloads to prevent stale ticks, post-pause fallback launches, or race conditions on rapid pause/resume.

## [0.6.3] - 2026-11-30
### Fixed
- **No Blank CMD Flash When Opening Files**: Switched `open_downloaded_file` from `cmd /C start` to native Windows `ShellExecuteW` via `tauri-plugin-opener`, opening downloaded files cleanly with zero console window flash.

## [0.6.2] - 2026-11-30
### Added
- **Automatic Extension Sync on Install & Update**: Both the Windows NSIS installer (`hooks.nsh`) and Splits startup now automatically sync the newest browser extension into `%LOCALAPPDATA%\Splits\extension` whenever a newer version is installed.
- **1-Click Browser Extension Helper**: Splits auto-detects installed **Brave**, **Microsoft Edge**, and **Google Chrome** and provides 1-click buttons in the **Browser Extension** modal that copy the extension path to your clipboard and open the browser's extensions page directly.

## [0.6.1] - 2026-11-30
### Added
- **Native Right-Click Context Menu**: Replaced WebView2's default browser menu with a full download context menu (**Open**, **Show in Explorer**, **Resume / Pause**, **Refresh Download URL**, **Redownload**, **Copy Download URL**, **Copy File Path**, **Verify SHA-256 / MD5**, **Remove from List**, **Delete File & Remove**, and **Properties**).
- **Download Properties Dialog**: Inspect filename, status, category, size, save path, source/final URLs, streams, range support, MIME type, ETag, and timestamps, with quick actions to copy URL, open in Explorer, or verify checksums.

## [0.6.0] - 2026-11-30
### Performance & Added
- **True 16-Segment Pure-Rust YouTube Downloads**: YouTube videos are now resolved via `yt-dlp -j` for deciphered direct URLs and downloaded by **Splits' own 16-segment multi-TCP Rust engine** (instead of yt-dlp's single-connection Python downloader), then merged losslessly with hidden `ffmpeg -c copy` (< 0.5s).
- **Real Live YouTube Progress, Segment Bars, Speed & ETA**: YouTube downloads now display live 0% → 100% progress, real MB/s speed, ETA, and all 16 live segment bars filling in real time (and fallback streams now pass `--no-quiet` + `PYTHONUNBUFFERED=1`).

## [0.5.0] - 2026-11-30
### Added
- **Splits Save-Location Popup**: Intercepted browser downloads now suppress the browser's native Save As dialog and open Splits' own clean **Save Download** dialog with an editable filename, **Browse...** folder picker, and 1-click quick-folder pills (`Downloads`, `Desktop`, `Videos`, `Documents`).

### Fixed
- **No More Flashing CMD Windows**: Applied Windows `CREATE_NO_WINDOW` (`0x08000000`) to all background `yt-dlp`, `ffmpeg`, and PowerShell helper invocations.
- **Live YouTube Download Progress**: Enabled `--progress` and parsed `SPLITS_PROG|` from both `stderr` and `stdout` so YouTube downloads now display live percentage, downloaded bytes, speed, and ETA smoothly from 0% to 100%.

## [0.4.1] - 2026-11-29
### Fixed
- **Automatic Video + Audio Merging (`ffmpeg`)**: Splits now automatically downloads and manages `ffmpeg.exe` + `ffprobe.exe` in `%LOCALAPPDATA%\Splits\bin\` and passes `--ffmpeg-location` to `yt-dlp`, automatically merging 1080p/1440p/4K video and audio streams into **one single playable `.mp4` file with full sound** (and reporting exact final file size).

## [0.4.0] - 2026-11-29
### Added
- **YouTube & 1,000+ Video Sites Engine (Up to 4K, Zero HTTP 403)**: Integrated an auto-managed `yt-dlp` engine directly into `splits-core` (`%LOCALAPPDATA%\Splits\bin\yt-dlp.exe`, downloaded automatically on first use) supporting 16 concurrent fragments, live progress/speed/ETA reporting, and clean cancellation.
- **Full YouTube Quality Picker**: The floating **"⬇ Download this video with Splits"** overlay on YouTube (plus TikTok, Vimeo, Twitch, Dailymotion) now offers **Best Quality (up to 4K)**, **1080p MP4**, **720p MP4**, **480p MP4**, and **Audio Only (M4A)** — solving YouTube's `signatureCipher` / `n`-challenge HTTP 403 Forbidden errors.
- **Automated Changelog Release Notes**: GitHub Actions (`release.yml`) now automatically extracts each release's full changelog section from `CHANGELOG.md` and publishes it in the GitHub Release body (which also displays inside Splits' **Updates & Version History** modal).

## [0.3.2] - 2026-11-29
### Fixed
- **Pause → Resume Crash**: Made `resume_download`, `resume_all`, and `refresh_url` async Tauri commands (and wrapped the system tray's `Resume All` in `tauri::async_runtime::spawn`) so `tokio::spawn` never runs outside a Tokio runtime, plus fixed a rapid Pause/Resume race in `active_runs`.
- **YouTube Floating Video Download Button**: Added a `MAIN`-world player bridge (`yt_bridge.js`) and `onBeforeRequest` sniffer so YouTube's formats/qualities are detected reliably and the **"⬇ Download this video with Splits"** bar anchors cleanly to the top-right of the video player.

## [0.3.0] - 2026-11-29
### Performance
- **Dedicated OS Disk-Writer Thread Channel**: Decoupled NTFS positional disk writes from Tokio network workers using 1 MB per-worker async buffers — network sockets never stall waiting on disk I/O.
- **Aggressive Tail Work-Stealing (`128 KB`)**: Keeps all 16–32 streams saturated all the way to 100%.

### Added
- **IDM-Style YouTube & Video Capture**: Browser extension now sniffs YouTube (`googlevideo.com/videoplayback`), HLS (`.m3u8`), and direct MP4/WebM/Audio streams per tab and displays a floating **"⬇ Download video with Splits"** quality picker overlay + popup video list.
- **Pure-Rust Concurrent HLS (`.m3u8`) Downloader**: Automatically parses master/media playlists and downloads HLS segments in parallel across up to 16 Rust workers.
- **In-App Browser Extension Updater**: Splits manages the extension in `%LOCALAPPDATA%\Splits\extension` and lets you update the extension directly from GitHub Releases inside the **Updates** modal.

## [0.2.0] - 2026-11-29
### Added
- **Updates & Version History Section**: Built-in **Updates** modal in the toolbar that checks GitHub Releases, displays both new update notes and all previous version logs, and lets you decide whether to **Update Now** or **Not Now**.
- **Automatic Updates**: Configurable startup update checking (with live toolbar badge) and optional automatic silent background download & install (`/S` NSIS upgrade) with safe pause/flush of active downloads.

### Performance
- **Dedicated HTTP/1.1 TCP Sockets per Segment**: Eliminated single-socket HTTP/2 congestion-window contention so each segment gets its own independent TCP connection (`tcp_nodelay(true)`), matching/beating IDM multi-stream throughput.
- **Instant Windows NTFS Sparse Files (`FSCTL_SET_SPARSE`)**: Eliminated multi-second NTFS synchronous zero-fill freezes when starting large downloads.
- **1-RTT Segment Discovery**: Switched probing directly to `GET Range: bytes=0-0` with `Accept-Encoding: identity` (cuts startup segment-finding latency in half).
- **512 KB Per-Worker Write Buffering**: Cuts Windows `WriteFile` syscalls and mutex locks by ~64x–128x; raised default streams to **16** with faster work-stealing (`256 KB` threshold).

## [0.1.0] - 2026-11-29
### Added
- **Rust Download Engine (`splits-core`)**: Async multi-segment downloading (1–32 streams) with dynamic work-stealing, zero-merge direct positional file writes (`.splits.part`), crash-safe SQLite resume, `If-Range`/`ETag` validation, token-bucket rate limiter, expired URL refresh, and SHA-256/MD5 checksum verification.
- **Native Messaging Host (`splits-nmh`)**: Lightweight Rust stdio bridge for Brave, Microsoft Edge, and Google Chrome that forwards downloads and auto-launches Splits on demand.
- **Desktop App (`Tauri v2`)**: Lightweight vanilla TypeScript/CSS dark UI with live per-segment progress visualization, system tray integration, and single-instance enforcement.
- **Browser Extension (`extension/`)**: Chromium Manifest V3 extension with header pre-capture, full cookie forwarding, context menu, and zero-loss browser fallback.
- **Windows Installer & CI/CD**: NSIS `.exe` installer registered under **fakhrulhakimy** (MIT License) with automatic Native Messaging Host registry setup and GitHub Actions release automation.
