# Contributing to Splits

Thank you for your interest in contributing to **Splits**! This project is open-source under the [MIT License](LICENSE), created by **fakhrulhakimy**.

## Development Setup

### Prerequisites
- **Rust** (`rustup`, stable toolchain)
- **Node.js** (v20+ recommended)
- **Windows**: Visual Studio 2022 C++ Build Tools (MSVC) or MSYS2 UCRT64 (`x86_64-pc-windows-gnu`)

### Running Locally
```powershell
npm install
cargo test -p splits-core -p splits-nmh
cargo build --release -p splits-nmh
Copy-Item target/release/splits-nmh.exe src-tauri/binaries/splits-nmh-x86_64-pc-windows-msvc.exe
npm run tauri dev
```

## Pull Request Guidelines
1. Fork the repository and create a feature branch (`git checkout -b feat/your-feature`).
2. Keep changes focused and modular (`crates/splits-core` for engine logic, `crates/splits-nmh` for native messaging, `src-tauri`/`ui` for desktop app, `extension/` for browser integration).
3. Add or update unit/integration tests for any engine changes (`cargo test --workspace`).
4. Ensure `npm run build` passes with zero TypeScript errors.
5. Submit a clear Pull Request describing what changed and how it was tested.
