/// <reference types="vite/client" />
import { invoke } from '@tauri-apps/api/core';
import { openUrl } from '@tauri-apps/plugin-opener';
import type {
  Account2FA,
  AccountActionLinkResult,
AppSettings,
BatchActionLinksResult,
DashboardSnapshot,
  DecodedInvitePreview,
  FamilyBoardResponse,
  FamilyLocalState,
LocalSyncInfo,
  MigrationResult,
  PasteImportReport,
  ProxyTestResult,
QuotaResetEventRecord,
  ResetCycleReport,
  SwitchEvent,
UpdateStatus,
UsageRequestItem,
  UsageSummary,
} from './types';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

const GATEWAY_HTTP_CANDIDATES = ['http://127.0.0.1:3428'];
let resolvedGatewayHttpBase: string | null = null;

export class GatewayOfflineError extends Error {
  constructor(message = '本地服务 (127.0.0.1:3428) 未运行或接口未就绪') {
    super(message);
    this.name = 'GatewayOfflineError';
  }
}

async function fetchGatewayOnce<T>(
  base: string,
  path: string,
  init?: RequestInit,
  timeoutMs = 3000,
): Promise<T> {
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(`${base}${path}`, {
      ...init,
      headers: {
        'Content-Type': 'application/json',
        ...(init?.headers || {}),
      },
      signal: controller.signal,
    });
    if (res.status === 404) {
      throw new GatewayOfflineError(`端点 ${base}${path} 返回 404`);
    }
    const text = await res.text();
    let parsed: unknown = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = text;
      }
    }
    if (!res.ok) {
      const errMsg =
        typeof parsed === 'object' && parsed !== null && 'error' in parsed
          ? String((parsed as { error: unknown }).error)
          : typeof parsed === 'string' && parsed
            ? parsed
            : `HTTP ${res.status}`;
      throw new Error(errMsg);
    }
    if (
      typeof parsed === 'object' &&
      parsed !== null &&
      'ok' in parsed &&
      (parsed as { ok: unknown }).ok === false &&
      'error' in parsed &&
      !('agent_id' in parsed) &&
      !('success' in parsed)
    ) {
      throw new Error(String((parsed as { error: unknown }).error));
    }
    resolvedGatewayHttpBase = base;
    return parsed as T;
  } catch (err) {
    if (err instanceof GatewayOfflineError) {
      throw err;
    }
    if (err instanceof TypeError || (err instanceof DOMException && err.name === 'AbortError')) {
      throw new GatewayOfflineError();
    }
    throw err;
  } finally {
    window.clearTimeout(timer);
  }
}

async function gatewayHttpRequest<T>(
  path: string,
  init?: RequestInit,
  timeoutMs = 3000,
): Promise<T> {
  const bases = resolvedGatewayHttpBase
    ? [resolvedGatewayHttpBase, ...GATEWAY_HTTP_CANDIDATES.filter((b) => b !== resolvedGatewayHttpBase)]
    : GATEWAY_HTTP_CANDIDATES;
  let lastErr: unknown = new GatewayOfflineError();
  for (const base of bases) {
    try {
      return await fetchGatewayOnce<T>(base, path, init, timeoutMs);
    } catch (err) {
      if (err instanceof GatewayOfflineError) {
        lastErr = err;
        continue;
      }
      throw err;
    }
  }
  resolvedGatewayHttpBase = null;
  throw lastErr;
}

// Fallback preview data only used when opening `vite dev` directly in a browser without Tauri runtime
const PREVIEW_SETTINGS: AppSettings = {
  failover: {
    enabled: false,
    threshold_pct: 8,
    ultra_threshold_pct: 2,
    allow_primary_auto_failover: false,
    confirm_consecutive_hits: 2,
    auto_retry_on_exhausted: false,
    realtime_session_sync: false,
    cooldown_secs: 300,
    max_retries_per_5m: 2,
    sync_interval_secs: 10,
  },
  ssh_sync: {
    enabled: false,
    remote_host: '',
    remote_user: '',
    remote_path: '~/.gravityhub/sync-bundle.enc',
    port: 22,
  },
  peer_sync: {
    accept_incoming: true,
    listen_port: 3429,
    local_sync_code: 'GHUB-7K4M-9P2X-Q8R5',
    peer_addr: '',
    peer_sync_code: '',
    sync_accounts: true,
    sync_usage: true,
    auto_sync_enabled: true,
    auto_sync_interval_mins: 15,
    last_usage_sync_ts: 0,
    last_sync_at: null,
    last_sync_summary: null,
  },
  weekly_warmup: {
    enabled: false,
    min_interval_mins: 8,
    max_interval_mins: 25,
    paid_only: true,
    last_triggered_at: null,
    last_summary: null,
  },
  update: {
    auto_check: true,
    silent_auto_install: false,
    manifest_url: '',
    auth_token: null,
    last_checked_at: null,
  },
  launch_on_startup: true,
  minimize_to_tray: true,
  bridge_port: 3428,
  antigravity_path_override: null,
  oauth_client_id: null,
  oauth_client_secret: null,
};

let previewSettingsState: AppSettings = structuredClone(PREVIEW_SETTINGS);

