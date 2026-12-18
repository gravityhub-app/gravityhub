/**
 * GravityHub Self-Hosted Cloudflare Worker
 *
 * Dual-mode architecture (zero hardcoded domains, zero central servers):
 * 1. Personal Zero-Knowledge E2EE Relay (`/v1/relay/*`) — enabled whenever `env.SYNC_KV` is bound.
 *    Stores opaque `GHS1` AES-256-GCM ciphertext blobs per `(bucketId, deviceId)`.
 * 2. Family Group Fair-Use & Anti-Tamper Hub (`/v1/family/*`) — enabled whenever `env.FAMILY_DB` (D1) is bound.
 *    - Role separation (`manager` vs `member`), one-time invite tokens, first-bind email hash lock.
 *    - Monotonic `MAX()` high-watermark bucket locking + `WIPE_ATTEMPT` detection.
 *    - Multi-witness shared-pool reconciliation, reset-window alignment checks, blackhole drop snapshots
 *      with multi-drop intersection suspect ranking, and solo-window $/1% rate auditing.
 *    - Policy enforcement (`warn_only` | `auto_lock` | `manual_lock` + endgame reclaim) & multi-platform Webhooks
 *      (auto-detects DingTalk, Feishu/Lark, WeCom, Telegram, Discord, or generic JSON) + Cron watchdog.
 */

const MAX_BLOB_BYTES = 24 * 1024 * 1024;
const TTL_SECONDS = 30 * 24 * 60 * 60;
const INDEX_CACHE_TTL = 60;
const HEX64_RE = /^[a-f0-9]{64}$/;
const DEV_RE = /^[a-zA-Z0-9_-]{4,64}$/;
const DAY_SECS = 86400;
const HOUR_SECS = 3600;
const WEEK_SECS = 7 * DAY_SECS;

const DEFAULT_RULES = {
  policy_mode: 'warn_only', // 'warn_only' | 'auto_lock' | 'manual_lock'
  warn_pct: 80,
  spike_hourly_pct: 8,
  blackhole_drop_pct: 5,
  solo_rate_warn_ratio: 0.65,
  offline_alert_hours: 24,
  endgame_reclaim_enabled: false,
  endgame_reclaim_hours: 24,
  endgame_reclaim_min_remaining_pct: 20,
  webhook_url: '',
  webhook_events: ['quota_warn', 'quota_exceeded', 'spike', 'blackhole', 'wipe_attempt', 'lock_bypassed'],
};

function corsHeaders(extra = {}) {
  return {
    'Access-Control-Allow-Origin': '*',
    'Access-Control-Allow-Methods': 'GET, PUT, POST, PATCH, DELETE, OPTIONS',
    'Access-Control-Allow-Headers': 'Content-Type, Authorization, X-Deploy-Secret',
    ...extra,
  };
}

function jsonResp(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: corsHeaders({ 'Content-Type': 'application/json; charset=utf-8' }),
  });
}

function nowSec() {
  return Math.floor(Date.now() / 1000);
}

function round1(n) {
  return Math.round((Number(n) || 0) * 10) / 10;
}

function round2(n) {
  return Math.round((Number(n) || 0) * 100) / 100;
}

async function sha256Hex(input) {
  const buf = new TextEncoder().encode(String(input || ''));
  const digest = await crypto.subtle.digest('SHA-256', buf);
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

function randomToken(prefix = '', bytes = 24) {
  const arr = new Uint8Array(bytes);
  crypto.getRandomValues(arr);
  const hex = Array.from(arr)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
  return prefix ? `${prefix}_${hex}` : hex;
}

function base64UrlEncodeJson(obj) {
  const bytes = new TextEncoder().encode(JSON.stringify(obj));
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) {
    bin += String.fromCharCode(bytes[i]);
  }
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function parseRules(raw) {
  let obj = {};
  if (typeof raw === 'string' && raw.trim()) {
    try {
      obj = JSON.parse(raw) || {};
    } catch {
      obj = {};
    }
  } else if (raw && typeof raw === 'object') {
    obj = raw;
  }
  return {
    ...DEFAULT_RULES,
    ...obj,
    policy_mode: ['warn_only', 'auto_lock', 'manual_lock'].includes(obj.policy_mode)
      ? obj.policy_mode
      : DEFAULT_RULES.policy_mode,
    warn_pct: Math.max(10, Math.min(99, Number(obj.warn_pct ?? DEFAULT_RULES.warn_pct) || 80)),
    spike_hourly_pct: Math.max(2, Math.min(80, Number(obj.spike_hourly_pct ?? DEFAULT_RULES.spike_hourly_pct) || 8)),
    blackhole_drop_pct: Math.max(2, Math.min(50, Number(obj.blackhole_drop_pct ?? DEFAULT_RULES.blackhole_drop_pct) || 5)),
    solo_rate_warn_ratio: Math.max(0.2, Math.min(0.95, Number(obj.solo_rate_warn_ratio ?? DEFAULT_RULES.solo_rate_warn_ratio) || 0.65)),
    offline_alert_hours: Math.max(1, Math.min(168, Number(obj.offline_alert_hours ?? DEFAULT_RULES.offline_alert_hours) || 24)),
    endgame_reclaim_enabled: Boolean(obj.endgame_reclaim_enabled),
    endgame_reclaim_hours: Math.max(1, Math.min(72, Number(obj.endgame_reclaim_hours ?? DEFAULT_RULES.endgame_reclaim_hours) || 24)),
    endgame_reclaim_min_remaining_pct: Math.max(
      1,
      Math.min(90, Number(obj.endgame_reclaim_min_remaining_pct ?? DEFAULT_RULES.endgame_reclaim_min_remaining_pct) || 20),
    ),
    webhook_url: String(obj.webhook_url || '').trim().slice(0, 512),
    webhook_events: Array.isArray(obj.webhook_events)
      ? obj.webhook_events.map((s) => String(s)).slice(0, 20)
      : DEFAULT_RULES.webhook_events,
  };
}

function classifyPool(model) {
  const low = String(model || '').trim().toLowerCase();
  if (low.includes('claude') || low.includes('opus') || low.includes('sonnet') || low.includes('haiku') || low.includes('gpt') || low.includes('o1') || low.includes('o3')) {
    return 'third_party';
  }
  return 'gemini';
}

function median(values) {
  const nums = values.filter((n) => Number.isFinite(n)).sort((a, b) => a - b);
  if (!nums.length) return 0;
  const mid = Math.floor(nums.length / 2);
  return nums.length % 2 === 1 ? nums[mid] : (nums[mid - 1] + nums[mid]) / 2;
}

/* ==================== Part 1: Personal Zero-Knowledge KV Relay ==================== */

function pruneIndexMap(map, now) {
  const out = {};
  if (!map || typeof map !== 'object') return out;
  for (const [devId, meta] of Object.entries(map)) {
    if (!DEV_RE.test(devId) || !meta || typeof meta !== 'object') continue;
    const updatedAt = Number(meta.updated_at || 0);
    if (updatedAt > 0 && now - updatedAt > TTL_SECONDS) continue;
    out[devId] = {
      updated_at: updatedAt,
      size: Number(meta.size || 0),
    };
  }
  return out;
}

function mapToDeviceList(map) {
  return Object.entries(map)
    .map(([device_id, meta]) => ({
      device_id,
      updated_at: Number(meta.updated_at || 0),
      size: Number(meta.size || 0),
    }))
    .sort((a, b) => a.device_id.localeCompare(b.device_id));
}

async function readOrMigrateBucketIndex(env, bucketId, allowEdgeCache = true) {
  const idxKey = `idx:${bucketId}`;
  const now = nowSec();
  const existing = await env.SYNC_KV.get(
    idxKey,
    allowEdgeCache ? { type: 'json', cacheTtl: INDEX_CACHE_TTL } : { type: 'json' },
  );
  if (existing && typeof existing === 'object' && existing.devices && typeof existing.devices === 'object') {
    return pruneIndexMap(existing.devices, now);
  }
  const prefix = `b:${bucketId}:`;
  const listed = await env.SYNC_KV.list({ prefix, limit: 50 });
  const migrated = {};
  for (const k of listed.keys) {
    const devId = k.name.slice(prefix.length);
    if (!DEV_RE.test(devId)) continue;
    const meta = k.metadata || {};
    migrated[devId] = {
      updated_at: Number(meta.updated_at || 0),
      size: Number(meta.size || 0),
    };
  }
  const clean = pruneIndexMap(migrated, now);
  await env.SYNC_KV.put(idxKey, JSON.stringify({ v: 1, devices: clean }), {
    expirationTtl: TTL_SECONDS,
  });
  return clean;
}

async function handleRelayRequest(request, env, parts) {
  if (!env.SYNC_KV) {
    return jsonResp({ ok: false, error: 'SYNC_KV namespace is not bound' }, 503);
  }
  if (parts.length === 3 && request.method === 'GET') {
    const bucketId = parts[2].toLowerCase();
    if (!HEX64_RE.test(bucketId)) return jsonResp({ ok: false, error: 'invalid bucket id' }, 400);
    const map = await readOrMigrateBucketIndex(env, bucketId, true);
    return jsonResp({ ok: true, devices: mapToDeviceList(map) });
  }
  if (parts.length === 4) {
    const bucketId = parts[2].toLowerCase();
    const deviceId = parts[3];
    if (!HEX64_RE.test(bucketId) || !DEV_RE.test(deviceId)) {
      return jsonResp({ ok: false, error: 'invalid bucket or device id' }, 400);
    }
    const key = `b:${bucketId}:${deviceId}`;
    const idxKey = `idx:${bucketId}`;

    if (request.method === 'GET') {
      const blob = await env.SYNC_KV.get(key, { type: 'arrayBuffer' });
      if (!blob) return jsonResp({ ok: false, error: 'not found' }, 404);
      return new Response(blob, {
        status: 200,
        headers: corsHeaders({ 'Content-Type': 'application/octet-stream' }),
      });
    }
    if (request.method === 'PUT') {
      const buf = await request.arrayBuffer();
      if (buf.byteLength < 20 || buf.byteLength > MAX_BLOB_BYTES) {
        return jsonResp({ ok: false, error: 'invalid ciphertext size' }, 400);
      }
      const head = new Uint8Array(buf, 0, 4);
      if (head[0] !== 0x47 || head[1] !== 0x48 || head[2] !== 0x53 || head[3] !== 0x31) {
        return jsonResp({ ok: false, error: 'only GHS1 encrypted payloads are accepted' }, 400);
      }
      const now = nowSec();
      await env.SYNC_KV.put(key, buf, {
        expirationTtl: TTL_SECONDS,
        metadata: { updated_at: now, size: buf.byteLength },
      });
      const map = await readOrMigrateBucketIndex(env, bucketId, false);
      const prevMeta = map[deviceId];
      const skipIdxWrite =
        prevMeta &&
        Number(prevMeta.size || 0) === buf.byteLength &&
        now - Number(prevMeta.updated_at || 0) < 120;
      if (!skipIdxWrite) {
        map[deviceId] = { updated_at: now, size: buf.byteLength };
        await env.SYNC_KV.put(idxKey, JSON.stringify({ v: 1, devices: map }), {
          expirationTtl: TTL_SECONDS,
        });
      }
      return jsonResp({ ok: true, updated_at: now, size: buf.byteLength });
    }
    if (request.method === 'DELETE') {
      await env.SYNC_KV.delete(key);
      const map = await readOrMigrateBucketIndex(env, bucketId, false);
      delete map[deviceId];
      await env.SYNC_KV.put(idxKey, JSON.stringify({ v: 1, devices: map }), {
        expirationTtl: TTL_SECONDS,
      });
      return jsonResp({ ok: true });
    }
  }
  return jsonResp({ ok: false, error: 'not found' }, 404);
}

/* ==================== Part 2: Multi-Platform Auto-Detecting Webhooks ==================== */

function detectWebhookPlatform(urlStr) {
  const low = String(urlStr || '').toLowerCase();
  if (low.includes('oapi.dingtalk.com')) return 'dingtalk';
  if (low.includes('open.feishu.cn') || low.includes('open.larksuite.com')) return 'feishu';
  if (low.includes('qyapi.weixin.qq.com')) return 'wecom';
  if (low.includes('api.telegram.org')) return 'telegram';
  if (low.includes('discord.com/api/webhooks') || low.includes('discordapp.com/api/webhooks')) return 'discord';
  return 'generic';
}

async function sendWebhookAlert(webhookUrl, title, text, meta = {}) {
  const url = String(webhookUrl || '').trim();
  if (!url || (!url.startsWith('https://') && !url.startsWith('http://'))) {
    return { sent: false, status: 0, platform: 'none', error: 'webhook_url empty or invalid' };
  }
  const platform = detectWebhookPlatform(url);
  let bodyObj;
  if (platform === 'dingtalk') {
    bodyObj = { msgtype: 'markdown', markdown: { title, text: `### ${title}\n\n${text}` } };
  } else if (platform === 'feishu') {
    bodyObj = { msg_type: 'text', content: { text: `[${title}]\n${text}` } };
  } else if (platform === 'wecom') {
    bodyObj = { msgtype: 'markdown', markdown: { content: `### ${title}\n${text}` } };
  } else if (platform === 'telegram') {
    bodyObj = { text: `[${title}]\n${text}`, disable_web_page_preview: true };
  } else if (platform === 'discord') {
    bodyObj = { content: `**${title}**\n${text}` };
  } else {
    bodyObj = { source: 'gravityhub-family', title, text, meta, timestamp: nowSec() };
  }
  try {
    const resp = await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json; charset=utf-8' },
      body: JSON.stringify(bodyObj),
    });
    const respText = await resp.text();
    return { sent: resp.ok, status: resp.status, platform, response: respText.slice(0, 240) };
  } catch (e) {
    return { sent: false, status: 0, platform, error: String(e) };
  }
}

