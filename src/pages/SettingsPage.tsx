import { useEffect, useState } from 'react';
import {
  AlertCircle,
  ArrowUpCircle,
  BookOpen,
  Braces,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Cloud,
  Copy,
  Database,
  Download,
  Eye,
  EyeOff,
  Globe,
  HardDrive,
  KeyRound,
  Languages,
  Laptop,
  Link2,
  Loader2,
  RefreshCw,
  RotateCcw,
  Save,
  Server,
  Settings,
  ShieldCheck,
  Sparkles,
  Timer,
} from 'lucide-react';
import { api } from '../api';
import { useI18n } from '../i18n';
import { AccountJsonModal } from '../components/AccountJsonModal';
import { TierBadge } from '../components/TierBadge';
import type {
  AppSettings,
  DashboardSnapshot,
  LocalSyncInfo,
  PasteImportReport,
  PeerSyncSettings,
  UpdateSettings,
  UpdateStatus,
  WeeklyWarmupSettings,
} from '../types';

const DEFAULT_UPDATE_SETTINGS: UpdateSettings = {
  auto_check: true,
  silent_auto_install: false,
  manifest_url: '',
  auth_token: null,
  last_checked_at: null,
};

const DEFAULT_WEEKLY_WARMUP: WeeklyWarmupSettings = {
  enabled: false,
  min_interval_mins: 8,
  max_interval_mins: 25,
  paid_only: true,
  last_triggered_at: null,
  last_summary: null,
};

const DEFAULT_PEER_SYNC: PeerSyncSettings = {
  sync_mode: 'direct',
  device_id: '',
  cloud_relay_url: '',
  cloud_sync_code: '',
  accept_incoming: false,
  listen_port: 3429,
  local_sync_code: '',
  peer_addr: '',
  peer_sync_code: '',
  sync_accounts: true,
  sync_usage: true,
  auto_sync_enabled: false,
  auto_sync_interval_mins: 15,
  last_usage_sync_ts: 0,
  last_sync_at: null,
  last_sync_summary: null,
};

interface SettingsPageProps {
  snapshot: DashboardSnapshot;
  busyAction: string | null;
  onMigrateLegacy: () => void;
  onOAuthLogin: () => void;
  onCompleteOAuthCallback: (callbackUrl: string) => Promise<void>;
  onImportHistoryDb: (dbPath: string) => Promise<void>;
  onAccountsImported: (summary: string) => Promise<void> | void;
  onUpdateSettings: (next: AppSettings) => Promise<void> | void;
  onRunPeerSync: (forceFullUsage?: boolean) => Promise<void> | void;
  onTriggerWeeklyWarmup: () => Promise<void> | void;
  onSyncSsh: () => void;
  onOpenGuide: () => void;
  updateStatus?: UpdateStatus | null;
  checkingUpdate?: boolean;
  onCheckUpdates?: (manifestUrl?: string) => Promise<void> | void;
  onOpenUpdateModal?: () => void;
}