function buildPreviewSnapshot(): DashboardSnapshot {
  const now = Math.floor(Date.now() / 1000);
  const isoOffset = (secs: number) => new Date((now + secs) * 1000).toISOString();
  const previewMode =
    typeof window !== 'undefined'
      ? new URLSearchParams(window.location.search).get('preview_instances')
      : null;
  const instances = [
      {
        slot_id: 'primary',
        display_name: '官方主窗',
        is_primary: true,
        running: previewMode !== 'empty' && previewMode !== 'slot_only',
        pid: previewMode !== 'empty' && previewMode !== 'slot_only' ? 18420 : null,
        ls_pid: previewMode !== 'empty' && previewMode !== 'slot_only' ? 19204 : null,
        ls_port: previewMode !== 'empty' && previewMode !== 'slot_only' ? 54122 : null,
        cdp_port: null,
        email: 'alex.chen@example.dev',
        active_sessions:
          previewMode !== 'empty' && previewMode !== 'slot_only'
            ? [
                {
                  cascade_id: 'c-9182a',
                  title: 'GravityHub 桌面架构与安装包构建',
                  status: 'running',
                  updated_at: new Date().toISOString(),
                },
              ]
            : [],
        total_sessions: 42,
        busy: previewMode !== 'empty' && previewMode !== 'slot_only',
        pending_failover: false,
        failover_target: null,
        quota_5h_pct: 86,
        quota_argon_pct: 100,
        plan_tier: 'ULTRA_20X',
        last_switch_at: now - 3600,
      },
      ...(previewMode === 'empty'
        ? []
        : [
            {
              slot_id: 'slot-1',
              display_name: '多开窗口 1',
              is_primary: false,
              running: true,
              pid: 22108,
              ls_pid: 22488,
              ls_port: 54890,
              cdp_port: 9223,
              email: 'maya.lin@example.dev',
              active_sessions: [],
              total_sessions: 42,
              busy: false,
              pending_failover: false,
              failover_target: null,
              quota_5h_pct: 64,
              quota_argon_pct: 80,
              plan_tier: 'ULTRA_5X',
              last_switch_at: now - 1800,
            },
            {
              slot_id: 'slot-2',
              display_name: '多开窗口 2',
              is_primary: false,
              running: true,
              pid: 28910,
              ls_pid: 29112,
              ls_port: 55104,
              cdp_port: 9224,
              email: 'leo.park@example.dev',
              active_sessions: [
                {
                  cascade_id: 'c-7410f',
                  title: '前端组件真机渲染验收',
                  status: 'running',
                  updated_at: new Date().toISOString(),
                },
              ],
              total_sessions: 41,
              busy: true,
              pending_failover: true,
              failover_target: 'sam.wu@example.dev',
              quota_5h_pct: 6,
              quota_argon_pct: 0,
              plan_tier: 'FREE',
              last_switch_at: now - 7200,
            },
          ]),
  ];
  return {
    accounts: [
      {
        email: 'alex.chen@example.dev',
        label: '主力开发',
        source: 'local',
        disabled: false,
        tos_status: 'ok',
        tos_reason: null,
        appeal_url: null,
        tos_checked_at: now - 600,
        quota: {
          five_hour: { remaining_pct: 86, reset_time: isoOffset(9300), status: 'ok' },
          seven_day: { remaining_pct: 92, reset_time: isoOffset(86400 * 5 + 3600), status: 'ok' },
          argon: { remaining_pct: 0, reset_time: null, status: 'unavailable' },
          claude: { remaining_pct: 74, reset_time: isoOffset(60), status: 'ok' },
          pools: [
            { name: 'Gemini', bucket_id: 'gemini-5h', window_label: '5h', remaining_pct: 86, reset_time: isoOffset(9300), status: 'ok' },
            { name: 'Gemini', bucket_id: 'gemini-weekly', window_label: '7d', remaining_pct: 92, reset_time: isoOffset(86400 * 5 + 3600), status: 'ok' },
            { name: 'Claude', bucket_id: '3p-5h', window_label: '5h', remaining_pct: 100, reset_time: isoOffset(18000), status: 'ok' },
            { name: 'Claude', bucket_id: '3p-weekly', window_label: '7d', remaining_pct: 74, reset_time: isoOffset(60), status: 'ok' },
          ],
          plan_tier: 'ULTRA_20X',
          model_count: 37,
          recommended_count: 29,
          model_families: ['Gemini 4 Neon', 'Gemini 4 Carbon', 'Gemini 4 Hydrogen', 'Claude Opus 5.5', 'Claude Sonnet 5.5'],
          updated_at: now - 30,
        },
        has_totp: true,
        added_at: now - 86400 * 5,
        active_in_slots: ['主账号窗口'],
        sort_score: 1799,
      },
      {
        email: 'maya.lin@example.dev',
        label: '副窗接续',
        source: 'manual',
        disabled: false,
        tos_status: 'ok',
        tos_reason: null,
        appeal_url: null,
        tos_checked_at: now - 600,
        quota: {
          five_hour: { remaining_pct: 64, reset_time: isoOffset(-30), status: 'ok' },
          seven_day: { remaining_pct: 81, reset_time: isoOffset(86400 * 4), status: 'ok' },
          argon: { remaining_pct: 80, reset_time: isoOffset(7200), status: 'ok' },
          claude: { remaining_pct: 60, reset_time: isoOffset(-900), status: 'ok' },
          plan_tier: 'ULTRA_5X',
          model_count: 23,
          recommended_count: 15,
          model_families: ['Gemini 4 Hydrogen', 'Gemini 3.8 Flash', 'Claude Opus 4.6', 'Claude Sonnet 4.6'],
          updated_at: now - 40,
        },
        added_at: now - 86400 * 4,
        active_in_slots: ['多开窗口 1'],
        sort_score: 1631,
      },
      {
        email: 'sam.wu@example.dev',
        label: '满额备用',
        source: 'manual',
        disabled: false,
        tos_status: 'ok',
        tos_reason: null,
        appeal_url: null,
        tos_checked_at: now - 900,
        quota: {
          five_hour: { remaining_pct: 100, reset_time: null, status: 'ok' },
          seven_day: { remaining_pct: 100, reset_time: null, status: 'ok' },
          argon: { remaining_pct: 100, reset_time: null, status: 'ok' },
          claude: { remaining_pct: 100, reset_time: null, status: 'ok' },
          plan_tier: 'PRO',
          model_count: 37,
          recommended_count: 29,
          model_families: ['Gemini 4 Neon', 'Gemini 4 Carbon', 'Gemini 4 Hydrogen', 'Claude Opus 5.5', 'Claude Sonnet 5.5'],
          updated_at: now - 50,
        },
        added_at: now - 86400 * 2,
        active_in_slots: [],
        sort_score: 1808,
      },
      {
        email: 'leo.park@example.dev',
        label: '轻量备用',
        source: 'local',
        disabled: false,
        tos_status: 'ok',
        tos_reason: null,
        appeal_url: null,
        tos_checked_at: now - 1200,
        quota: {
          five_hour: { remaining_pct: 6, reset_time: '2026-11-21T02:15:00Z', status: 'low' },
          seven_day: { remaining_pct: 42, reset_time: '2026-11-24T00:00:00Z', status: 'ok' },
          argon: { remaining_pct: 0, reset_time: '2026-11-21T02:15:00Z', status: 'locked' },
          claude: { remaining_pct: 12, reset_time: '2026-11-21T02:15:00Z', status: 'low' },
          plan_tier: 'FREE',
          model_count: 17,
          recommended_count: 11,
          model_families: ['Gemini 3.8 Flash', 'Gemini 2.5 Pro'],
          updated_at: now - 25,
        },
        added_at: now - 86400 * 10,
        active_in_slots: ['副窗 SLOT-2'],
        sort_score: 54,
      },
      {
        email: 'noah.blocked@example.dev',
        label: '需申诉',
        source: 'manual',
        disabled: false,
        tos_status: 'tos_violation',
        tos_reason: 'Google 服务条款违规封禁 (TOS_VIOLATION)',
        appeal_url: 'https://forms.gle/hGzM9MEUv2azZsrb9',
        tos_checked_at: now - 300,
        quota: null,
        added_at: now - 86400 * 15,
        active_in_slots: [],
        sort_score: -1000,
      },
      {
        email: 'verify.pending@example.dev',
        label: '待验证',
        source: 'local',
        disabled: false,
        tos_status: 'validation_required',
        tos_reason: '需要完成 Google 账号身份验证',
        appeal_url: 'https://accounts.google.com/signin/continue',
        tos_checked_at: now - 180,
        quota: null,
        added_at: now - 86400 * 12,
        active_in_slots: [],
        sort_score: -1000,
      },
      {
        email: 'region.blocked@example.dev',
        label: '地区受限',
        source: 'local',
        disabled: false,
        tos_status: 'unsupported_location',
        tos_reason: 'Google 账号关联地区不受支持 (UNSUPPORTED_LOCATION)，请检测当前出口 IP 或申请更改账号关联地区',
        appeal_url: 'https://policies.google.com/country-association-form',
        tos_checked_at: now - 150,
        quota: null,
        added_at: now - 86400 * 8,
        active_in_slots: [],
        sort_score: -1000,
      },
      {
        email: 'expired.oauth@example.dev',
        label: '需重登',
        source: 'local',
        disabled: false,
        tos_status: 'auth_expired',
        tos_reason: '登录凭证已过期，需重新授权登录',
        appeal_url: null,
        tos_checked_at: now - 400,
        quota: null,
        added_at: now - 86400 * 20,
        active_in_slots: [],
        sort_score: -1000,
      },
      {
        email: 'legacy.token@example.dev',
        label: '旧 Token',
        source: 'paste',
        disabled: false,
        tos_status: 'scope_outdated',
        tos_reason: '缺少 aicode 授权权限，切入新版客户端会自动退出登录，需重新 OAuth 登录补齐',
        appeal_url: null,
        tos_checked_at: now - 60,
        has_aicode_scope: false,
        quota: null,
        added_at: now - 86400 * 14,
        active_in_slots: [],
        sort_score: -1000,
      },
    ],
    instances,
    settings: previewSettingsState,
    antigravity_detected: 'Antigravity.exe (已就绪)',
    bridge_url: 'http://127.0.0.1:3428',
    last_sync_event: '12:00:00 已启用账号物理隔离与低频保护',
    model_name_map: {
      MODEL_PLACEHOLDER_M318: 'Gemini 4 Argon',
      MODEL_PLACEHOLDER_M312: 'Claude Opus 5.5',
      MODEL_PLACEHOLDER_M305: 'Gemini 3.8 Flash',
    },
    weekly_warmup_runtime: {
      pending_count: 1,
      next_trigger_at: now + 780,
      next_target_email: 'sam.wu@example.dev',
    },
    app_version: '0.4.5',
    update_status: buildPreviewUpdateStatus(),
    agy_cli: {
      installed: true,
      exe_path: 'C:\\Users\\demo\\.antigravity\\agy.exe',
      email: 'alice.chen@example.dev',
      shared_server_enabled: false,
      shared_server_running: false,
      shared_server_pid: null,
      running_count: 1,
      processes: [
        {
          pid: 14820,
          conversation_id: '0424a533-47a0-4ab4-9020-1427c3be155a',
          command_hint: 'agy --conversation=0424a533-47a0-4ab4-9020-1427c3be155a',
        },
      ],
      recent_conversation_id: '0424a533-47a0-4ab4-9020-1427c3be155a',
    },
  };
}

const PREVIEW_CHANGELOG = [
  {
    version: '0.2.1',
    published_at: '2026-12-10',
    title: '极简顶栏图标交互与窄屏排版优化',
    notes: [
      '右上角「更新」与「使用指南」平时精简为纯图标按钮，仅在发现新版本时自动高亮并显示「更新」二字',
      '为更新图标与指南图标新增精致悬浮提示气泡，悬停即可查看状态与说明，点击直达详情弹窗',
      '优化 960px 最小窗口宽度下顶部导航栏单行防折行排版',
    ],
  },
  {
    version: '0.2.0',
    published_at: '2026-12-09',
    title: '主号防反写守卫与内置自动更新中心',
    notes: [
      '新增主账号共享凭据防反写守卫（Primary Keyring Guard），后台旧 agy 终端刷新污染 gemini:antigravity 时数秒内静默纠偏还原，防止主窗运行 1 小时后被顶回旧号',
      '修复全仓 4 个切号入口的 last_switch_at 竞态误报，并在切换主号时检测提示运行中的旧 agy 终端',
      '新增右上角更新中心按钮（发现新版本自动高亮）与编号更新内容弹窗（1、2、3），并在设置页新增「静默自动安装更新」开关',
    ],
  },
  {
    version: '0.1.0',
    published_at: '2026-12-08',
    title: '多账号调度、云端加密同步与重置周期核算',
    notes: [
      '支持 Antigravity 2.0 官方主窗与多开副窗协同调度、实时配额核验与自动接续',
      '支持多设备端到端加密云同步与独立槽位隔离调度',
      '新增单日 24 小时用量视图、自然日校准与 7 天重置周期费用核算',
    ],
  },
];