/* ==================== Part 3: Family Group D1 Governance Engine ==================== */

let _familySchemaEnsured = false;
let _familySchemaPromise = null;

const AUTH_CACHE_TTL = 300;
const BOARD_CACHE_TTL = 120;
const REPORT_THROTTLE_SECS = 180;
const LEGACY_REPORT_THROTTLE_SECS = 600;
const MAX_AUTH_CACHE_ENTRIES = 256;
const MAX_BOARD_CACHE_ENTRIES = 256;
const MAX_REPORT_CACHE_ENTRIES = 512;
const WIPE_DEDUP_SECS = 24 * 3600;

const _authMemberCache = new Map();
const _boardCache = new Map();
const _reportThrottleCache = new Map();
const _reportBurstTracker = new Map();
const _inFlightReports = new Map();
const _wipeDedupCache = new Map();

function isLegacyBuggyClientVersion(ver) {
  const s = String(ver || '').trim().replace(/^v/i, '');
  if (!s) return true;
  const m = s.match(/^(\d+)\.(\d+)\.(\d+)/);
  if (!m) return true;
  const major = Number(m[1]);
  const minor = Number(m[2]);
  const patch = Number(m[3]);
  if (major !== 0) return false;
  if (minor < 3) return true;
  if (minor === 3 && patch < 1) return true;
  return false;
}

function isD1QuotaError(err) {
  const msg = String(err?.message || err || '').toLowerCase();
  if (!msg) return false;
  if (
    msg.includes('7500') ||
    msg.includes('exceeded d1') ||
    msg.includes('row read limit') ||
    msg.includes('row written limit')
  ) {
    return true;
  }
  return msg.includes('daily') && msg.includes('limit');
}

function recordAndCheckReportBurst(key, now = nowSec()) {
  evictMapIfNeeded(_reportBurstTracker, MAX_REPORT_CACHE_ENTRIES);
  const entry = _reportBurstTracker.get(key) || { hits: [], cooldownUntil: 0 };
  const recentHits = entry.hits.filter((t) => now - t < 60);
  recentHits.push(now);
  let cooldownUntil = entry.cooldownUntil > now ? entry.cooldownUntil : 0;
  if (recentHits.length >= 6) {
    cooldownUntil = now + LEGACY_REPORT_THROTTLE_SECS;
  }
  _reportBurstTracker.set(key, { hits: recentHits, cooldownUntil });
  return cooldownUntil > now;
}

function evictMapIfNeeded(map, maxEntries) {
  while (map.size >= maxEntries) {
    const oldestKey = map.keys().next().value;
    if (oldestKey === undefined) break;
    map.delete(oldestKey);
  }
}

function getCachedBoard(groupId, role, memberId, now = nowSec()) {
  const key = `${groupId}:${role}:${memberId}`;
  const entry = _boardCache.get(key);
  if (!entry) return null;
  if (entry.exp <= now) {
    _boardCache.delete(key);
    return null;
  }
  return entry.board;
}

function setCachedBoard(groupId, role, memberId, board, now = nowSec()) {
  if (!board || typeof board !== 'object') return;
  const key = `${groupId}:${role}:${memberId}`;
  evictMapIfNeeded(_boardCache, MAX_BOARD_CACHE_ENTRIES);
  _boardCache.set(key, { board, exp: now + BOARD_CACHE_TTL });
}

function invalidateGroupCaches(groupId, { clearAuth = false, clearThrottle = false } = {}) {
  const prefix = `${groupId}:`;
  for (const k of _boardCache.keys()) {
    if (k.startsWith(prefix)) _boardCache.delete(k);
  }
  if (clearThrottle) {
    for (const [k, v] of _reportThrottleCache.entries()) {
      if (v && v.groupId === groupId) _reportThrottleCache.delete(k);
    }
  }
  if (clearAuth) {
    _authMemberCache.clear();
  }
}

export function __resetFamilyCachesForTests() {
  _familySchemaEnsured = false;
  _familySchemaPromise = null;
  _authMemberCache.clear();
  _boardCache.clear();
  _reportThrottleCache.clear();
  _reportBurstTracker.clear();
  _inFlightReports.clear();
  _wipeDedupCache.clear();
}

async function ensureFamilySchema(db) {
  if (_familySchemaEnsured) return;
  if (_familySchemaPromise) {
    await _familySchemaPromise;
    return;
  }
  _familySchemaPromise = (async () => {
    // Idempotent lightweight safeguard so freshly bound empty D1 works immediately even if user forgot migration.
    const stmts = [
      `CREATE TABLE IF NOT EXISTS family_groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, manager_name TEXT NOT NULL, manager_email_masked TEXT NOT NULL DEFAULT '', plan_tier TEXT NOT NULL DEFAULT '', rules_json TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)`,
      `CREATE TABLE IF NOT EXISTS family_members (id TEXT PRIMARY KEY, group_id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member', display_name TEXT NOT NULL, email_hash TEXT NOT NULL DEFAULT '', email_masked TEXT NOT NULL DEFAULT '', gemini_share_pct REAL NOT NULL DEFAULT 20.0, claude_share_pct REAL NOT NULL DEFAULT 20.0, status TEXT NOT NULL DEFAULT 'pending_invite', manual_lock_pools TEXT NOT NULL DEFAULT '[]', token_hash TEXT NOT NULL DEFAULT '', joined_at INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)`,
      `CREATE TABLE IF NOT EXISTS family_invites (code_hash TEXT PRIMARY KEY, group_id TEXT NOT NULL, member_id TEXT NOT NULL, expected_email_hash TEXT NOT NULL DEFAULT '', pending_join INTEGER NOT NULL DEFAULT 0, expires_at INTEGER NOT NULL, used_at INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL)`,
      `CREATE TABLE IF NOT EXISTS family_devices (group_id TEXT NOT NULL, member_id TEXT NOT NULL, device_id TEXT NOT NULL, device_name TEXT NOT NULL DEFAULT '', platform TEXT NOT NULL DEFAULT '', app_version TEXT NOT NULL DEFAULT '', active_state TEXT NOT NULL DEFAULT 'verified', last_heartbeat_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (group_id, member_id, device_id))`,
      `CREATE TABLE IF NOT EXISTS family_usage_buckets (group_id TEXT NOT NULL, member_id TEXT NOT NULL, device_id TEXT NOT NULL, hour_ts INTEGER NOT NULL, model TEXT NOT NULL, pool TEXT NOT NULL DEFAULT 'gemini', requests INTEGER NOT NULL DEFAULT 0, input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0, cache_read_tokens INTEGER NOT NULL DEFAULT 0, cost_usd REAL NOT NULL DEFAULT 0.0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (group_id, member_id, device_id, hour_ts, model))`,
      `CREATE TABLE IF NOT EXISTS family_quota_witnesses (group_id TEXT NOT NULL, member_id TEXT NOT NULL, pool_key TEXT NOT NULL, remaining_pct REAL NOT NULL, reset_at INTEGER NOT NULL DEFAULT 0, plan_tier TEXT NOT NULL DEFAULT '', observed_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (group_id, member_id, pool_key))`,
      `CREATE TABLE IF NOT EXISTS family_pool_watermarks (group_id TEXT NOT NULL, pool TEXT NOT NULL, last_remaining_pct REAL NOT NULL, last_reset_at INTEGER NOT NULL DEFAULT 0, last_reported_usd REAL NOT NULL DEFAULT 0.0, last_reported_tokens INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (group_id, pool))`,
      `CREATE TABLE IF NOT EXISTS family_drop_snapshots (id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL, pool TEXT NOT NULL, drop_pct REAL NOT NULL, remaining_pct REAL NOT NULL, reported_usd REAL NOT NULL, expected_floor_usd REAL NOT NULL, member_states_json TEXT NOT NULL DEFAULT '[]', detected_at INTEGER NOT NULL)`,
      `CREATE TABLE IF NOT EXISTS family_solo_samples (id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL, member_id TEXT NOT NULL, pool TEXT NOT NULL, drop_pct REAL NOT NULL, reported_usd REAL NOT NULL, reported_tokens INTEGER NOT NULL, usd_per_pct REAL NOT NULL, tokens_per_pct REAL NOT NULL, detected_at INTEGER NOT NULL)`,
      `CREATE TABLE IF NOT EXISTS family_audit_events (id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL, member_id TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL, severity TEXT NOT NULL DEFAULT 'info', summary TEXT NOT NULL, detail_json TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL)`,
    ];
    await db.batch(stmts.map((s) => db.prepare(s)));
    _familySchemaEnsured = true;
  })();
  try {
    await _familySchemaPromise;
  } finally {
    _familySchemaPromise = null;
  }
}