export function SettingsPage({
  snapshot,
  busyAction,
  onMigrateLegacy,
  onOAuthLogin,
  onCompleteOAuthCallback,
  onImportHistoryDb,
  onAccountsImported,
  onUpdateSettings,
  onRunPeerSync,
  onTriggerWeeklyWarmup,
  onSyncSsh,
  onOpenGuide,
  updateStatus,
  checkingUpdate = false,
  onCheckUpdates,
  onOpenUpdateModal,
}: SettingsPageProps) {
  const [pasteText, setPasteText] = useState('');
  const [verifyingPaste, setVerifyingPaste] = useState(false);
  const [pasteReport, setPasteReport] = useState<PasteImportReport | null>(null);
  const [pasteErr, setPasteErr] = useState<string | null>(null);
  const [callbackUrl, setCallbackUrl] = useState('');
  const [copiedLink, setCopiedLink] = useState(false);
  const [showExportJson, setShowExportJson] = useState(false);
  const [historyDbPath, setHistoryDbPath] = useState('');
  const [draft, setDraft] = useState<AppSettings>({
    ...snapshot.settings,
    peer_sync: { ...DEFAULT_PEER_SYNC, ...(snapshot.settings.peer_sync || {}) },
    weekly_warmup: { ...DEFAULT_WEEKLY_WARMUP, ...(snapshot.settings.weekly_warmup || {}) },
    update: { ...DEFAULT_UPDATE_SETTINGS, ...(snapshot.settings.update || {}) },
  });
  const [localSyncInfo, setLocalSyncInfo] = useState<LocalSyncInfo | null>(null);
  const [selectedLocalIp, setSelectedLocalIp] = useState('');
  const [pairingPaste, setPairingPaste] = useState('');
  const [copiedSyncCode, setCopiedSyncCode] = useState(false);
  const [copiedPairUri, setCopiedPairUri] = useState(false);
  const [showAdvancedSsh, setShowAdvancedSsh] = useState(false);
  const [showOAuthSecret, setShowOAuthSecret] = useState(false);

  useEffect(() => {
    api
      .getLocalSyncInfo()
      .then((info) => {
        setLocalSyncInfo(info);
        setSelectedLocalIp((prev) => prev || info.addresses[0] || '');
        setDraft((cur) => ({
          ...cur,
          peer_sync: {
            ...DEFAULT_PEER_SYNC,
            ...(cur.peer_sync || {}),
            local_sync_code: info.sync_code,
            listen_port: info.listen_port,
          },
        }));
      })
      .catch(() => {});
  }, []);

  const peerSync = draft.peer_sync || DEFAULT_PEER_SYNC;
  const weeklyWarmup = draft.weekly_warmup || DEFAULT_WEEKLY_WARMUP;
  const updateCfg = draft.update || DEFAULT_UPDATE_SETTINGS;
  const updateUpdateCfg = (patch: Partial<UpdateSettings>) => {
    setDraft((cur) => ({
      ...cur,
      update: { ...DEFAULT_UPDATE_SETTINGS, ...(cur.update || {}), ...patch },
    }));
  };

  useEffect(() => {
    if (snapshot.settings.update) {
      setDraft((cur) => ({
        ...cur,
        update: {
          ...DEFAULT_UPDATE_SETTINGS,
          ...(cur.update || {}),
          silent_auto_install: snapshot.settings.update!.silent_auto_install,
          auto_check: snapshot.settings.update!.auto_check,
        },
      }));
    }
  }, [snapshot.settings.update?.silent_auto_install, snapshot.settings.update?.auto_check]);
  const warmupRuntime = snapshot.weekly_warmup_runtime;
  const updateWeeklyWarmup = (patch: Partial<WeeklyWarmupSettings>) => {
    setDraft((cur) => ({
      ...cur,
      weekly_warmup: {
        ...DEFAULT_WEEKLY_WARMUP,
        ...(cur.weekly_warmup || {}),
        ...patch,
      },
    }));
  };
  const nextWarmupLabel = (() => {
    if (!weeklyWarmup.enabled) return '未开启自动随机错峰';
    if (!warmupRuntime?.next_trigger_at || !warmupRuntime?.next_target_email) {
      return warmupRuntime && warmupRuntime.pending_count === 0
        ? '全部周额度均已启动倒计时，无需激活'
        : '正在随机抽签排期（约 30 秒内生成下次计划）';
    }
    const mins = Math.max(1, Math.round((warmupRuntime.next_trigger_at - Date.now() / 1000) / 60));
    return `下次随机激活：约 ${mins} 分钟后 · ${warmupRuntime.next_target_email}`;
  })();
  const updatePeerSync = (patch: Partial<PeerSyncSettings>) => {
    setDraft((cur) => ({
      ...cur,
      peer_sync: { ...DEFAULT_PEER_SYNC, ...(cur.peer_sync || {}), ...patch },
    }));
  };

  const activePairUri = localSyncInfo
    ? `gravityhub://pair?addr=${selectedLocalIp || localSyncInfo.addresses[0] || '127.0.0.1'}:${localSyncInfo.listen_port}&code=${localSyncInfo.sync_code}`
    : '';

  const handleApplyPairingUri = (raw: string) => {
    setPairingPaste(raw);
    const trimmed = raw.trim();
    if (!trimmed) return;
    try {
      const qIdx = trimmed.indexOf('?');
      if (qIdx >= 0) {
        const params = new URLSearchParams(trimmed.slice(qIdx + 1));
        const addr = params.get('addr')?.trim();
        const relay = params.get('relay')?.trim();
        const code = params.get('code')?.trim();
        if (relay || trimmed.startsWith('gravityhub://cloud')) {
          updatePeerSync({
            sync_mode: 'cloud',
            ...(relay ? { cloud_relay_url: relay } : {}),
            ...(code ? { cloud_sync_code: code } : {}),
          });
          setPairingPaste('');
        } else if (addr || code) {
          updatePeerSync({
            sync_mode: 'direct',
            ...(addr ? { peer_addr: addr } : {}),
            ...(code ? { peer_sync_code: code } : {}),
          });
          setPairingPaste('');
        }
      }
    } catch {}
  };

  const handleRegenerateSyncCode = async () => {
    try {
      const info = await api.regenerateSyncCode();
      setLocalSyncInfo(info);
      updatePeerSync({ local_sync_code: info.sync_code });
      await onAccountsImported('已重置本机同步码，旧同步码已作废');
    } catch {}
  };

  const handleSaveAndPeerSync = async (forceFull = false) => {
    await onUpdateSettings(draft);
    await onRunPeerSync(forceFull);
  };

  const handleCopyAuthLink = async () => {
    try {
      const { auth_url } = await api.getOAuthLoginLink();
      await navigator.clipboard.writeText(auth_url);
      setCopiedLink(true);
      window.setTimeout(() => setCopiedLink(false), 2500);
    } catch {}
  };

  const handleCompleteCallback = async () => {
    if (!callbackUrl.trim()) return;
    await onCompleteOAuthCallback(callbackUrl.trim());
    setCallbackUrl('');
  };

  const handleSmartPasteImport = async () => {
    const raw = pasteText.trim();
    if (!raw) return;
    setVerifyingPaste(true);
    setPasteErr(null);
    setPasteReport(null);
    try {
      const res = await api.importPastedAccounts(raw);
      setPasteReport(res);
      if (res.added + res.updated > 0) {
        if (res.failed === 0) setPasteText('');
        await onAccountsImported(res.summary);
      }
    } catch (err) {
      setPasteErr(String(err));
    } finally {
      setVerifyingPaste(false);
    }
  };

  const handleSyncSsh = async () => {
    await onUpdateSettings(draft);
    onSyncSsh();
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* 0. Built-in User Guide & Risk Notice Quick Banner */}
      <section
        className="card"
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 16,
          flexWrap: 'wrap',
          padding: '14px 18px',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 12, minWidth: 0 }}>
          <div
            style={{
              width: 34,
              height: 34,
              borderRadius: 9,
              background: 'var(--accent-soft)',
              border: '1px solid var(--accent-border)',
              color: 'var(--accent-primary)',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            <BookOpen size={16} />
          </div>
          <div style={{ minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <span style={{ fontSize: 13.5, fontWeight: 600, color: 'var(--text-primary)' }}>
                软件使用指南与安全架构说明
              </span>
              <span className="badge badge-info" style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                <ShieldCheck size={11} />
                <span>Local-First 合规须知</span>
              </span>
            </div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginTop: 3, lineHeight: 1.5 }}>
              包含快速上手步骤、Zero-Proxy &amp; Local-First 安全架构原则、多开窗口与只读用量统计说明，建议首次使用前仔细阅读。
            </div>
          </div>
        </div>
        <button type="button" className="btn btn-primary" onClick={onOpenGuide}>
          <BookOpen size={13} />
          <span>打开使用指南</span>
        </button>
      </section>

      {/* 1. Account Import & Manual Add */}
      <div className="grid-2">
        <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div className="section-title">
            <Download size={15} color="var(--accent-primary)" />
            <span>从本机导入已有账号</span>
          </div>
          <p style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
            自动发现本机已登录的 Antigravity 账号以及旧工具中的账号记录，加密保存至本地独立账号库。导入后将自动完成配额查询与状态体检。
          </p>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busyAction !== null}
              onClick={onMigrateLegacy}
            >
              <Download size={13} />
              <span>{busyAction === 'migrate' ? '导入中...' : '一键导入本机账号'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={onOAuthLogin}
            >
              <Globe size={13} />
              <span>{busyAction === 'oauth' ? '授权中...' : 'Google 浏览器登录'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={handleCopyAuthLink}
              title="复制 Google 登录链接，粘贴到独立或指纹浏览器中完成登录"
            >
              {copiedLink ? <Check size={13} color="var(--status-ok)" /> : <Copy size={13} />}
              <span>{copiedLink ? '已复制登录链接' : '复制登录链接'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={snapshot.accounts.length === 0}
              onClick={() => setShowExportJson(true)}
              title="查看、复制或下载全部/可用账号 JSON 备份"
            >
              <Braces size={13} />
              <span>查看 / 导出 JSON</span>
            </button>
          </div>
          <div style={{ display: 'flex', gap: 8 }}>
            <input
              className="input"
              style={{ flex: 1 }}
              placeholder="在其他浏览器登录跳转后，粘贴 http://localhost:51121/oauth-callback?code=... 完整链接"
              value={callbackUrl}
              onChange={(e) => setCallbackUrl(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-primary"
              disabled={!callbackUrl.trim() || busyAction !== null}
              onClick={handleCompleteCallback}
            >
              <Link2 size={13} />
              <span>完成登录</span>
            </button>
          </div>
        </section>

        <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div className="section-title">
            <ClipboardPaste size={15} color="var(--accent-indigo)" />
            <span>粘贴导入账号（自动识别格式 · 真实核验）</span>
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
            支持单条或批量多行粘贴：<code>localhost 回调链接</code>、裸 <code>1//...</code> Refresh Token（自动反查邮箱）、<code>email----1//...</code>（支持 <code>| , :</code>）或 JSON 对象/数组。
          </div>
          <textarea
            className="textarea"
            rows={4}
            placeholder={'粘贴回调链接、1// Refresh Token、email----1//token 或 JSON...'}
            value={pasteText}
            onChange={(e) => setPasteText(e.target.value)}
          />
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
              自动向 Google OAuth 核验并实时拉取 Ultra / Pro / Free 档位
            </span>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!pasteText.trim() || verifyingPaste || busyAction !== null}
              onClick={handleSmartPasteImport}
            >
              {verifyingPaste ? <Loader2 size={13} /> : <CheckCircle2 size={13} />}
              <span>{verifyingPaste ? '核验中...' : '验证并加入'}</span>
            </button>
          </div>
          {pasteErr && (
            <div className="badge badge-danger" style={{ borderRadius: 8, padding: '6px 10px', whiteSpace: 'normal' }}>
              <AlertCircle size={13} />
              <span>{pasteErr}</span>
            </div>
          )}
          {pasteReport && (
            <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 6, padding: '8px 10px' }}>
              <div style={{ fontWeight: 600, fontSize: 12 }}>{pasteReport.summary}</div>
              {pasteReport.items.map((it, idx) => (
                <div
                  key={`${it.email}-${idx}`}
                  style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: 8, fontSize: 11.5 }}
                >
                  <div style={{ minWidth: 0 }}>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                      <strong>{it.email}</strong>
                      {it.plan_tier && <TierBadge tier={it.plan_tier} />}
                    </div>
                    <div style={{ color: it.status === 'failed' ? 'var(--status-danger)' : 'var(--text-secondary)' }}>
                      {it.message}
                    </div>
                  </div>
                  <span
                    className={`badge ${
                      it.status === 'failed' ? 'badge-danger' : it.status === 'updated' ? 'badge-info' : 'badge-ok'
                    }`}
                  >
                    {it.status === 'added' ? '已新增' : it.status === 'updated' ? '已更新' : '失败'}
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>

      {/* 2. General Settings */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <Settings size={15} color="var(--accent-primary)" />
            <span>常规设置</span>
          </div>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onUpdateSettings(draft)}
          >
            <Save size={13} />
            <span>保存更改</span>
          </button>
        </div>

        <div className="grid-2">
          <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <SettingsLocaleRow />
            <label style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <span>开机自动静默启动（无窗常驻系统托盘）</span>
              <button
                type="button"
                className={`toggle-switch ${draft.launch_on_startup ? 'on' : ''}`}
                onClick={() =>
                  setDraft({ ...draft, launch_on_startup: !draft.launch_on_startup })
                }
              />
            </label>

            <label style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <span>关闭窗口时最小化到系统托盘</span>
              <button
                type="button"
                className={`toggle-switch ${draft.minimize_to_tray ? 'on' : ''}`}
                onClick={() =>
                  setDraft({ ...draft, minimize_to_tray: !draft.minimize_to_tray })
                }
              />
            </label>

            <label style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <span>同一窗口切号冷却间隔（秒）</span>
              <input
                className="input"
                type="number"
                style={{ width: 110 }}
                value={draft.failover.cooldown_secs}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    failover: { ...draft.failover, cooldown_secs: Number(e.target.value) || 300 },
                  })
                }
              />
            </label>

            <label
              style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}
              title="缓存配额连续命中阈值达到该次数后，才会向 Google 发起切前实时二次核验"
            >
              <span>自动切号连续确认次数</span>
              <input
                className="input"
                type="number"
                min={1}
                max={10}
                style={{ width: 110 }}
                value={draft.failover.confirm_consecutive_hits ?? 2}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    failover: {
                      ...draft.failover,
                      confirm_consecutive_hits: Math.max(1, Math.min(10, Number(e.target.value) || 2)),
                    },
                  })
                }
              />
            </label>

            <label
              style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}
              title="开启后允许官方主账号窗口在空闲且通过多方实时核验时自动切号；关闭时仅多开副窗自动切号"
            >
              <span>允许主窗后台自动切号</span>
              <button
                type="button"
                className={`toggle-switch ${draft.failover.allow_primary_auto_failover ? 'on' : ''}`}
                onClick={() =>
                  setDraft({
                    ...draft,
                    failover: {
                      ...draft.failover,
                      allow_primary_auto_failover: !draft.failover.allow_primary_auto_failover,
                    },
                  })
                }
              />
            </label>

            <label style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <span>本地服务端口</span>
              <input
                className="input"
                type="number"
                style={{ width: 110 }}
                value={draft.bridge_port}
                onChange={(e) =>
                  setDraft({ ...draft, bridge_port: Number(e.target.value) || 3428 })
                }
              />
            </label>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div>
              <div
                style={{
                  fontSize: 12,
                  color: 'var(--text-secondary)',
                  marginBottom: 4,
                  display: 'flex',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <HardDrive size={13} />
                <span>Antigravity 客户端路径（留空则自动识别）</span>
              </div>
              <input
                className="input"
                style={{ width: '100%' }}
                placeholder={snapshot.antigravity_detected || '自动识别本机 Antigravity 安装位置'}
                value={draft.antigravity_path_override || ''}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    antigravity_path_override: e.target.value.trim() || null,
                  })
                }
              />
            </div>

            <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
              当前已识别：{snapshot.antigravity_detected || '未检测到安装路径'}
            </div>

            <div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
                模型定价同步源 URL（可选，留空自动使用内置官方单价表）
              </div>
              <input
                className="input"
                style={{ width: '100%' }}
                placeholder="https://.../model-prices.json（每日自动后台热更新）"
                value={draft.pricing_feed_url || ''}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    pricing_feed_url: e.target.value.trim() || null,
                  })
                }
              />
            </div>
          </div>
        </div>
      </section>

      {/* 2.2 Optional Google OAuth Client Configuration */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <KeyRound size={15} color="var(--accent-primary)" />
            <span>Google OAuth 客户端（高级 / 可选）</span>
            <span className="section-subtitle">
              留空时自动从本机官方 Antigravity 客户端发现
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            {(draft.oauth_client_id || draft.oauth_client_secret) && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={busyAction !== null}
                onClick={() =>
                  setDraft({
                    ...draft,
                    oauth_client_id: null,
                    oauth_client_secret: null,
                  })
                }
                title="清空自定义 OAuth 凭据并恢复自动发现"
              >
                <RotateCcw size={12} />
                <span>恢复自动发现</span>
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busyAction !== null}
              onClick={() => onUpdateSettings(draft)}
            >
              <Save size={12} />
              <span>保存 OAuth 配置</span>
            </button>
          </div>
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
          默认无需配置：系统会自动以只读方式从本机已安装的官方 Antigravity 客户端中发现桌面 OAuth 客户端凭据。若本机未安装官方客户端，或希望使用自定义 Google Cloud Desktop OAuth Client ID 与 Secret，可在此填入并保存。
        </div>

        <div className="grid-2">
          <div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
              OAuth Client ID（可选）
            </div>
            <input
              className="input"
              style={{ width: '100%', fontFamily: 'monospace' }}
              placeholder="留空自动发现（Desktop OAuth Client ID）"
              value={draft.oauth_client_id || ''}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  oauth_client_id: e.target.value.trim() || null,
                })
              }
            />
          </div>

          <div>
            <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
              OAuth Client Secret（可选）
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <input
                className="input"
                style={{ flex: 1, fontFamily: 'monospace' }}
                type={showOAuthSecret ? 'text' : 'password'}
                placeholder="留空自动发现（Desktop OAuth Client Secret）"
                value={draft.oauth_client_secret || ''}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    oauth_client_secret: e.target.value.trim() || null,
                  })
                }
              />
              <button
                type="button"
                className="btn btn-sm"
                aria-label={showOAuthSecret ? '隐藏 Client Secret' : '显示 Client Secret'}
                title={showOAuthSecret ? '隐藏' : '显示'}
                onClick={() => setShowOAuthSecret((v) => !v)}
                style={{ flexShrink: 0 }}
              >
                {showOAuthSecret ? <EyeOff size={14} /> : <Eye size={14} />}
              </button>
            </div>
          </div>
        </div>
      </section>

      {/* 2.5 Software Update & Silent Auto-Install */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <ArrowUpCircle size={15} color="var(--accent-primary)" />
            <span>软件更新与静默自动安装</span>
            <span className="section-subtitle">
              当前版本 v{snapshot.app_version || updateStatus?.current_version || '0.2.0'}
              {updateStatus?.has_update && updateStatus?.latest_version
                ? ` · 发现新版本 v${updateStatus.latest_version}`
                : ' · 支持 SHA-256 校验与原地原子热更新'}
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            {onOpenUpdateModal && (
              <button type="button" className="btn btn-sm" onClick={onOpenUpdateModal}>
                <Sparkles size={12} />
                <span>查看更新说明</span>
              </button>
            )}
            {onCheckUpdates && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={checkingUpdate || busyAction !== null}
                onClick={() => onCheckUpdates(updateCfg.manifest_url)}
              >
                <RefreshCw size={12} className={checkingUpdate ? 'spin' : ''} />
                <span>{checkingUpdate ? '检查中...' : '立即检查更新'}</span>
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busyAction !== null}
              onClick={() => onUpdateSettings(draft)}
            >
              <Save size={12} />
              <span>保存更新设置</span>
            </button>
          </div>
        </div>

        <div className="grid-2">
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 12,
                padding: '10px 12px',
                borderRadius: 10,
                background: 'var(--bg-surface-muted)',
                border: '1px solid var(--border-subtle)',
              }}
            >
              <div style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
                <span style={{ fontWeight: 600, fontSize: 12.5 }}>后台自动检查更新</span>
                <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                  启动后及每 2 小时自动巡检，发现新版本自动高亮右上角更新按钮
                </span>
              </div>
              <button
                type="button"
                className={`toggle-switch ${updateCfg.auto_check ? 'on' : ''}`}
                aria-label="后台自动检查更新"
                onClick={() => updateUpdateCfg({ auto_check: !updateCfg.auto_check })}
              />
            </div>

            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 12,
                padding: '10px 12px',
                borderRadius: 10,
                background: 'var(--bg-surface-muted)',
                border: '1px solid var(--border-subtle)',
              }}
            >
              <div style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
                <span style={{ fontWeight: 600, fontSize: 12.5 }}>静默自动安装更新</span>
                <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                  检测到新版后自动静默下载校验并原地原子热替换重启（不弹窗、不中断 Antigravity 主副窗）
                </span>
              </div>
              <button
                type="button"
                className={`toggle-switch ${updateCfg.silent_auto_install ? 'on' : ''}`}
                aria-label="静默自动安装更新"
                onClick={() =>
                  updateUpdateCfg({
                    silent_auto_install: !updateCfg.silent_auto_install,
                    auto_check: !updateCfg.silent_auto_install ? true : updateCfg.auto_check,
                  })
                }
              />
            </div>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
                更新清单地址（latest.json URL）
              </div>
              <input
                className="input"
                style={{ width: '100%' }}
                placeholder="https://github.com/gravityhub-app/gravityhub/releases/latest/download/latest.json"
                value={updateCfg.manifest_url || ''}
                onChange={(e) => updateUpdateCfg({ manifest_url: e.target.value })}
              />
            </div>
            <div>
              <div style={{ fontSize: 12, color: 'var(--text-secondary)', marginBottom: 4 }}>
                更新源访问令牌（可选，公开源留空即可）
              </div>
              <input
                className="input"
                style={{ width: '100%' }}
                type="password"
                placeholder="留空表示免鉴权直连"
                value={updateCfg.auth_token || ''}
                onChange={(e) => updateUpdateCfg({ auth_token: e.target.value.trim() || null })}
              />
            </div>
          </div>
        </div>
      </section>

      {/* 3. Cross-Device Encrypted Pairing Sync (Cloudflare E2EE Relay OR Direct LAN/Tailscale/Tunnel) */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <Laptop size={15} color="var(--accent-indigo)" />
            <span>多设备加密同步（账号 + 用量 + 请求记录双向合并）</span>
            <span className="section-subtitle">
              端到端 AES-256-GCM 加密，普通用户仅凭同步码即可跨设备同步，无需配置服务器
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <div className="view-switch" role="group" aria-label="同步模式切换">
              <button
                type="button"
                className={`view-switch-btn ${(peerSync.sync_mode || 'direct') === 'cloud' ? 'active' : ''}`}
                onClick={() => updatePeerSync({ sync_mode: 'cloud' })}
                title="通过 Cloudflare 零知识加密中继，任意公网且无需两台电脑同时在线"
              >
                <Cloud size={12} />
                <span>Cloudflare 云端中继</span>
              </button>
              <button
                type="button"
                className={`view-switch-btn ${(peerSync.sync_mode || 'direct') !== 'cloud' ? 'active' : ''}`}
                onClick={() => updatePeerSync({ sync_mode: 'direct' })}
                title="局域网 / Tailscale / Cloudflare Tunnel 点对点直连"
              >
                <Laptop size={12} />
                <span>局域网 / 直连</span>
              </button>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              disabled={
                busyAction !== null ||
                ((peerSync.sync_mode || 'direct') === 'cloud'
                  ? !(peerSync.cloud_relay_url || '').trim() || !(peerSync.cloud_sync_code || peerSync.local_sync_code).trim()
                  : !peerSync.peer_addr.trim() || !peerSync.peer_sync_code.trim())
              }
              onClick={() => handleSaveAndPeerSync(true)}
              title="重新全量合并双端历史用量与请求记录（幂等去重，不会重复计费）"
            >
              <Database size={12} />
              <span>全量合并历史</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={
                busyAction !== null ||
                ((peerSync.sync_mode || 'direct') === 'cloud'
                  ? !(peerSync.cloud_relay_url || '').trim() || !(peerSync.cloud_sync_code || peerSync.local_sync_code).trim()
                  : !peerSync.peer_addr.trim() || !peerSync.peer_sync_code.trim())
              }
              onClick={() => handleSaveAndPeerSync(false)}
            >
              <RefreshCw size={13} />
              <span>{busyAction === 'peer-sync' ? '同步中...' : '保存并立即同步'}</span>
            </button>
          </div>
        </div>

        {(peerSync.sync_mode || 'direct') === 'cloud' ? (
          <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 8 }}>
              <span style={{ fontWeight: 600, fontSize: 12.5, display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <Cloud size={14} color="var(--accent-primary)" />
                <span>Cloudflare 零知识云端加密中继（有网即同步，支持离线异步）</span>
              </span>
              <button
                type="button"
                className="btn btn-sm"
                disabled={!(peerSync.cloud_relay_url || '').trim() || !(peerSync.cloud_sync_code || peerSync.local_sync_code).trim()}
                onClick={async () => {
                  const code = (peerSync.cloud_sync_code || peerSync.local_sync_code).trim();
                  const uri = `gravityhub://cloud?relay=${encodeURIComponent((peerSync.cloud_relay_url || '').trim())}&code=${encodeURIComponent(code)}`;
                  await navigator.clipboard.writeText(uri);
                  setCopiedPairUri(true);
                  window.setTimeout(() => setCopiedPairUri(false), 2200);
                }}
              >
                {copiedPairUri ? <Check size={12} color="var(--status-ok)" /> : <Link2 size={12} />}
                <span>{copiedPairUri ? '已复制云端配对串' : '复制云端一键配对串'}</span>
              </button>
            </div>

            <input
              className="input"
              style={{ width: '100%' }}
              placeholder="粘贴另一台设备的 gravityhub://cloud?relay=...&code=... 一键完成配置"
              value={pairingPaste}
              onChange={(e) => handleApplyPairingUri(e.target.value)}
            />

            <div className="grid-2">
              <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>云端加密同步码（多台设备填同一串码即可自动互通）</span>
                <div style={{ display: 'flex', gap: 6 }}>
                  <input
                    className="input"
                    style={{ flex: 1, fontFamily: 'monospace', fontWeight: 700 }}
                    placeholder="如 GHUB-XXXX-XXXX-XXXX"
                    value={peerSync.cloud_sync_code || peerSync.local_sync_code || ''}
                    onChange={(e) => updatePeerSync({ cloud_sync_code: e.target.value })}
                  />
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={async () => {
                      const code = peerSync.cloud_sync_code || peerSync.local_sync_code;
                      if (!code) return;
                      await navigator.clipboard.writeText(code);
                      setCopiedSyncCode(true);
                      window.setTimeout(() => setCopiedSyncCode(false), 2000);
                    }}
                  >
                    {copiedSyncCode ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
                    <span>{copiedSyncCode ? '已复制' : '复制'}</span>
                  </button>
                </div>
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>中继 Worker 地址（开发者预置或自建 Cloudflare Worker）</span>
                <input
                  className="input"
                  placeholder="https://gravityhub-relay.<your-subdomain>.workers.dev"
                  value={peerSync.cloud_relay_url || ''}
                  onChange={(e) => updatePeerSync({ cloud_relay_url: e.target.value })}
                />
              </div>
            </div>

            <div style={{ fontSize: 11, color: 'var(--text-muted)', lineHeight: 1.5 }}>
              终端用户无需登录 Cloudflare：所有账号与请求记录在本机先 Gzip 压缩、再由同步码派生的 AES-256-GCM 密钥加密成密文上传，中继仅存储密文且无法解密；设备离线后另一端联网可随时异步拉取合并。
            </div>
          </div>
        ) : (
        <div className="grid-2">
          {/* Left: This Device (Receiver Pairing Code) */}
          <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
              <span style={{ fontWeight: 600, fontSize: 12.5, display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <ShieldCheck size={14} color="var(--status-ok)" />
                <span>本机同步码（供另一台设备配对）</span>
              </span>
              <label style={{ display: 'inline-flex', alignItems: 'center', gap: 8, cursor: 'pointer', fontSize: 12 }}>
                <span style={{ color: 'var(--text-secondary)' }}>允许接收同步</span>
                <button
                  type="button"
                  className={`toggle-switch ${peerSync.accept_incoming ? 'on' : ''}`}
                  onClick={() => {
                    const nextVal = !peerSync.accept_incoming;
                    const nextSettings: AppSettings = {
                      ...draft,
                      peer_sync: { ...peerSync, accept_incoming: nextVal },
                    };
                    setDraft(nextSettings);
                    onUpdateSettings(nextSettings);
                  }}
                />
              </label>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <input
                className="input"
                readOnly
                style={{ flex: 1, fontFamily: 'monospace', fontWeight: 700, letterSpacing: '0.04em' }}
                value={localSyncInfo?.sync_code || peerSync.local_sync_code || '正在生成...'}
              />
              <button
                type="button"
                className="btn btn-sm"
                onClick={async () => {
                  const code = localSyncInfo?.sync_code || peerSync.local_sync_code;
                  if (!code) return;
                  await navigator.clipboard.writeText(code);
                  setCopiedSyncCode(true);
                  window.setTimeout(() => setCopiedSyncCode(false), 2000);
                }}
              >
                {copiedSyncCode ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
                <span>{copiedSyncCode ? '已复制' : '复制码'}</span>
              </button>
              <button
                type="button"
                className="btn btn-sm"
                title="随机生成新同步码，旧同步码立即失效"
                onClick={handleRegenerateSyncCode}
              >
                <RotateCcw size={12} />
                <span>重置</span>
              </button>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <select
                className="select"
                style={{ width: 155, fontSize: 11.5 }}
                value={selectedLocalIp}
                onChange={(e) => setSelectedLocalIp(e.target.value)}
                title="选择要编码进配对链接的本机局域网 / Tailscale 地址"
              >
                {(localSyncInfo?.addresses || []).length === 0 ? (
                  <option value="127.0.0.1">127.0.0.1</option>
                ) : (
                  (localSyncInfo?.addresses || []).map((ip) => (
                    <option key={ip} value={ip}>
                      {ip}
                    </option>
                  ))
                )}
              </select>
              <button
                type="button"
                className="btn btn-sm"
                style={{ flex: 1 }}
                disabled={!activePairUri}
                onClick={async () => {
                  await navigator.clipboard.writeText(activePairUri);
                  setCopiedPairUri(true);
                  window.setTimeout(() => setCopiedPairUri(false), 2200);
                }}
              >
                {copiedPairUri ? <Check size={12} color="var(--status-ok)" /> : <Link2 size={12} />}
                <span>{copiedPairUri ? '已复制配对连接串' : '复制一键配对连接串'}</span>
              </button>
            </div>

            <div style={{ fontSize: 11, color: 'var(--text-muted)', lineHeight: 1.5 }}>
              同步服务独立监听端口 <code>{peerSync.listen_port || 3429}</code>，私网 IP 自动绕过代理直连，也支持填 Cloudflare Tunnel 公网域名（<code>https://...</code>）。
            </div>
          </div>

          {/* Right: Connect to Peer Device */}
          <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ fontWeight: 600, fontSize: 12.5 }}>连接另一台设备</div>

            <input
              className="input"
              style={{ width: '100%' }}
              placeholder="直接粘贴对端的 gravityhub://pair?... 配对链接（自动填充下方地址与同步码）"
              value={pairingPaste}
              onChange={(e) => handleApplyPairingUri(e.target.value)}
            />

            <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
              <input
                className="input"
                placeholder="对端地址（IP:3429 或 https://隧道域名）"
                value={peerSync.peer_addr}
                onChange={(e) => updatePeerSync({ peer_addr: e.target.value })}
              />
              <input
                className="input"
                style={{ fontFamily: 'monospace' }}
                placeholder="对端同步码（GHUB-...）"
                value={peerSync.peer_sync_code}
                onChange={(e) => updatePeerSync({ peer_sync_code: e.target.value })}
              />
            </div>
          </div>
        </div>
        )}

        {/* Shared Sync Options & Interval Selector */}
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 12,
            fontSize: 12,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 14, flexWrap: 'wrap' }}>
            <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={peerSync.sync_accounts}
                onChange={(e) => updatePeerSync({ sync_accounts: e.target.checked })}
              />
              <span>同步健康账号</span>
            </label>
            <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={peerSync.sync_usage}
                onChange={(e) => updatePeerSync({ sync_usage: e.target.checked })}
              />
              <span>同步用量与请求记录</span>
            </label>
            <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={peerSync.auto_sync_enabled}
                onChange={(e) => updatePeerSync({ auto_sync_enabled: e.target.checked })}
              />
              <span>后台自动增量同步</span>
            </label>
            <select
              className="select"
              style={{ height: 26, fontSize: 11.5, padding: '0 8px' }}
              value={peerSync.auto_sync_interval_mins || 15}
              onChange={(e) => updatePeerSync({ auto_sync_interval_mins: Number(e.target.value) || 15 })}
              title="后台自动双向同步频率（Cloudflare 免费 KV 限 1,000 次写入/天，云端推荐 15 分钟）"
            >
              <option value={1}>每 1 分钟（极速 · 高频耗 KV）</option>
              <option value={3}>每 3 分钟（内网直连推荐）</option>
              <option value={5}>每 5 分钟</option>
              <option value={15}>每 15 分钟（云端省额度推荐）</option>
              <option value={30}>每 30 分钟（超省额度）</option>
            </select>
          </div>
          {(peerSync.sync_mode || 'direct') === 'cloud' && (peerSync.auto_sync_interval_mins || 15) < 10 && (
            <div style={{ fontSize: 11, color: 'var(--status-warn)' }}>
              提示：Cloudflare KV 免费版每天限 1,000 次写入，高频写入会快速耗尽当日额度，云端模式建议调整为 15 或 30 分钟。
            </div>
          )}
          {(snapshot.settings.peer_sync?.last_sync_summary || peerSync.last_sync_summary) && (
            <div style={{ fontSize: 11.5, color: 'var(--status-ok)' }}>
              最近同步：{snapshot.settings.peer_sync?.last_sync_summary || peerSync.last_sync_summary}
            </div>
          )}
        </div>

        {/* Collapsible Advanced SSH Sync */}
        <div style={{ paddingTop: 6, borderTop: '1px solid var(--border-subtle)' }}>
          <button
            type="button"
            onClick={() => setShowAdvancedSsh((v) => !v)}
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 6,
              background: 'transparent',
              border: 'none',
              color: 'var(--text-muted)',
              fontSize: 12,
              cursor: 'pointer',
            }}
          >
            {showAdvancedSsh ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            <Server size={13} />
            <span>高级选项：传统 SSH 账号文件同步</span>
          </button>

          {showAdvancedSsh && (
            <div style={{ marginTop: 10, display: 'flex', flexDirection: 'column', gap: 10 }}>
              <div className="grid-4">
                <input
                  className="input"
                  placeholder="远端主机名或局域网 IP"
                  value={draft.ssh_sync.remote_host}
                  onChange={(e) =>
                    setDraft({
                      ...draft,
                      ssh_sync: { ...draft.ssh_sync, remote_host: e.target.value },
                    })
                  }
                />
                <input
                  className="input"
                  placeholder="SSH 用户名"
                  value={draft.ssh_sync.remote_user}
                  onChange={(e) =>
                    setDraft({
                      ...draft,
                      ssh_sync: { ...draft.ssh_sync, remote_user: e.target.value },
                    })
                  }
                />
                <input
                  className="input"
                  placeholder="远端存储路径"
                  value={draft.ssh_sync.remote_path}
                  onChange={(e) =>
                    setDraft({
                      ...draft,
                      ssh_sync: { ...draft.ssh_sync, remote_path: e.target.value },
                    })
                  }
                />
                <div style={{ display: 'flex', gap: 6 }}>
                  <input
                    className="input"
                    type="number"
                    style={{ width: 76 }}
                    placeholder="22"
                    value={draft.ssh_sync.port}
                    onChange={(e) =>
                      setDraft({
                        ...draft,
                        ssh_sync: { ...draft.ssh_sync, port: Number(e.target.value) || 22 },
                      })
                    }
                  />
                  <button
                    type="button"
                    className="btn"
                    style={{ flex: 1 }}
                    disabled={busyAction !== null || !draft.ssh_sync.remote_host.trim()}
                    onClick={handleSyncSsh}
                  >
                    <RefreshCw size={12} />
                    <span>{busyAction === 'ssh-sync' ? '同步中...' : 'SSH 同步'}</span>
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>
      </section>
      {/* 3.5 Weekly (7d) Staggered Random Auto-Warmup */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div className="section-title">
          <Timer size={15} color="var(--accent-primary)" />
          <span>周重置（7d）随机错峰自动激活</span>
          <span className="section-subtitle">
            仅针对 7 天额度 100% 未计时的账号，随机错峰发 1 条极轻 Flash 请求点亮周倒计时（不碰 5h，单号 12h 强冷却）
          </span>
        </div>

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 12,
            padding: '10px 12px',
            borderRadius: 10,
            background: 'var(--bg-surface-muted)',
            border: '1px solid var(--border-subtle)',
          }}
        >
          <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
            <span style={{ fontWeight: 600, fontSize: 13 }}>开启周重置随机错峰自动激活</span>
            <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
              每次仅串行处理 1 个随机账号，绝不并发齐发；多设备同步时建议仅在 1 台主力机开启
            </span>
          </div>
          <button
            type="button"
            className={`toggle-switch ${weeklyWarmup.enabled ? 'on' : ''}`}
            aria-label="开启周重置随机错峰自动激活"
            onClick={() => updateWeeklyWarmup({ enabled: !weeklyWarmup.enabled })}
          />
        </div>

        <div
          style={{
            display: 'grid',
            gridTemplateColumns: 'repeat(auto-fit, minmax(220px, 1fr))',
            gap: 10,
          }}
        >
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              padding: '9px 12px',
              borderRadius: 10,
              background: 'var(--bg-surface-muted)',
              border: '1px solid var(--border-subtle)',
            }}
          >
            <div style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
              <span style={{ fontSize: 12.5, fontWeight: 600 }}>仅激活 Pro / Ultra 付费账号</span>
              <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>跳过 Free 基础账号</span>
            </div>
            <button
              type="button"
              className={`toggle-switch ${weeklyWarmup.paid_only ? 'on' : ''}`}
              aria-label="仅激活付费账号"
              onClick={() => updateWeeklyWarmup({ paid_only: !weeklyWarmup.paid_only })}
            />
          </div>

          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              padding: '9px 12px',
              borderRadius: 10,
              background: 'var(--bg-surface-muted)',
              border: '1px solid var(--border-subtle)',
            }}
          >
            <span style={{ fontSize: 12.5, fontWeight: 600, whiteSpace: 'nowrap' }}>随机间隔（分钟）</span>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <input
                className="input"
                type="number"
                min={2}
                max={180}
                style={{ width: 64, textAlign: 'center' }}
                value={weeklyWarmup.min_interval_mins}
                onChange={(e) => {
                  const v = Math.max(2, Math.min(180, Number(e.target.value) || 8));
                  updateWeeklyWarmup({
                    min_interval_mins: v,
                    max_interval_mins: Math.max(v, weeklyWarmup.max_interval_mins),
                  });
                }}
              />
              <span style={{ color: 'var(--text-muted)', fontSize: 12 }}>~</span>
              <input
                className="input"
                type="number"
                min={2}
                max={360}
                style={{ width: 64, textAlign: 'center' }}
                value={weeklyWarmup.max_interval_mins}
                onChange={(e) => {
                  const v = Math.max(weeklyWarmup.min_interval_mins, Math.min(360, Number(e.target.value) || 25));
                  updateWeeklyWarmup({ max_interval_mins: v });
                }}
              />
            </div>
          </div>
        </div>

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 10,
            padding: '9px 12px',
            borderRadius: 10,
            background: 'var(--bg-surface-muted)',
            border: '1px solid var(--border-subtle)',
            fontSize: 12,
          }}
        >
          <div style={{ display: 'flex', flexDirection: 'column', gap: 3, minWidth: 0, flex: 1 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <span style={{ fontWeight: 600, color: 'var(--accent-primary)' }}>
                待激活周满额号：{warmupRuntime?.pending_count ?? 0} 个
              </span>
              <span style={{ color: 'var(--text-secondary)' }}>{nextWarmupLabel}</span>
            </div>
            {snapshot.settings.weekly_warmup?.last_summary && (
              <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                最近记录：{snapshot.settings.weekly_warmup.last_summary}
              </span>
            )}
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={onTriggerWeeklyWarmup}
              title="立刻对 1 个周满额账号做一次单号轻量预热测试"
            >
              {busyAction === 'weekly-warmup' ? <Loader2 size={13} className="spin" /> : <Sparkles size={13} />}
              <span>{busyAction === 'weekly-warmup' ? '激活中...' : '立即激活 1 个号'}</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busyAction !== null}
              onClick={() => onUpdateSettings(draft)}
            >
              <Save size={13} />
              <span>保存设置</span>
            </button>
          </div>
        </div>
      </section>

      {/* 4. Historical Usage Import (AgentUsage compatible) */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div className="section-title">
          <Database size={15} color="var(--accent-primary)" />
          <span>导入历史用量数据库（兼容 AgentUsage `usage.db`）</span>
          <span className="section-subtitle">
            只读补采早期历史 Antigravity 用量记录，自动按事件去重并按官方单价重算费用
          </span>
        </div>
        <div style={{ display: 'flex', gap: 8 }}>
          <input
            className="input"
            style={{ flex: 1 }}
            placeholder="输入历史 usage.db 文件完整路径"
            value={historyDbPath}
            onChange={(e) => setHistoryDbPath(e.target.value)}
          />
          <button
            type="button"
            className="btn btn-primary"
            disabled={!historyDbPath.trim() || busyAction !== null}
            onClick={() => onImportHistoryDb(historyDbPath.trim())}
          >
            <Download size={13} />
            <span>{busyAction === 'import-history' ? '导入中...' : '导入历史用量'}</span>
          </button>
        </div>
      </section>

      {showExportJson && (
        <AccountJsonModal
          email={null}
          onClose={() => setShowExportJson(false)}
          onNotify={(msg) => onAccountsImported(msg)}
        />
      )}
    </div>
  );
}

function SettingsLocaleRow() {
  const { locale, setLocale } = useI18n();
  return (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
      <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
        <Languages size={14} color="var(--accent-primary)" />
        <span>界面语言</span>
      </span>
      <div className="usage-segmented" data-no-i18n="true">
        <button
          type="button"
          className={`usage-seg-btn ${locale === 'zh' ? 'active' : ''}`}
          onClick={() => setLocale('zh')}
        >
          {locale === 'en' ? 'Chinese' : '简体中文'}
        </button>
        <button
          type="button"
          className={`usage-seg-btn ${locale === 'en' ? 'active' : ''}`}
          onClick={() => setLocale('en')}
        >
          English
        </button>
      </div>
    </div>
  );
}