function buildPreviewUpdateStatus(): UpdateStatus {
  const mode =
    typeof window !== 'undefined'
      ? new URLSearchParams(window.location.search).get('preview_update')
      : null;
  const now = Math.floor(Date.now() / 1000);
  if (mode === 'available') {
    return {
      current_version: '0.4.5',
      platform_key: 'windows-x86_64',
      state: 'available',
      has_update: true,
      latest_version: '0.2.2',
      published_at: '2026-12-11',
      release_title: 'GravityHub v0.2.2 体验优化与稳定性更新',
      release_notes: [
        '增强主账号共享凭据防反写守卫的跨平台同步稳定性，缩短异常凭据恢复延迟至 4 秒内',
        '优化更新包增量校验与断点重连能力，静默自动安装支持空闲时段无感重启',
        '修复部分主题下右上角状态栏紧凑布局边界，提升高分屏缩放清晰度',
      ],
      current_notes: PREVIEW_CHANGELOG,
      download_url: 'https://github.com/gravityhub-app/gravityhub/releases/latest/download/GravityHub-0.2.2-windows-x86_64.exe.gz',
      artifact_kind: 'binary_gz',
      artifact_size: 14_820_000,
      downloaded_bytes: 0,
      total_bytes: 14_820_000,
      progress_pct: 0,
      last_checked_at: now - 120,
      message: '发现新版本 v0.2.2',
      error: null,
    };
  }
  return {
    current_version: '0.4.5',
    platform_key: 'windows-x86_64',
    state: 'up_to_date',
    has_update: false,
    latest_version: '0.4.5',
    published_at: '2026-12-30',
    release_title: 'GravityHub v0.4.5',
    release_notes: PREVIEW_CHANGELOG[0].notes,
    current_notes: PREVIEW_CHANGELOG,
    download_url: null,
    artifact_kind: 'binary_gz',
    artifact_size: null,
    downloaded_bytes: 0,
    total_bytes: 0,
    progress_pct: 0,
    last_checked_at: now - 60,
    message: '当前已是最新版本 v0.4.5',
    error: null,
  };
}

function buildPreviewUsage(rangeDays: number): UsageSummary {
  const now = Math.floor(Date.now() / 1000);
  return {
    range_days: rangeDays,
    total_requests: 1284,
    total_input_tokens: 48_620_000,
    total_cache_read_tokens: 41_250_000,
    total_output_tokens: 3_420_000,
    total_thinking_tokens: 1_180_000,
    total_tokens: 93_290_000,
    cache_hit_rate: 84.8,
    total_cost_usd: 54.82,
    total_cost_cny: 390.32,
    avg_tokens_per_sec: 64.8,
    avg_ttft_ms: 1420,
    timed_requests: 1120,
    by_day: [
      { day: '11-15', requests: 142, input_tokens: 5_200_000, cache_read_tokens: 4_300_000, output_tokens: 390_000, thinking_tokens: 120_000, cost_usd: 6.12 },
      { day: '11-16', requests: 196, input_tokens: 7_400_000, cache_read_tokens: 6_200_000, output_tokens: 510_000, thinking_tokens: 180_000, cost_usd: 8.45 },
      { day: '11-17', requests: 168, input_tokens: 6_100_000, cache_read_tokens: 5_100_000, output_tokens: 440_000, thinking_tokens: 150_000, cost_usd: 7.04 },
      { day: '11-18', requests: 234, input_tokens: 8_950_000, cache_read_tokens: 7_700_000, output_tokens: 640_000, thinking_tokens: 210_000, cost_usd: 10.28 },
      { day: '11-19', requests: 210, input_tokens: 7_820_000, cache_read_tokens: 6_800_000, output_tokens: 560_000, thinking_tokens: 190_000, cost_usd: 8.92 },
      { day: '11-20', requests: 248, input_tokens: 9_640_000, cache_read_tokens: 8_250_000, output_tokens: 680_000, thinking_tokens: 240_000, cost_usd: 10.64 },
      { day: '11-21', requests: 86, input_tokens: 3_510_000, cache_read_tokens: 2_900_000, output_tokens: 200_000, thinking_tokens: 90_000, cost_usd: 3.37 },
    ],
    by_model: [
      {
        model: 'Gemini 4 Neon (XHigh)',
        base_model: 'Gemini 4 Neon',
        reasoning_effort: 'XHigh',
        requests: 312,
        input_tokens: 14_200_000,
        cache_read_tokens: 12_300_000,
        output_tokens: 1_040_000,
        thinking_tokens: 520_000,
        total_tokens: 27_540_000,
        cache_hit_rate: 86.6,
        cost_usd: 18.42,
        rate_in: 2.0,
        rate_out: 12.0,
        rate_cr: 0.2,
        timed_requests: 298,
        avg_tokens_per_sec: 118.4,
        avg_ttft_ms: 1920,
        avg_duration_ms: 28600,
      },
      {
        model: 'Gemini 4 Hydrogen (High)',
        base_model: 'Gemini 4 Hydrogen',
        reasoning_effort: 'High',
        requests: 268,
        input_tokens: 9_800_000,
        cache_read_tokens: 8_600_000,
        output_tokens: 820_000,
        thinking_tokens: 210_000,
        total_tokens: 19_220_000,
        cache_hit_rate: 87.8,
        cost_usd: 11.24,
        rate_in: 1.5,
        rate_out: 9.0,
        rate_cr: 0.15,
        timed_requests: 260,
        avg_tokens_per_sec: 246.2,
        avg_ttft_ms: 940,
        avg_duration_ms: 13800,
      },
      {
        model: 'Gemini 3.8 Flash (Medium)',
        base_model: 'Gemini 3.8 Flash',
        reasoning_effort: 'Medium',
        requests: 418,
        input_tokens: 12_100_000,
        cache_read_tokens: 10_150_000,
        output_tokens: 780_000,
        thinking_tokens: 110_000,
        total_tokens: 23_030_000,
        cache_hit_rate: 89.2,
        cost_usd: 5.15,
        rate_in: 0.75,
        rate_out: 3.75,
        rate_cr: 0.075,
        timed_requests: 390,
        avg_tokens_per_sec: 198.5,
        avg_ttft_ms: 680,
        avg_duration_ms: 9400,
      },
    ],
    by_account: [
      { account: 'alex.chen@example.dev', requests: 612, total_tokens: 25_800_000, cost_usd: 27.14 },
      { account: 'maya.lin@example.dev', requests: 418, total_tokens: 16_920_000, cost_usd: 17.86 },
      { account: 'leo.park@example.dev', requests: 254, total_tokens: 9_320_000, cost_usd: 9.82 },
    ],
    last_collected_at: now,
  };
}

function buildPreviewRequests(): UsageRequestItem[] {
  const now = Math.floor(Date.now() / 1000);
  return [
    { event_key: '34d03da7:142', ts: now - 45, day: '2026-11-21', account: 'alex.chen@example.dev', model: 'Gemini 4 Neon', reasoning_effort: 'XHigh', session_id: '34d03da7-dd58', input_tokens: 48200, cache_read_tokens: 41900, output_tokens: 2840, thinking_tokens: 920, ttft_ms: 1840, gen_duration_ms: 23100, tokens_per_sec: 122.9, source: 'antigravity', cost_usd: 0.0452 },
    { event_key: 'cli:99012a', ts: now - 120, day: '2026-11-21', account: 'sam.wu@example.dev', model: 'Gemini 4 Hydrogen', reasoning_effort: 'High', session_id: 'cli-8a4f2c11', input_tokens: 18400, cache_read_tokens: 12100, output_tokens: 1920, thinking_tokens: 460, ttft_ms: 820, gen_duration_ms: 7850, tokens_per_sec: 244.6, source: 'cli', cost_usd: 0.0284 },
    { event_key: '34d03da7:141', ts: now - 160, day: '2026-11-21', account: 'alex.chen@example.dev', model: 'Claude Opus 5.5', reasoning_effort: 'High', session_id: '34d03da7-dd58', input_tokens: 61400, cache_read_tokens: 54000, output_tokens: 3120, thinking_tokens: 1100, ttft_ms: 2150, gen_duration_ms: 34200, tokens_per_sec: 91.2, source: 'antigravity', cost_usd: 0.1028 },
    { event_key: 'b0fca89b:88', ts: now - 420, day: '2026-11-21', account: 'maya.lin@example.dev', model: 'Gemini 3.8 Flash', reasoning_effort: 'Medium', session_id: 'b0fca89b-2408', input_tokens: 32500, cache_read_tokens: 28100, output_tokens: 1450, thinking_tokens: 0, ttft_ms: 610, gen_duration_ms: 7260, tokens_per_sec: 199.7, source: 'antigravity', cost_usd: 0.0108 },
    { event_key: 'c7410f12:19', ts: now - 890, day: '2026-11-21', account: 'leo.park@example.dev', model: 'Gemini 4 Argon', reasoning_effort: 'Standard', session_id: 'c7410f12-901a', input_tokens: 55100, cache_read_tokens: 49000, output_tokens: 2150, thinking_tokens: 640, ttft_ms: 0, gen_duration_ms: 0, tokens_per_sec: 0, source: 'antigravity', cost_usd: 0.0386 },
  ];
}

function buildPreviewFamilyState(): FamilyLocalState {
  const now = Math.floor(Date.now() / 1000);
  return {
    ok: true,
    device_id: 'preview_dev_01',
    device_name: 'Workstation-Preview',
    local_server_enabled: true,
    watchdog_enabled: false,
    native_hook_enabled: false,
    lan_embedded_url: 'http://127.0.0.1:3429',
    local_loopback_url: 'http://127.0.0.1:3428',
    groups: [
      {
        group_id: 'fam-core-eng',
        group_name: 'Core Engineering Family',
        endpoint: 'http://127.0.0.1:3428',
        mode: 'local_embedded',
        role: 'manager',
        member_id: 'mem-alex',
        display_name: 'Alex Chen',
        manager_name: 'Alex Chen',
        manager_email_masked: 'al***@example.dev',
        member_token: 'ghfam_preview_token',
        bound_email: 'alex.chen@example.dev',
        bound_email_hash: 'preview_hash_alex',
        bound_email_masked: 'al***@example.dev',
        joined_at: now - 86400 * 6,
        enabled: true,
        last_sync_at: now - 45,
        last_error: null,
        align_status: 'manager',
        align_label: '管理员主池已对齐',
      },
    ],
    badges: {
      'alex.chen@example.dev': {
        group_id: 'fam-core-eng',
        group_name: 'Core Engineering Family',
        manager_name: 'Alex Chen',
        manager_email_masked: 'al***@example.dev',
        role: 'manager',
        align_status: 'manager',
        align_label: '管理员主池',
        locked_pools: [],
        lock_reason: '',
      },
    },
    agent_prompt: '请调用 http://127.0.0.1:3428/api/family/rules 配置家庭组 Webhook 与策略。',
  };
}