async function authenticateMember(request, db) {
  const auth = request.headers.get('Authorization') || '';
  const token = auth.startsWith('Bearer ') ? auth.slice(7).trim() : '';
  if (!token) return null;
  const th = await sha256Hex(token);
  const now = nowSec();
  const cached = _authMemberCache.get(th);
  if (cached) {
    if (cached.exp > now) return cached.member;
    _authMemberCache.delete(th);
  }
  const row = await db
    .prepare('SELECT * FROM family_members WHERE token_hash = ? AND status != ? LIMIT 1')
    .bind(th, 'revoked')
    .first();
  if (row) {
    evictMapIfNeeded(_authMemberCache, MAX_AUTH_CACHE_ENTRIES);
    _authMemberCache.set(th, { member: row, exp: now + AUTH_CACHE_TTL });
  }
  return row || null;
}

async function logAuditEvent(db, groupId, memberId, kind, severity, summary, detail = {}) {
  await db
    .prepare(
      'INSERT INTO family_audit_events (group_id, member_id, kind, severity, summary, detail_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)',
    )
    .bind(groupId, memberId || '', kind, severity, summary, JSON.stringify(detail || {}), nowSec())
    .run();
}

function reconcilePoolWitnesses(witnesses, membersById, poolKey, now) {
  const cands = [];
  for (const w of witnesses) {
    if (w.pool_key !== poolKey) continue;
    if (now - Number(w.observed_at || 0) > WEEK_SECS) continue;
    const m = membersById.get(w.member_id);
    if (!m || m.status === 'revoked') continue;
    const rawReset = Number(w.reset_at || 0);
    const expired = rawReset > 0 && rawReset <= now;
    const effPct = expired ? 100 : Math.max(0, Math.min(100, Number(w.remaining_pct)));
    cands.push({
      member_id: w.member_id,
      is_manager: m.role === 'manager',
      remaining_pct: round1(effPct),
      reset_at: rawReset > now ? rawReset : 0,
      observed_at: Number(w.observed_at || 0),
      plan_tier: w.plan_tier || '',
    });
  }
  if (!cands.length) {
    return {
      available: false,
      remaining_pct: null,
      consumed_pct: 0,
      reset_at: null,
      cycle_start_at: null,
      witness_count: 0,
      manager_reset_at: null,
    };
  }
  // Prefer freshest observation, breaking ties by manager priority; reconcile same reset window (±10 min) monotonically (min remaining)
  cands.sort((a, b) => b.observed_at - a.observed_at || Number(b.is_manager) - Number(a.is_manager));
  const anchor = cands[0];
  const sameWindow = anchor.reset_at
    ? cands.filter((c) => !c.reset_at || Math.abs(c.reset_at - anchor.reset_at) <= 600)
    : cands;
  const minPct = sameWindow.reduce((acc, c) => Math.min(acc, c.remaining_pct), 100);
  const managerWit = cands.find((c) => c.is_manager && c.reset_at > 0);
  const resetAt = managerWit?.reset_at || anchor.reset_at || null;
  const windowSecs = poolKey.endsWith('-5h') ? 5 * HOUR_SECS : WEEK_SECS;
  const cycleStartAt = resetAt ? Math.floor((resetAt - windowSecs) / HOUR_SECS) * HOUR_SECS : Math.floor((now - windowSecs) / HOUR_SECS) * HOUR_SECS;

  return {
    available: true,
    remaining_pct: round1(minPct),
    consumed_pct: round1(Math.max(0, 100 - minPct)),
    reset_at: resetAt,
    cycle_start_at: cycleStartAt,
    witness_count: sameWindow.length,
    manager_reset_at: managerWit?.reset_at || null,
  };
}

function evaluateAlignment(memberId, role, witnesses, managerResetAt, now) {
  if (role === 'manager') {
    return { status: 'manager', label: '管理员主池基准', reset_diff_secs: 0 };
  }
  const own = witnesses.find((w) => w.member_id === memberId && w.pool_key === 'gemini-7d' && Number(w.reset_at || 0) > now);
  if (!own) {
    return { status: 'pending', label: '待采集共享池水位', reset_diff_secs: null };
  }
  if (!managerResetAt) {
    return { status: 'pending', label: '待管理员上报主池基准', reset_diff_secs: null };
  }
  const diff = Math.abs(Number(own.reset_at) - Number(managerResetAt));
  if (diff <= 600) {
    return {
      status: 'aligned',
      label: diff < 60 ? '共享池已对齐 · 误差 <1m' : `共享池已对齐 · 误差 ${Math.round(diff / 60)}m`,
      reset_diff_secs: diff,
    };
  }
  return {
    status: 'mismatch',
    label: `重置时间偏差 ${Math.round(diff / 60)}m · 请核对账号`,
    reset_diff_secs: diff,
  };
}

