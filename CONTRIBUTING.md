# Contributing to GravityHub

Thank you for your interest in contributing to GravityHub!

## Architectural Boundaries (Must Read)

GravityHub maintains a strict **Zero-Proxy, Compliance-First** boundary:

- **Accepted**: Workspace orchestration, isolated profile/window lifecycle management, safe failover gating, read-only local SQLite token/cost accounting, 1-click CLI/agent configuration, self-hosted Cloudflare KV/D1 & SQLite family governance, UI/UX improvements, and cross-platform bug fixes.
- **Rejected**: Any HTTP/SSE request-relay module, OAuth credential extraction for third-party API forwarding, upstream binary patching, or automated multi-account pooling scripts. PRs violating this boundary will be closed immediately.

## Local Development Setup

### Prerequisites
- Node.js 20+ (`npm`)
- Rust stable toolchain (`cargo`, `rustfmt`, `clippy`)
- Tauri v2 system dependencies ([official prerequisites](https://v2.tauri.app/start/prerequisites/))

### Running Locally
```bash
npm install
npm run typecheck
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --lib
npm run tauri dev
```

## Pull Request Checklist

1. **No hardcoded secrets, private domains, or personal data** in code, tests, or fixtures.
2. **No Emoji in UI components**: Use `lucide-react` SVG icons consistently across React components.
3. **Cross-platform awareness**: Guard Windows-only APIs (`windows-sys`, `CredWriteW`) and macOS/Linux paths cleanly with `#[cfg(...)]`.
4. **Tests & Checks pass**:
   - `npx tsc --noEmit`
   - `npm run build`
   - `cargo test --manifest-path src-tauri/Cargo.toml --lib`
5. Keep diffs focused and add unit tests for any new parsing, accounting, or governance logic.