function buildPreviewFamilyBoard(groupId: string): FamilyBoardResponse {
  const now = Math.floor(Date.now() / 1000);
  const reset7d = now + 4 * 86400 + 14400;
  const reset5h = now + 9600;
  return {
    ok: true,
    server_time: now,
    group: {
      id: groupId || 'fam-core-eng',
      name: 'Core Engineering Family',
      manager_name: 'Alex Chen',
      manager_email_masked: 'al***@example.dev',
      plan_tier: 'ULTRA_20X',
      rules: {
        policy_mode: 'auto_lock',
        warn_pct: 80,
        spike_hourly_pct: 8,
        blackhole_drop_pct: 5,
        solo_rate_warn_ratio: 0.65,
        offline_alert_hours: 24,
        endgame_reclaim_enabled: true,
        endgame_reclaim_hours: 24,
        endgame_reclaim_min_remaining_pct: 20,
        webhook_url: '',
        webhook_events: ['quota_warn', 'quota_exceeded', 'spike', 'blackhole', 'wipe_attempt'],
      },
    },
    pools: {
      gemini_7d: {
        available: true,
        remaining_pct: 62.4,
        consumed_pct: 37.6,
        reset_at: reset7d,
        cycle_start_at: reset7d - 7 * 86400,
        witness_count: 4,
        reported_usd: 46.8,
        unattributed_pct: 0,
        attributed_pct: 37.6,
        gap_warning: false,
        endgame_reclaim_active: false,
      },
      gemini_5h: {
        available: true,
        remaining_pct: 86.0,
        consumed_pct: 14.0,
        reset_at: reset5h,
        witness_count: 4,
      },
      claude_7d: {
        available: true,
        remaining_pct: 71.0,
        consumed_pct: 29.0,
        reset_at: reset7d - 3600,
        cycle_start_at: reset7d - 7 * 86400 - 3600,
        witness_count: 4,
        reported_usd: 34.2,
        unattributed_pct: 0,
        attributed_pct: 29.0,
        gap_warning: false,
        endgame_reclaim_active: false,
      },
      claude_5h: {
        available: true,
        remaining_pct: 88.0,
        consumed_pct: 12.0,
        reset_at: reset5h - 1200,
        witness_count: 4,
      },
    },
    members: [
      {
        id: 'mem-alex',
        role: 'manager',
        display_name: 'Alex Chen',
        email_masked: 'al***@example.dev',
        has_bound_email: true,
        status: 'active',
        joined_at: now - 86400 * 6,
        gemini_share_pct: 35,
        claude_share_pct: 35,
        gemini_used_pool_pct: 14.2,
        claude_used_pool_pct: 11.4,
        gemini_share_progress_pct: 40.6,
        claude_share_progress_pct: 32.6,
        gemini_usd: 18.4,
        claude_usd: 13.6,
        total_usd: 32.0,
        gemini_tokens: 24_800_000,
        claude_tokens: 15_200_000,
        total_tokens: 40_000_000,
        requests: 482,
        device_count: 2,
        online_device_count: 2,
        active_state: 'verified',
        last_heartbeat_at: now - 25,
        offline_alert: false,
        alignment: { status: 'manager', label: '管理员主池', reset_diff_secs: 0 },
        locked_pools: [],
        lock_reason: '',
        manual_lock_pools: [],
      },
      {
        id: 'mem-maya',
        role: 'member',
        display_name: 'Maya Lin',
        email_masked: 'ma***@example.dev',
        has_bound_email: true,
        status: 'active',
        joined_at: now - 86400 * 5,
        gemini_share_pct: 25,
        claude_share_pct: 25,
        gemini_used_pool_pct: 11.8,
        claude_used_pool_pct: 9.2,
        gemini_share_progress_pct: 47.2,
        claude_share_progress_pct: 36.8,
        gemini_usd: 14.2,
        claude_usd: 10.8,
        total_usd: 25.0,
        gemini_tokens: 19_400_000,
        claude_tokens: 11_900_000,
        total_tokens: 31_300_000,
        requests: 368,
        device_count: 1,
        online_device_count: 1,
        active_state: 'verified',
        last_heartbeat_at: now - 60,
        offline_alert: false,
        alignment: { status: 'aligned', label: '主池一致', reset_diff_secs: 4 },
        locked_pools: [],
        lock_reason: '',
        manual_lock_pools: [],
      },
      {
        id: 'mem-sam',
        role: 'member',
        display_name: 'Sam Wu',
        email_masked: 'sa***@example.dev',
        has_bound_email: true,
        status: 'active',
        joined_at: now - 86400 * 4,
        gemini_share_pct: 20,
        claude_share_pct: 20,
        gemini_used_pool_pct: 7.4,
        claude_used_pool_pct: 5.6,
        gemini_share_progress_pct: 37.0,
        claude_share_progress_pct: 28.0,
        gemini_usd: 8.9,
        claude_usd: 6.4,
        total_usd: 15.3,
        gemini_tokens: 11_800_000,
        claude_tokens: 7_400_000,
        total_tokens: 19_200_000,
        requests: 224,
        device_count: 1,
        online_device_count: 1,
        active_state: 'verified',
        last_heartbeat_at: now - 140,
        offline_alert: false,
        alignment: { status: 'aligned', label: '主池一致', reset_diff_secs: 9 },
        locked_pools: [],
        lock_reason: '',
        manual_lock_pools: [],
      },
      {
        id: 'mem-leo',
        role: 'member',
        display_name: 'Leo Park',
        email_masked: 'le***@example.dev',
        has_bound_email: true,
        status: 'active',
        joined_at: now - 86400 * 3,
        gemini_share_pct: 20,
        claude_share_pct: 20,
        gemini_used_pool_pct: 4.2,
        claude_used_pool_pct: 2.8,
        gemini_share_progress_pct: 21.0,
        claude_share_progress_pct: 14.0,
        gemini_usd: 5.3,
        claude_usd: 3.4,
        total_usd: 8.7,
        gemini_tokens: 6_900_000,
        claude_tokens: 3_800_000,
        total_tokens: 10_700_000,
        requests: 132,
        device_count: 1,
        online_device_count: 1,
        active_state: 'verified',
        last_heartbeat_at: now - 210,
        offline_alert: false,
        alignment: { status: 'aligned', label: '主池一致', reset_diff_secs: 12 },
        locked_pools: [],
        lock_reason: '',
        manual_lock_pools: [],
      },
    ],
    self_member_id: 'mem-alex',
    self_role: 'manager',
    my_lock_state: {
      locked_pools: [],
      reason: '',
      gemini_reset_at: reset7d,
      claude_reset_at: reset7d - 3600,
      endgame_reclaim_active: false,
      updated_at: now - 25,
    },
    audit: {
      drop_snapshots: [],
      blackhole_suspects: [],
      solo_rate_audit: [
        {
          member_id: 'mem-alex',
          display_name: 'Alex Chen',
          pool: 'gemini',
          samples: 5,
          usd_per_pct: 1.29,
          peer_usd_per_pct: 1.24,
          ratio: 1.04,
          flagged: false,
        },
        {
          member_id: 'mem-maya',
          display_name: 'Maya Lin',
          pool: 'gemini',
          samples: 4,
          usd_per_pct: 1.21,
          peer_usd_per_pct: 1.24,
          ratio: 0.98,
          flagged: false,
        },
      ],
      recent_events: [
        {
          id: 102,
          member_id: 'mem-maya',
          display_name: 'Maya Lin',
          kind: 'WITNESS_ALIGNED',
          severity: 'info',
          summary: '7d 共享池重置时间与管理员基准完全对齐（差值 4s）',
          created_at: now - 1800,
        },
        {
          id: 101,
          member_id: 'mem-alex',
          display_name: 'Alex Chen',
          kind: 'WATERMARK_LOCKED',
          severity: 'info',
          summary: '周期高水位账本校对完成：Gemini 62.4% / Claude 71.0%，无黑洞掉额',
          created_at: now - 3600,
        },
      ],
    },
  };
}

