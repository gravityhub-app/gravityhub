# Changelog

All notable changes to GravityHub will be documented in this file.

## [0.3.0] - 2026-12-16

### Added
- **Native Zero-Proxy CLI (`ghub`)**: Added standalone Rust crate `cli/` (`ghub` binary) with `--json` structured output, `status`, `accounts`, `quota`, `slots`, `switch`, `usage (--cycle | --day | --days)`, `requests`, `family [state|board|sync]`, `sync [info|run]`, `doctor`, and automatic refresh-token redaction.
- **Official Agent Skill (`skills/gravityhub/SKILL.md`)**: Ready-to-install skill manifest with read-only defaults and explicit safety/confirmation guardrails for AI coding agents.
- **Automated Responsive UI & Modal Hardening**: Verified zero overflow, zero button squashing, and zero modal clipping across 6 viewport tiers (`680x540` to `2560x1080`) in both light and dark themes.

### Fixed
- **FamilyPage Sync Flicker & TotpToolsPage Layout**: Eliminated infinite sync-loop flicker when unconfigured (`cecb8bc`), fixed 2FA quick-code sub-card collapse, and added scrollable low-height window support (`AccountJsonModal`) plus strict `flex-shrink: 0` protection on action buttons.

## [0.2.1] - 2026-12-15

### Added
- **Zero-Proxy Clean-Room Open-Source Architecture**: Decoupled local workspace orchestration, quota observation, and accounting from any proxy transport.
- **Dynamic OAuth Client Resolution**: Removed all hardcoded OAuth credentials; added runtime resolution via environment variables, Settings UI, and read-only local Antigravity installation discovery.
- **Reset-Cycle Exact Token Accounting (`v2`)**:
  - Fixed `tok_in` double-counting by reading official `input_tokens` directly without adding system prompt overhead twice.
  - Added full `tok_cache_write` parsing (`uf` Tag 4) and `model_registry` pricing parity with `cc-switch` v4.0.55 (`version = 2`).
  - Added `foreign_steps` deduplication for forked conversations via `GenerationReference` protobuf metadata and exact step timestamp binding.
  - Restored Orchestrator / Worker tiered model display names (`Gemini 4 Carbon / Argon / Neon / Hydrogen`).
  - Expanded cross-IDE conversation database discovery across Antigravity desktop, CLI, IDE, ACP, Orca sessions, and isolated instances with canonical path deduplication.
- **Self-Hosted Family Governance**: Dual-mode backend supporting Cloudflare Workers + D1 (`deploy/cloudflare-worker/`) and zero-cloud built-in SQLite server, with monotonic `MAX()` high-water accounting and multi-platform Webhooks.
- **Supply-Chain Hardening**: Minimal-quota GitHub Actions CI + tag-driven Windows/macOS Release workflow with `SHA256SUMS.txt` and `actions/attest-build-provenance@v2`.