async function computeGroupBoard(db, groupId, viewerMember, preloaded = null) {
  const now = nowSec();
  const group = preloaded?.group || (await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(groupId).first());
  if (!group) return null;
  const rules = parseRules(group.rules_json);
  const isManager = viewerMember.role === 'manager';

  const [membersRes, devicesRes, witnessRes, dropsRes, soloRes, auditRes] = await Promise.all([
    preloaded?.members
      ? Promise.resolve({ results: preloaded.members })
      : db.prepare('SELECT * FROM family_members WHERE group_id = ? AND status != ? ORDER BY role DESC, created_at ASC').bind(groupId, 'revoked').all(),
    preloaded?.devices
      ? Promise.resolve({ results: preloaded.devices })
      : db.prepare('SELECT * FROM family_devices WHERE group_id = ?').bind(groupId).all(),
    preloaded?.witnesses
      ? Promise.resolve({ results: preloaded.witnesses })
      : db.prepare('SELECT * FROM family_quota_witnesses WHERE group_id = ?').bind(groupId).all(),
    isManager
      ? db.prepare('SELECT * FROM family_drop_snapshots WHERE group_id = ? AND detected_at >= ? ORDER BY detected_at DESC LIMIT 30').bind(groupId, now - 14 * DAY_SECS).all()
      : Promise.resolve({ results: [] }),
    db.prepare('SELECT * FROM family_solo_samples WHERE group_id = ? AND detected_at >= ? ORDER BY detected_at DESC LIMIT 120').bind(groupId, now - 30 * DAY_SECS).all(),
    isManager
      ? db.prepare('SELECT * FROM family_audit_events WHERE group_id = ? ORDER BY created_at DESC LIMIT 40').bind(groupId).all()
      : Promise.resolve({ results: [] }),
  ]);

  const members = membersRes.results || [];
  const devices = devicesRes.results || [];
  const witnesses = witnessRes.results || [];
  const membersById = preloaded?.membersById || new Map(members.map((m) => [m.id, m]));

  const g7 = preloaded?.g7 || reconcilePoolWitnesses(witnesses, membersById, 'gemini-7d', now);
  const g5 = preloaded?.g5 || reconcilePoolWitnesses(witnesses, membersById, 'gemini-5h', now);
  const c7 = preloaded?.c7 || reconcilePoolWitnesses(witnesses, membersById, '3p-7d', now);
  const c5 = preloaded?.c5 || reconcilePoolWitnesses(witnesses, membersById, '3p-5h', now);

  const gStart = g7.cycle_start_at || Math.floor((now - WEEK_SECS) / HOUR_SECS) * HOUR_SECS;
  const cStart = c7.cycle_start_at || Math.floor((now - WEEK_SECS) / HOUR_SECS) * HOUR_SECS;
  const earliest = preloaded?.earliest ?? Math.min(gStart, cStart);

  const bucketsRes = preloaded?.buckets
    ? { results: preloaded.buckets }
    : await db
        .prepare('SELECT member_id, device_id, hour_ts, model, pool, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd FROM family_usage_buckets WHERE group_id = ? AND hour_ts >= ?')
        .bind(groupId, earliest)
        .all();
  const buckets = bucketsRes.results || [];

  const agg = new Map();
  for (const m of members) {
    agg.set(m.id, {
      gemini_usd: 0,
      claude_usd: 0,
      gemini_tokens: 0,
      claude_tokens: 0,
      gemini_requests: 0,
      claude_requests: 0,
      last_hour_gemini_usd: 0,
      last_hour_claude_usd: 0,
    });
  }
  let totalGemUsd = 0;
  let totalClaUsd = 0;
  const oneHourCutoff = Math.floor((now - HOUR_SECS) / HOUR_SECS) * HOUR_SECS;

  for (const b of buckets) {
    const rec = agg.get(b.member_id);
    if (!rec) continue;
    const tok = Number(b.input_tokens || 0) + Number(b.output_tokens || 0) + Number(b.cache_read_tokens || 0);
    const usd = Number(b.cost_usd || 0);
    const reqs = Number(b.requests || 0);
    const pool = b.pool === 'third_party' ? 'third_party' : 'gemini';
    if (pool === 'third_party') {
      if (Number(b.hour_ts) >= cStart) {
        rec.claude_usd += usd;
        rec.claude_tokens += tok;
        rec.claude_requests += reqs;
        totalClaUsd += usd;
        if (Number(b.hour_ts) >= oneHourCutoff) rec.last_hour_claude_usd += usd;
      }
    } else if (Number(b.hour_ts) >= gStart) {
      rec.gemini_usd += usd;
      rec.gemini_tokens += tok;
      rec.gemini_requests += reqs;
      totalGemUsd += usd;
      if (Number(b.hour_ts) >= oneHourCutoff) rec.last_hour_gemini_usd += usd;
    }
  }

  // Solo-rate baseline to estimate true pool USD-per-1% and detect under-reporting
  const soloRows = soloRes.results || [];
  const soloByPool = { gemini: [], third_party: [] };
  for (const s of soloRows) {
    if (s.pool === 'third_party') soloByPool.third_party.push(s);
    else soloByPool.gemini.push(s);
  }
  const gemUsdPerPct = median(soloByPool.gemini.map((r) => Number(r.usd_per_pct || 0)));
  const claUsdPerPct = median(soloByPool.third_party.map((r) => Number(r.usd_per_pct || 0)));

  // Estimate blackhole gap: when calibrated solo median exists, compare expected USD vs reported USD; otherwise use conservative floor
  const calcBlackhole = (poolInfo, reportedUsd, calibratedUsdPerPct) => {
    if (!poolInfo.available || poolInfo.consumed_pct < 3) {
      return { unattributed_pct: 0, gap_warning: false, attributed_pct: poolInfo.consumed_pct || 0 };
    }
    if (calibratedUsdPerPct > 0.15) {
      const attributedPct = Math.min(poolInfo.consumed_pct, reportedUsd / calibratedUsdPerPct);
      const gap = Math.max(0, poolInfo.consumed_pct - attributedPct);
      return {
        unattributed_pct: round1(gap),
        attributed_pct: round1(attributedPct),
        gap_warning: gap >= rules.blackhole_drop_pct,
      };
    }
    // Cold-start conservative floor before 3+ solo calibration samples exist
    const floorUsd = Math.max(0.8, poolInfo.consumed_pct * 0.08);
    if (reportedUsd < floorUsd && poolInfo.consumed_pct >= 12) {
      const estAttr = Math.min(poolInfo.consumed_pct, (reportedUsd / floorUsd) * poolInfo.consumed_pct);
      const gap = Math.max(0, poolInfo.consumed_pct - estAttr);
      return {
        unattributed_pct: round1(gap),
        attributed_pct: round1(estAttr),
        gap_warning: gap >= rules.blackhole_drop_pct,
      };
    }
    return { unattributed_pct: 0, attributed_pct: round1(poolInfo.consumed_pct), gap_warning: false };
  };

  const gemBh = calcBlackhole(g7, totalGemUsd, gemUsdPerPct);
  const claBh = calcBlackhole(c7, totalClaUsd, claUsdPerPct);

  const isEndgameActive = (poolInfo) => {
    if (!rules.endgame_reclaim_enabled || !poolInfo.available || !poolInfo.reset_at) return false;
    const leftSecs = poolInfo.reset_at - now;
    return (
      leftSecs > 0 &&
      leftSecs <= rules.endgame_reclaim_hours * HOUR_SECS &&
      Number(poolInfo.remaining_pct || 0) >= rules.endgame_reclaim_min_remaining_pct
    );
  };
  const gemEndgame = isEndgameActive(g7);
  const claEndgame = isEndgameActive(c7);

  const memberViews = members.map((m) => {
    const a = agg.get(m.id);
    const devs = devices.filter((d) => d.member_id === m.id);
    const latestHb = devs.reduce((mx, d) => Math.max(mx, Number(d.last_heartbeat_at || 0)), 0);
    const onlineDevs = devs.filter((d) => now - Number(d.last_heartbeat_at || 0) <= 600);
    const activeState = onlineDevs.length
      ? onlineDevs[0].active_state || 'verified'
      : latestHb > 0
        ? 'offline'
        : 'never_seen';

    const gemAttributedPoolPct =
      totalGemUsd > 0 && gemBh.attributed_pct > 0
        ? round1((a.gemini_usd / totalGemUsd) * gemBh.attributed_pct)
        : 0;
    const claAttributedPoolPct =
      totalClaUsd > 0 && claBh.attributed_pct > 0
        ? round1((a.claude_usd / totalClaUsd) * claBh.attributed_pct)
        : 0;

    const gemShare = Number(m.gemini_share_pct ?? 20);
    const claShare = Number(m.claude_share_pct ?? 20);
    const gemShareProgress = gemShare > 0 ? round1((gemAttributedPoolPct / gemShare) * 100) : gemAttributedPoolPct > 0 ? 999 : 0;
    const claShareProgress = claShare > 0 ? round1((claAttributedPoolPct / claShare) * 100) : claAttributedPoolPct > 0 ? 999 : 0;

    let manualLocked = [];
    try {
      const parsed = JSON.parse(m.manual_lock_pools || '[]');
      if (Array.isArray(parsed)) manualLocked = parsed;
    } catch {
      manualLocked = [];
    }

    const lockedPools = new Set();
    let lockReason = '';
    if (m.role !== 'manager') {
      if (m.status === 'locked') {
        lockedPools.add('gemini');
        lockedPools.add('third_party');
        lockReason = '管理员已手动冻结该成员';
      } else {
        for (const p of manualLocked) lockedPools.add(p);
        if (rules.policy_mode === 'auto_lock') {
          if (!gemEndgame && gemShare >= 0 && gemShareProgress >= 100) {
            lockedPools.add('gemini');
            lockReason = `Gemini 周份额已用满 (${gemAttributedPoolPct}% / ${gemShare}%)`;
          }
          if (!claEndgame && claShare >= 0 && claShareProgress >= 100) {
            lockedPools.add('third_party');
            lockReason = lockReason
              ? `${lockReason}；Claude 周份额已用满`
              : `Claude 周份额已用满 (${claAttributedPoolPct}% / ${claShare}%)`;
          }
        }
      }
    }

    const alignment = evaluateAlignment(m.id, m.role, witnesses, g7.manager_reset_at, now);
    const offlineAlert =
      m.status === 'active' &&
      m.role !== 'manager' &&
      latestHb > 0 &&
      now - latestHb >= rules.offline_alert_hours * HOUR_SECS;

    return {
      id: m.id,
      role: m.role,
      display_name: m.display_name,
      email_masked: m.email_masked || '',
      has_bound_email: Boolean(m.email_hash),
      status: m.status,
      joined_at: Number(m.joined_at || 0),
      gemini_share_pct: gemShare,
      claude_share_pct: claShare,
      gemini_used_pool_pct: gemAttributedPoolPct,
      claude_used_pool_pct: claAttributedPoolPct,
      gemini_share_progress_pct: gemShareProgress,
      claude_share_progress_pct: claShareProgress,
      gemini_usd: round2(a.gemini_usd),
      claude_usd: round2(a.claude_usd),
      total_usd: round2(a.gemini_usd + a.claude_usd),
      gemini_tokens: a.gemini_tokens,
      claude_tokens: a.claude_tokens,
      total_tokens: a.gemini_tokens + a.claude_tokens,
      requests: a.gemini_requests + a.claude_requests,
      device_count: devs.length,
      online_device_count: onlineDevs.length,
      devices: devs.map((d) => ({
        device_id: d.device_id,
        device_name: d.device_name,
        platform: d.platform,
        app_version: d.app_version,
        active_state: d.active_state,
        last_heartbeat_at: Number(d.last_heartbeat_at || 0),
      })),
      active_state: activeState,
      last_heartbeat_at: latestHb,
      offline_alert: offlineAlert,
      alignment,
      locked_pools: Array.from(lockedPools),
      lock_reason: lockReason,
      manual_lock_pools: manualLocked,
    };
  });

  const selfView = memberViews.find((m) => m.id === viewerMember.id) || null;
  const resp = {
    ok: true,
    server_time: now,
    group: {
      id: group.id,
      name: group.name,
      manager_name: group.manager_name,
      manager_email_masked: group.manager_email_masked,
      plan_tier: group.plan_tier,
      rules,
    },
    pools: {
      gemini_7d: { ...g7, reported_usd: round2(totalGemUsd), ...gemBh, endgame_reclaim_active: gemEndgame },
      gemini_5h: g5,
      claude_7d: { ...c7, reported_usd: round2(totalClaUsd), ...claBh, endgame_reclaim_active: claEndgame },
      claude_5h: c5,
    },
    members: memberViews,
    self_member_id: viewerMember.id,
    self_role: viewerMember.role,
    my_lock_state: {
      locked_pools: selfView?.locked_pools || [],
      reason: selfView?.lock_reason || '',
      gemini_reset_at: g7.reset_at,
      claude_reset_at: c7.reset_at,
      endgame_reclaim_active: gemEndgame || claEndgame,
      updated_at: now,
    },
  };

  // Manager-only deep anti-tamper audit panel
  if (viewerMember.role === 'manager') {
    const drops = dropsRes.results || [];
    const corrMap = new Map();
    for (const d of drops) {
      let states = [];
      try {
        states = JSON.parse(d.member_states_json || '[]') || [];
      } catch {
        states = [];
      }
      for (const st of states) {
        if (!st || !st.member_id) continue;
        const cur = corrMap.get(st.member_id) || {
          member_id: st.member_id,
          display_name: st.display_name || st.member_id,
          total_drops: 0,
          suspect_hits: 0,
          offline_hits: 0,
          other_account_hits: 0,
        };
        cur.total_drops += 1;
        if (st.state !== 'reported') {
          cur.suspect_hits += 1;
          if (st.state === 'offline' || st.state === 'never_seen') cur.offline_hits += 1;
          if (st.state === 'other_account') cur.other_account_hits += 1;
        }
        corrMap.set(st.member_id, cur);
      }
    }
    const blackholeSuspects = Array.from(corrMap.values())
      .map((r) => ({
        ...r,
        hit_ratio_pct: r.total_drops > 0 ? round1((r.suspect_hits / r.total_drops) * 100) : 0,
      }))
      .sort((a, b) => b.suspect_hits - a.suspect_hits || b.hit_ratio_pct - a.hit_ratio_pct);

    const soloAudit = [];
    for (const poolKey of ['gemini', 'third_party']) {
      const rows = soloByPool[poolKey];
      const byM = new Map();
      for (const r of rows) {
        if (!byM.has(r.member_id)) byM.set(r.member_id, []);
        byM.get(r.member_id).push(r);
      }
      for (const [mid, list] of byM.entries()) {
        const peerRows = rows.filter((x) => x.member_id !== mid);
        const ownMed = median(list.map((x) => Number(x.usd_per_pct || 0)));
        const peerMed = peerRows.length >= 2 ? median(peerRows.map((x) => Number(x.usd_per_pct || 0))) : null;
        const ratio = peerMed && peerMed > 0.15 ? round2(ownMed / peerMed) : null;
        const mInfo = membersById.get(mid);
        soloAudit.push({
          member_id: mid,
          display_name: mInfo?.display_name || mid,
          pool: poolKey,
          samples: list.length,
          usd_per_pct: round2(ownMed),
          peer_usd_per_pct: peerMed ? round2(peerMed) : null,
          ratio,
          flagged: Boolean(list.length >= 2 && ratio !== null && ratio < rules.solo_rate_warn_ratio),
        });
      }
    }

    resp.audit = {
      drop_snapshots: drops.slice(0, 15).map((d) => ({
        id: d.id,
        pool: d.pool,
        drop_pct: round1(d.drop_pct),
        remaining_pct: round1(d.remaining_pct),
        reported_usd: round2(d.reported_usd),
        expected_floor_usd: round2(d.expected_floor_usd),
        member_states: (() => {
          try {
            return JSON.parse(d.member_states_json || '[]');
          } catch {
            return [];
          }
        })(),
        detected_at: Number(d.detected_at || 0),
      })),
      blackhole_suspects: blackholeSuspects,
      solo_rate_audit: soloAudit,
      recent_events: (auditRes.results || []).map((e) => ({
        id: e.id,
        member_id: e.member_id,
        display_name: membersById.get(e.member_id)?.display_name || '',
        kind: e.kind,
        severity: e.severity,
        summary: e.summary,
        created_at: Number(e.created_at || 0),
      })),
    };
  }

  return resp;
}