export const api = {
  async getDashboard(refreshInstances = false): Promise<DashboardSnapshot> {
    if (!isTauriRuntime()) return buildPreviewSnapshot();
    return invoke<DashboardSnapshot>('get_dashboard_snapshot', { refreshInstances });
  },
  async migrateLegacy(): Promise<MigrationResult> {
    if (!isTauriRuntime()) {
      return {
        imported: 1,
        skipped: 5,
        revived: 1,
        skipped_deleted_invalid: 0,
        revived_emails: ['alex.restored@example.dev'],
        sources: ['预览模式'],
        details: ['桌面端启动后可一键导入本机已有账号记录并自动复原已解封账号'],
      };
    }
    return invoke<MigrationResult>('migrate_legacy_accounts');
  },
  async addAccount(email: string, refreshToken: string, label?: string): Promise<string> {
    if (!isTauriRuntime()) return `预览模式：已模拟添加 ${email}`;
    return invoke<string>('add_account_manual', { email, refreshToken, label: label || null });
  },
  async importPastedAccounts(rawText: string): Promise<PasteImportReport> {
    if (!isTauriRuntime()) {
      const hasToken = rawText.includes('1//') || rawText.includes('code=');
      if (hasToken) {
        return {
          added: 1,
          updated: 0,
          failed: 0,
          items: [
            {
              email: 'demo.pasted@example.dev',
              plan_tier: 'ULTRA_5X',
              status: 'added',
              message: '预览模式：Google OAuth 核验通过，已加入账号库（ULTRA_5X）',
            },
          ],
          summary: '导入核验完成：新增 1 个，更新 0 个，失败 0 个',
        };
      }
      return {
        added: 0,
        updated: 0,
        failed: 1,
        items: [
          {
            email: rawText.trim().slice(0, 36),
            plan_tier: '',
            status: 'failed',
            message: '未识别为有效格式（支持 localhost 回调链接、1// Refresh Token、email----1//token 或 JSON）',
          },
        ],
        summary: '导入核验完成：新增 0 个，更新 0 个，失败 1 个',
      };
    }
    return invoke<PasteImportReport>('import_pasted_accounts', { rawText });
  },
  async oauthLoginAccount(): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：已模拟浏览器授权登录新账号';
    return invoke<string>('oauth_login_account');
  },
  async syncSshAccounts(): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：已同步 2 个健康账号（自动跳过异常账号）';
    return invoke<string>('sync_ssh_accounts');
  },
  async getLocalSyncInfo(): Promise<LocalSyncInfo> {
    if (!isTauriRuntime()) {
      return {
        sync_code: previewSettingsState.peer_sync?.local_sync_code || 'GHUB-7K4M-9P2X-Q8R5',
        listen_port: 3429,
        accept_incoming: previewSettingsState.peer_sync?.accept_incoming ?? true,
        addresses: ['192.168.1.100'],
        pairing_uri: `gravityhub://pair?addr=192.168.1.100:3429&code=${previewSettingsState.peer_sync?.local_sync_code || 'GHUB-7K4M-9P2X-Q8R5'}`,
      };
    }
    return invoke<LocalSyncInfo>('get_local_sync_info');
  },
  async regenerateSyncCode(): Promise<LocalSyncInfo> {
    if (!isTauriRuntime()) {
      const next = `GHUB-${Math.random().toString(36).slice(2, 6).toUpperCase()}-${Math.random().toString(36).slice(2, 6).toUpperCase()}-9X2P`;
      if (previewSettingsState.peer_sync) {
        previewSettingsState.peer_sync.local_sync_code = next;
      }
      return {
        sync_code: next,
        listen_port: 3429,
        accept_incoming: previewSettingsState.peer_sync?.accept_incoming ?? true,
        addresses: ['192.168.1.100'],
        pairing_uri: `gravityhub://pair?addr=192.168.1.100:3429&code=${next}`,
      };
    }
    return invoke<LocalSyncInfo>('regenerate_sync_code');
  },
  async runPeerSync(forceFullUsage = false): Promise<string> {
    if (!isTauriRuntime()) {
      return '预览模式：双向同步完成：新增账号 2 个，合并请求记录 1,284 条';
    }
    return invoke<string>('run_peer_sync', { forceFullUsage });
  },
  async getSwitchEvents(limit = 30): Promise<SwitchEvent[]> {
    if (!isTauriRuntime()) {
      for (const base of GATEWAY_HTTP_CANDIDATES) {
        try {
          const resp = await fetch(`${base}/api/switch_events?limit=${encodeURIComponent(String(limit))}`);
          if (resp.ok) {
            const data = await resp.json();
            if (Array.isArray(data?.events)) return data.events as SwitchEvent[];
          }
        } catch {}
      }
      return [
        {
          id: 1,
          ts: Math.floor(Date.now() / 1000) - 180,
          slot_id: 'slot-1',
          from_email: 'alex.chen@example.dev',
          to_email: '',
          trigger_kind: 'blocked_verify',
          plan_tier: 'ULTRA_20X',
          quota_before_pct: 100,
          threshold_pct: 2,
          verified_live: false,
          outcome: 'skipped',
          reason: '切前实时复核余量仍充足（100.0% > 阈值 2.0%），已拦截误切',
        },
      ];
    }
    return invoke<SwitchEvent[]>('get_switch_events', { limit });
  },
  async triggerWeeklyWarmupNow(email: string | null = null): Promise<string> {
    if (!isTauriRuntime()) {
      return '预览模式：已轻量激活 sam.wu@example.dev（gemini-2.5-flash）：7d 剩余 99.92%，重置已锁定';
    }
    return invoke<string>('trigger_weekly_warmup_now', { email });
  },
  async getAccount2FA(email: string): Promise<Account2FA> {
    if (!isTauriRuntime()) return { email, totp_secret: '', backup_codes: '' };
    return invoke<Account2FA>('get_account_2fa', { email });
  },
  async saveAccount2FA(email: string, totpSecret: string, backupCodes: string): Promise<string> {
    if (!isTauriRuntime()) return `预览模式：已加密保存 ${email} 的 2FA`;
    return invoke<string>('save_account_2fa', { email, totpSecret, backupCodes });
  },
  async importAgentUsageHistory(dbPath: string): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：已模拟导入历史用量记录';
    return invoke<string>('import_agentusage_history', { dbPath });
  },
  async getOAuthLoginLink(): Promise<{ auth_url: string; redirect_uri: string }> {
    if (!isTauriRuntime()) {
      return {
        auth_url: 'https://accounts.google.com/o/oauth2/v2/auth?preview=1',
        redirect_uri: 'http://localhost:51121/oauth-callback',
      };
    }
    return invoke<{ auth_url: string; redirect_uri: string }>('get_oauth_login_link');
  },
  async completeOAuthCallbackUrl(callbackUrl: string): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：已通过回调链接完成授权';
    return invoke<string>('complete_oauth_callback_url', { callbackUrl });
  },
  async listStandaloneTotps(): Promise<
    { id: string; name: string; issuer: string; secret: string; backup_codes: string; created_at: number }[]
  > {
    if (!isTauriRuntime()) return [];
    return invoke('list_standalone_totps');
  },
  async saveStandaloneTotp(
    name: string,
    issuer: string,
    secret: string,
    backupCodes: string,
  ): Promise<{ id: string; name: string; issuer: string; secret: string; backup_codes: string; created_at: number }> {
    if (!isTauriRuntime()) {
      return {
        id: String(Date.now()),
        name,
        issuer,
        secret,
        backup_codes: backupCodes,
        created_at: Math.floor(Date.now() / 1000),
      };
    }
    return invoke('save_standalone_totp', { name, issuer, secret, backupCodes });
  },
  async deleteStandaloneTotp(id: string): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke('delete_standalone_totp', { id });
  },
  async removeAccount(email: string): Promise<string> {
    if (!isTauriRuntime()) return `预览模式：已移除 ${email}`;
    return invoke<string>('remove_account', { email });
  },
  async exportAccountsJson(
    email: string | null,
    onlyHealthy = true,
    includeTotp = false,
  ): Promise<string> {
    if (!isTauriRuntime()) {
      const snap = buildPreviewSnapshot();
      if (email) {
        const found = snap.accounts.find((a) => a.email === email);
        return JSON.stringify(
          {
            email,
            refresh_token: '1//0g_preview_sample_refresh_token',
            label: found?.label || undefined,
            plan_tier: found?.quota?.plan_tier || 'PRO',
            tos_status: found?.tos_status || 'ok',
            ...(includeTotp ? { totp_secret: 'JBSWY3DPEHPK3PXP' } : {}),
          },
          null,
          2,
        );
      }
      const list = snap.accounts
        .filter(
          (a) =>
            !onlyHealthy ||
            (a.tos_status !== 'tos_violation' &&
              a.tos_status !== 'suspended' &&
              a.tos_status !== 'validation_required' &&
              a.tos_status !== 'unsupported_location' &&
              a.tos_status !== 'auth_expired' &&
              a.tos_status !== 'scope_outdated' &&
              !a.disabled),
        )
        .map((a) => ({
          email: a.email,
          refresh_token: '1//0g_preview_sample_refresh_token',
          label: a.label || undefined,
          plan_tier: a.quota?.plan_tier || 'FREE',
          tos_status: a.tos_status,
          ...(includeTotp ? { totp_secret: 'JBSWY3DPEHPK3PXP' } : {}),
        }));
      return JSON.stringify(list, null, 2);
    }
    return invoke<string>('export_accounts_json', {
      email,
      onlyHealthy,
      includeTotp,
    });
  },
  async saveJsonExportFile(filename: string, content: string): Promise<string> {
    if (!isTauriRuntime()) {
      const blob = new Blob([content], { type: 'application/json;charset=utf-8' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
      return `浏览器已触发下载 ${filename}`;
    }
    return invoke<string>('save_json_export_file', { filename, content });
  },
  async refreshQuotas(activeOnly = true): Promise<string> {
    if (!isTauriRuntime()) {
      return activeOnly
        ? '预览模式：已模拟刷新活跃账号配额'
        : '预览模式：已模拟慢速刷新全部正常账号配额';
    }
    return invoke<string>('refresh_all_quotas', { activeOnly });
  },
  async listConversationSources(): Promise<
    Array<{ id: string; label: string; path: string; conversation_count: number }>
  > {
    if (!isTauriRuntime()) {
      return [
        { id: 'primary', label: '主账号窗口 (primary)', path: '~/.gemini/antigravity', conversation_count: 12 },
        { id: 'acc-alex.chen@example.dev', label: 'alex.chen@example.dev (acc-alex.chen@example.dev)', path: '~/.gravityhub/slots/acc-alex.chen@example.dev', conversation_count: 5 },
      ];
    }
    return invoke('list_conversation_sources');
  },
  async migrateConversations(
    sourceId: string,
    targetSlotId: string,
    rewriteIds = true,
  ): Promise<{
    copied_conversations: number;
    skipped_existing: number;
    rewritten_uuids: number;
    copied_aux_files: number;
    message: string;
  }> {
    if (!isTauriRuntime()) {
      return {
        copied_conversations: 5,
        skipped_existing: 0,
        rewritten_uuids: rewriteIds ? 24 : 0,
        copied_aux_files: 18,
        message: rewriteIds
          ? '预览模式：单向迁移完成，已模拟复制 5 条对话并重写 24 处全新 UUID'
          : '预览模式：单向迁移完成，已模拟原样复制 5 条对话',
      };
    }
    return invoke('migrate_slot_conversations', {
      sourceId,
      targetSlotId,
      rewriteIds,
    });
  },
  async recheckAccount(email: string): Promise<string> {
    if (!isTauriRuntime()) return `预览模式：已完成 ${email} 状态复核`;
    return invoke<string>('recheck_account_status', { email });
  },
  async setAccountProxy(email: string, proxyUrl: string | null): Promise<string | null> {
    if (!isTauriRuntime()) {
      const cleaned = proxyUrl?.trim() || null;
      if (cleaned && cleaned.toLowerCase() !== 'direct' && !/^(https?|socks5h?):\/\/[^/]+:\d+/i.test(cleaned)) {
        throw new Error('代理 URL 格式无效（示例：http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080 或 direct）');
      }
      return cleaned?.toLowerCase() === 'direct' ? 'direct' : cleaned;
    }
    return invoke<string | null>('set_account_proxy', { email, proxyUrl });
  },
  async testAccountProxy(proxyUrl: string | null): Promise<ProxyTestResult> {
    if (!isTauriRuntime()) {
      try {
        const res = await fetch(`${GATEWAY_HTTP_CANDIDATES[0]}/api/proxy/test`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ proxy_url: proxyUrl }),
        });
        if (res.ok) return (await res.json()) as ProxyTestResult;
      } catch {
        // Fallback when local daemon does not yet expose /api/proxy/test
      }
      const mode = !proxyUrl?.trim() ? 'system' : proxyUrl.trim().toLowerCase() === 'direct' ? 'direct' : 'custom';
      return {
        ok: true,
        proxy_mode: mode,
        normalized_proxy: mode === 'system' ? null : proxyUrl?.trim() || null,
        latency_ms: 42,
        egress_ip: '203.0.113.10',
        http_status: 200,
        error: null,
      };
    }
    return invoke<ProxyTestResult>('test_account_proxy', { proxyUrl });
  },
  async getAccountActionLink(
    email: string,
    forceRefresh = false,
  ): Promise<AccountActionLinkResult> {
    if (!isTauriRuntime()) {
      const snap = buildPreviewSnapshot();
      const target = snap.accounts.find((a) => a.email.toLowerCase() === email.toLowerCase());
      const now = Math.floor(Date.now() / 1000);
      const isAppeal =
        target?.tos_status === 'tos_violation' || target?.tos_status === 'suspended';
      const isUnsupportedLocation = target?.tos_status === 'unsupported_location';
      if (isUnsupportedLocation) {
        return {
          email: target?.email || email,
          plan_tier: target?.quota?.plan_tier || 'PRO',
          tos_status: 'unsupported_location',
          kind: 'appeal',
          url: target?.appeal_url || 'https://policies.google.com/country-association-form',
          refreshed: false,
          checked_at: now,
          ttl_secs: 0,
          message: `已获取 ${email} 的地区变更申请链接`,
        };
      }
      if (isAppeal) {
        return {
          email: target?.email || email,
          plan_tier: target?.quota?.plan_tier || 'PRO',
          tos_status: 'tos_violation',
          kind: 'appeal',
          url: target?.appeal_url || 'https://antigravity.google.com/appeal',
          refreshed: forceRefresh,
          checked_at: now,
          ttl_secs: 0,
          message: `已获取 ${email} 的官方申诉链接`,
        };
      }
      return {
        email: target?.email || email,
        plan_tier: target?.quota?.plan_tier || 'PRO',
        tos_status: 'validation_required',
        kind: 'validation',
        url: `https://accounts.google.com/v3/signin/continue?plt=preview_${now}&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini`,
        refreshed: true,
        checked_at: now,
        ttl_secs: 180,
        message: `已自动刷新 ${email} 的最新验证链接`,
      };
    }
    return invoke<AccountActionLinkResult>('get_account_action_link', {
      email,
      forceRefresh,
    });
  },
  async getBatchActionLinks(
    kind: 'validation' | 'appeal' | 'all' = 'all',
    forceRefresh = false,
  ): Promise<BatchActionLinksResult> {
    if (!isTauriRuntime()) {
      const now = Math.floor(Date.now() / 1000);
      const items: AccountActionLinkResult[] = [];
      if (kind === 'validation' || kind === 'all') {
        items.push({
          email: 'verify.pending@example.dev',
          plan_tier: 'PRO',
          tos_status: 'validation_required',
          kind: 'validation',
          url: `https://accounts.google.com/v3/signin/continue?plt=preview_${now}`,
          refreshed: true,
          checked_at: now,
          ttl_secs: 180,
          message: '已自动刷新最新验证链接',
        });
      }
      if (kind === 'appeal' || kind === 'all') {
        items.push({
          email: 'noah.blocked@example.dev',
          plan_tier: 'PRO',
          tos_status: 'tos_violation',
          kind: 'appeal',
          url: 'https://forms.gle/hGzM9MEUv2azZsrb9',
          refreshed: false,
          checked_at: now,
          ttl_secs: 0,
          message: '已获取官方申诉链接',
        });
      }
      const lines: string[] = [];
      const valItems = items.filter((i) => i.kind === 'validation');
      const appItems = items.filter((i) => i.kind === 'appeal');
      if (valItems.length > 0) {
        lines.push(
          `[需完成验证 (${valItems.length})]\n` +
            valItems.map((it, idx) => `${idx + 1}. ${it.email} (${it.plan_tier || 'FREE'})\n${it.url || ''}`).join('\n'),
        );
      }
      if (appItems.length > 0) {
        lines.push(
          `[服务条款受限·官方申诉 (${appItems.length})]\n` +
            appItems.map((it, idx) => `${idx + 1}. ${it.email} (${it.plan_tier || 'FREE'})\n${it.url || ''}`).join('\n'),
        );
      }
      return {
        items,
        refreshed_count: valItems.length,
        recovered_count: 0,
        formatted_text: lines.join('\n\n'),
      };
    }
    return invoke<BatchActionLinksResult>('get_batch_action_links', {
      kind,
      forceRefresh,
    });
  },
  async openExternalUrl(url: string): Promise<void> {
    if (isTauriRuntime()) {
      try {
        await openUrl(url);
        return;
      } catch {
        // Fallback to window.open if opener fails
      }
    }
    window.open(url, '_blank', 'noopener,noreferrer');
  },
  async probeAllTos(): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：TOS 探测完成（异常 1 个）';
    return invoke<string>('probe_all_tos');
  },
  async switchSlot(slotId: string, email: string, restartPrimary = true): Promise<string> {
    if (!isTauriRuntime()) {
      return `预览模式：已将 ${slotId} 切换至 ${email}${slotId === 'primary' && restartPrimary ? '（自动重启主窗生效）' : ''}`;
    }
    return invoke<string>('switch_slot_account', { slotId, email, restartPrimary });
  },
  async switchAgyCliAccount(email: string, restartConversationId?: string): Promise<string> {
    if (!isTauriRuntime()) {
      return restartConversationId
        ? `预览模式：已切换 CLI 凭据至 ${email} 并重连会话 ${restartConversationId.slice(0, 8)}`
        : `预览模式：已切换 CLI 凭据至 ${email}`;
    }
    return invoke<string>('switch_agy_cli_account', {
      email,
      restartConversationId: restartConversationId ?? null,
    });
  },
  async setAgySharedServerEnv(enabled: boolean): Promise<string> {
    if (!isTauriRuntime()) {
      return enabled
        ? '预览模式：已启用 AGY_ENABLE_SHARED_SERVER=1（新开终端生效）'
        : '预览模式：已关闭 AGY_ENABLE_SHARED_SERVER';
    }
    return invoke<string>('set_agy_shared_server_env', { enabled });
  },
  async launchSlot(email: string, force = false): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>('launch_slot_window', { email, force });
    }
    try {
      const resp = await gatewayHttpRequest<{ ok?: boolean; message?: string; error?: string }>(
        '/api/agy/launch',
        {
          method: 'POST',
          body: JSON.stringify({ email, force }),
        },
        10000,
      );
      if (resp?.error) throw new Error(resp.error);
      return resp?.message || `已启动专属隔离副窗 (${email})`;
    } catch (err) {
      if (err instanceof GatewayOfflineError) {
        return `预览模式：已启动专属隔离副窗 (${email})${force ? '（强制启动）' : ''}`;
      }
      throw err;
    }
  },
  async openSameAccountWindow(slotId: string): Promise<string> {
    if (!isTauriRuntime()) return `预览模式：已为 ${slotId} 新开同号窗口`;
    return invoke<string>('open_same_account_window', { slotId });
  },
  async focusInstance(pid: number): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke<void>('focus_instance', { pid });
  },
  async closeInstance(slotId: string, pid: number): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke<void>('close_instance', { slotId, pid });
  },
  async syncPrimaryLayout(): Promise<string> {
    if (!isTauriRuntime()) return '预览模式：已同步主窗右侧边栏与项目排序至副窗';
    return invoke<string>('sync_primary_layout');
  },
  async updateSettings(settings: AppSettings): Promise<AppSettings> {
    if (!isTauriRuntime()) {
      previewSettingsState = settings;
      return settings;
    }
    return invoke<AppSettings>('update_settings', { settings });
  },
  async getUsageSummary(
    rangeDays: number,
    refresh = false,
    opts?: { day?: string; startTs?: number; endTs?: number; account?: string },
  ): Promise<UsageSummary> {
    if (!isTauriRuntime()) {
      try {
        const qs = new URLSearchParams();
        qs.set('days', String(rangeDays));
        if (refresh) qs.set('refresh', '1');
        if (opts?.day) qs.set('day', opts.day);
        if (opts?.startTs !== undefined) qs.set('start_ts', String(opts.startTs));
        if (opts?.endTs !== undefined) qs.set('end_ts', String(opts.endTs));
        if (opts?.account) qs.set('account', opts.account);
        const resp = await gatewayHttpRequest<{ ok: boolean; summary?: UsageSummary }>(
          `/api/usage/summary?${qs.toString()}`,
          { method: 'GET' },
          8000,
        );
        if (resp?.summary) return resp.summary;
      } catch {}
      const preview = buildPreviewUsage(rangeDays);
      if (opts?.day || rangeDays === 1) {
        const today = new Date();
        const fallbackDay = `${today.getFullYear()}-${String(today.getMonth() + 1).padStart(2, '0')}-${String(today.getDate()).padStart(2, '0')}`;
        preview.selected_day = opts?.day || fallbackDay;
        preview.by_hour = Array.from({ length: 24 }, (_, hour) => ({
          hour,
          requests: hour >= 9 && hour <= 22 ? Math.round(((hour * 7) % 19) + 4) : 0,
          input_tokens: hour >= 9 && hour <= 22 ? 420_000 * ((hour % 5) + 1) : 0,
          cache_read_tokens: hour >= 9 && hour <= 22 ? 2_100_000 * ((hour % 5) + 1) : 0,
          output_tokens: hour >= 9 && hour <= 22 ? 48_000 * ((hour % 4) + 1) : 0,
          thinking_tokens: hour >= 9 && hour <= 22 ? 12_000 * ((hour % 3) + 1) : 0,
          cost_usd: hour >= 9 && hour <= 22 ? Number((0.45 * ((hour % 5) + 1)).toFixed(2)) : 0,
        }));
      }
      return preview;
    }
    return invoke<UsageSummary>('get_usage_summary', {
      rangeDays,
      refresh,
      day: opts?.day || null,
      startTs: opts?.startTs ?? null,
      endTs: opts?.endTs ?? null,
      account: opts?.account || null,
    });
  },
  async getResetCycleReport(
    mode: 'per_account' | 'global_cycle' = 'per_account',
    cycleId?: string,
    refresh = false,
  ): Promise<ResetCycleReport> {
    if (!isTauriRuntime()) {
      try {
        const qs = new URLSearchParams();
        qs.set('mode', mode);
        if (cycleId) qs.set('cycle_id', cycleId);
        if (refresh) qs.set('refresh', '1');
        const resp = await gatewayHttpRequest<{ ok: boolean; report?: ResetCycleReport }>(
          `/api/usage/cycles?${qs.toString()}`,
          { method: 'GET' },
          10000,
        );
        if (resp?.report) return resp.report;
      } catch {}
      const now = Math.floor(Date.now() / 1000);
      const weekStart = now - 3 * 86400;
      const summary = buildPreviewUsage(7);
      return {
        generated_at: now,
        mode,
        selected_cycle_id: cycleId || 'current',
        active_window_start_ts: weekStart,
        active_window_end_ts: null,
        summary,
        per_account_cycles: [
          {
            email: 'alex.chen@example.dev',
            label: '主力开发',
            plan_tier: 'ULTRA_20X',
            tos_status: 'ok',
            cycle_start_ts: weekStart,
            cycle_end_ts: weekStart + 7 * 86400,
            reset_source: 'inferred_7d',
            reset_note: '按官方 7 天重置时间推算',
            reset_event_id: null,
            remaining_7d_pct: 52.8,
            used_7d_pct: 47.2,
            remaining_5h_pct: 94.9,
            requests: 912,
            input_tokens: 31_200_000,
            cache_read_tokens: 28_400_000,
            output_tokens: 2_310_000,
            thinking_tokens: 840_000,
            total_tokens: 61_910_000,
            cache_hit_rate: 84.5,
            cost_usd: 36.4,
            tokens_per_1pct: 1_311_652,
            cost_per_1pct: 0.77,
            est_full_cycle_tokens: 131_165_200,
          },
          {
            email: 'maya.lin@example.dev',
            label: '副窗接续',
            plan_tier: 'PRO',
            tos_status: 'ok',
            cycle_start_ts: now - 86400,
            cycle_end_ts: weekStart + 7 * 86400,
            reset_source: 'official_manual',
            reset_note: '自动侦测官方手动重置（7d 余量 38.0% → 100.0%）',
            reset_event_id: 1,
            remaining_7d_pct: 81.0,
            used_7d_pct: 19.0,
            remaining_5h_pct: 64.0,
            requests: 372,
            input_tokens: 17_420_000,
            cache_read_tokens: 12_850_000,
            output_tokens: 1_110_000,
            thinking_tokens: 340_000,
            total_tokens: 31_380_000,
            cache_hit_rate: 73.7,
            cost_usd: 18.42,
            tokens_per_1pct: 1_651_578,
            cost_per_1pct: 0.97,
            est_full_cycle_tokens: 165_157_800,
          },
        ],
        unattributed_tokens: 0,
        unattributed_cost_usd: 0,
        unattributed_requests: 0,
        global_cycles: [
          {
            id: 'current',
            label: '本轮重置后 (预览周期 ~ 至今)',
            start_ts: weekStart,
            end_ts: null,
            source: 'inferred_7d',
            note: '本轮 7 天周周期基准',
            event_id: null,
            is_current: true,
            requests: 1284,
            total_tokens: 93_290_000,
            cost_usd: 54.82,
          },
        ],
        recent_reset_events: [],
        normalized_day_fixes: 0,
      };
    }
    return invoke<ResetCycleReport>('get_reset_cycle_report', {
      mode,
      cycleId: cycleId || null,
      refresh,
    });
  },
  async addQuotaResetMarker(
    scope: 'global' | 'account',
    account?: string | null,
    resetTs?: number | null,
    note?: string | null,
  ): Promise<QuotaResetEventRecord> {
    if (!isTauriRuntime()) {
      const resp = await gatewayHttpRequest<{ ok: boolean; event: QuotaResetEventRecord }>(
        '/api/usage/reset-marker',
        {
          method: 'POST',
          body: JSON.stringify({
            scope,
            account: account || null,
            reset_ts: resetTs ?? null,
            note: note || null,
          }),
        },
        8000,
      );
      return resp.event;
    }
    return invoke<QuotaResetEventRecord>('add_quota_reset_marker', {
      scope,
      account: account || null,
      resetTs: resetTs ?? null,
      note: note || null,
    });
  },
  async deleteQuotaResetMarker(id: number): Promise<boolean> {
    if (!isTauriRuntime()) {
      const resp = await gatewayHttpRequest<{ ok: boolean; deleted: boolean }>(
        '/api/usage/reset-marker/delete',
        {
          method: 'POST',
          body: JSON.stringify({ id }),
        },
        8000,
      );
      return resp.deleted;
    }
    return invoke<boolean>('delete_quota_reset_marker', { id });
  },
  async openMainWindow(): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke<void>('open_main_window');
  },
  async quitApp(): Promise<void> {
    if (!isTauriRuntime()) return;
    await invoke<void>('quit_app');
  },
  async getUsageRequests(
    limit: number,
    modelFilter?: string,
    search?: string,
    opts?: { day?: string; startTs?: number; endTs?: number; account?: string },
  ): Promise<UsageRequestItem[]> {
    if (!isTauriRuntime()) {
      try {
        const qs = new URLSearchParams();
        qs.set('limit', String(limit));
        if (modelFilter) qs.set('model', modelFilter);
        if (search) qs.set('search', search);
        if (opts?.day) qs.set('day', opts.day);
        if (opts?.startTs !== undefined) qs.set('start_ts', String(opts.startTs));
        if (opts?.endTs !== undefined) qs.set('end_ts', String(opts.endTs));
        if (opts?.account) qs.set('account', opts.account);
        const resp = await gatewayHttpRequest<{ ok: boolean; requests?: UsageRequestItem[] }>(
          `/api/usage/requests?${qs.toString()}`,
          { method: 'GET' },
          8000,
        );
        if (Array.isArray(resp?.requests)) return resp.requests;
      } catch {}
      const all = buildPreviewRequests();
      const q = (search || '').trim().toLowerCase();
      const mf = (modelFilter || '').trim().toLowerCase();
      const acc = (opts?.account || '').trim().toLowerCase();
      return all.filter((r) => {
        if (mf && !r.model.toLowerCase().includes(mf)) return false;
        if (acc && r.account.toLowerCase() !== acc) return false;
        if (opts?.day && r.day !== opts.day) return false;
        if (q && !r.model.toLowerCase().includes(q) && !r.account.toLowerCase().includes(q) && !r.session_id.toLowerCase().includes(q)) return false;
        return true;
      });
    }
    return invoke<UsageRequestItem[]>('get_usage_requests', {
      limit,
      modelFilter: modelFilter || null,
      search: search || null,
      day: opts?.day || null,
      startTs: opts?.startTs ?? null,
      endTs: opts?.endTs ?? null,
      account: opts?.account || null,
    });
  },
