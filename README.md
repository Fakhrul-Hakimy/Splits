# Splits

**Splits** is a lightweight, high-speed, open-source download manager written in **Rust**, created and maintained by **fakhrulhakimy** under the **MIT License**.

Built as a faster, cleaner evolution of Internet Download Manager (IDM), Splits maximizes bandwidth with dynamic work-stealing multi-segment downloading, eliminates post-download file rebuilding delays with direct positional disk writes, and integrates natively with **Brave**, **Microsoft Edge**, **Google Chrome**, and **Opera / Opera GX**.

## Key Features

- **Dynamic Work-Stealing Multi-Segment Engine (`splits-core`)**: Splits files into up to 32 concurrent HTTP/1.1 & HTTP/2 connections. When a fast connection finishes early, it automatically bisects the largest remaining active segment so every connection stays saturated until the final byte.
- **Zero-Merge Positional Disk Writes**: Writes each segment directly to its exact byte offset inside `<file>.splits.part` and atomically renames on completion — no slow "Rebuilding file..." wait on multi-GB downloads.
- **Crash-Safe SQLite Resume & URL Refresh**: Persists exact segment progress, `ETag` / `Last-Modified` validation (`If-Range`), and lets you refresh expired tokenized download links without losing downloaded bytes.
- **Bulk Downloads & Remembered Save Folder**: Queue multiple URLs at once (paste list, import `.txt`, numbered ranges like `file.part[01-10].rar`, or grab links from a browser tab) and automatically remember the last selected download folder across multi-part downloads.
- **Superior Browser Capture (Brave, Edge, Chrome, Opera / Opera GX)**:
  - Pre-captures request headers (`Referer`, `Authorization`, `User-Agent`, `Content-Disposition`) before download redirection.
  - Forwards authenticated `HttpOnly` & `Secure` cookies via `chrome.cookies` so login-protected downloads work seamlessly.
  - Connects via a token-authenticated localhost IPC bridge and a **Windows Native Messaging Host (`splits-nmh.exe`)** that auto-launches Splits even when it is closed.
  - Graceful browser fallback if Splits is disabled or unreachable — never loses a download.
- **Lightweight Desktop App & Native Windows Installer**: Built with Tauri v2 + vanilla TypeScript/CSS (tiny memory footprint, system tray, dark theme) and packaged as a native Windows NSIS `.exe` installer registered under `fakhrulhakimy`.

## Installing the Browser Extension (Brave / Edge / Chrome / Opera)

The Windows installer automatically registers the **Splits Native Messaging Host** (`com.fakhrulhakimy.splits`) for Brave, Microsoft Edge, Google Chrome, and Opera / Opera GX, and places the `extension/` folder inside your Splits installation directory.

1. Open `brave://extensions` (Brave), `edge://extensions` (Edge), `chrome://extensions` (Chrome), or `opera://extensions` (Opera / Opera GX).
2. Enable **Developer mode** (top-right toggle).
3. Click **Load unpacked** and select the `extension` folder (you can also click **Browser Extension** inside Splits to open the folder directly).
4. Click the **Splits** toolbar icon to verify it shows **Connected**.

## Building from Source

### Prerequisites
- Rust (stable MSVC toolchain: `x86_64-pc-windows-msvc`)
- Visual Studio 2022 C++ Build Tools
- Node.js 18+

### Build Commands
```powershell
# Install frontend & Tauri CLI dependencies
npm install

# Run Rust engine tests
cargo test --workspace

# Build Native Messaging Host sidecar
cargo build --release -p splits-nmh
Copy-Item target/release/splits-nmh.exe src-tauri/binaries/splits-nmh-x86_64-pc-windows-msvc.exe

# Run in development mode
npm run tauri dev

# Build production Windows installer (.exe)
npm run tauri build
```

## License

Licensed under the [MIT License](LICENSE).  
Copyright © 2026 **fakhrulhakimy**.