async function evaluateDropAndSoloOnReport(db, group, rules, reporterMember, now, preloaded = null) {
  let members = preloaded?.members;
  let devices = preloaded?.devices;
  let witnesses = preloaded?.witnesses;
  if (!members || !devices || !witnesses) {
    const [membersRes, devicesRes, witnessRes] = await Promise.all([
      members
        ? Promise.resolve({ results: members })
        : db.prepare('SELECT id, role, display_name, status FROM family_members WHERE group_id = ? AND status != ?').bind(group.id, 'revoked').all(),
      devices ? Promise.resolve({ results: devices }) : db.prepare('SELECT * FROM family_devices WHERE group_id = ?').bind(group.id).all(),
      witnesses ? Promise.resolve({ results: witnesses }) : db.prepare('SELECT * FROM family_quota_witnesses WHERE group_id = ?').bind(group.id).all(),
    ]);
    members = membersRes.results || [];
    devices = devicesRes.results || [];
    witnesses = witnessRes.results || [];
  }
  const membersById = preloaded?.membersById || new Map(members.map((m) => [m.id, m]));

  for (const [pool, poolKey] of [
    ['gemini', 'gemini-7d'],
    ['third_party', '3p-7d'],
  ]) {
    const info =
      pool === 'gemini'
        ? preloaded?.g7 || reconcilePoolWitnesses(witnesses, membersById, poolKey, now)
        : preloaded?.c7 || reconcilePoolWitnesses(witnesses, membersById, poolKey, now);
    if (!info.available || info.remaining_pct === null) continue;

    const cycleStart = info.cycle_start_at || Math.floor((now - WEEK_SECS) / HOUR_SECS) * HOUR_SECS;
    let curUsd = 0;
    let curToks = 0;
    if (Array.isArray(preloaded?.buckets)) {
      for (const b of preloaded.buckets) {
        const bPool = b.pool === 'third_party' ? 'third_party' : 'gemini';
        if (bPool === pool && Number(b.hour_ts || 0) >= cycleStart) {
          curUsd += Number(b.cost_usd || 0);
          curToks += Number(b.input_tokens || 0) + Number(b.output_tokens || 0) + Number(b.cache_read_tokens || 0);
        }
      }
    } else {
      const sumRow = await db
        .prepare(
          'SELECT COALESCE(SUM(cost_usd), 0) AS usd, COALESCE(SUM(input_tokens + output_tokens + cache_read_tokens), 0) AS toks FROM family_usage_buckets WHERE group_id = ? AND pool = ? AND hour_ts >= ?',
        )
        .bind(group.id, pool, cycleStart)
        .first();
      curUsd = Number(sumRow?.usd || 0);
      curToks = Number(sumRow?.toks || 0);
    }

    const prevWm = await db
      .prepare('SELECT * FROM family_pool_watermarks WHERE group_id = ? AND pool = ?')
      .bind(group.id, pool)
      .first();

    const sameReset =
      prevWm &&
      info.reset_at &&
      Number(prevWm.last_reset_at || 0) > 0 &&
      Math.abs(Number(prevWm.last_reset_at) - Number(info.reset_at)) <= 600;

    if (prevWm && sameReset) {
      const dropPct = Number(prevWm.last_remaining_pct) - Number(info.remaining_pct);
      const deltaUsd = Math.max(0, curUsd - Number(prevWm.last_reported_usd || 0));
      const deltaToks = Math.max(0, curToks - Number(prevWm.last_reported_tokens || 0));

      if (dropPct >= rules.blackhole_drop_pct) {
        const expectedFloor = Math.max(0.5, dropPct * 0.08);
        const recentReportersRes = await db
          .prepare(
            'SELECT DISTINCT member_id FROM family_usage_buckets WHERE group_id = ? AND pool = ? AND updated_at >= ?',
          )
          .bind(group.id, pool, Math.max(Number(prevWm.updated_at || 0) - 120, now - HOUR_SECS))
          .all();
        const reportedSet = new Set((recentReportersRes.results || []).map((r) => r.member_id));

        const memberStates = members.map((m) => {
          const devs = devices.filter((d) => d.member_id === m.id);
          const fresh = devs.find((d) => now - Number(d.last_heartbeat_at || 0) <= 900);
          let st = 'offline';
          if (reportedSet.has(m.id)) st = 'reported';
          else if (fresh) st = fresh.active_state === 'other_account' ? 'other_account' : 'idle_online';
          else if (devs.length === 0) st = 'never_seen';
          return { member_id: m.id, display_name: m.display_name, state: st };
        });

        // 1. Blackhole drop detection
        if (deltaUsd < expectedFloor) {
          await db
            .prepare(
              'INSERT INTO family_drop_snapshots (group_id, pool, drop_pct, remaining_pct, reported_usd, expected_floor_usd, member_states_json, detected_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
            )
            .bind(
              group.id,
              pool,
              round1(dropPct),
              info.remaining_pct,
              round2(deltaUsd),
              round2(expectedFloor),
              JSON.stringify(memberStates),
              now,
            )
            .run();
          const suspects = memberStates
            .filter((x) => x.state !== 'reported')
            .map((x) => `${x.display_name}(${x.state})`)
            .join('、');
          const summary = `${pool === 'third_party' ? 'Claude' : 'Gemini'} 共享池骤降 ${round1(dropPct)}%（余 ${info.remaining_pct}%），但上报仅 $${round2(deltaUsd)}；未上报名单：${suspects || '无'}`;
          await logAuditEvent(db, group.id, '', 'BLACKHOLE_DROP', 'high', summary, { pool, drop_pct: dropPct });
          if (rules.webhook_url && rules.webhook_events.includes('blackhole')) {
            await sendWebhookAlert(rules.webhook_url, `GravityHub 家庭组黑洞掉额告警 · ${group.name}`, summary);
          }

          // Check LOCK_BYPASSED if any locked member was offline during drop
          const lockedOffline = members.filter(
            (m) =>
              m.status === 'locked' &&
              !reportedSet.has(m.id) &&
              memberStates.some((x) => x.member_id === m.id && (x.state === 'offline' || x.state === 'never_seen')),
          );
          for (const lm of lockedOffline) {
            const msg = `已锁定成员 ${lm.display_name} 离线期间共享池持续掉额 ${round1(dropPct)}%，疑似绕过本地拦截`;
            await logAuditEvent(db, group.id, lm.id, 'LOCK_BYPASSED', 'high', msg, { pool, drop_pct: dropPct });
            if (rules.webhook_url && rules.webhook_events.includes('lock_bypassed')) {
              await sendWebhookAlert(rules.webhook_url, `GravityHub 疑似绕过锁定告警 · ${group.name}`, msg);
            }
          }
        } else if (reportedSet.size === 1) {
          // 2. Clean solo-window sample: strictly 1 reporter and all other active members online-idle
          const soleId = Array.from(reportedSet)[0];
          const othersClean = memberStates.every((x) => x.member_id === soleId || x.state === 'idle_online');
          if (othersClean && dropPct >= 3 && deltaUsd > 0) {
            await db
              .prepare(
                'INSERT INTO family_solo_samples (group_id, member_id, pool, drop_pct, reported_usd, reported_tokens, usd_per_pct, tokens_per_pct, detected_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
              )
              .bind(
                group.id,
                soleId,
                pool,
                round1(dropPct),
                round2(deltaUsd),
                deltaToks,
                round2(deltaUsd / dropPct),
                Math.round(deltaToks / dropPct),
                now,
              )
              .run();
          }
        }
      }
    }

    // Update watermark only when drop occurred, reset changed, or watermark missing
    if (!prevWm || !sameReset || Number(prevWm.last_remaining_pct) - Number(info.remaining_pct) >= 2) {
      await db
        .prepare(
          `INSERT INTO family_pool_watermarks (group_id, pool, last_remaining_pct, last_reset_at, last_reported_usd, last_reported_tokens, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(group_id, pool) DO UPDATE SET
             last_remaining_pct = excluded.last_remaining_pct,
             last_reset_at = excluded.last_reset_at,
             last_reported_usd = excluded.last_reported_usd,
             last_reported_tokens = excluded.last_reported_tokens,
             updated_at = excluded.updated_at`,
        )
        .bind(group.id, pool, info.remaining_pct, info.reset_at || 0, curUsd, curToks, now)
        .run();
    }
  }
  void reporterMember;
}

