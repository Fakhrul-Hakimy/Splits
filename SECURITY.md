# Security Policy

## Supported Versions

| Version | Supported |
| ------- | --------- |
| 0.1.x   | Yes       |

## Security Architecture Notes
- Splits binds its local IPC bridge strictly to `127.0.0.1` and requires a per-install random 256-bit Bearer token stored in `%LOCALAPPDATA%\Splits\ipc.json`.
- Browser Native Messaging is restricted to Splits' deterministic Extension ID in `com.fakhrulhakimy.splits.json`.

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for security vulnerabilities. Instead, report it privately via GitHub Security Advisories on this repository so **fakhrulhakimy** can investigate and release a patch promptly.
