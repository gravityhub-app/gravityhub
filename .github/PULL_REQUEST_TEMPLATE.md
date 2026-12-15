## Summary

<!-- Describe what this PR changes and why. Link any related issues (e.g., Fixes #123). -->

## Type of Change

- [ ] Bug fix (non-breaking change that fixes an issue)
- [ ] New feature (non-breaking change within Zero-Proxy architectural scope)
- [ ] Accounting / Protobuf parser improvement
- [ ] Cross-platform compatibility (Windows / macOS / Linux)
- [ ] Documentation / Community / CI workflow

## Zero-Proxy Compliance Checklist (Required)

- [ ] **No API Relay / Forwarding**: This PR introduces zero HTTP/SSE request relay, reverse transport, or internal endpoint emulation.
- [ ] **No Binary Patching**: This PR does not modify or patch official Antigravity binaries.
- [ ] **Zero Hardcoded Secrets & PII**: No OAuth `client_secret`, private endpoints, personal email addresses, or local machine home paths are included in source, tests, or fixtures.
- [ ] **UI Icon Standard**: No Emoji characters are used in React components, CSS, or HTML (use `lucide-react` SVG icons instead).

## Verification Checklist

- [ ] `npx tsc --noEmit` passes with zero errors
- [ ] `npm run build` succeeds cleanly
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml --lib --locked` passes
- [ ] Platform-specific APIs (`windows_sys`, `CredWriteW`, `osascript`, `launchctl`, etc.) are properly guarded with `#[cfg(...)]`
- [ ] Added or updated unit tests for new parsing, accounting, or governance behavior