async function handleFamilyRequest(request, env, parts, url) {
  if (!env.FAMILY_DB) {
    return jsonResp(
      {
        ok: false,
        error: 'FAMILY_DB (Cloudflare D1) is not bound on this Worker. Please bind D1 as FAMILY_DB.',
      },
      503,
    );
  }
  const db = env.FAMILY_DB;
  await ensureFamilySchema(db);

  // POST /v1/family/groups -> create family group as manager
  if (parts.length === 3 && parts[2] === 'groups' && request.method === 'POST') {
    const body = await request.json().catch(() => ({}));
    const requiredSecret = String(env.FAMILY_DEPLOY_SECRET || '').trim();
    if (requiredSecret) {
      const provided = String(request.headers.get('X-Deploy-Secret') || body.deploy_secret || '').trim();
      if (provided !== requiredSecret) {
        return jsonResp({ ok: false, error: '部署密钥（FAMILY_DEPLOY_SECRET）不正确' }, 401);
      }
    }
    const name = String(body.name || '我的家庭组').trim().slice(0, 64);
    const managerName = String(body.manager_name || '管理员').trim().slice(0, 48);
    const managerEmailHash = String(body.email_hash || '').trim().toLowerCase();
    const managerEmailMasked = String(body.email_masked || '').trim().slice(0, 64);
    const planTier = String(body.plan_tier || '').trim().slice(0, 32);
    const rules = parseRules(body.rules || {});
    const ts = nowSec();
    const groupId = randomToken('fam', 8);
    const memberId = randomToken('mem', 8);
    const memberToken = randomToken('ghfm', 24);
    const tokenHash = await sha256Hex(memberToken);
    const gemShare = Number(body.gemini_share_pct ?? 100);
    const claShare = Number(body.claude_share_pct ?? 100);

    await db.batch([
      db
        .prepare(
          'INSERT INTO family_groups (id, name, manager_name, manager_email_masked, plan_tier, rules_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)',
        )
        .bind(groupId, name, managerName, managerEmailMasked, planTier, JSON.stringify(rules), ts, ts),
      db
        .prepare(
          'INSERT INTO family_members (id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, token_hash, joined_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)',
        )
        .bind(
          memberId,
          groupId,
          'manager',
          managerName,
          managerEmailHash,
          managerEmailMasked,
          gemShare,
          claShare,
          'active',
          '[]',
          tokenHash,
          ts,
          ts,
          ts,
        ),
    ]);

    if (body.device_id) {
      await db
        .prepare(
          'INSERT OR REPLACE INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
        )
        .bind(
          groupId,
          memberId,
          String(body.device_id).slice(0, 64),
          String(body.device_name || '主设备').slice(0, 64),
          String(body.platform || '').slice(0, 32),
          String(body.app_version || '').slice(0, 24),
          'verified',
          ts,
          ts,
        )
        .run();
    }

    await logAuditEvent(db, groupId, memberId, 'GROUP_CREATED', 'info', `管理员 ${managerName} 创建家庭组「${name}」`);

    return jsonResp({
      ok: true,
      group_id: groupId,
      member_id: memberId,
      role: 'manager',
      member_token: memberToken,
      group: { id: groupId, name, manager_name: managerName, manager_email_masked: managerEmailMasked, plan_tier: planTier, rules },
    });
  }

  // POST /v1/family/join -> claim one-time invite code as member
  if (parts.length === 3 && parts[2] === 'join' && request.method === 'POST') {
    const body = await request.json().catch(() => ({}));
    const inviteToken = String(body.invite_token || '').trim();
    if (!inviteToken) return jsonResp({ ok: false, error: '缺少邀请令牌' }, 400);
    const codeHash = await sha256Hex(inviteToken);
    const inv = await db.prepare('SELECT * FROM family_invites WHERE code_hash = ? LIMIT 1').bind(codeHash).first();
    const ts = nowSec();
    if (!inv) return jsonResp({ ok: false, error: '邀请码无效或不存在' }, 404);
    if (Number(inv.used_at || 0) > 0) return jsonResp({ ok: false, error: '该一次性邀请码已被使用，请联系管理员重新生成' }, 409);
    if (Number(inv.expires_at || 0) > 0 && ts > Number(inv.expires_at)) {
      return jsonResp({ ok: false, error: '邀请码已过期，请联系管理员重新生成' }, 410);
    }

    const emailHash = String(body.email_hash || '').trim().toLowerCase();
    const emailMasked = String(body.email_masked || '').trim().slice(0, 64);
    if (inv.expected_email_hash && emailHash && inv.expected_email_hash !== emailHash) {
      return jsonResp({ ok: false, error: '当前选择的 Google 账号与管理员预填的家庭组邮箱不匹配，请切换对应账号后重试' }, 403);
    }

    const memberToken = randomToken('ghfm', 24);
    const tokenHash = await sha256Hex(memberToken);
    const displayName = String(body.display_name || '').trim().slice(0, 48);
    const group = await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(inv.group_id).first();
    const member = await db.prepare('SELECT * FROM family_members WHERE id = ?').bind(inv.member_id).first();
    if (!group || !member) return jsonResp({ ok: false, error: '家庭组或成员席位不存在' }, 404);

    const finalName = displayName || member.display_name;
    const finalEmailHash = emailHash || inv.expected_email_hash || member.email_hash || '';

    await db.batch([
      db.prepare('UPDATE family_invites SET used_at = ? WHERE code_hash = ?').bind(ts, codeHash),
      db
        .prepare(
          'UPDATE family_members SET display_name = ?, email_hash = ?, email_masked = ?, status = ?, token_hash = ?, joined_at = ?, updated_at = ? WHERE id = ?',
        )
        .bind(finalName, finalEmailHash, emailMasked || member.email_masked, 'active', tokenHash, ts, ts, member.id),
      db
        .prepare(
          'INSERT OR REPLACE INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
        )
        .bind(
          group.id,
          member.id,
          String(body.device_id || randomToken('dev', 6)).slice(0, 64),
          String(body.device_name || '成员设备').slice(0, 64),
          String(body.platform || '').slice(0, 32),
          String(body.app_version || '').slice(0, 24),
          inv.pending_join ? 'pending_join' : 'verified',
          ts,
          ts,
        ),
    ]);

    await logAuditEvent(
      db,
      group.id,
      member.id,
      'MEMBER_JOINED',
      'info',
      `成员 ${finalName}（${emailMasked || '未公开邮箱'}）完成自助绑定入组`,
    );
    invalidateGroupCaches(group.id, { clearAuth: true });

    return jsonResp({
      ok: true,
      group_id: group.id,
      group_name: group.name,
      manager_name: group.manager_name,
      manager_email_masked: group.manager_email_masked,
      member_id: member.id,
      role: member.role,
      display_name: finalName,
      member_token: memberToken,
      joined_at: ts,
    });
  }

  // All remaining routes require member/manager Bearer token
  const authMember = await authenticateMember(request, db);
  if (!authMember) {
    return jsonResp({ ok: false, error: '未授权或成员凭证已吊销' }, 401);
  }

  // GET /v1/family/board
  if (parts.length === 3 && parts[2] === 'board' && request.method === 'GET') {
    const forceFresh = url.searchParams.get('fresh') === '1';
    if (!forceFresh) {
      const cachedBoard = getCachedBoard(authMember.group_id, authMember.role, authMember.id);
      if (cachedBoard) {
        return jsonResp({ ...cachedBoard, cached: true });
      }
    }
    const board = await computeGroupBoard(db, authMember.group_id, authMember);
    if (!board) return jsonResp({ ok: false, error: '家庭组不存在' }, 404);
    setCachedBoard(authMember.group_id, authMember.role, authMember.id, board);
    return jsonResp(board);
  }

  // POST /v1/family/report
  if (parts.length === 3 && parts[2] === 'report' && request.method === 'POST') {
    const body = await request.json().catch(() => ({}));
    const ts = nowSec();
    const deviceId = String(body.device_id || '').trim().slice(0, 64);
    if (!deviceId) return jsonResp({ ok: false, error: '缺少 device_id' }, 400);

    const appVersion = String(body.app_version || '').trim().slice(0, 24);
    const isLegacy = isLegacyBuggyClientVersion(appVersion);
    const throttleKey = `${authMember.id}:${deviceId}`;
    const isBurst = recordAndCheckReportBurst(throttleKey, ts);
    const effectiveThrottleSecs =
      isLegacy || isBurst ? LEGACY_REPORT_THROTTLE_SECS : REPORT_THROTTLE_SECS;

    const buildThrottledResp = (entry) => {
      const freshBoard = getCachedBoard(authMember.group_id, authMember.role, authMember.id, ts);
      return jsonResp({
        ...entry.payload,
        accepted_buckets: 0,
        throttled: true,
        throttle_secs: effectiveThrottleSecs,
        upgrade_recommended: isLegacy,
        board: freshBoard || entry.payload.board || null,
      });
    };

    const throttledEntry = _reportThrottleCache.get(throttleKey);
    if (throttledEntry && ts - throttledEntry.ts < effectiveThrottleSecs) {
      return buildThrottledResp(throttledEntry);
    }

    const pendingWork = _inFlightReports.get(throttleKey);
    if (pendingWork) {
      try {
        await pendingWork;
      } catch {
        // Fall through if leader failed
      }
      const afterPendingEntry = _reportThrottleCache.get(throttleKey);
      if (afterPendingEntry) {
        return buildThrottledResp(afterPendingEntry);
      }
    }

    const workPromise = (async () => {
      const group = await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(authMember.group_id).first();
      if (!group) return { status: 404, payload: { ok: false, error: '家庭组不存在' } };
      const rules = parseRules(group.rules_json);

      const reportedEmailHash = String(body.email_hash || '').trim().toLowerCase();
      const activeState = String(body.active_state || 'verified').slice(0, 24);
      const emailMatches =
        !authMember.email_hash || !reportedEmailHash || authMember.email_hash === reportedEmailHash;

      // 1. Update device heartbeat
      await db
        .prepare(
          `INSERT INTO family_devices (group_id, member_id, device_id, device_name, platform, app_version, active_state, last_heartbeat_at, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(group_id, member_id, device_id) DO UPDATE SET
             device_name = excluded.device_name,
             platform = excluded.platform,
             app_version = excluded.app_version,
             active_state = excluded.active_state,
             last_heartbeat_at = excluded.last_heartbeat_at,
             updated_at = excluded.updated_at`,
        )
        .bind(
          authMember.group_id,
          authMember.id,
          deviceId,
          String(body.device_name || '').slice(0, 64),
          String(body.platform || '').slice(0, 32),
          appVersion,
          emailMatches ? activeState : 'other_account',
          ts,
          ts,
        )
        .run();

    // 2. Ingest monotonic MAX() usage buckets (respecting joined_at time wall & verified email lock)
    // Pre-fetch existing buckets in a single query to skip unchanged history rows (0 D1 writes when unchanged).
    const joinHourFloor =
      Number(authMember.joined_at || 0) > 0
        ? Math.floor(Number(authMember.joined_at) / HOUR_SECS) * HOUR_SECS
        : 0;
    const buckets = Array.isArray(body.buckets) ? body.buckets.slice(0, 500) : [];
    let acceptedBuckets = 0;
    let wipeDetected = false;

    if (emailMatches && buckets.length > 0) {
      let minHour = Number.MAX_SAFE_INTEGER;
      for (const b of buckets) {
        const hts = Math.floor(Number(b.hour_ts || 0) / HOUR_SECS) * HOUR_SECS;
        if (hts >= joinHourFloor && hts < minHour) minHour = hts;
      }
      if (minHour < Number.MAX_SAFE_INTEGER) {
        const existingRes = await db
          .prepare(
            'SELECT hour_ts, model, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd FROM family_usage_buckets WHERE group_id = ? AND member_id = ? AND device_id = ? AND hour_ts >= ?',
          )
          .bind(authMember.group_id, authMember.id, deviceId, minHour)
          .all();
        const existingMap = new Map();
        for (const r of existingRes.results || []) {
          existingMap.set(`${Number(r.hour_ts)}|${String(r.model)}`, r);
        }

        const bucketStmts = [];
        for (const b of buckets) {
          const hourTs = Math.floor(Number(b.hour_ts || 0) / HOUR_SECS) * HOUR_SECS;
          const model = String(b.model || '').trim().slice(0, 80);
          if (!hourTs || !model || hourTs < joinHourFloor) continue;
          const pool = b.pool === 'third_party' ? 'third_party' : classifyPool(model);
          const reqs = Math.max(0, Math.round(Number(b.requests || 0)));
          const inTok = Math.max(0, Math.round(Number(b.input_tokens || 0)));
          const outTok = Math.max(0, Math.round(Number(b.output_tokens || 0)));
          const cacheTok = Math.max(0, Math.round(Number(b.cache_read_tokens || 0)));
          const costUsd = Math.max(0, Number(b.cost_usd || 0));

          const existing = existingMap.get(`${hourTs}|${model}`);
          if (existing) {
            const prevReqs = Number(existing.requests || 0);
            const prevIn = Number(existing.input_tokens || 0);
            const prevOut = Number(existing.output_tokens || 0);
            const prevCache = Number(existing.cache_read_tokens || 0);
            const prevCost = Number(existing.cost_usd || 0);
            const prevTok = prevIn + prevOut;
            const nextTok = inTok + outTok;
            if ((prevTok > 1000 && nextTok < prevTok * 0.85) || (prevCost > 0.05 && costUsd < prevCost * 0.85)) {
              wipeDetected = true;
            }
            if (
              reqs <= prevReqs &&
              inTok <= prevIn &&
              outTok <= prevOut &&
              cacheTok <= prevCache &&
              costUsd <= prevCost + 1e-6
            ) {
              continue;
            }
          }

          bucketStmts.push(
            db
              .prepare(
                `INSERT INTO family_usage_buckets (group_id, member_id, device_id, hour_ts, model, pool, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(group_id, member_id, device_id, hour_ts, model) DO UPDATE SET
                   requests = MAX(requests, excluded.requests),
                   input_tokens = MAX(input_tokens, excluded.input_tokens),
                   output_tokens = MAX(output_tokens, excluded.output_tokens),
                   cache_read_tokens = MAX(cache_read_tokens, excluded.cache_read_tokens),
                   cost_usd = MAX(cost_usd, excluded.cost_usd),
                   updated_at = excluded.updated_at`,
              )
              .bind(authMember.group_id, authMember.id, deviceId, hourTs, model, pool, reqs, inTok, outTok, cacheTok, costUsd, ts),
          );
          acceptedBuckets += 1;
        }
        if (bucketStmts.length > 0) {
          await db.batch(bucketStmts);
        }
      }
    }

    if (wipeDetected) {
      const wipeKey = `${authMember.group_id}:${authMember.id}:${deviceId}`;
      const lastWipeTs = Number(_wipeDedupCache.get(wipeKey) || 0);
      if (ts - lastWipeTs >= WIPE_DEDUP_SECS) {
        const recentWipe = await db
          .prepare(
            'SELECT id FROM family_audit_events WHERE group_id = ? AND member_id = ? AND kind = ? AND created_at >= ? LIMIT 1',
          )
          .bind(authMember.group_id, authMember.id, 'WIPE_ATTEMPT', ts - WIPE_DEDUP_SECS)
          .first();
        evictMapIfNeeded(_wipeDedupCache, MAX_REPORT_CACHE_ENTRIES);
        _wipeDedupCache.set(wipeKey, ts);
        if (!recentWipe) {
          const msg = `检测到成员 ${authMember.display_name}（设备 ${deviceId}）上报的小时桶数值低于云端高水位，已由服务端 MAX() 锁保护并拦截回退`;
          await logAuditEvent(db, authMember.group_id, authMember.id, 'WIPE_ATTEMPT', 'high', msg, { device_id: deviceId });
          if (rules.webhook_url && rules.webhook_events.includes('wipe_attempt')) {
            await sendWebhookAlert(rules.webhook_url, `GravityHub 防篡改告警 · ${group.name}`, msg);
          }
        }
      }
    }

    // 3. Ingest official shared-pool quota witnesses (skip unchanged within 30 min)
    const witnesses = Array.isArray(body.witnesses) ? body.witnesses.slice(0, 12) : [];
    if (emailMatches && witnesses.length > 0) {
      const prevWitRes = await db
        .prepare('SELECT pool_key, remaining_pct, reset_at, plan_tier, observed_at FROM family_quota_witnesses WHERE group_id = ? AND member_id = ?')
        .bind(authMember.group_id, authMember.id)
        .all();
      const prevWitMap = new Map();
      for (const pw of prevWitRes.results || []) {
        prevWitMap.set(String(pw.pool_key), pw);
      }
      const witStmts = [];
      let nextGroupPlan = '';
      for (const w of witnesses) {
        const poolKey = String(w.pool_key || '').trim();
        if (!['gemini-5h', 'gemini-7d', '3p-5h', '3p-7d'].includes(poolKey)) continue;
        const pct = Math.max(0, Math.min(100, Number(w.remaining_pct)));
        if (!Number.isFinite(pct)) continue;
        const resetAt = Math.max(0, Math.round(Number(w.reset_at || 0)));
        const planTier = String(w.plan_tier || '').slice(0, 32);
        const prevW = prevWitMap.get(poolKey);
        if (
          prevW &&
          Math.abs(pct - Number(prevW.remaining_pct ?? -1)) < 0.1 &&
          resetAt === Number(prevW.reset_at || 0) &&
          (!planTier || planTier === String(prevW.plan_tier || '')) &&
          ts - Number(prevW.observed_at || 0) < 1800
        ) {
          continue;
        }
        witStmts.push(
          db
            .prepare(
              `INSERT INTO family_quota_witnesses (group_id, member_id, pool_key, remaining_pct, reset_at, plan_tier, observed_at)
               VALUES (?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(group_id, member_id, pool_key) DO UPDATE SET
                 remaining_pct = excluded.remaining_pct,
                 reset_at = excluded.reset_at,
                 plan_tier = CASE WHEN excluded.plan_tier != '' THEN excluded.plan_tier ELSE plan_tier END,
                 observed_at = excluded.observed_at`,
            )
            .bind(authMember.group_id, authMember.id, poolKey, pct, resetAt, planTier, ts),
        );
        if (authMember.role === 'manager' && planTier && planTier !== group.plan_tier) {
          nextGroupPlan = planTier;
        }
      }
      if (nextGroupPlan) {
        witStmts.push(
          db.prepare('UPDATE family_groups SET plan_tier = ?, updated_at = ? WHERE id = ?').bind(nextGroupPlan, ts, group.id),
        );
      }
      if (witStmts.length > 0) {
        await db.batch(witStmts);
      }
    }

    // 4. Single-pass preload & reconcile drops / solo rate / live lock_state
    let nextGroupPlan = '';
    for (const w of witnesses) {
      const pk = String(w.pool_key || '').trim();
      const pt = String(w.plan_tier || '').slice(0, 32);
      if (authMember.role === 'manager' && ['gemini-5h', 'gemini-7d', '3p-5h', '3p-7d'].includes(pk) && pt && pt !== group.plan_tier) {
        nextGroupPlan = pt;
      }
    }
    const effectiveGroup = nextGroupPlan ? { ...group, plan_tier: nextGroupPlan } : group;

    const [membersRes, devicesRes, witnessRes] = await Promise.all([
      db.prepare('SELECT * FROM family_members WHERE group_id = ? AND status != ? ORDER BY role DESC, created_at ASC').bind(authMember.group_id, 'revoked').all(),
      db.prepare('SELECT * FROM family_devices WHERE group_id = ?').bind(authMember.group_id).all(),
      db.prepare('SELECT * FROM family_quota_witnesses WHERE group_id = ?').bind(authMember.group_id).all(),
    ]);
    const allMembers = membersRes.results || [];
    const allDevices = devicesRes.results || [];
    const allWitnesses = witnessRes.results || [];
    const membersById = new Map(allMembers.map((m) => [m.id, m]));
    const g7 = reconcilePoolWitnesses(allWitnesses, membersById, 'gemini-7d', ts);
    const g5 = reconcilePoolWitnesses(allWitnesses, membersById, 'gemini-5h', ts);
    const c7 = reconcilePoolWitnesses(allWitnesses, membersById, '3p-7d', ts);
    const c5 = reconcilePoolWitnesses(allWitnesses, membersById, '3p-5h', ts);
    const gStart = g7.cycle_start_at || Math.floor((ts - WEEK_SECS) / HOUR_SECS) * HOUR_SECS;
    const cStart = c7.cycle_start_at || Math.floor((ts - WEEK_SECS) / HOUR_SECS) * HOUR_SECS;
    const earliest = Math.min(gStart, cStart);

    const allBucketsRes = await db
      .prepare('SELECT member_id, device_id, hour_ts, model, pool, requests, input_tokens, output_tokens, cache_read_tokens, cost_usd FROM family_usage_buckets WHERE group_id = ? AND hour_ts >= ?')
      .bind(authMember.group_id, earliest)
      .all();
    const preloaded = {
      group: effectiveGroup,
      members: allMembers,
      membersById,
      devices: allDevices,
      witnesses: allWitnesses,
      buckets: allBucketsRes.results || [],
      g7,
      g5,
      c7,
      c5,
      earliest,
    };

    await evaluateDropAndSoloOnReport(db, effectiveGroup, rules, authMember, ts, preloaded);
    const board = await computeGroupBoard(db, authMember.group_id, authMember, preloaded);

    // Quota threshold alert check (rate-limited to 1 per 4h per member/kind)
    const selfRow = board?.members?.find((m) => m.id === authMember.id);
    if (selfRow && selfRow.role !== 'manager' && rules.webhook_url) {
      const hitExceeded = selfRow.gemini_share_progress_pct >= 100 || selfRow.claude_share_progress_pct >= 100;
      const hitWarn = !hitExceeded && (selfRow.gemini_share_progress_pct >= rules.warn_pct || selfRow.claude_share_progress_pct >= rules.warn_pct);
      const kind = hitExceeded ? 'QUOTA_EXCEEDED' : hitWarn ? 'QUOTA_WARN' : '';
      const eventKey = hitExceeded ? 'quota_exceeded' : 'quota_warn';
      if (kind && rules.webhook_events.includes(eventKey)) {
        const recent = await db
          .prepare('SELECT id FROM family_audit_events WHERE group_id = ? AND member_id = ? AND kind = ? AND created_at >= ? LIMIT 1')
          .bind(group.id, authMember.id, kind, ts - 4 * HOUR_SECS)
          .first();
        if (!recent) {
          const msg = `成员 ${selfRow.display_name} 当前消耗：Gemini ${selfRow.gemini_used_pool_pct}%/${selfRow.gemini_share_pct}%，Claude ${selfRow.claude_used_pool_pct}%/${selfRow.claude_share_pct}%（等价 $${selfRow.total_usd}）`;
          await logAuditEvent(db, group.id, authMember.id, kind, hitExceeded ? 'high' : 'warn', msg);
          await sendWebhookAlert(
            rules.webhook_url,
            hitExceeded ? `GravityHub 成员超额告警 · ${group.name}` : `GravityHub 成员份额预警 · ${group.name}`,
            msg,
          );
        }
      }
    }

      const respPayload = {
        ok: true,
        accepted_buckets: acceptedBuckets,
        wipe_detected: wipeDetected,
        email_matches: emailMatches,
        lock_state: board?.my_lock_state || { locked_pools: [], reason: '' },
        alignment: selfRow?.alignment || null,
        board: board || null,
      };

      invalidateGroupCaches(authMember.group_id);
      if (board) {
        setCachedBoard(authMember.group_id, authMember.role, authMember.id, board, ts);
      }
      evictMapIfNeeded(_reportThrottleCache, MAX_REPORT_CACHE_ENTRIES);
      _reportThrottleCache.set(throttleKey, { groupId: authMember.group_id, ts, payload: respPayload });

      return { status: 200, payload: respPayload };
    })();

    _inFlightReports.set(throttleKey, workPromise);
    try {
      const result = await workPromise;
      return jsonResp(result.payload, result.status);
    } finally {
      if (_inFlightReports.get(throttleKey) === workPromise) {
        _inFlightReports.delete(throttleKey);
      }
    }
  }

  // Manager-only routes: /v1/family/groups/:gid/...
  if (parts.length >= 5 && parts[2] === 'groups' && parts[3] === authMember.group_id) {
    if (authMember.role !== 'manager') {
      return jsonResp({ ok: false, error: '仅家庭组管理员可执行此操作' }, 403);
    }
    const gid = parts[3];
    const action = parts[4];
    const ts = nowSec();

    // POST /v1/family/groups/:gid/invites -> create seat + one-time invite code
    if (action === 'invites' && request.method === 'POST') {
      const body = await request.json().catch(() => ({}));
      const countRow = await db
        .prepare('SELECT COUNT(*) AS cnt FROM family_members WHERE group_id = ? AND status != ?')
        .bind(gid, 'revoked')
        .first();
      if (Number(countRow?.cnt || 0) >= 6 && !body.member_id) {
        return jsonResp({ ok: false, error: 'Google 家庭组最多 6 个席位（1 管理员 + 5 成员）' }, 400);
      }

      const group = await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(gid).first();
      const displayName = String(body.display_name || '新成员').trim().slice(0, 48);
      const expectedEmailHash = String(body.expected_email_hash || '').trim().toLowerCase();
      const emailMasked = String(body.email_masked || '').trim().slice(0, 64);
      const gemShare = Math.max(0, Math.min(100, Number(body.gemini_share_pct ?? 20)));
      const claShare = Math.max(0, Math.min(100, Number(body.claude_share_pct ?? 20)));
      const pendingJoin = body.pending_join ? 1 : 0;
      const ttlHours = Math.max(1, Math.min(720, Number(body.expires_hours ?? 72)));

      let memberId = String(body.member_id || '').trim();
      if (!memberId) {
        memberId = randomToken('mem', 8);
        await db
          .prepare(
            'INSERT INTO family_members (id, group_id, role, display_name, email_hash, email_masked, gemini_share_pct, claude_share_pct, status, manual_lock_pools, token_hash, joined_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)',
          )
          .bind(
            memberId,
            gid,
            'member',
            displayName,
            expectedEmailHash,
            emailMasked,
            gemShare,
            claShare,
            'pending_invite',
            '[]',
            '',
            0,
            ts,
            ts,
          )
          .run();
      }

      const inviteToken = randomToken('ghinv', 18);
      const codeHash = await sha256Hex(inviteToken);
      const expiresAt = ts + ttlHours * HOUR_SECS;
      await db
        .prepare(
          'INSERT INTO family_invites (code_hash, group_id, member_id, expected_email_hash, pending_join, expires_at, used_at, created_at) VALUES (?, ?, ?, ?, ?, ?, 0, ?)',
        )
        .bind(codeHash, gid, memberId, expectedEmailHash, pendingJoin, expiresAt, ts)
        .run();

      // Snapshot manager shared-pool hint into invite code so multi-account members auto-match their family account
      const mgrWitnesses = await db
        .prepare('SELECT pool_key, remaining_pct, reset_at, plan_tier FROM family_quota_witnesses WHERE group_id = ? AND member_id = ?')
        .bind(gid, authMember.id)
        .all();
      const poolHint = {};
      for (const w of mgrWitnesses.results || []) {
        poolHint[w.pool_key] = { remaining_pct: w.remaining_pct, reset_at: w.reset_at };
      }

      const endpoint = String(body.public_endpoint || `${url.protocol}//${url.host}`).replace(/\/+$/, '');
      const payload = {
        v: 1,
        e: endpoint,
        g: gid,
        gn: group.name,
        mn: group.manager_name,
        me: group.manager_email_masked || '',
        pt: group.plan_tier || '',
        dn: displayName,
        t: inviteToken,
        eh: expectedEmailHash || undefined,
        pj: pendingJoin ? 1 : undefined,
        ph: Object.keys(poolHint).length ? poolHint : undefined,
      };
      const inviteCode = `GHFAM1.${base64UrlEncodeJson(payload)}`;
      invalidateGroupCaches(gid);

      return jsonResp({
        ok: true,
        member_id: memberId,
        invite_code: inviteCode,
        expires_at: expiresAt,
      });
    }

    // PATCH /v1/family/groups/:gid/rules
    if (action === 'rules' && request.method === 'PATCH') {
      const body = await request.json().catch(() => ({}));
      const group = await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(gid).first();
      const curRules = parseRules(group.rules_json);
      const nextRules = parseRules({ ...curRules, ...(body.rules || body) });
      const nextName = body.name ? String(body.name).trim().slice(0, 64) : group.name;
      const nextMgrName = body.manager_name ? String(body.manager_name).trim().slice(0, 48) : group.manager_name;
      await db
        .prepare('UPDATE family_groups SET name = ?, manager_name = ?, rules_json = ?, updated_at = ? WHERE id = ?')
        .bind(nextName, nextMgrName, JSON.stringify(nextRules), ts, gid)
        .run();
      await logAuditEvent(db, gid, authMember.id, 'RULES_UPDATED', 'info', `管理员更新家庭组规则（策略：${nextRules.policy_mode}）`);
      invalidateGroupCaches(gid, { clearThrottle: true });
      return jsonResp({ ok: true, name: nextName, manager_name: nextMgrName, rules: nextRules });
    }

    // POST /v1/family/groups/:gid/webhook/test
    if (action === 'webhook' && parts[5] === 'test' && request.method === 'POST') {
      const body = await request.json().catch(() => ({}));
      const group = await db.prepare('SELECT * FROM family_groups WHERE id = ?').bind(gid).first();
      const rules = parseRules(group.rules_json);
      const targetUrl = String(body.webhook_url || rules.webhook_url || '').trim();
      const res = await sendWebhookAlert(
        targetUrl,
        `GravityHub 家庭组测试通知 · ${group.name}`,
        `管理员 ${group.manager_name} 触发的 Webhook 连通性测试已通过（策略模式：${rules.policy_mode}）。`,
      );
      return jsonResp({ ok: res.sent, ...res });
    }

    // PATCH /v1/family/groups/:gid/members/:mid
    if (action === 'members' && parts.length === 6 && request.method === 'PATCH') {
      const mid = parts[5];
      const body = await request.json().catch(() => ({}));
      const target = await db
        .prepare('SELECT * FROM family_members WHERE id = ? AND group_id = ?')
        .bind(mid, gid)
        .first();
      if (!target) return jsonResp({ ok: false, error: '成员不存在' }, 404);
      if (target.role === 'manager' && body.status === 'revoked') {
        return jsonResp({ ok: false, error: '无法移出管理员本人' }, 400);
      }

      const nextName = body.display_name !== undefined ? String(body.display_name).trim().slice(0, 48) : target.display_name;
      const nextGem = body.gemini_share_pct !== undefined ? Math.max(0, Math.min(100, Number(body.gemini_share_pct))) : target.gemini_share_pct;
      const nextCla = body.claude_share_pct !== undefined ? Math.max(0, Math.min(100, Number(body.claude_share_pct))) : target.claude_share_pct;
      const nextStatus = ['pending_invite', 'active', 'locked', 'revoked'].includes(body.status) ? body.status : target.status;
      const nextManual = Array.isArray(body.manual_lock_pools)
        ? JSON.stringify(body.manual_lock_pools.filter((p) => p === 'gemini' || p === 'third_party'))
        : target.manual_lock_pools;
      const nextEmailHash = body.reset_email_lock ? '' : target.email_hash;
      const nextEmailMasked = body.reset_email_lock ? '' : target.email_masked;
      const nextTokenHash = nextStatus === 'revoked' ? '' : target.token_hash;

      await db
        .prepare(
          'UPDATE family_members SET display_name = ?, gemini_share_pct = ?, claude_share_pct = ?, status = ?, manual_lock_pools = ?, email_hash = ?, email_masked = ?, token_hash = ?, updated_at = ? WHERE id = ?',
        )
        .bind(nextName, nextGem, nextCla, nextStatus, nextManual, nextEmailHash, nextEmailMasked, nextTokenHash, ts, mid)
        .run();

      await logAuditEvent(
        db,
        gid,
        mid,
        'MEMBER_UPDATED',
        nextStatus === 'revoked' || nextStatus === 'locked' ? 'warn' : 'info',
        `管理员更新成员 ${nextName}：状态=${nextStatus}，份额=${nextGem}%/${nextCla}%`,
      );
      invalidateGroupCaches(gid, { clearAuth: true, clearThrottle: true });
      return jsonResp({ ok: true, member_id: mid, status: nextStatus });
    }
  }

  return jsonResp({ ok: false, error: 'not found' }, 404);
}

