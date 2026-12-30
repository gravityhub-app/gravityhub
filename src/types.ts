export interface QuotaWindow {
  remaining_pct: number;
  reset_time: string | null;
  status: 'ok' | 'low' | 'locked' | 'unknown' | string;
}

export interface NamedQuotaPool {
  name: string;
  bucket_id: string;
  window_label: string;
  remaining_pct: number;
  reset_time: string | null;
  status: string;
}

export interface QuotaSnapshot {
  five_hour: QuotaWindow;
  seven_day: QuotaWindow;
  argon: QuotaWindow;
  claude: QuotaWindow;
  pools?: NamedQuotaPool[];
  plan_tier: string;
  model_count?: number;
  recommended_count?: number;
  model_families?: string[];
  updated_at: number;
}

export interface AccountFamilyBadge {
  group_id: string;
  group_name: string;
  manager_name: string;
  manager_email_masked?: string;
  role: 'manager' | 'member' | string;
  align_status: 'manager' | 'aligned' | 'mismatch' | 'pending' | string;
  align_label: string;
  locked_pools?: string[];
  lock_reason?: string;
}

export interface AccountView {
  email: string;
  label: string | null;
  source: string;
  disabled: boolean;
  tos_status:
    | 'ok'
    | 'tos_violation'
    | 'suspended'
    | 'validation_required'
    | 'unsupported_location'
    | 'auth_expired'
    | 'scope_outdated'
    | 'unknown'
    | string;
  tos_reason: string | null;
  appeal_url: string | null;
  tos_checked_at: number | null;
  has_aicode_scope?: boolean | null;
  quota: QuotaSnapshot | null;
  has_totp?: boolean;
  added_at: number;
  active_in_slots: string[];
  sort_score: number;
  proxy_url?: string | null;
  family_badge?: AccountFamilyBadge | null;
}

export interface ProxyTestResult {
  ok: boolean;
  proxy_mode: 'system' | 'direct' | 'custom' | string;
  normalized_proxy: string | null;
  latency_ms: number;
  egress_ip: string | null;
  egress_country?: string | null;
  egress_region?: string | null;
  http_status: number | null;
  error: string | null;
}

export interface Account2FA {
  email: string;
  totp_secret: string;
  backup_codes: string;
}

export interface ActiveSessionInfo {
  cascade_id: string;
  title: string;
  status: 'running' | 'idle' | 'error' | string;
  updated_at: string | null;
}

export interface InstanceInfo {
  slot_id: string;
  display_name: string;
  is_primary: boolean;
  running: boolean;
  pid: number | null;
  ls_pid: number | null;
  ls_port: number | null;
  cdp_port: number | null;
  email: string | null;
  email_verified_live?: boolean;
  active_sessions: ActiveSessionInfo[];
  total_sessions: number;
  busy: boolean;
  pending_failover: boolean;
  failover_target: string | null;
  quota_5h_pct: number | null;
  quota_argon_pct: number | null;
  plan_tier?: string | null;
  last_switch_at: number | null;
}

export interface FailoverSettings {
  enabled: boolean;
  threshold_pct: number;
  ultra_threshold_pct?: number;
  allow_primary_auto_failover?: boolean;
  confirm_consecutive_hits?: number;
  auto_retry_on_exhausted: boolean;
  realtime_session_sync: boolean;
  cooldown_secs: number;
  max_retries_per_5m: number;
  sync_interval_secs: number;
}

export interface SwitchEvent {
  id: number;
  ts: number;
  slot_id: string;
  from_email: string;
  to_email: string;
  trigger_kind:
    | 'manual_ui'
    | 'bridge_api'
    | 'auto_failover'
    | 'auto_cdp_retry'
    | 'auto_retry_in_place'
    | 'blocked_verify'
    | 'external_drift'
    | 'keyring_guard_heal'
    | string;
  plan_tier: string;
  quota_before_pct: number | null;
  threshold_pct: number | null;
  verified_live: boolean;
  outcome: 'ok' | 'skipped' | 'failed' | string;
  reason: string;
}

export interface SshSyncSettings {
  enabled: boolean;
  remote_host: string;
  remote_user: string;
  remote_path: string;
  port: number;
}

export interface PeerSyncSettings {
  sync_mode?: 'direct' | 'cloud' | string;
  device_id?: string;
  cloud_relay_url?: string;
  cloud_sync_code?: string;
  accept_incoming: boolean;
  listen_port: number;
  local_sync_code: string;
  peer_addr: string;
  peer_sync_code: string;
  sync_accounts: boolean;
  sync_usage: boolean;
  auto_sync_enabled: boolean;
  auto_sync_interval_mins: number;
  last_usage_sync_ts?: number;
  last_sync_at?: number | null;
  last_sync_summary?: string | null;
}

