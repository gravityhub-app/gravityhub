-- GravityHub Family Group D1 Schema (v1)
-- Self-hosted zero-cost Cloudflare D1 database for fair-use accounting & anti-tamper auditing.

CREATE TABLE IF NOT EXISTS family_groups (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  manager_name TEXT NOT NULL,
  manager_email_masked TEXT NOT NULL DEFAULT '',
  plan_tier TEXT NOT NULL DEFAULT '',
  rules_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS family_members (
  id TEXT PRIMARY KEY,
  group_id TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'member', -- 'manager' | 'member'
  display_name TEXT NOT NULL,
  email_hash TEXT NOT NULL DEFAULT '',
  email_masked TEXT NOT NULL DEFAULT '',
  gemini_share_pct REAL NOT NULL DEFAULT 20.0,
  claude_share_pct REAL NOT NULL DEFAULT 20.0,
  status TEXT NOT NULL DEFAULT 'pending_invite', -- 'pending_invite' | 'active' | 'locked' | 'revoked'
  manual_lock_pools TEXT NOT NULL DEFAULT '[]', -- JSON array: ['gemini', 'third_party']
  token_hash TEXT NOT NULL DEFAULT '',
  joined_at INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_family_members_group ON family_members(group_id);
CREATE INDEX IF NOT EXISTS idx_family_members_token ON family_members(token_hash);

CREATE TABLE IF NOT EXISTS family_invites (
  code_hash TEXT PRIMARY KEY,
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  expected_email_hash TEXT NOT NULL DEFAULT '',
  pending_join INTEGER NOT NULL DEFAULT 0,
  expires_at INTEGER NOT NULL,
  used_at INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_family_invites_group ON family_invites(group_id);

CREATE TABLE IF NOT EXISTS family_devices (
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  device_id TEXT NOT NULL,
  device_name TEXT NOT NULL DEFAULT '',
  platform TEXT NOT NULL DEFAULT '',
  app_version TEXT NOT NULL DEFAULT '',
  active_state TEXT NOT NULL DEFAULT 'verified', -- 'verified' | 'other_account' | 'offline' | 'pending_join'
  last_heartbeat_at INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (group_id, member_id, device_id)
);

CREATE TABLE IF NOT EXISTS family_usage_buckets (
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  device_id TEXT NOT NULL,
  hour_ts INTEGER NOT NULL,
  model TEXT NOT NULL,
  pool TEXT NOT NULL DEFAULT 'gemini', -- 'gemini' | 'third_party'
  requests INTEGER NOT NULL DEFAULT 0,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  cache_read_tokens INTEGER NOT NULL DEFAULT 0,
  cost_usd REAL NOT NULL DEFAULT 0.0,
  updated_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (group_id, member_id, device_id, hour_ts, model)
);

CREATE INDEX IF NOT EXISTS idx_family_buckets_group_hour ON family_usage_buckets(group_id, hour_ts);
CREATE INDEX IF NOT EXISTS idx_family_buckets_group_pool_hour ON family_usage_buckets(group_id, pool, hour_ts);

CREATE TABLE IF NOT EXISTS family_quota_witnesses (
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  pool_key TEXT NOT NULL, -- 'gemini-5h' | 'gemini-7d' | '3p-5h' | '3p-7d'
  remaining_pct REAL NOT NULL,
  reset_at INTEGER NOT NULL DEFAULT 0,
  plan_tier TEXT NOT NULL DEFAULT '',
  observed_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (group_id, member_id, pool_key)
);

CREATE TABLE IF NOT EXISTS family_pool_watermarks (
  group_id TEXT NOT NULL,
  pool TEXT NOT NULL, -- 'gemini' | 'third_party'
  last_remaining_pct REAL NOT NULL,
  last_reset_at INTEGER NOT NULL DEFAULT 0,
  last_reported_usd REAL NOT NULL DEFAULT 0.0,
  last_reported_tokens INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (group_id, pool)
);

CREATE TABLE IF NOT EXISTS family_drop_snapshots (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  group_id TEXT NOT NULL,
  pool TEXT NOT NULL,
  drop_pct REAL NOT NULL,
  remaining_pct REAL NOT NULL,
  reported_usd REAL NOT NULL,
  expected_floor_usd REAL NOT NULL,
  member_states_json TEXT NOT NULL DEFAULT '[]',
  detected_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_family_drops_group ON family_drop_snapshots(group_id, detected_at);

CREATE TABLE IF NOT EXISTS family_solo_samples (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  pool TEXT NOT NULL,
  drop_pct REAL NOT NULL,
  reported_usd REAL NOT NULL,
  reported_tokens INTEGER NOT NULL,
  usd_per_pct REAL NOT NULL,
  tokens_per_pct REAL NOT NULL,
  detected_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_family_solo_group ON family_solo_samples(group_id, detected_at);

CREATE TABLE IF NOT EXISTS family_audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  group_id TEXT NOT NULL,
  member_id TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL,
  severity TEXT NOT NULL DEFAULT 'info', -- 'info' | 'warn' | 'high'
  summary TEXT NOT NULL,
  detail_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_family_audit_group ON family_audit_events(group_id, created_at);