/* ==================== Part 4: Cron Watchdog (Runs Even If Manager PC Is Off) ==================== */

async function runScheduledWatchdog(env) {
  if (!env.FAMILY_DB) return;
  const db = env.FAMILY_DB;
  await ensureFamilySchema(db);
  const now = nowSec();
  const groupsRes = await db.prepare('SELECT * FROM family_groups').all();
  for (const g of groupsRes.results || []) {
    const rules = parseRules(g.rules_json);
    if (!rules.webhook_url) continue;
    const membersRes = await db
      .prepare('SELECT id, display_name, role, status FROM family_members WHERE group_id = ? AND status = ?')
      .bind(g.id, 'active')
      .all();
    for (const m of membersRes.results || []) {
      if (m.role === 'manager') continue;
      const dev = await db
        .prepare('SELECT MAX(last_heartbeat_at) AS hb FROM family_devices WHERE group_id = ? AND member_id = ?')
        .bind(g.id, m.id)
        .first();
      const hb = Number(dev?.hb || 0);
      if (hb > 0 && now - hb >= rules.offline_alert_hours * HOUR_SECS) {
        const recent = await db
          .prepare('SELECT id FROM family_audit_events WHERE group_id = ? AND member_id = ? AND kind = ? AND created_at >= ? LIMIT 1')
          .bind(g.id, m.id, 'OFFLINE_WATCHDOG', now - 12 * HOUR_SECS)
          .first();
        if (!recent) {
          const hrs = Math.round((now - hb) / HOUR_SECS);
          const msg = `成员 ${m.display_name} 已连续 ${hrs} 小时无客户端心跳（超过 ${rules.offline_alert_hours}h 阈值），请确认是否停用统计或更换设备`;
          await logAuditEvent(db, g.id, m.id, 'OFFLINE_WATCHDOG', 'warn', msg);
          await sendWebhookAlert(rules.webhook_url, `GravityHub 离线巡检提醒 · ${g.name}`, msg);
        }
      }
    }
  }
}