export interface LocalSyncInfo {
  sync_code: string;
  listen_port: number;
  accept_incoming: boolean;
  addresses: string[];
  pairing_uri: string;
}

export interface WeeklyWarmupSettings {
  enabled: boolean;
  min_interval_mins: number;
  max_interval_mins: number;
  paid_only: boolean;
  last_triggered_at?: number | null;
  last_summary?: string | null;
}

export interface WeeklyWarmupRuntime {
  pending_count: number;
  next_trigger_at?: number | null;
  next_target_email?: string | null;
}

export interface UpdateSettings {
  auto_check: boolean;
  silent_auto_install: boolean;
  manifest_url: string;
  auth_token?: string | null;
  last_checked_at?: number | null;
}

export interface ReleaseChangelogEntry {
  version: string;
  published_at: string;
  title: string;
  notes: string[];
}

export interface UpdateStatus {
  current_version: string;
  platform_key: string;
  state:
    | 'idle'
    | 'checking'
    | 'available'
    | 'up_to_date'
    | 'downloading'
    | 'installing'
    | 'error'
    | string;
  has_update: boolean;
  latest_version?: string | null;
  published_at?: string | null;
  release_title?: string | null;
  release_notes: string[];
  current_notes: ReleaseChangelogEntry[];
  download_url?: string | null;
  artifact_kind?: string | null;
  artifact_size?: number | null;
  downloaded_bytes: number;
  total_bytes: number;
  progress_pct: number;
  last_checked_at?: number | null;
  message?: string | null;
  error?: string | null;
}

export interface AppSettings {
  failover: FailoverSettings;
  ssh_sync: SshSyncSettings;
  peer_sync?: PeerSyncSettings;
  weekly_warmup?: WeeklyWarmupSettings;
  update?: UpdateSettings;
  desired_primary_email?: string | null;
  launch_on_startup: boolean;
  minimize_to_tray: boolean;
  bridge_port: number;
  antigravity_path_override: string | null;
  pricing_feed_url?: string | null;
  oauth_client_id?: string | null;
  oauth_client_secret?: string | null;
}

export interface MigrationResult {
  imported: number;
  skipped: number;
  revived?: number;
  skipped_deleted_invalid?: number;
  revived_emails?: string[];
  sources: string[];
  details: string[];
}

export interface AccountActionLinkResult {
  email: string;
  plan_tier: string | null;
  tos_status: string;
  kind: 'validation' | 'appeal' | 'ok' | 'other' | string;
  url: string | null;
  refreshed: boolean;
  checked_at: number | null;
  ttl_secs: number;
  message: string;
}

export interface BatchActionLinksResult {
  items: AccountActionLinkResult[];
  refreshed_count: number;
  recovered_count: number;
  formatted_text: string;
}

export interface PasteImportItem {
  email: string;
  plan_tier: string;
  status: 'added' | 'updated' | 'failed' | string;
  message: string;
}

export interface PasteImportReport {
  added: number;
  updated: number;
  failed: number;
  items: PasteImportItem[];
  summary: string;
}

export interface UsageDayStat {
  day: string;
  requests: number;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  thinking_tokens: number;
  cost_usd: number;
}

export interface UsageModelStat {
  model: string;
  base_model?: string;
  reasoning_effort?: string;
  requests: number;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  thinking_tokens?: number;
  total_tokens: number;
  cache_hit_rate: number;
  cost_usd: number;
  rate_in: number;
  rate_out: number;
  rate_cr: number;
  timed_requests?: number;
  avg_tokens_per_sec?: number;
  avg_ttft_ms?: number;
  avg_duration_ms?: number;
}

export interface UsageAccountStat {
  account: string;
  requests: number;
  total_tokens: number;
  cost_usd: number;
}

export interface UsageHourStat {
  hour: number;
  requests: number;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  thinking_tokens: number;
  cost_usd: number;
}

export interface UsageSummary {
  range_days: number;
  selected_day?: string | null;
  window_start_ts?: number | null;
  window_end_ts?: number | null;
  total_requests: number;
  total_input_tokens: number;
  total_cache_read_tokens: number;
  total_output_tokens: number;
  total_thinking_tokens: number;
  total_tokens: number;
  cache_hit_rate: number;
  total_cost_usd: number;
  total_cost_cny: number;
  avg_tokens_per_sec?: number;
  avg_ttft_ms?: number;
  timed_requests?: number;
  by_day: UsageDayStat[];
  by_hour?: UsageHourStat[];
  by_model: UsageModelStat[];
  by_account: UsageAccountStat[];
  available_min_day?: string | null;
  available_max_day?: string | null;
  last_collected_at: number;
}

