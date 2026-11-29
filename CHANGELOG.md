# Changelog

All notable changes to **Splits** will be documented in this file.

## [0.1.0] - 2026-11-29
### Added
- **Rust Download Engine (`splits-core`)**: Async multi-segment downloading (1–32 streams) with dynamic work-stealing, zero-merge direct positional file writes (`.splits.part`), crash-safe SQLite resume, `If-Range`/`ETag` validation, token-bucket rate limiter, expired URL refresh, and SHA-256/MD5 checksum verification.
- **Native Messaging Host (`splits-nmh`)**: Lightweight Rust stdio bridge for Brave, Microsoft Edge, and Google Chrome that forwards downloads and auto-launches Splits on demand.
- **Desktop App (`Tauri v2`)**: Lightweight vanilla TypeScript/CSS dark UI with live per-segment progress visualization, system tray integration, and single-instance enforcement.
- **Browser Extension (`extension/`)**: Chromium Manifest V3 extension with header pre-capture, full cookie forwarding, context menu, and zero-loss browser fallback.
- **Windows Installer & CI/CD**: NSIS `.exe` installer registered under **fakhrulhakimy** (MIT License) with automatic Native Messaging Host registry setup and GitHub Actions release automation.