async getUpdateStatus(): Promise<UpdateStatus> {
    if (isTauriRuntime()) {
      return invoke<UpdateStatus>('get_update_status');
    }
    try {
      return await gatewayHttpRequest<UpdateStatus>('/api/update/status', { method: 'GET' }, 4000);
    } catch {
      return buildPreviewUpdateStatus();
    }
  },
  async checkForUpdates(manifestUrl?: string): Promise<UpdateStatus> {
    if (isTauriRuntime()) {
      return invoke<UpdateStatus>('check_for_updates', {
        manifestUrl: manifestUrl?.trim() ? manifestUrl.trim() : null,
      });
    }
    try {
      return await gatewayHttpRequest<UpdateStatus>(
        '/api/update/check',
        {
          method: 'POST',
          body: JSON.stringify(manifestUrl?.trim() ? { manifest_url: manifestUrl.trim() } : {}),
        },
        15000,
      );
    } catch {
      return buildPreviewUpdateStatus();
    }
  },
  async installLatestUpdate(): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>('install_latest_update');
    }
    try {
      const resp = await gatewayHttpRequest<{ ok?: boolean; message?: string }>(
        '/api/update/install',
        { method: 'POST' },
        60000,
      );
      return resp?.message || '已开始安装更新';
    } catch {
      return '预览模式：已模拟下载校验并触发原地热更新重启';
    }
  },
  // ==================== Family Group Governance API ====================
  async getFamilyState(): Promise<FamilyLocalState> {
    if (isTauriRuntime()) {
      return invoke<FamilyLocalState>('get_family_state');
    }
    try {
      return await gatewayHttpRequest<FamilyLocalState>('/api/family/state', { method: 'GET' }, 8000);
    } catch {
      return buildPreviewFamilyState();
    }
  },
  async createFamilyGroup(input: {
    mode: string;
    endpoint: string;
    deploy_secret?: string;
    group_name: string;
    manager_name: string;
    manager_email: string;
    policy_mode?: string;
    webhook_url?: string;
  }): Promise<{ ok: boolean; group_id: string; member_id: string; group_name: string; role: string }> {
    if (isTauriRuntime()) {
      return invoke('create_family_group', { input });
    }
    return gatewayHttpRequest(
      '/api/family/groups',
      {
        method: 'POST',
        body: JSON.stringify(input),
      },
      15000,
    );
  },
  async previewFamilyInvite(inviteCode: string): Promise<DecodedInvitePreview> {
    if (isTauriRuntime()) {
      return invoke<DecodedInvitePreview>('preview_family_invite', { inviteCode });
    }
    const resp = await gatewayHttpRequest<{ ok: boolean; preview: DecodedInvitePreview }>(
      '/api/family/invite/preview',
      { method: 'POST', body: JSON.stringify({ invite_code: inviteCode }) },
      8000,
    );
    return resp.preview;
  },
  async joinFamilyGroup(input: {
    invite_code: string;
    bound_email: string;
    display_name?: string;
  }): Promise<{ ok: boolean; group_id: string; member_id: string; group_name: string; role: string }> {
    if (isTauriRuntime()) {
      return invoke('join_family_group', { input });
    }
    return gatewayHttpRequest(
      '/api/family/join',
      {
        method: 'POST',
        body: JSON.stringify(input),
      },
      15000,
    );
  },
  async getCachedFamilyBoard(groupId: string, memberId?: string): Promise<FamilyBoardResponse | null> {
    if (isTauriRuntime()) {
      return invoke<FamilyBoardResponse | null>('get_family_board_cached', {
        groupId,
        memberId: memberId || null,
      });
    }
    try {
      const qs = new URLSearchParams({ group_id: groupId, cached_only: '1' });
      if (memberId) qs.set('member_id', memberId);
      const resp = await gatewayHttpRequest<{ ok: boolean; board: FamilyBoardResponse | null }>(
        `/api/family/board?${qs.toString()}`,
        { method: 'GET' },
        5000,
      );
      return resp.board ?? null;
    } catch {
      return buildPreviewFamilyBoard(groupId);
    }
  },
  async syncFamilyGroup(groupId: string, memberId?: string): Promise<FamilyBoardResponse> {
    if (isTauriRuntime()) {
      return invoke<FamilyBoardResponse>('sync_family_group', {
        groupId,
        memberId: memberId || null,
      });
    }
    try {
      const payload: Record<string, string> = { group_id: groupId };
      if (memberId) payload.member_id = memberId;
      const resp = await gatewayHttpRequest<{ ok: boolean; board: FamilyBoardResponse }>(
        '/api/family/sync',
        { method: 'POST', body: JSON.stringify(payload) },
        15000,
      );
      return resp.board;
    } catch {
      return buildPreviewFamilyBoard(groupId);
    }
  },
  async getFamilyReportPreview(groupId: string, memberId?: string): Promise<Record<string, unknown>> {
    if (isTauriRuntime()) {
      return invoke<Record<string, unknown>>('get_family_report_preview', {
        groupId,
        memberId: memberId || null,
      });
    }
    const qs = new URLSearchParams({ group_id: groupId });
    if (memberId) qs.set('member_id', memberId);
    const resp = await gatewayHttpRequest<{ ok: boolean; payload: Record<string, unknown> }>(
      `/api/family/report-preview?${qs.toString()}`,
      { method: 'GET' },
      8000,
    );
    return resp.payload;
  },
  async createFamilyInvite(params: {
    group_id: string;
    display_name: string;
    expected_email?: string;
    gemini_share_pct: number;
    claude_share_pct: number;
    pending_join?: boolean;
    public_endpoint?: string;
  }): Promise<{ ok: boolean; member_id: string; invite_code: string; expires_at: number }> {
    if (isTauriRuntime()) {
      return invoke('create_family_invite', {
        groupId: params.group_id,
        displayName: params.display_name,
        expectedEmail: params.expected_email || null,
        geminiSharePct: params.gemini_share_pct,
        claudeSharePct: params.claude_share_pct,
        pendingJoin: params.pending_join ?? false,
        publicEndpoint: params.public_endpoint || null,
      });
    }
    return gatewayHttpRequest(
      '/api/family/invites',
      {
        method: 'POST',
        body: JSON.stringify(params),
      },
      15000,
    );
  },
  async updateFamilyRules(
    groupId: string,
    patch: Record<string, unknown>,
  ): Promise<{ ok: boolean }> {
    if (isTauriRuntime()) {
      return invoke('update_family_rules', { groupId, patch });
    }
    return gatewayHttpRequest(
      '/api/family/rules',
      {
        method: 'POST',
        body: JSON.stringify({ group_id: groupId, ...patch }),
      },
      15000,
    );
  },
  async testFamilyWebhook(
    groupId: string,
    webhookUrl?: string,
  ): Promise<{ ok: boolean; sent?: boolean; status?: number; platform?: string; error?: string }> {
    if (isTauriRuntime()) {
      return invoke('test_family_webhook', {
        groupId,
        webhookUrl: webhookUrl?.trim() ? webhookUrl.trim() : null,
      });
    }
    return gatewayHttpRequest(
      '/api/family/webhook/test',
      {
        method: 'POST',
        body: JSON.stringify({ group_id: groupId, webhook_url: webhookUrl || '' }),
      },
      15000,
    );
  },
  async updateFamilyMember(
    groupId: string,
    memberId: string,
    patch: Record<string, unknown>,
  ): Promise<{ ok: boolean }> {
    if (isTauriRuntime()) {
      return invoke('update_family_member', { groupId, memberId, patch });
    }
    return gatewayHttpRequest(
      '/api/family/member/update',
      {
        method: 'POST',
        body: JSON.stringify({ group_id: groupId, member_id: memberId, ...patch }),
      },
      15000,
    );
  },
  async removeFamilyGroupLocal(groupId: string, memberId?: string): Promise<boolean> {
    if (isTauriRuntime()) {
      return invoke<boolean>('remove_family_group_local', {
        groupId,
        memberId: memberId || null,
      });
    }
    const payload: Record<string, string> = { group_id: groupId };
    if (memberId) payload.member_id = memberId;
    await gatewayHttpRequest(
      '/api/family/group/remove',
      {
        method: 'POST',
        body: JSON.stringify(payload),
      },
      8000,
    );
    return true;
  },
  async updateFamilyLocalOptions(opts: {
    local_server_enabled?: boolean;
    watchdog_enabled?: boolean;
    native_hook_enabled?: boolean;
  }): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>('update_family_local_options', {
        localServerEnabled: opts.local_server_enabled ?? null,
        watchdogEnabled: opts.watchdog_enabled ?? null,
        nativeHookEnabled: opts.native_hook_enabled ?? null,
      });
    }
    const resp = await gatewayHttpRequest<{ ok: boolean; message?: string }>(
      '/api/family/local-options',
      { method: 'POST', body: JSON.stringify(opts) },
      12000,
    );
    return resp.message || '本地守护配置已更新';
  },
  async deployFamilyCloudflareWorker(opts?: {
    worker_name?: string;
    db_name?: string;
  }): Promise<{
    worker_url: string;
    deploy_secret: string;
    db_id: string;
    worker_name: string;
    db_name: string;
    reused_db: boolean;
    message: string;
  }> {
    if (isTauriRuntime()) {
      return invoke('deploy_family_cloudflare_worker', {
        workerName: opts?.worker_name ?? null,
        dbName: opts?.db_name ?? null,
      });
    }
    return gatewayHttpRequest(
      '/api/family/cloudflare/deploy',
      { method: 'POST', body: JSON.stringify(opts || {}) },
      180000,
    );
  },
};