export interface QuotaResetEventRecord {
  id: number;
  scope: 'global' | 'account' | string;
  account: string;
  reset_ts: number;
  source: 'natural_7d' | 'official_manual' | 'user_manual' | string;
  note: string;
  prev_remaining_pct?: number | null;
  new_remaining_pct?: number | null;
  next_reset_ts?: number | null;
  created_at: number;
}

export interface AccountResetCycleStat {
  email: string;
  label?: string | null;
  plan_tier: string;
  tos_status: string;
  cycle_start_ts: number;
  cycle_end_ts?: number | null;
  reset_source: 'official_manual' | 'user_manual' | 'natural_7d' | 'inferred_7d' | 'global_fallback' | string;
  reset_note: string;
  reset_event_id?: number | null;
  remaining_7d_pct?: number | null;
  used_7d_pct?: number | null;
  remaining_5h_pct?: number | null;
  requests: number;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  thinking_tokens: number;
  total_tokens: number;
  cache_hit_rate: number;
  cost_usd: number;
  tokens_per_1pct?: number | null;
  cost_per_1pct?: number | null;
  est_full_cycle_tokens?: number | null;
}

export interface GlobalResetCycleSlice {
  id: string;
  label: string;
  start_ts: number;
  end_ts?: number | null;
  source: string;
  note: string;
  event_id?: number | null;
  is_current: boolean;
  requests: number;
  total_tokens: number;
  cost_usd: number;
}

export interface ResetCycleReport {
  generated_at: number;
  mode: 'per_account' | 'global_cycle' | string;
  selected_cycle_id: string;
  active_window_start_ts: number;
  active_window_end_ts?: number | null;
  summary: UsageSummary;
  per_account_cycles: AccountResetCycleStat[];
  unattributed_tokens: number;
  unattributed_cost_usd: number;
  unattributed_requests: number;
  global_cycles: GlobalResetCycleSlice[];
  recent_reset_events: QuotaResetEventRecord[];
  normalized_day_fixes: number;
}

export interface RequestsJumpFilter {
  day?: string;
  account?: string;
  startTs?: number;
  endTs?: number;
  label?: string;
  nonce: number;
}

export interface UsageRequestItem {
  event_key: string;
  ts: number;
  day: string;
  account: string;
  model: string;
  reasoning_effort?: string;
  session_id: string;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  thinking_tokens: number;
  ttft_ms?: number;
  gen_duration_ms?: number;
  tokens_per_sec?: number;
  source?: 'antigravity' | 'gateway' | string;
  cost_usd: number;
}

export interface AgyCliProcessInfo {
  pid: number;
  conversation_id: string | null;
  command_hint: string;
}

export interface AgyCliStatus {
  installed: boolean;
  exe_path: string | null;
  email: string | null;
  file_email?: string | null;
  keyring_mismatch?: boolean;
  shared_server_enabled: boolean;
  shared_server_running: boolean;
  shared_server_pid: number | null;
  running_count: number;
  processes: AgyCliProcessInfo[];
  recent_conversation_id: string | null;
}

export interface DashboardSnapshot {
  accounts: AccountView[];
  instances: InstanceInfo[];
  settings: AppSettings;
  antigravity_detected: string | null;
  bridge_url: string;
  last_sync_event: string | null;
  model_name_map: Record<string, string>;
  weekly_warmup_runtime?: WeeklyWarmupRuntime;
  app_version?: string;
  update_status?: UpdateStatus;
  agy_cli?: AgyCliStatus;
}

export interface FamilyRules {
  policy_mode: 'warn_only' | 'auto_lock' | 'manual_lock' | string;
  warn_pct: number;
  spike_hourly_pct: number;
  blackhole_drop_pct: number;
  solo_rate_warn_ratio: number;
  offline_alert_hours: number;
  endgame_reclaim_enabled: boolean;
  endgame_reclaim_hours: number;
  endgame_reclaim_min_remaining_pct: number;
  webhook_url: string;
  webhook_events: string[];
}

export interface FamilyGroupProfileView {
  group_id: string;
  group_name: string;
  endpoint: string;
  mode: string;
  role: 'manager' | 'member' | string;
  member_id: string;
  display_name: string;
  manager_name: string;
  manager_email_masked: string;
  member_token: string;
  bound_email: string;
  bound_email_hash: string;
  bound_email_masked: string;
  joined_at: number;
  enabled: boolean;
  last_sync_at?: number | null;
  last_error?: string | null;
  align_status?: string;
  align_label?: string;
}

