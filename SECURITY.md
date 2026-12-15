# Security Policy

## Architectural Security Guarantees (Zero-Proxy & Local-First)

GravityHub open-source edition is built strictly on a **Zero-Proxy, Local-First** architecture:

1. **No Reverse-Transport or Internal Endpoint Emulation**: GravityHub never acts as an HTTP protocol relay, never extracts OAuth tokens for third-party API forwarding, and never modifies official Antigravity binaries.
2. **Local AES-256-GCM Credential Vault**: Account tokens and TOTP secrets stored in `~/.gravityhub/vault.enc` are encrypted at rest with a per-machine key using AES-256-GCM.
3. **Zero Hardcoded OAuth Secrets (BYO / Local Discovery)**: No Google OAuth `client_secret` is embedded in source code or release binaries. Credentials are resolved at runtime from:
   - User-configured `GRAVITYHUB_OAUTH_CLIENT_ID` / `GRAVITYHUB_OAUTH_CLIENT_SECRET` environment variables,
   - Local settings in `~/.gravityhub/config.json`, or
   - Read-only discovery from the locally installed official Antigravity application bundle.
4. **Read-Only Telemetry & Accounting**: Token and cost accounting reads local SQLite conversation databases in read-only mode (`OpenFlags::SQLITE_OPEN_READ_ONLY`) without mutating upstream session files.
5. **E2EE Personal Sync & Hash-Chained Family Ledger**: Multi-device sync encrypts payloads client-side (`GHS1` envelope) before reaching your self-hosted Cloudflare KV/D1 worker.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately via **GitHub Security Advisories** ("Report a vulnerability" under the repository's **Security** tab), including:

- Affected version and operating system (Windows / macOS / Linux)
- Reproduction steps or proof-of-concept
- Potential security impact

We aim to acknowledge reports within 48 hours and provide a coordinated fix timeline before public disclosure.