export default {
  async fetch(request, env) {
    if (request.method === 'OPTIONS') {
      return new Response(null, { status: 204, headers: corsHeaders() });
    }
    const url = new URL(request.url);
    const parts = url.pathname.split('/').filter(Boolean);

    if (parts.length === 1 && parts[0] === 'health') {
      return jsonResp({
        ok: true,
        service: 'gravityhub-cloud-hub',
        protocol: 'GHS1+GHFAM1',
        hardening: 'throttle-v2',
        capabilities: {
          relay_kv: Boolean(env.SYNC_KV),
          family_d1: Boolean(env.FAMILY_DB),
        },
      });
    }

    try {
      if (parts.length >= 3 && parts[0] === 'v1' && parts[1] === 'relay') {
        return await handleRelayRequest(request, env, parts);
      }

      if (parts.length >= 3 && parts[0] === 'v1' && parts[1] === 'family') {
        return await handleFamilyRequest(request, env, parts, url);
      }

      return jsonResp({ ok: false, error: 'not found' }, 404);
    } catch (err) {
      if (isD1QuotaError(err)) {
        return jsonResp(
          {
            ok: false,
            code: 'D1_DAILY_LIMIT',
            error:
              'Cloudflare D1 免费版今日读写额度已达上限，将于 UTC 00:00（北京时间 08:00）自动恢复；请确保全部成员已升级至最新版 GravityHub。',
          },
          429,
        );
      }
      console.error('[gravityhub-worker] unhandled error:', err);
      return jsonResp({ ok: false, error: '服务端临时异常，请稍后重试' }, 500);
    }
  },

  async scheduled(_event, env, ctx) {
    ctx.waitUntil(runScheduledWatchdog(env));
  },
};