export interface FamilyLocalState {
  ok: boolean;
  device_id: string;
  device_name: string;
  local_server_enabled: boolean;
  watchdog_enabled: boolean;
  native_hook_enabled: boolean;
  lan_embedded_url: string;
  local_loopback_url: string;
  groups: FamilyGroupProfileView[];
  badges: Record<string, AccountFamilyBadge>;
  agent_prompt: string;
}

export interface AccountMatchCandidate {
  email: string;
  email_masked: string;
  plan_tier: string;
  score: number;
  match_reason: string;
  reset_diff_secs: number | null;
}

export interface DecodedInvitePreview {
  endpoint: string;
  group_id: string;
  group_name: string;
  manager_name: string;
  manager_email_masked: string;
  plan_tier: string;
  suggested_display_name: string;
  invite_token: string;
  expected_email_hash: string;
  pending_join: boolean;
  manager_gemini_7d_reset_at: number | null;
  candidates: AccountMatchCandidate[];
  recommended_email: string | null;
}

export interface FamilyPoolSummary {
  available: boolean;
  remaining_pct: number | null;
  consumed_pct: number;
  reset_at: number | null;
  cycle_start_at?: number | null;
  witness_count: number;
  reported_usd?: number;
  unattributed_pct?: number;
  attributed_pct?: number;
  gap_warning?: boolean;
  endgame_reclaim_active?: boolean;
}

export interface FamilyMemberBoardRow {
  id: string;
  role: 'manager' | 'member' | string;
  display_name: string;
  email_masked: string;
  has_bound_email: boolean;
  status: 'pending_invite' | 'active' | 'locked' | 'revoked' | string;
  joined_at: number;
  gemini_share_pct: number;
  claude_share_pct: number;
  gemini_used_pool_pct: number;
  claude_used_pool_pct: number;
  gemini_share_progress_pct: number;
  claude_share_progress_pct: number;
  gemini_usd: number;
  claude_usd: number;
  total_usd: number;
  gemini_tokens: number;
  claude_tokens: number;
  total_tokens: number;
  requests: number;
  device_count: number;
  online_device_count: number;
  active_state: string;
  last_heartbeat_at: number;
  offline_alert: boolean;
  alignment: {
    status: string;
    label: string;
    reset_diff_secs: number | null;
  };
  locked_pools: string[];
  lock_reason: string;
  manual_lock_pools: string[];
}

export interface FamilyBoardResponse {
  ok: boolean;
  server_time: number;
  group: {
    id: string;
    name: string;
    manager_name: string;
    manager_email_masked: string;
    plan_tier: string;
    rules: FamilyRules;
  };
  pools: {
    gemini_7d: FamilyPoolSummary;
    gemini_5h: FamilyPoolSummary;
    claude_7d: FamilyPoolSummary;
    claude_5h: FamilyPoolSummary;
  };
  members: FamilyMemberBoardRow[];
  self_member_id: string;
  self_role: string;
  my_lock_state: {
    locked_pools: string[];
    reason: string;
    gemini_reset_at: number | null;
    claude_reset_at: number | null;
    endgame_reclaim_active: boolean;
    updated_at: number;
  };
  audit?: {
    drop_snapshots: Array<{
      id: number;
      pool: string;
      drop_pct: number;
      remaining_pct: number;
      reported_usd: number;
      expected_floor_usd: number;
      member_states: Array<{ member_id: string; display_name: string; state: string }>;
      detected_at: number;
    }>;
    blackhole_suspects: Array<{
      member_id: string;
      display_name: string;
      total_drops: number;
      suspect_hits: number;
      offline_hits: number;
      other_account_hits: number;
      hit_ratio_pct: number;
    }>;
    solo_rate_audit: Array<{
      member_id: string;
      display_name: string;
      pool: string;
      samples: number;
      usd_per_pct: number;
      peer_usd_per_pct: number | null;
      ratio: number | null;
      flagged: boolean;
    }>;
    recent_events: Array<{
      id: number;
      member_id: string;
      display_name: string;
      kind: string;
      severity: string;
      summary: string;
      created_at: number;
    }>;
  };
}

export interface QuotaRefreshProgress {
  running: boolean;
  active_only: boolean;
  current: number;
  total: number;
  ok_cnt: number;
  err_cnt: number;
  skipped_cnt: number;
  last_email: string | null;
}

export type NavTab =
  | 'workspace'
| 'family'
  | 'usage'
  | 'requests'
  | 'totp'
  | 'settings';
