import { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  ArrowRightLeft,
  Braces,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  ExternalLink,
  Focus,
  FolderSync,
  Globe,
  History,
  KeyRound,
  LayoutGrid,
  LayoutPanelTop,
  List,
  Loader2,
  Monitor,
  Play,
  Plus,
  PlusSquare,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Terminal,
  Trash2,
  UserPlus,
  Wifi,
  X,
} from 'lucide-react';
import { api, isTauriRuntime } from '../api';
import { AccountJsonModal } from '../components/AccountJsonModal';
import { AccountProxyModal, formatProxyBadgeLabel } from '../components/AccountProxyModal';
import { AddAccountModal } from '../components/AddAccountModal';
import { computeModelCoverageBaseline, ModelCoverageBadge } from '../components/ModelCoverageBadge';
import {
  COUNTRY_ASSOCIATION_URL,
  formatProxyEgressSummary,
  isRestrictedTosStatus,
  parseAccountRestrictedError,
  RestrictedAccountModal,
} from '../components/RestrictedAccountModal';
import { isFreeTier, TierBadge } from '../components/TierBadge';
import { TotpVaultModal } from '../components/TotpVaultModal';
import type {
  Account2FA,
  AccountView,
  AppSettings,
  DashboardSnapshot,
  NamedQuotaPool,
  ProxyTestResult,
  QuotaRefreshProgress,
  SwitchEvent,
} from '../types';

interface WorkspacePageProps {
  snapshot: DashboardSnapshot;
  busyAction: string | null;
  quotaRefreshMode: 'active' | 'all' | null;
  quotaRefreshProgress: QuotaRefreshProgress | null;
  onRefreshQuotas: (activeOnly?: boolean) => void;
  onRecheckAccount: (email: string) => void;
  onOAuthLogin: () => void;
  onMigrateLegacy: () => void;
  onAccountsImported: (summary: string) => void;
  onSwitchSlot: (slotId: string, email: string, restartPrimary?: boolean) => Promise<void> | void;
  onLaunchSlot: (email: string, force?: boolean) => Promise<void> | void;
  onFocusInstance: (pid: number) => void;
  onCloseInstance: (slotId: string, pid: number) => void;
  onRefreshInstances: () => void;
  onSyncLayout: () => void;
  onRemoveAccount: (email: string) => void;
  onUpdateSettings: (next: AppSettings) => void;
  onNotify: (msg: string) => void;
  onRefreshDashboard: () => Promise<void> | void;
}

const VALIDATION_LINK_FRESH_SECS = 180;

async function copyTextToClipboard(text: string): Promise<void> {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Fallback below when WebView blocks navigator.clipboard
    }
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.focus();
  ta.select();
  document.execCommand('copy');
  document.body.removeChild(ta);
}

function formatLinkCountdown(checkedAt: number | null, nowMs: number): {
  fresh: boolean;
  label: string;
} {
  if (!checkedAt) {
    return { fresh: false, label: '点击自动续签' };
  }
  const elapsed = Math.max(0, Math.floor(nowMs / 1000) - checkedAt);
  const remaining = Math.min(VALIDATION_LINK_FRESH_SECS, VALIDATION_LINK_FRESH_SECS - elapsed);
  if (remaining <= 0) {
    return { fresh: false, label: '已过期 · 点击自动续签' };
  }
  const m = Math.floor(remaining / 60);
  const s = remaining % 60;
  return {
    fresh: true,
    label: `链接有效 ${m}:${String(s).padStart(2, '0')}`,
  };
}

function pctColor(pct: number): string {
  if (pct <= 8) return 'var(--status-danger)';
  if (pct <= 25) return 'var(--status-warn)';
  return 'var(--status-ok)';
}

interface ResetCountdownInfo {
  label: string;
  exact: string;
  tone: 'full' | 'normal' | 'soon' | 'stale';
}

function formatResetCountdown(
  resetIso: string | null | undefined,
  remainingPct: number,
  nowMs: number,
): ResetCountdownInfo | null {
  if (remainingPct >= 99.99999) {
    return {
      label: '满额 · 未计时',
      exact: '当前 100% 满额，发出首条请求后才会开始倒计时',
      tone: 'full',
    };
  }
  if (!resetIso) return null;
  const ms = Date.parse(resetIso);
  if (Number.isNaN(ms)) return null;
  const diffSec = Math.floor((ms - nowMs) / 1000);
  const dt = new Date(ms);
  const exact = `${String(dt.getMonth() + 1).padStart(2, '0')}-${String(dt.getDate()).padStart(
    2,
    '0',
  )} ${String(dt.getHours()).padStart(2, '0')}:${String(dt.getMinutes()).padStart(2, '0')}`;
  if (diffSec < -120) {
    return { label: '已过点·待刷新', exact: `原重置点 ${exact}（已过点，等待自动刷新）`, tone: 'stale' };
  }
  if (diffSec <= 0) {
    return { label: '重置中...', exact: `重置时间 ${exact}（后台自动拉取新周期中）`, tone: 'soon' };
  }
  if (diffSec <= 90) {
    return { label: '即将重置', exact: `预计 ${exact} 重置（不足 1 分钟）`, tone: 'soon' };
  }
  const days = Math.floor(diffSec / 86400);
  const hours = Math.floor((diffSec % 86400) / 3600);
  const mins = Math.floor((diffSec % 3600) / 60);
  if (days > 0) return { label: `${days}天${hours}时后重置`, exact: `重置时间 ${exact}`, tone: 'normal' };
  if (hours > 0) return { label: `${hours}时${mins}分后重置`, exact: `重置时间 ${exact}`, tone: 'normal' };
  return { label: `${Math.max(1, mins)}分后重置`, exact: `重置时间 ${exact}`, tone: 'normal' };
}

export function WorkspacePage({
  snapshot,
  busyAction,
  quotaRefreshMode,
  quotaRefreshProgress,
  onRefreshQuotas,
  onRecheckAccount,
  onOAuthLogin,
  onMigrateLegacy,
  onAccountsImported,
  onSwitchSlot,
  onLaunchSlot,
  onFocusInstance,
  onCloseInstance,
  onRefreshInstances,
  onSyncLayout,
  onRemoveAccount,
  onUpdateSettings,
  onNotify,
  onRefreshDashboard,
}: WorkspacePageProps) {
  const [switchModalSlot, setSwitchModalSlot] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState<number>(() => Date.now());
  const [showAbnormal, setShowAbnormal] = useState<boolean>(() => {
    if (!isTauriRuntime() && typeof window !== 'undefined') {
      const sp = new URLSearchParams(window.location.search);
      return sp.get('preview_abnormal') === '1' || Boolean(sp.get('preview_modal'));
    }
    return false;
  });
  const [linkBusyKey, setLinkBusyKey] = useState<string | null>(null);
  const [copiedLinkKey, setCopiedLinkKey] = useState<string | null>(null);
  const [liveCheckedAtMap, setLiveCheckedAtMap] = useState<Record<string, number>>({});
  const [proxyTestMap, setProxyTestMap] = useState<
    Record<string, { loading: boolean; result?: ProxyTestResult }>
  >({});
  const [restrictedGuard, setRestrictedGuard] = useState<{
    account: AccountView;
    action: 'launch' | 'switch';
    slotId?: string;
    restart?: boolean;
    reasonOverride?: string | null;
  } | null>(null);
  const [previewModalApplied, setPreviewModalApplied] = useState(false);
  const [showMigrateConvModal, setShowMigrateConvModal] = useState(false);
  const [convSources, setConvSources] = useState<
    Array<{ id: string; label: string; path: string; conversation_count: number }>
  >([]);
  const [migSourceId, setMigSourceId] = useState('primary');
  const [migTargetId, setMigTargetId] = useState('');
  const [migRewriteIds, setMigRewriteIds] = useState(true);
  const [migBusy, setMigBusy] = useState(false);

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), showAbnormal ? 1000 : 30000);
    return () => window.clearInterval(id);
  }, [showAbnormal]);
  const [restartWindowOnSwitch, setRestartWindowOnSwitch] = useState(true);
  const [confirmBusySwitch, setConfirmBusySwitch] = useState<{
    slotId: string;
    displayName: string;
    email: string;
  } | null>(null);
  const [confirmPrimarySwitch, setConfirmPrimarySwitch] = useState<{
    slotId: string;
    email: string;
    restart: boolean;
  } | null>(null);
  const [confirmClosePrimary, setConfirmClosePrimary] = useState<{
    slotId: string;
    pid: number;
    email: string | null;
    busy: boolean;
    activeCount: number;
  } | null>(null);
  const [confirmCliSwitchEmail, setConfirmCliSwitchEmail] = useState<string | null>(null);
  const [confirmRemoveAccount, setConfirmRemoveAccount] = useState<AccountView | null>(null);
  const [proxyModalAccount, setProxyModalAccount] = useState<AccountView | null>(null);
  const [showAddModal, setShowAddModal] = useState(false);
  const [jsonModalTarget, setJsonModalTarget] = useState<{ open: boolean; email: string | null }>({
    open: false,
    email: null,
  });
  const [accountViewMode, setAccountViewMode] = useState<'grid' | 'list'>(() => {
    const saved = window.localStorage.getItem('gravityhub-account-view');
    return saved === 'list' ? 'list' : 'grid';
  });
  const [cliTargetEmail, setCliTargetEmail] = useState<string>('');
  const [cliBusy, setCliBusy] = useState<boolean>(false);

  const markCopiedKey = (key: string) => {
    setCopiedLinkKey(key);
    window.setTimeout(() => {
      setCopiedLinkKey((cur) => (cur === key ? null : cur));
    }, 2200);
  };

  const handleAccountActionLink = async (
    acc: AccountView,
    mode: 'copy' | 'open',
  ) => {
    const actionKey = `${mode}:${acc.email}`;
    if (acc.tos_status === 'unsupported_location') {
      const url = acc.appeal_url || COUNTRY_ASSOCIATION_URL;
      if (mode === 'copy') {
        await copyTextToClipboard(url);
        markCopiedKey(actionKey);
        onNotify('已复制地区变更申请链接');
      } else {
        await api.openExternalUrl(url);
      }
      return;
    }
    setLinkBusyKey(actionKey);
    try {
      const res = await api.getAccountActionLink(acc.email, false);
      if (res.checked_at) {
        setLiveCheckedAtMap((prev) => ({
          ...prev,
          [acc.email.toLowerCase()]: res.checked_at as number,
        }));
      }
      if (res.kind === 'ok') {
        onNotify(res.message || `复核通过：${acc.email} 已恢复可用`);
        await onRefreshDashboard();
        return;
      }
      if (!res.url) {
        onNotify(res.message || `未获取到 ${acc.email} 的有效链接`);
        if (res.refreshed) await onRefreshDashboard();
        return;
      }
      if (mode === 'copy') {
        await copyTextToClipboard(res.url);
        markCopiedKey(actionKey);
        const kindLabel = res.kind === 'appeal' ? '官方申诉链接' : '验证链接';
        onNotify(
          res.refreshed
            ? `已自动续签并复制 ${acc.email} 的最新${kindLabel}`
            : `已复制 ${acc.email} 的${kindLabel}`,
        );
      } else {
        await api.openExternalUrl(res.url);
        if (res.refreshed) {
          onNotify(`已自动续签并打开 ${acc.email} 的最新验证链接`);
        }
      }
      if (res.refreshed) {
        await onRefreshDashboard();
      }
    } catch (err) {
      onNotify(`获取链接失败: ${String(err)}`);
    } finally {
      setLinkBusyKey(null);
    }
  };

  const handleToggleAbnormal = () => {
    // Strictly read-only toggle: expanding abnormal accounts never triggers automatic Google probes.
    // Users explicitly click a single account's "Recheck" or "Copy Link" button when needed.
    setShowAbnormal((prev) => !prev);
  };

  const openMigrateConvModal = async () => {
    setShowMigrateConvModal(true);
    try {
      const list = await api.listConversationSources();
      setConvSources(list);
      const firstSrc = list.find((s) => s.conversation_count > 0)?.id || list[0]?.id || 'primary';
      setMigSourceId(firstSrc);
      const fallbackTarget =
        healthyAccounts.find((a) => `acc-${a.email.toLowerCase().replace(/[^a-z0-9.@_-]/g, '_')}` !== firstSrc)?.email ||
        healthyAccounts[0]?.email ||
        '';
      setMigTargetId(fallbackTarget);
    } catch (err) {
      onNotify(`读取对话目录失败: ${String(err)}`);
    }
  };

  const toSlotIdForEmail = (email: string) =>
    email === 'primary'
      ? 'primary'
      : `acc-${email.trim().toLowerCase().replace(/[^a-z0-9.@_-]/g, '_')}`;

  const handleRunMigrateConversations = async () => {
    if (!migSourceId || !migTargetId) {
      onNotify('请选择来源目录和目标账号');
      return;
    }
    const targetSlot = toSlotIdForEmail(migTargetId);
    if (targetSlot === migSourceId) {
      onNotify('来源和目标不能是同一个账号目录');
      return;
    }
    setMigBusy(true);
    try {
      const res = await api.migrateConversations(migSourceId, targetSlot, migRewriteIds);
      onNotify(res.message);
      setShowMigrateConvModal(false);
    } catch (err) {
      onNotify(`迁移对话失败: ${String(err)}`);
    } finally {
      setMigBusy(false);
    }
  };

  const handleBatchCopyLinks = async (kind: 'validation' | 'appeal' | 'all') => {
    const actionKey = `batch:${kind}`;
    setLinkBusyKey(actionKey);
    try {
      const res = await api.getBatchActionLinks(kind, false);
      const updates: Record<string, number> = {};
      for (const it of res.items) {
        if (it.checked_at) {
          updates[it.email.toLowerCase()] = it.checked_at;
        }
      }
      if (Object.keys(updates).length > 0) {
        setLiveCheckedAtMap((prev) => ({ ...prev, ...updates }));
      }
      if (res.formatted_text.trim().length > 0) {
        await copyTextToClipboard(res.formatted_text);
        markCopiedKey(actionKey);
        const linkCount = res.items.filter((i) => i.url && (i.kind === 'validation' || i.kind === 'appeal')).length;
        const kindName =
          kind === 'validation' ? '验证链接' : kind === 'appeal' ? '申诉链接' : '验证与申诉链接';
        const extras: string[] = [];
        if (res.refreshed_count > 0) extras.push(`自动续签 ${res.refreshed_count} 条`);
        if (res.recovered_count > 0) extras.push(`顺带恢复可用 ${res.recovered_count} 个`);
        onNotify(
          `已复制 ${linkCount} 条${kindName}${extras.length > 0 ? `（${extras.join('，')}）` : ''}`,
        );
      } else if (res.recovered_count > 0) {
        onNotify(`全部复核通过：已恢复 ${res.recovered_count} 个账号可用`);
      } else {
        onNotify('当前没有可复制的验证或申诉链接');
      }
      if (res.refreshed_count > 0 || res.recovered_count > 0) {
        await onRefreshDashboard();
      }
    } catch (err) {
      onNotify(`批量获取链接失败: ${String(err)}`);
    } finally {
      setLinkBusyKey(null);
    }
  };

  const toggleAccountViewMode = (mode: 'grid' | 'list') => {
    setAccountViewMode(mode);
    window.localStorage.setItem('gravityhub-account-view', mode);
  };
  const [totpModal, setTotpModal] = useState<Account2FA | null>(null);

  const instanceBySlot = useMemo(() => {
    const map = new Map<string, (typeof snapshot.instances)[number]>();
    for (const inst of snapshot.instances) {
      map.set(inst.slot_id, inst);
    }
    return map;
  }, [snapshot.instances]);

  const handleTestAccountProxy = async (acc: AccountView) => {
    const key = acc.email.toLowerCase();
    setProxyTestMap((prev) => ({
      ...prev,
      [key]: { loading: true, result: prev[key]?.result },
    }));
    try {
      const res = await api.testAccountProxy(acc.proxy_url ?? null);
      setProxyTestMap((prev) => ({
        ...prev,
        [key]: { loading: false, result: res },
      }));
    } catch (err) {
      setProxyTestMap((prev) => ({
        ...prev,
        [key]: {
          loading: false,
          result: {
            ok: false,
            proxy_mode: acc.proxy_url ? 'custom' : 'system',
            normalized_proxy: acc.proxy_url ?? null,
            latency_ms: 0,
            egress_ip: null,
            http_status: null,
            error: String(err),
          },
        },
      }));
    }
  };

  const triggerLaunchSlot = async (email: string, force = false) => {
    const acc = accountByEmail.get(email.toLowerCase());
    if (!force && acc && isRestrictedTosStatus(acc.tos_status)) {
      setRestrictedGuard({
        account: acc,
        action: 'launch',
        reasonOverride: acc.tos_reason,
      });
      return;
    }
    try {
      await onLaunchSlot(email, force);
    } catch (err) {
      const parsed = parseAccountRestrictedError(err);
      if (parsed) {
        const fallbackAcc: AccountView = acc ?? {
          email,
          label: null,
          source: 'manual',
          disabled: false,
          tos_status: parsed.status,
          tos_reason: parsed.reason,
          appeal_url:
            parsed.status === 'unsupported_location' ? COUNTRY_ASSOCIATION_URL : null,
          tos_checked_at: null,
          quota: null,
          added_at: 0,
          active_in_slots: [],
          sort_score: -1000,
        };
        setRestrictedGuard({
          account: {
            ...fallbackAcc,
            tos_status: parsed.status || fallbackAcc.tos_status,
            tos_reason: parsed.reason || fallbackAcc.tos_reason,
          },
          action: 'launch',
          reasonOverride: parsed.reason,
        });
      }
    }
  };

  const executeSwitchSlotWithGuard = async (
    slotId: string,
    email: string,
    restart = true,
  ) => {
    try {
      await onSwitchSlot(slotId, email, restart);
    } catch (err) {
      const parsed = parseAccountRestrictedError(err);
      if (parsed) {
        const acc = accountByEmail.get(email.toLowerCase());
        const fallbackAcc: AccountView = acc ?? {
          email,
          label: null,
          source: 'manual',
          disabled: false,
          tos_status: parsed.status,
          tos_reason: parsed.reason,
          appeal_url:
            parsed.status === 'unsupported_location' ? COUNTRY_ASSOCIATION_URL : null,
          tos_checked_at: null,
          quota: null,
          added_at: 0,
          active_in_slots: [],
          sort_score: -1000,
        };
        setRestrictedGuard({
          account: {
            ...fallbackAcc,
            tos_status: parsed.status || fallbackAcc.tos_status,
            tos_reason: parsed.reason || fallbackAcc.tos_reason,
          },
          action: 'switch',
          slotId,
          restart,
          reasonOverride: parsed.reason,
        });
      }
    }
  };

  const triggerSwitchSlot = (slotId: string, email: string, restart = true, force = false) => {
    const acc = accountByEmail.get(email.toLowerCase());
    if (!force && acc && isRestrictedTosStatus(acc.tos_status)) {
      setRestrictedGuard({
        account: acc,
        action: 'switch',
        slotId,
        restart,
        reasonOverride: acc.tos_reason,
      });
      return;
    }
    const inst = instanceBySlot.get(slotId);
    if (restart && inst?.running && inst.busy) {
      setConfirmBusySwitch({
        slotId,
        displayName: inst.display_name || (slotId === 'primary' ? '主账号窗口' : slotId),
        email,
      });
      return;
    }
    if (slotId === 'primary') {
      setConfirmPrimarySwitch({ slotId, email, restart });
      return;
    }
    void executeSwitchSlotWithGuard(slotId, email, restart);
  };

  const handleOpenSameAccountWindow = async (slotId: string) => {
    try {
      const msg = await api.openSameAccountWindow(slotId);
      onNotify(msg);
      await onRefreshInstances();
    } catch (err) {
      onNotify(`新开同号窗口失败: ${String(err)}`);
    }
  };

  const openTotpModal = async (email: string) => {
    try {
      const data = await api.getAccount2FA(email);
      setTotpModal(data);
    } catch {
      setTotpModal({ email, totp_secret: '', backup_codes: '' });
    }
  };

  // Healthy accounts first (backend already sorts dynamically by tier + live pool quotas),
  // abnormal / TOS-restricted accounts automatically sink to the bottom collapsible section.
  const { healthyAccounts, abnormalAccounts } = useMemo(() => {
    const healthy: AccountView[] = [];
    const abnormal: AccountView[] = [];
    for (const acc of snapshot.accounts) {
      if (
        acc.disabled ||
        acc.tos_status === 'tos_violation' ||
        acc.tos_status === 'suspended' ||
        acc.tos_status === 'validation_required' ||
        acc.tos_status === 'unsupported_location' ||
        acc.tos_status === 'auth_expired' ||
        acc.tos_status === 'scope_outdated'
      ) {
        abnormal.push(acc);
      } else {
        healthy.push(acc);
      }
    }
    return { healthyAccounts: healthy, abnormalAccounts: abnormal };
  }, [snapshot.accounts]);

  const modelBaseline = useMemo(
    () => computeModelCoverageBaseline(healthyAccounts),
    [healthyAccounts],
  );

  const accountByEmail = useMemo(() => {
    const map = new Map<string, AccountView>();
    for (const a of snapshot.accounts) {
      map.set(a.email.toLowerCase(), a);
    }
    return map;
  }, [snapshot.accounts]);

  // Keep restricted guard modal synced with refreshed account state (auto-close if recovered)
  useEffect(() => {
    if (!restrictedGuard) return;
    const latest = accountByEmail.get(restrictedGuard.account.email.toLowerCase());
    if (!latest) return;
    if (!isRestrictedTosStatus(latest.tos_status)) {
      setRestrictedGuard(null);
      return;
    }
    if (
      latest.tos_status !== restrictedGuard.account.tos_status ||
      latest.tos_reason !== restrictedGuard.account.tos_reason ||
      latest.appeal_url !== restrictedGuard.account.appeal_url
    ) {
      setRestrictedGuard((prev) =>
        prev ? { ...prev, account: latest, reasonOverride: latest.tos_reason } : null,
      );
    }
  }, [accountByEmail, restrictedGuard]);

  // Optional preview-only query param (?preview_modal=unsupported_location) for visual QA
  useEffect(() => {
    if (previewModalApplied || isTauriRuntime() || typeof window === 'undefined') return;
    const modalStatus = new URLSearchParams(window.location.search).get('preview_modal');
    if (!modalStatus) return;
    const target = snapshot.accounts.find((a) => a.tos_status === modalStatus);
    if (target) {
      setPreviewModalApplied(true);
      setShowAbnormal(true);
      setRestrictedGuard({
        account: target,
        action: 'launch',
        reasonOverride: target.tos_reason,
      });
    }
  }, [previewModalApplied, snapshot.accounts]);

  const effectiveCliTarget = useMemo(() => {
    if (
      cliTargetEmail &&
      healthyAccounts.some((a) => a.email.toLowerCase() === cliTargetEmail.toLowerCase())
    ) {
      return cliTargetEmail;
    }
    return snapshot.agy_cli?.email || healthyAccounts[0]?.email || '';
  }, [cliTargetEmail, healthyAccounts, snapshot.agy_cli?.email]);

  const handleSwitchCliAccount = async () => {
    if (!effectiveCliTarget) {
      onNotify('请先添加并选择可用账号');
      return;
    }
    setConfirmCliSwitchEmail(effectiveCliTarget);
  };

  const executeSwitchCliAccount = async (targetEmail: string) => {
    setCliBusy(true);
    try {
      const msg = await api.switchAgyCliAccount(targetEmail);
      onNotify(msg);
      await onRefreshDashboard();
    } catch (err) {
      onNotify(`切换 CLI 账号失败: ${String(err)}`);
    } finally {
      setCliBusy(false);
    }
  };

  const handleToggleCliSharedServer = async (enabled: boolean) => {
    setCliBusy(true);
    try {
      const msg = await api.setAgySharedServerEnv(enabled);
      onNotify(msg);
      await onRefreshDashboard();
    } catch (err) {
      onNotify(`修改 CLI 模式失败: ${String(err)}`);
    } finally {
      setCliBusy(false);
    }
  };

  const summary = useMemo(() => {
    const valid = healthyAccounts.filter((a) => a.quota);
    const avg = (getter: (a: AccountView) => number) =>
      valid.length === 0 ? 0 : Math.round(valid.reduce((s, a) => s + getter(a), 0) / valid.length);
    const paidReady = valid.filter((a) => !isFreeTier(a.quota?.plan_tier)).length;
    return {
      avg5h: avg((a) => a.quota?.five_hour.remaining_pct ?? 0),
      avg7d: avg((a) => a.quota?.seven_day.remaining_pct ?? 0),
      paidReady,
    };
  }, [healthyAccounts]);

  const bestIdleAccount = useMemo(() => {
    return healthyAccounts.find((a) => a.active_in_slots.length === 0) || healthyAccounts[0] || null;
  }, [healthyAccounts]);

  const runningInstances = useMemo(
    () => snapshot.instances.filter((i) => i.running),
    [snapshot.instances],
  );
  const runningInstancesCount = runningInstances.length;
  const primaryPreset = useMemo(
    () => snapshot.instances.find((i) => i.is_primary) ?? null,
    [snapshot.instances],
  );
  const primaryRunning = Boolean(primaryPreset?.running);
  const primaryLaunchEmail = useMemo(() => {
    const presetEmail = primaryPreset?.email?.trim().toLowerCase();
    if (presetEmail && healthyAccounts.some((a) => a.email.toLowerCase() === presetEmail)) {
      return primaryPreset!.email!;
    }
    return healthyAccounts[0]?.email ?? null;
  }, [primaryPreset, healthyAccounts]);

  const [showSwitchAudit, setShowSwitchAudit] = useState(false);
  const [switchEvents, setSwitchEvents] = useState<SwitchEvent[]>([]);
  const [loadingAudit, setLoadingAudit] = useState(false);

  const loadSwitchEvents = async () => {
    setLoadingAudit(true);
    try {
      const list = await api.getSwitchEvents(30);
      setSwitchEvents(list);
    } catch {
      setSwitchEvents([]);
    } finally {
      setLoadingAudit(false);
    }
  };

  useEffect(() => {
    if (showSwitchAudit) {
      void loadSwitchEvents();
    }
  }, [showSwitchAudit, snapshot.last_sync_event]);

  const formatAuditTrigger = (kind: string) => {
    switch (kind) {
      case 'auto_failover':
        return { label: '自动接续', cls: 'badge-info' };
      case 'auto_cdp_retry':
        return { label: '限流切号重试', cls: 'badge-warn' };
      case 'auto_retry_in_place':
        return { label: '原地重试(未切)', cls: 'badge-ok' };
      case 'blocked_verify':
        return { label: '核验拦截', cls: 'badge-neutral' };
      case 'external_drift':
        return { label: '外部改写告警', cls: 'badge-danger' };
      case 'manual_ui':
        return { label: '手动切换', cls: 'badge-neutral' };
      case 'bridge_api':
        return { label: '外部接口', cls: 'badge-neutral' };
      default:
        return { label: kind, cls: 'badge-neutral' };
    }
  };

  const formatAuditTime = (ts: number) => {
    if (!ts) return '--';
    const d = new Date(ts * 1000);
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* 1. Running Windows & Isolation Status Strip */}
      <section className="card">
        <div className="section-header">
          <div className="section-title">
            <Monitor size={15} color="var(--accent-primary)" />
            <span>运行中的窗口</span>
            <span className={`badge ${runningInstancesCount > 0 ? 'badge-info' : 'badge-neutral'}`}>
              {runningInstancesCount > 0 ? `${runningInstancesCount} 个在线` : '暂无运行中窗口'}
            </span>
            <span className="section-subtitle">
              跨账号物理隔离轨迹目录，支持同账号原生多开窗口（本机 / SSH 远程）
            </span>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            {!primaryRunning && runningInstancesCount > 0 && primaryLaunchEmail && (
              <button
                type="button"
                className="btn"
                disabled={busyAction !== null}
                onClick={() => onSwitchSlot('primary', primaryLaunchEmail, true)}
                title={`使用 ${primaryLaunchEmail} 直接启动官方主账号窗口`}
              >
                <Play size={12} />
                <span>{busyAction === 'switch' ? '启动中...' : '启动主窗'}</span>
              </button>
            )}
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={onRefreshInstances}
              title="立即重新扫描本机运行中的 Antigravity 窗口"
            >
              <RefreshCw size={13} className={busyAction === 'instances' ? 'spin-icon' : ''} />
              <span>{busyAction === 'instances' ? '检测中...' : '刷新窗口'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={onSyncLayout}
              title="将主窗的右侧 Side 面板、项目排序与置顶会话同步到副窗（新开窗口时也会自动继承）"
            >
              <LayoutPanelTop size={13} />
              <span>{busyAction === 'layout' ? '同步中...' : '同步主窗布局'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null}
              onClick={openMigrateConvModal}
              title="将某个账号目录下的对话历史一次性单向复制到目标账号（默认自动重写全新 UUID，断开旧号关联）"
            >
              <FolderSync size={13} />
              <span>迁移对话</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!bestIdleAccount || busyAction !== null}
              onClick={() => bestIdleAccount && void triggerLaunchSlot(bestIdleAccount.email)}
              title={
                runningInstancesCount >= 2
                  ? `当前已运行 ${runningInstancesCount} 个桌面窗口；日常建议保持在 2 个以内以降低多号并发池化风险（点击仍可继续开窗）`
                  : '自动挑选当前余量最充足的空闲账号启动一个新副窗'
              }
            >
              <Plus size={14} />
              <span>{busyAction === 'launch' ? '启动中...' : '新开窗口'}</span>
            </button>
          </div>
        </div>

        {runningInstancesCount > 2 && (
          <div
            className="sub-card"
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 8,
              marginBottom: 12,
              padding: '8px 12px',
              borderColor: 'rgba(217, 119, 6, 0.45)',
              background: 'rgba(245, 158, 11, 0.08)',
              fontSize: 12,
              color: 'var(--text-secondary)',
            }}
          >
            <AlertTriangle size={14} color="var(--status-warn)" style={{ flexShrink: 0 }} />
            <span>
              当前已同时运行 <strong>{runningInstancesCount}</strong> 个桌面窗口。日常建议控制在 1～2 个窗口（主窗 + 1 副窗），降低同出口多号并发池化风控风险。
            </span>
          </div>
        )}

        {/* Safety-first Status & Audit Strip (high-risk auto-failover/cross-window sync removed) */}
        <div
          className="sub-card"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 12,
            marginBottom: 14,
            padding: '9px 14px',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap', fontSize: 12 }}>
            <ShieldCheck size={14} color="var(--status-ok)" style={{ flexShrink: 0 }} />
            <span style={{ fontWeight: 600, color: 'var(--text-primary)' }}>
              账号防关联保护已启用
            </span>
            <span style={{ color: 'var(--text-muted)' }}>
              已停用自动切号重试、跨窗轨迹同步与后台周激活；未打开的备用号/家庭号零后台 Google 请求
            </span>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            {snapshot.last_sync_event && (
              <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                {snapshot.last_sync_event}
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm"
              style={{ height: 26, padding: '0 9px', fontSize: 11.5 }}
              onClick={() => setShowSwitchAudit((v) => !v)}
              title="查看持久化在本地 usage.db 中的切号与拦截审计记录"
            >
              <History size={12} />
              <span>切号日志</span>
              {showSwitchAudit ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </button>
          </div>
        </div>

        {showSwitchAudit && (
          <div
            className="sub-card"
            style={{
              marginBottom: 14,
              padding: '10px 14px',
              display: 'flex',
              flexDirection: 'column',
              gap: 8,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6, fontSize: 12, fontWeight: 600 }}>
                <History size={13} color="var(--accent-primary)" />
                <span>最近切号与核验拦截记录（本地持久化）</span>
                <span className="badge badge-neutral">{switchEvents.length} 条</span>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                style={{ height: 24, padding: '0 8px', fontSize: 11 }}
                disabled={loadingAudit}
                onClick={() => void loadSwitchEvents()}
              >
                <RefreshCw size={11} className={loadingAudit ? 'spin-icon' : ''} />
                <span>{loadingAudit ? '刷新中...' : '刷新'}</span>
              </button>
            </div>
            {switchEvents.length === 0 ? (
              <div style={{ fontSize: 11.5, color: 'var(--text-muted)', padding: '6px 0' }}>
                暂无切号审计记录。后续所有手动切号、自动接续、原地重试与核验拦截都会自动写入本地数据库。
              </div>
            ) : (
              <div style={{ overflowX: 'auto', maxHeight: 220, overflowY: 'auto' }}>
                <table style={{ width: '100%', borderCollapse: 'collapse', fontSize: 11.5 }}>
                  <thead>
                    <tr style={{ color: 'var(--text-muted)', textAlign: 'left', borderBottom: '1px solid var(--border-subtle)' }}>
                      <th style={{ padding: '4px 6px', whiteSpace: 'nowrap' }}>时间</th>
                      <th style={{ padding: '4px 6px', whiteSpace: 'nowrap' }}>窗口</th>
                      <th style={{ padding: '4px 6px', whiteSpace: 'nowrap' }}>类型</th>
                      <th style={{ padding: '4px 6px', whiteSpace: 'nowrap' }}>账号变化</th>
                      <th style={{ padding: '4px 6px', whiteSpace: 'nowrap' }}>余量/阈值</th>
                      <th style={{ padding: '4px 6px' }}>核验说明</th>
                    </tr>
                  </thead>
                  <tbody>
                    {switchEvents.map((ev) => {
                      const meta = formatAuditTrigger(ev.trigger_kind);
                      return (
                        <tr key={ev.id} style={{ borderBottom: '1px solid var(--border-subtle)' }}>
                          <td style={{ padding: '5px 6px', whiteSpace: 'nowrap', fontFamily: 'monospace', color: 'var(--text-secondary)' }}>
                            {formatAuditTime(ev.ts)}
                          </td>
                          <td style={{ padding: '5px 6px', whiteSpace: 'nowrap' }}>
                            {ev.slot_id === 'primary' ? '主窗' : ev.slot_id}
                          </td>
                          <td style={{ padding: '5px 6px', whiteSpace: 'nowrap' }}>
                            <span className={`badge ${meta.cls}`}>{meta.label}</span>
                          </td>
                          <td style={{ padding: '5px 6px', whiteSpace: 'nowrap', fontFamily: 'monospace' }}>
                            {ev.to_email && ev.to_email !== ev.from_email
                              ? `${ev.from_email || '--'} -> ${ev.to_email}`
                              : ev.from_email || ev.to_email || '--'}
                          </td>
                          <td style={{ padding: '5px 6px', whiteSpace: 'nowrap', color: 'var(--text-secondary)' }}>
                            {ev.quota_before_pct != null
                              ? `${ev.quota_before_pct.toFixed(1)}%${ev.threshold_pct != null ? ` / ${ev.threshold_pct.toFixed(1)}%` : ''}`
                              : '--'}
                          </td>
                          <td style={{ padding: '5px 6px', color: 'var(--text-secondary)', wordBreak: 'break-word' }}>
                            {ev.reason}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}

        {/* Running Instances Grid (strictly renders live running windows only; closed windows disappear cleanly) */}
        {runningInstances.length === 0 ? (
          <div
            className="sub-card"
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              flexWrap: 'wrap',
              padding: '12px 16px',
              borderStyle: 'dashed',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flexWrap: 'wrap' }}>
              <Monitor size={15} color="var(--text-muted)" />
              <span style={{ fontSize: 13, fontWeight: 500, color: 'var(--text-secondary)' }}>
                当前没有运行中的 Antigravity 窗口
              </span>
              {primaryPreset?.email && (
                <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>
                  主窗预置账号：{primaryPreset.email}
                </span>
              )}
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              {primaryLaunchEmail && (
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busyAction !== null}
                  onClick={() => onSwitchSlot('primary', primaryLaunchEmail, true)}
                  title={`直接使用 ${primaryLaunchEmail} 启动官方主账号窗口`}
                >
                  <Play size={12} />
                  <span>{busyAction === 'switch' ? '启动中...' : '启动主账号窗口'}</span>
                </button>
              )}
              {healthyAccounts.length > 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busyAction !== null}
                  onClick={() => setSwitchModalSlot('primary')}
                >
                  <ArrowRightLeft size={12} />
                  <span>选号启动主窗</span>
                </button>
              )}
            </div>
          </div>
        ) : (
        <div className="grid-3">
          {runningInstances.map((inst) => (
            <div
              key={inst.slot_id}
              className="sub-card"
              style={{
                borderColor: inst.pending_failover
                  ? 'rgba(217, 119, 6, 0.45)'
                  : undefined,
                display: 'flex',
                flexDirection: 'column',
                gap: 8,
              }}
            >
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 7, minWidth: 0, flex: 1 }}>
                  <span
                    className={`pulse-dot ${
                      inst.pending_failover ? 'warn' : inst.busy ? 'busy' : ''
                    }`}
                    style={{ flexShrink: 0 }}
                  />
                  <span
                    style={{
                      fontWeight: 600,
                      fontSize: 13,
                      whiteSpace: 'nowrap',
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {inst.display_name}
                  </span>
                  {inst.is_primary && (
                    <span className="badge badge-info" style={{ flexShrink: 0, whiteSpace: 'nowrap' }}>
                      主账号
                    </span>
                  )}
                </div>
                {inst.pid && (
                  <button
                    type="button"
                    className="btn btn-sm btn-danger"
                    style={{ flexShrink: 0, padding: '0 7px' }}
                    disabled={busyAction !== null}
                    title={inst.is_primary ? '关闭官方主窗（需二次确认）' : '关闭此副窗'}
                    aria-label={inst.is_primary ? '关闭官方主窗' : '关闭此副窗'}
                    onClick={() => {
                      if (inst.is_primary) {
                        setConfirmClosePrimary({
                          slotId: inst.slot_id,
                          pid: inst.pid!,
                          email: inst.email,
                          busy: inst.busy,
                          activeCount: inst.active_sessions.filter((s) => s.status === 'running').length,
                        });
                      } else {
                        onCloseInstance(inst.slot_id, inst.pid!);
                      }
                    }}
                  >
                    <X size={12} />
                  </button>
                )}
              </div>

              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  gap: 6,
                  minWidth: 0,
                }}
              >
                <span
                  style={{
                    fontSize: 12.5,
                    color: 'var(--text-primary)',
                    fontWeight: 500,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                  }}
                >
                  {inst.email || '未登录账号'}
                </span>
                {inst.plan_tier && <TierBadge tier={inst.plan_tier} />}
                {(() => {
                  const acc = inst.email ? accountByEmail.get(inst.email.toLowerCase()) : undefined;
                  return acc ? (
                    <ModelCoverageBadge quota={acc.quota} baseline={modelBaseline} compact />
                  ) : null;
                })()}
              </div>

              <div style={{ display: 'flex', alignItems: 'center', gap: 10, fontSize: 11.5, flexWrap: 'wrap' }}>
                {(() => {
                  const acc = inst.email ? accountByEmail.get(inst.email.toLowerCase()) : undefined;
                  const pools = acc ? resolveAccountPools(acc).slice(0, 4) : [];
                  if (pools.length > 0) {
                    return pools.map((p) => (
                      <span key={`${p.bucket_id}-${p.window_label}`} style={{ color: 'var(--text-muted)' }}>
                        {p.name} {p.window_label}{' '}
                        <strong style={{ color: pctColor(p.remaining_pct) }}>
                          {Math.round(p.remaining_pct)}%
                        </strong>
                      </span>
                    ));
                  }
                  return (
                    <span style={{ color: 'var(--text-muted)' }}>
                      5h 余量{' '}
                      <strong style={{ color: pctColor(inst.quota_5h_pct ?? 100) }}>
                        {inst.quota_5h_pct !== null ? `${Math.round(inst.quota_5h_pct)}%` : '--'}
                      </strong>
                    </span>
                  );
                })()}
                <span style={{ color: 'var(--text-muted)', marginLeft: 'auto' }}>
                  {inst.total_sessions} 个会话
                </span>
              </div>

              {inst.pending_failover && (
                <div className="badge badge-warn" style={{ justifyContent: 'flex-start', borderRadius: 6 }}>
                  <AlertTriangle size={12} />
                  <span>本轮结束后自动切至 {inst.failover_target}</span>
                </div>
              )}

              {inst.active_sessions.length > 0 && (
                <div
                  style={{
                    fontSize: 11.5,
                    color: 'var(--accent-primary)',
                    background: 'var(--accent-soft)',
                    padding: '4px 8px',
                    borderRadius: 6,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                  }}
                  title={inst.active_sessions[0].title}
                >
                  进行中：{inst.active_sessions[0].title}
                </div>
              )}

              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  gap: 6,
                  flexWrap: 'wrap',
                  marginTop: 'auto',
                  paddingTop: 6,
                  borderTop: '1px solid var(--border-subtle)',
                }}
              >
                {inst.pid && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    style={{ whiteSpace: 'nowrap' }}
                    title="将该窗口置顶显示到屏幕最前"
                    onClick={() => onFocusInstance(inst.pid!)}
                  >
                    <Focus size={12} />
                    <span>置顶</span>
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-sm"
                  style={{ whiteSpace: 'nowrap' }}
                  disabled={busyAction !== null}
                  title="使用同一账号与同一身份目录再开一个原生窗口（适合一窗本机、一窗 SSH 远程）"
                  onClick={() => handleOpenSameAccountWindow(inst.slot_id)}
                >
                  <PlusSquare size={12} />
                  <span>新开窗口</span>
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  style={{ whiteSpace: 'nowrap', marginLeft: 'auto' }}
                  disabled={busyAction !== null}
                  onClick={() => setSwitchModalSlot(inst.slot_id)}
                >
                  <ArrowRightLeft size={12} />
                  <span>换号</span>
                </button>
              </div>
            </div>
          ))}
        </div>
        )}

        {/* Antigravity CLI Status & Orchestration Strip */}
        {snapshot.agy_cli?.installed && (
          <div
            className="sub-card"
            style={{
              marginTop: 10,
              display: 'flex',
              flexDirection: 'column',
              gap: 8,
            }}
          >
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                flexWrap: 'wrap',
              }}
            >
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0, flexWrap: 'wrap' }}>
                <Terminal size={14} color="var(--accent-primary)" />
                <span style={{ fontWeight: 600, fontSize: 13 }}>Antigravity CLI</span>
                <span className={`badge ${snapshot.agy_cli.shared_server_enabled ? 'badge-info' : 'badge-neutral'}`}>
                  {snapshot.agy_cli.shared_server_enabled ? '共享服务热切' : '独立进程模式'}
                </span>
                <span className={`badge ${snapshot.agy_cli.running_count > 0 ? 'badge-ok' : 'badge-neutral'}`}>
                  {snapshot.agy_cli.running_count > 0
                    ? `${snapshot.agy_cli.running_count} 个终端运行中`
                    : '未运行'}
                </span>
                <span
                  style={{
                    fontSize: 12.5,
                    color: 'var(--text-primary)',
                    fontWeight: 500,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                  }}
                >
                  {snapshot.agy_cli.email || '未登录账号'}
                </span>
                {snapshot.agy_cli.keyring_mismatch && (
                  <span
                    className="badge badge-warn"
                    title={`系统凭据：${snapshot.agy_cli.email || '未知'} / 文件凭据：${snapshot.agy_cli.file_email || '未知'}`}
                  >
                    凭据不一致
                  </span>
                )}
              </div>

              <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                <label
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: 5,
                    fontSize: 12,
                    color: 'var(--text-secondary)',
                    cursor: cliBusy ? 'not-allowed' : 'pointer',
                  }}
                  title="开启后新开终端将启用共享服务，切换账号可原地热重启生效"
                >
                  <input
                    type="checkbox"
                    checked={snapshot.agy_cli.shared_server_enabled}
                    disabled={cliBusy}
                    onChange={(e) => handleToggleCliSharedServer(e.target.checked)}
                  />
                  <span>共享服务模式（热切）</span>
                </label>

                {healthyAccounts.length > 0 && (
                  <>
                    <select
                      className="input"
                      style={{ height: 28, fontSize: 12, width: 'auto', maxWidth: 210, padding: '0 8px' }}
                      value={effectiveCliTarget}
                      disabled={cliBusy}
                      onChange={(e) => setCliTargetEmail(e.target.value)}
                    >
                      {healthyAccounts.map((a) => (
                        <option key={a.email} value={a.email}>
                          {a.email}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={cliBusy || !effectiveCliTarget}
                      onClick={() => handleSwitchCliAccount()}
                    >
                      <ArrowRightLeft size={12} />
                      <span>{cliBusy ? '切换中...' : '切换 CLI 账号'}</span>
                    </button>
                  </>
                )}
              </div>
            </div>

            {snapshot.agy_cli.processes.length > 0 && (
              <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap', fontSize: 11.5 }}>
                {snapshot.agy_cli.processes.map((proc) => (
                  <div
                    key={proc.pid}
                    style={{
                      display: 'inline-flex',
                      alignItems: 'center',
                      gap: 6,
                      padding: '3px 8px',
                      borderRadius: 6,
                      background: 'var(--bg-muted)',
                      border: '1px solid var(--border-subtle)',
                    }}
                  >
                    <span className="mono" style={{ color: 'var(--text-secondary)' }}>
                      PID {proc.pid}
                      {proc.conversation_id ? ` · ${proc.conversation_id.slice(0, 8)}` : ''}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </section>

      {/* 2. Concise Quota Overview (3 high-signal cards) */}
      <section className="grid-3">
        <div className="card">
          <div style={{ fontSize: 12, color: 'var(--text-muted)', marginBottom: 6 }}>
            5 小时窗口平均余量
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: pctColor(summary.avg5h) }}>
            {summary.avg5h}%
          </div>
          <div className="progress-track" style={{ marginTop: 8 }}>
            <div
              className="progress-fill"
              style={{ width: `${summary.avg5h}%`, background: pctColor(summary.avg5h) }}
            />
          </div>
        </div>

        <div className="card">
          <div style={{ fontSize: 12, color: 'var(--text-muted)', marginBottom: 6 }}>
            7 天窗口平均余量
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: pctColor(summary.avg7d) }}>
            {summary.avg7d}%
          </div>
          <div className="progress-track" style={{ marginTop: 8 }}>
            <div
              className="progress-fill"
              style={{ width: `${summary.avg7d}%`, background: pctColor(summary.avg7d) }}
            />
          </div>
        </div>

        <div className="card">
          <div style={{ fontSize: 12, color: 'var(--text-muted)', marginBottom: 6 }}>
            可用账号概览
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: 'var(--accent-primary)' }}>
            {healthyAccounts.length} 可用
            <span style={{ fontSize: 12.5, fontWeight: 500, color: 'var(--text-muted)', marginLeft: 8 }}>
              其中 {summary.paidReady} 个付费档位账号
            </span>
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 6 }}>
            后台自动完成合规体检，动态配额池自动同步
          </div>
        </div>
      </section>

      {/* 3. Healthy Account Pool Table (Auto-sorted dynamically by tier + remaining pool quotas) */}
      <section className="card">
        <div className="section-header">
          <div className="section-title">
            <Sparkles size={15} color="var(--accent-indigo)" />
            <span>可用账号 ({healthyAccounts.length})</span>
            <span className="section-subtitle">
              按套餐档位、模型完整度与实时剩余配额自动排序
            </span>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <div className="view-switch" role="group" aria-label="账号列表视图切换">
              <button
                type="button"
                className={`view-switch-btn ${accountViewMode === 'grid' ? 'active' : ''}`}
                onClick={() => toggleAccountViewMode('grid')}
                title="多列卡片网格视图（一行显示多个账号）"
              >
                <LayoutGrid size={12} />
                <span>卡片</span>
              </button>
              <button
                type="button"
                className={`view-switch-btn ${accountViewMode === 'list' ? 'active' : ''}`}
                onClick={() => toggleAccountViewMode('list')}
                title="紧凑列表视图（一行一个账号）"
              >
                <List size={12} />
                <span>列表</span>
              </button>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busyAction !== null}
              onClick={() => setShowAddModal(true)}
            >
              <UserPlus size={13} />
              <span>添加账号</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={snapshot.accounts.length === 0}
              onClick={() => setJsonModalTarget({ open: true, email: null })}
              title="查看、复制或下载全部/可用账号 JSON"
            >
              <Braces size={13} />
              <span>导出 JSON</span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={quotaRefreshMode !== null}
              onClick={() => onRefreshQuotas(true)}
              title="仅刷新当前运行中窗口及 CLI 绑定的正常活跃号（不扫闲置备用号与失效号）"
            >
              <RefreshCw size={13} className={quotaRefreshMode === 'active' ? 'spin' : undefined} />
              <span>
                {quotaRefreshMode === 'active'
                  ? quotaRefreshProgress && quotaRefreshProgress.total > 0
                    ? `刷新中 ${quotaRefreshProgress.current}/${quotaRefreshProgress.total}`
                    : '刷新中...'
                  : '刷新活跃号'}
              </span>
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={quotaRefreshMode !== null}
              onClick={() => onRefreshQuotas(false)}
              title="逐个串行慢速刷新全部正常账号，刷好一个立即显示一个（跳过失效/待验证/5分钟内新鲜完整账号）"
            >
              {quotaRefreshMode === 'all' && <RefreshCw size={13} className="spin" />}
              <span>
                {quotaRefreshMode === 'all'
                  ? quotaRefreshProgress && quotaRefreshProgress.total > 0
                    ? `慢刷中 ${quotaRefreshProgress.current}/${quotaRefreshProgress.total}`
                    : '慢刷中...'
                  : '全池慢刷'}
              </span>
            </button>
          </div>
        </div>

        {healthyAccounts.length === 0 ? (
          <div style={{ textAlign: 'center', padding: 28, color: 'var(--text-muted)' }}>
            暂无可用账号，请点击上方「添加账号」或前往「设置」一键导入本机账号。
          </div>
        ) : accountViewMode === 'grid' ? (
          <div className="account-grid">
            {healthyAccounts.map((acc) => {
              const pools = resolveAccountPools(acc);
              const isActive = acc.active_in_slots.length > 0;
              return (
                <div key={acc.email} className={`account-card ${isActive ? 'is-active' : ''}`}>
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'flex-start',
                      justifyContent: 'space-between',
                      gap: 8,
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div
                        style={{
                          fontWeight: 600,
                          fontSize: 12.5,
                          color: 'var(--text-primary)',
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                          whiteSpace: 'nowrap',
                        }}
                        title={acc.email}
                      >
                        {acc.email}
                      </div>
                      <div
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: 6,
                          marginTop: 4,
                          flexWrap: 'wrap',
                        }}
                      >
                        {acc.quota?.plan_tier && <TierBadge tier={acc.quota.plan_tier} />}
                        <ModelCoverageBadge quota={acc.quota} baseline={modelBaseline} />
                        {acc.label && (
                          <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>{acc.label}</span>
                        )}
                      </div>
                      {acc.family_badge && (
                        <div style={{ display: 'flex', alignItems: 'center', gap: 5, marginTop: 5, flexWrap: 'wrap' }}>
                          <span
                            className={`family-align-pill ${
                              acc.family_badge.locked_pools && acc.family_badge.locked_pools.length > 0
                                ? 'locked'
                                : acc.family_badge.align_status === 'mismatch'
                                  ? 'warn'
                                  : 'aligned'
                            }`}
                            title={`归属家庭组：${acc.family_badge.group_name} · 管理员：${acc.family_badge.manager_name}${acc.family_badge.manager_email_masked ? ` (${acc.family_badge.manager_email_masked})` : ''} · ${acc.family_badge.align_label}`}
                          >
                            {acc.family_badge.group_name} · {acc.family_badge.manager_name} ({acc.family_badge.align_label})
                          </span>
                        </div>
                      )}
                    </div>
                    <div style={{ flexShrink: 0, display: 'flex', gap: 4, flexWrap: 'wrap', justifyContent: 'flex-end' }}>
                      {isActive ? (
                        acc.active_in_slots.map((s) => (
                          <span key={s} className="badge badge-info">
                            {s}
                          </span>
                        ))
                      ) : (
                        <span className="badge badge-neutral">空闲</span>
                      )}
                    </div>
                  </div>

                  {pools.length === 0 ? (
                    <div style={{ fontSize: 11.5, color: 'var(--text-muted)', padding: '8px 0' }}>
                      配额待刷新
                    </div>
                  ) : (
                    <div className="account-card-pools">
                      {pools.map((p) => (
                        <DynamicPoolPill key={`${p.bucket_id}-${p.window_label}`} pool={p} nowMs={nowMs} compact />
                      ))}
                    </div>
                  )}

                  <div className="account-card-footer">
                    <div style={{ display: 'inline-flex', gap: 5 }}>
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busyAction !== null}
                        onClick={() => triggerSwitchSlot('primary', acc.email, true)}
                        title="将主账号切换为此账号，并自动启动或重启主账号窗口使其立即生效"
                      >
                        {busyAction === 'switch' ? '切换中...' : '切换主账号'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busyAction !== null}
                        onClick={() => void triggerLaunchSlot(acc.email)}
                        title="使用此账号新开一个独立多开窗口"
                      >
                        {busyAction === 'launch' ? '启动中...' : '新开窗'}
                      </button>
                    </div>
                    <div style={{ display: 'inline-flex', gap: 4 }}>
                      <button
                        type="button"
                        className={`btn btn-sm ${acc.proxy_url ? 'btn-primary' : ''}`}
                        style={{ padding: '0 6px' }}
                        onClick={() => setProxyModalAccount(acc)}
                        title={
                          acc.proxy_url
                            ? `独立代理: ${formatProxyBadgeLabel(acc.proxy_url)}（点击修改，Fail-Closed 防串线）`
                            : '配置此账号的独立网络代理（默认跟随系统）'
                        }
                      >
                        <Globe size={12} />
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ padding: '0 6px' }}
                        disabled={busyAction !== null}
                        onClick={() => onRecheckAccount(acc.email)}
                        title="按需单次探活复核此账号可用状态"
                      >
                        <ShieldCheck size={12} />
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ padding: '0 6px' }}
                        onClick={() => setJsonModalTarget({ open: true, email: acc.email })}
                        title="查看、复制或下载此账号 JSON"
                      >
                        <Braces size={12} />
                      </button>
                      <button
                        type="button"
                        className={`btn btn-sm ${acc.has_totp ? 'btn-primary' : ''}`}
                        style={{ padding: '0 6px' }}
                        onClick={() => openTotpModal(acc.email)}
                        title={acc.has_totp ? '查看实时 2FA 验证码与备份码' : '配置并加密保存 2FA 密钥'}
                      >
                        <KeyRound size={12} />
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        style={{ padding: '0 6px' }}
                        onClick={() => setConfirmRemoveAccount(acc)}
                        title="永久移除此账号"
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <div style={{ overflowX: 'auto' }}>
            <table className="data-table">
              <thead>
                <tr>
                  <th>账号</th>
                  <th>当前状态</th>
                  <th>动态额度池与重置时间</th>
                  <th style={{ textAlign: 'right' }}>操作</th>
                </tr>
              </thead>
              <tbody>
                {healthyAccounts.map((acc) => {
                  const q = acc.quota;
                  const pools = resolveAccountPools(acc);
                  return (
                    <tr key={acc.email}>
                      <td>
                        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                          <span style={{ fontWeight: 600, color: 'var(--text-primary)' }}>
                            {acc.email}
                          </span>
                          {q?.plan_tier && <TierBadge tier={q.plan_tier} />}
                          <ModelCoverageBadge quota={q} baseline={modelBaseline} />
                        </div>
                        {acc.label && (
                          <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                            {acc.label}
                          </div>
                        )}
                        {acc.family_badge && (
                          <div style={{ marginTop: 4 }}>
                            <span
                              className={`family-align-pill ${
                                acc.family_badge.locked_pools && acc.family_badge.locked_pools.length > 0
                                  ? 'locked'
                                  : acc.family_badge.align_status === 'mismatch'
                                    ? 'warn'
                                    : 'aligned'
                              }`}
                            >
                              {acc.family_badge.group_name} · {acc.family_badge.manager_name} ({acc.family_badge.align_label})
                            </span>
                          </div>
                        )}
                      </td>
                      <td>
                        {acc.active_in_slots.length > 0 ? (
                          <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
                            {acc.active_in_slots.map((s) => (
                              <span key={s} className="badge badge-info">
                                {s}
                              </span>
                            ))}
                          </div>
                        ) : (
                          <span style={{ color: 'var(--text-muted)' }}>空闲</span>
                        )}
                      </td>
                      <td>
                        {pools.length === 0 ? (
                          <span style={{ color: 'var(--text-muted)' }}>待刷新</span>
                        ) : (
                          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 10 }}>
                            {pools.map((p) => (
                              <DynamicPoolPill key={`${p.bucket_id}-${p.window_label}`} pool={p} nowMs={nowMs} />
                            ))}
                          </div>
                        )}
                      </td>
                      <td style={{ textAlign: 'right' }}>
                        <div style={{ display: 'inline-flex', gap: 6 }}>
                          <button
                            type="button"
                            className={`btn btn-sm ${acc.proxy_url ? 'btn-primary' : ''}`}
                            onClick={() => setProxyModalAccount(acc)}
                            title={
                              acc.proxy_url
                                ? `独立代理: ${formatProxyBadgeLabel(acc.proxy_url)}`
                                : '配置独立网络代理'
                            }
                          >
                            <Globe size={12} />
                            <span>{acc.proxy_url ? formatProxyBadgeLabel(acc.proxy_url) : '代理'}</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busyAction !== null}
                            onClick={() => onRecheckAccount(acc.email)}
                            title="按需单次探活复核账号状态"
                          >
                            <ShieldCheck size={12} />
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => setJsonModalTarget({ open: true, email: acc.email })}
                            title="查看、复制或下载此账号 JSON"
                          >
                            <Braces size={12} />
                            <span>JSON</span>
                          </button>
                          <button
                            type="button"
                            className={`btn btn-sm ${acc.has_totp ? 'btn-primary' : ''}`}
                            onClick={() => openTotpModal(acc.email)}
                            title={acc.has_totp ? '查看实时 2FA 验证码与备份码' : '配置并加密保存 2FA 密钥'}
                          >
                            <KeyRound size={12} />
                            <span>2FA</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busyAction !== null}
                            onClick={() => triggerSwitchSlot('primary', acc.email, true)}
                            title="将主账号切换为此账号，并自动启动或重启主账号窗口使其立即生效"
                          >
                            {busyAction === 'switch' ? '切换中...' : '切换主账号'}
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busyAction !== null}
                            onClick={() => void triggerLaunchSlot(acc.email)}
                          >
                            {busyAction === 'launch' ? '启动中...' : '新开窗口'}
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm btn-danger"
                            onClick={() => setConfirmRemoveAccount(acc)}
                            title="永久移除此账号"
                          >
                            <Trash2 size={12} />
                          </button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}

        {/* Abnormal / Restricted Accounts — automatically sunk to bottom & collapsed */}
        {abnormalAccounts.length > 0 && (() => {
          const validationCount = abnormalAccounts.filter(
            (a) => a.tos_status === 'validation_required',
          ).length;
          const appealCount = abnormalAccounts.filter(
            (a) => a.tos_status === 'tos_violation' || a.tos_status === 'suspended',
          ).length;
          const totalLinkCount = validationCount + appealCount;
          return (
          <div style={{ marginTop: 14, paddingTop: 12, borderTop: '1px solid var(--border-subtle)' }}>
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                flexWrap: 'wrap',
              }}
            >
              <button
                type="button"
                onClick={handleToggleAbnormal}
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 6,
                  background: 'transparent',
                  border: 'none',
                  color: 'var(--text-muted)',
                  fontSize: 12,
                  cursor: 'pointer',
                  padding: 0,
                }}
              >
                {showAbnormal ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                <ShieldAlert size={13} color="var(--status-danger)" />
                <span>
                  不可用账号 ({abnormalAccounts.length}) — 已自动沉底并跳过调度
                </span>
                {linkBusyKey === 'expand:refresh' && (
                  <span className="badge badge-info" style={{ marginLeft: 4 }}>
                    自动续签链接中...
                  </span>
                )}
              </button>

              {totalLinkCount > 0 && (
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                  {validationCount > 0 && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busyAction !== null || linkBusyKey !== null}
                      onClick={() => handleBatchCopyLinks('validation')}
                      title="自动续签全部已过期的验证链接（3分钟保鲜期），按套餐优先级一键复制到剪贴板"
                    >
                      {copiedLinkKey === 'batch:validation' ? <Check size={12} /> : <Copy size={12} />}
                      <span>
                        {linkBusyKey === 'batch:validation'
                          ? '续签中...'
                          : copiedLinkKey === 'batch:validation'
                            ? '已复制验证链接'
                            : `复制全部验证链接 (${validationCount})`}
                      </span>
                    </button>
                  )}
                  {appealCount > 0 && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busyAction !== null || linkBusyKey !== null}
                      onClick={() => handleBatchCopyLinks('appeal')}
                      title="一键复制全部服务条款受限账号的官方申诉链接"
                    >
                      {copiedLinkKey === 'batch:appeal' ? <Check size={12} /> : <Copy size={12} />}
                      <span>
                        {linkBusyKey === 'batch:appeal'
                          ? '获取中...'
                          : copiedLinkKey === 'batch:appeal'
                            ? '已复制申诉链接'
                            : `复制全部申诉链接 (${appealCount})`}
                      </span>
                    </button>
                  )}
                </div>
              )}
            </div>

            {showAbnormal && (
              <div style={{ marginTop: 10, display: 'flex', flexDirection: 'column', gap: 6 }}>
                {abnormalAccounts.map((acc) => {
                  const isTosBanned =
                    acc.tos_status === 'tos_violation' || acc.tos_status === 'suspended';
                  const isValidationRequired = acc.tos_status === 'validation_required';
                  const isUnsupportedLocation = acc.tos_status === 'unsupported_location';
                  const isAuthExpired = acc.tos_status === 'auth_expired';
                  const isScopeOutdated = acc.tos_status === 'scope_outdated';
                  const isDisabledUnknown =
                    !isTosBanned &&
                    !isValidationRequired &&
                    !isUnsupportedLocation &&
                    !isAuthExpired &&
                    !isScopeOutdated;
                  const needsRelogin = isAuthExpired || isScopeOutdated || isDisabledUnknown;
                  const hasActionLinkFlow =
                    isValidationRequired || isTosBanned || isUnsupportedLocation;
                  const isRechecking = busyAction === `recheck:${acc.email}`;
                  const copyKey = `copy:${acc.email}`;
                  const openKey = `open:${acc.email}`;
                  const isCopying = linkBusyKey === copyKey;
                  const isOpening = linkBusyKey === openKey;
                  const isCopied = copiedLinkKey === copyKey;
                  const proxyState = proxyTestMap[acc.email.toLowerCase()];
                  const effectiveCheckedAt =
                    liveCheckedAtMap[acc.email.toLowerCase()] ?? acc.tos_checked_at;
                  const freshness = isValidationRequired
                    ? formatLinkCountdown(
                        acc.appeal_url ? effectiveCheckedAt : null,
                        nowMs,
                      )
                    : null;
                  return (
                    <div
                      key={acc.email}
                      className="sub-card"
                      style={{
                        display: 'flex',
                        flexDirection: 'column',
                        gap: isUnsupportedLocation ? 8 : 0,
                        padding: '8px 12px',
                        opacity: 0.92,
                      }}
                    >
                      <div
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          gap: 10,
                          flexWrap: 'wrap',
                        }}
                      >
                        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                          <span style={{ fontWeight: 500, color: 'var(--text-secondary)' }}>
                            {acc.email}
                          </span>
                          {acc.quota?.plan_tier && <TierBadge tier={acc.quota.plan_tier} />}
                          <span
                            className={`badge ${needsRelogin || isUnsupportedLocation ? 'badge-warn' : 'badge-danger'}`}
                            title={acc.tos_reason || undefined}
                          >
                            {isTosBanned
                              ? '服务条款受限'
                              : isValidationRequired
                                ? '需完成验证'
                                : isUnsupportedLocation
                                  ? '地区不支持'
                                  : isAuthExpired
                                    ? '凭证过期'
                                    : isScopeOutdated
                                      ? '缺 aicode 权限'
                                      : '已停用 / 需重登'}
                          </span>
                          {freshness && (
                            <span
                              className={`badge ${freshness.fresh ? 'badge-ok' : 'badge-neutral'}`}
                              title="Google 验证链接约 3-5 分钟失效；到期后点击复制或去验证会自动实时续签最新链接"
                            >
                              {freshness.label}
                            </span>
                          )}
                        </div>
                        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                          {isUnsupportedLocation && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={Boolean(proxyState?.loading)}
                              onClick={() => void handleTestAccountProxy(acc)}
                              title="仅检测当前账号代理出口 IP（零 Google 请求）"
                            >
                              {proxyState?.loading ? (
                                <Loader2 size={12} className="spin" />
                              ) : (
                                <Wifi size={12} />
                              )}
                              <span>{proxyState?.loading ? '检测中...' : '检测出口 IP'}</span>
                            </button>
                          )}
                          {hasActionLinkFlow && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busyAction !== null || linkBusyKey !== null}
                              onClick={() => handleAccountActionLink(acc, 'copy')}
                              title={
                                isUnsupportedLocation
                                  ? '复制 Google 账号地区变更申请链接'
                                  : isValidationRequired
                                    ? '复制最新验证链接（超 3 分钟自动向 Google 实时续签后再复制）'
                                    : '复制官方申诉链接（若缺失则自动探活补全）'
                              }
                            >
                              {isCopied ? <Check size={12} /> : <Copy size={12} />}
                              <span>
                                {isCopying
                                  ? isValidationRequired
                                    ? '续签中...'
                                    : '获取中...'
                                  : isCopied
                                    ? '已复制'
                                    : isUnsupportedLocation
                                      ? '复制地区申请链接'
                                      : isValidationRequired
                                        ? '复制验证链接'
                                        : '复制申诉链接'}
                              </span>
                            </button>
                          )}
                          {hasActionLinkFlow && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busyAction !== null || linkBusyKey !== null}
                              onClick={() => handleAccountActionLink(acc, 'open')}
                              title={
                                isUnsupportedLocation
                                  ? '在浏览器打开 Google 账号地区变更申请页'
                                  : isValidationRequired
                                    ? '在浏览器打开验证页（链接过期时自动先续签再打开）'
                                    : '在浏览器打开官方申诉页'
                              }
                            >
                              <ExternalLink size={12} />
                              <span>
                                {isOpening
                                  ? '续签中...'
                                  : isUnsupportedLocation
                                    ? '打开地区申请'
                                    : isValidationRequired
                                      ? '去验证'
                                      : '官方申诉'}
                              </span>
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busyAction !== null || linkBusyKey !== null}
                            onClick={() => onRecheckAccount(acc.email)}
                            title="仅对当前单个账号执行只读检测，不影响其他账号"
                          >
                            <RefreshCw size={12} className={isRechecking ? 'spin' : undefined} />
                            <span>{isRechecking ? '检测中...' : '重新检测'}</span>
                          </button>
                          {needsRelogin && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busyAction !== null || linkBusyKey !== null}
                              onClick={onOAuthLogin}
                              title={
                                isScopeOutdated
                                  ? '当前 Token 缺少 aicode 权限，切入新版客户端会自动退登，点击重新走 Google OAuth 登录补齐'
                                  : '凭证已失效或停用，点击重新走 Google OAuth 登录以恢复该账号'
                              }
                            >
                              <KeyRound size={12} />
                              <span>重新登录</span>
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => setJsonModalTarget({ open: true, email: acc.email })}
                            title="查看、复制或下载此账号 JSON"
                          >
                            <Braces size={12} />
                            <span>JSON</span>
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm btn-danger"
                            onClick={() => setConfirmRemoveAccount(acc)}
                            title="永久移除此账号"
                          >
                            <Trash2 size={12} />
                          </button>
                        </div>
                      </div>
                      {isUnsupportedLocation && (
                        <div
                          style={{
                            display: 'flex',
                            alignItems: 'center',
                            justifyContent: 'space-between',
                            gap: 8,
                            flexWrap: 'wrap',
                            fontSize: 11.5,
                            color: 'var(--text-secondary)',
                            paddingTop: 4,
                            borderTop: '1px solid var(--border-subtle)',
                          }}
                        >
                          <span>账号关联地区不受支持，非代理问题时需提交地区变更申请</span>
                          {proxyState?.result && (
                            <span
                              className={`badge ${proxyState.result.ok ? 'badge-ok' : 'badge-danger'}`}
                              style={{ maxWidth: '100%', whiteSpace: 'normal', wordBreak: 'break-all' }}
                            >
                              {proxyState.result.ok
                                ? formatProxyEgressSummary(proxyState.result)
                                : proxyState.result.error || '出口 IP 检测失败'}
                            </span>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
          );
        })()}
      </section>

      {/* Switch Account Modal */}
      {switchModalSlot && (
        <div
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 50,
            background: 'rgba(15, 23, 42, 0.36)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setSwitchModalSlot(null)}
        >
          <div
            className="card"
            style={{ width: 460, maxHeight: '72vh', overflowY: 'auto', boxShadow: 'var(--shadow-modal)' }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-header">
              <div className="section-title">
                <ArrowRightLeft size={15} color="var(--accent-primary)" />
                <span>
                  选择要切换至「{switchModalSlot === 'primary' ? '主账号窗口' : switchModalSlot}」的账号
                </span>
              </div>
              <button type="button" className="btn btn-sm" onClick={() => setSwitchModalSlot(null)}>
                <X size={13} />
              </button>
            </div>
            <div
              className="sub-card"
              style={{
                marginBottom: 10,
                padding: '8px 10px',
                fontSize: 11.5,
                color: 'var(--text-secondary)',
                display: 'flex',
                flexDirection: 'column',
                gap: 6,
              }}
            >
              <label style={{ display: 'flex', alignItems: 'center', gap: 8, cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={restartWindowOnSwitch}
                  onChange={(e) => setRestartWindowOnSwitch(e.target.checked)}
                />
                <strong style={{ color: 'var(--text-primary)' }}>
                  {switchModalSlot === 'primary'
                    ? '切换后自动启动 / 重启主账号窗口（推荐，立即生效）'
                    : `切换后自动启动或在未热重载时重启「${switchModalSlot}」（推荐，确保立即生效）`}
                </strong>
              </label>
              <span style={{ color: 'var(--text-muted)' }}>
                {switchModalSlot === 'primary'
                  ? '主窗未运行时将直接启动，运行中则平滑重启生效（绝不影响其他多开副窗）；切换后自动核验真实登录态。'
                  : '副窗未运行时将直接启动；运行中先尝试原地热切 2.5 秒，若未热加载则仅重启此副窗（绝不影响其他窗口）。'}
              </span>
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {healthyAccounts.map((a) => (
                <button
                  key={a.email}
                  type="button"
                  className="btn"
                  style={{
                    height: 'auto',
                    padding: '9px 12px',
                    justifyContent: 'space-between',
                    textAlign: 'left',
                  }}
                  onClick={() => {
                    const target = switchModalSlot;
                    setSwitchModalSlot(null);
                    triggerSwitchSlot(target, a.email, restartWindowOnSwitch);
                  }}
                >
                  <div>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                      <span style={{ fontWeight: 600 }}>{a.email}</span>
                      {a.quota?.plan_tier && <TierBadge tier={a.quota.plan_tier} />}
                      <ModelCoverageBadge quota={a.quota} baseline={modelBaseline} compact />
                    </div>
                    <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                      {(() => {
                        const pools = resolveAccountPools(a).slice(0, 4);
                        if (pools.length === 0) return '配额待刷新';
                        return pools
                          .map((p) => `${p.name} ${p.window_label} ${Math.round(p.remaining_pct)}%`)
                          .join(' · ');
                      })()}
                    </div>
                  </div>
                  <span className="badge badge-info">切换</span>
                </button>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* Confirm restart window when busy (works for both primary & slot-N) */}
      {confirmBusySwitch && (
        <div
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 60,
            background: 'rgba(15, 23, 42, 0.42)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setConfirmBusySwitch(null)}
        >
          <div
            className="card"
            style={{ width: 440, boxShadow: 'var(--shadow-modal)', display: 'flex', flexDirection: 'column', gap: 12 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-title">
              <AlertTriangle size={16} color="var(--status-warn)" />
              <span>{confirmBusySwitch.displayName}当前有对话正在运行</span>
            </div>
            <p style={{ fontSize: 12.5, color: 'var(--text-secondary)', lineHeight: 1.6 }}>
              将 <strong>{confirmBusySwitch.displayName}</strong> 切换至{' '}
              <strong>{confirmBusySwitch.email}</strong> 可能需要退出并重启该窗口才会生效，是否立即重启？（绝不影响其他窗口）
              {confirmBusySwitch.slotId === 'primary' && (
                <div style={{ marginTop: 8, color: 'var(--status-warn)', fontWeight: 500 }}>
                  主窗共享本机历史会话目录，切号后请新开会话，切勿在上一账号的旧会话中继续发消息。
                </div>
              )}
            </p>
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  const target = confirmBusySwitch;
                  setConfirmBusySwitch(null);
                  onSwitchSlot(target.slotId, target.email, false);
                }}
              >
                仅写凭据（稍后手动重启）
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  const target = confirmBusySwitch;
                  setConfirmBusySwitch(null);
                  onSwitchSlot(target.slotId, target.email, true);
                }}
              >
                立即重启该窗口切换
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Confirm permanent account removal modal */}
      {confirmRemoveAccount && (
        <div
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 65,
            background: 'rgba(15, 23, 42, 0.46)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setConfirmRemoveAccount(null)}
        >
          <div
            className="card"
            style={{
              width: 440,
              boxShadow: 'var(--shadow-modal)',
              display: 'flex',
              flexDirection: 'column',
              gap: 12,
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-title">
              <Trash2 size={16} color="var(--status-danger)" />
              <span>确认彻底移除此账号？</span>
            </div>
            <div
              className="sub-card"
              style={{
                padding: '10px 12px',
                display: 'flex',
                flexDirection: 'column',
                gap: 6,
              }}
            >
              <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                <strong style={{ fontSize: 13, color: 'var(--text-primary)' }}>
                  {confirmRemoveAccount.email}
                </strong>
                {confirmRemoveAccount.quota?.plan_tier && (
                  <TierBadge tier={confirmRemoveAccount.quota.plan_tier} />
                )}
              </div>
              {confirmRemoveAccount.has_totp && (
                <div style={{ fontSize: 11.5, color: 'var(--status-warn)', fontWeight: 500 }}>
                  注意：该账号已绑定 2FA 密钥与备份码，移除后将一并清除。
                </div>
              )}
              {confirmRemoveAccount.active_in_slots.length > 0 && (
                <div style={{ fontSize: 11.5, color: 'var(--status-warn)' }}>
                  当前正在 {confirmRemoveAccount.active_in_slots.join('、')} 中使用，建议移除后顺手为该窗口切换其他账号。
                </div>
              )}
            </div>
            <p style={{ fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.6, margin: 0 }}>
              {(() => {
                const ps = snapshot.settings.peer_sync;
                const cloudConfigured =
                  ps?.sync_mode === 'cloud' &&
                  Boolean(ps.cloud_relay_url?.trim()) &&
                  Boolean((ps.cloud_sync_code || ps.local_sync_code || '').trim());
                const directConfigured =
                  Boolean(ps?.peer_addr?.trim() && ps?.peer_sync_code?.trim()) ||
                  Boolean(ps?.accept_incoming);
                const sshConfigured = Boolean(snapshot.settings.ssh_sync?.remote_host?.trim());

                if (cloudConfigured) {
                  return (
                    <>
                      执行真删除后，本机将清除该账号的 OAuth 凭证并写入防恢复删除标记：下次云端加密同步时，会自动从同一同步码下的其他已关联设备同步移除，且
                      <strong>不会被同步或历史扫描重新导入</strong>。如日后需要，可随时通过「添加账号」重新导入。
                    </>
                  );
                }
                if (directConfigured || sshConfigured) {
                  return (
                    <>
                      执行真删除后，本机将清除该账号的 OAuth 凭证并写入防恢复删除标记：下次与对端设备同步时会自动同步移除，且
                      <strong>不会被同步或历史扫描重新导入</strong>。如日后需要，可随时通过「添加账号」重新导入。
                    </>
                  );
                }
                return (
                  <>
                    执行真删除后，本机将彻底清除该账号的 OAuth 凭证并写入防恢复标记，
                    <strong>不会再被历史扫描自动重新导入</strong>（若日后启用多设备同步，该删除标记也会一并同步生效）。如日后需要，可随时通过「添加账号」重新导入。
                  </>
                );
              })()}
            </p>
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 2 }}>
              <button
                type="button"
                className="btn"
                onClick={() => setConfirmRemoveAccount(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn btn-danger"
                style={{
                  background: 'var(--status-danger)',
                  borderColor: 'var(--status-danger)',
                  color: '#ffffff',
                  fontWeight: 600,
                }}
                onClick={() => {
                  const targetEmail = confirmRemoveAccount.email;
                  setConfirmRemoveAccount(null);
                  onRemoveAccount(targetEmail);
                }}
              >
                <Trash2 size={13} />
                <span>确认彻底移除</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Confirm Primary Window Switch Modal */}
      {confirmPrimarySwitch && (
        <div
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 65,
            background: 'rgba(15, 23, 42, 0.42)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setConfirmPrimarySwitch(null)}
        >
          <div
            className="card"
            style={{ width: 460, maxWidth: '92vw', boxShadow: 'var(--shadow-modal)', display: 'flex', flexDirection: 'column', gap: 12 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <ShieldAlert size={16} color="var(--status-warn)" />
                <span>确认切换主账号窗口</span>
              </div>
              <button type="button" className="btn btn-sm" onClick={() => setConfirmPrimarySwitch(null)}>
                <X size={13} />
              </button>
            </div>
            <div
              className="sub-card"
              style={{
                padding: '10px 12px',
                fontSize: 12.5,
                lineHeight: 1.6,
                color: 'var(--text-secondary)',
                borderColor: 'rgba(217, 119, 6, 0.35)',
                background: 'rgba(217, 119, 6, 0.06)',
              }}
            >
              即将把主账号窗口切换至 <strong style={{ color: 'var(--text-primary)' }}>{confirmPrimarySwitch.email}</strong>。
              主窗共享本机历史会话目录，<strong>切号后请新开会话，切勿在上一账号的旧会话中继续发消息</strong>（避免跨号复用轨迹触发风控）。
            </div>
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button type="button" className="btn" onClick={() => setConfirmPrimarySwitch(null)}>
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  const target = confirmPrimarySwitch;
                  setConfirmPrimarySwitch(null);
                  onSwitchSlot(target.slotId, target.email, target.restart);
                }}
              >
                <ArrowRightLeft size={13} />
                <span>我已了解，确认切换</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Confirm Close Primary Window Modal */}
      {confirmClosePrimary && (
        <div
          role="dialog"
          aria-modal="true"
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 66,
            background: 'rgba(15, 23, 42, 0.42)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setConfirmClosePrimary(null)}
        >
          <div
            className="card"
            style={{ width: 450, maxWidth: '92vw', boxShadow: 'var(--shadow-modal)', display: 'flex', flexDirection: 'column', gap: 12 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <AlertTriangle size={16} color="var(--status-danger)" />
                <span>确认关闭官方主账号窗口</span>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                aria-label="关闭弹窗"
                onClick={() => setConfirmClosePrimary(null)}
              >
                <X size={13} />
              </button>
            </div>
            <div
              className="sub-card"
              style={{
                padding: '10px 12px',
                fontSize: 12.5,
                lineHeight: 1.6,
                color: 'var(--text-secondary)',
                borderColor: confirmClosePrimary.busy
                  ? 'rgba(220, 38, 38, 0.38)'
                  : 'rgba(217, 119, 6, 0.35)',
                background: confirmClosePrimary.busy
                  ? 'rgba(239, 68, 68, 0.06)'
                  : 'rgba(245, 158, 11, 0.06)',
              }}
            >
              <div>
                即将关闭正在运行的官方 Antigravity 主账号窗口
                {confirmClosePrimary.email ? (
                  <>
                    （<strong style={{ color: 'var(--text-primary)' }}>{confirmClosePrimary.email}</strong>）
                  </>
                ) : null}
                。仅终止主窗及其独立语言服务，绝不影响其他已打开的隔离副窗。
              </div>
              {confirmClosePrimary.busy && (
                <div style={{ marginTop: 6, color: 'var(--status-danger)', fontWeight: 600 }}>
                  当前检测到 {confirmClosePrimary.activeCount || 1} 个对话正在运行，直接关闭将中断正在进行的生成任务。
                </div>
              )}
            </div>
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button type="button" className="btn" onClick={() => setConfirmClosePrimary(null)}>
                取消
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => {
                  const target = confirmClosePrimary;
                  setConfirmClosePrimary(null);
                  onCloseInstance(target.slotId, target.pid);
                }}
              >
                <X size={13} />
                <span>确认关闭主窗</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Confirm Global CLI Switch Modal */}
      {confirmCliSwitchEmail && (
        <div
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 65,
            background: 'rgba(15, 23, 42, 0.42)',
            backdropFilter: 'blur(2px)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onClick={() => setConfirmCliSwitchEmail(null)}
        >
          <div
            className="card"
            style={{ width: 470, maxWidth: '92vw', boxShadow: 'var(--shadow-modal)', display: 'flex', flexDirection: 'column', gap: 12 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <ShieldAlert size={16} color="var(--status-warn)" />
                <span>确认切换全局 CLI 账号</span>
              </div>
              <button type="button" className="btn btn-sm" onClick={() => setConfirmCliSwitchEmail(null)}>
                <X size={13} />
              </button>
            </div>
            <div
              className="sub-card"
              style={{
                padding: '10px 12px',
                fontSize: 12.5,
                lineHeight: 1.6,
                color: 'var(--text-secondary)',
                borderColor: 'rgba(217, 119, 6, 0.35)',
                background: 'rgba(217, 119, 6, 0.06)',
              }}
            >
              即将切换全局 <span className="mono">agy</span> CLI 凭据至{' '}
              <strong style={{ color: 'var(--text-primary)' }}>{confirmCliSwitchEmail}</strong>。
              全局 CLI 共享本机历史会话目录，<strong>切号后请新开 CLI 会话，切勿使用 --conversation 续聊上一账号历史对话</strong>。
              {(() => {
                const primEmail = instanceBySlot.get('primary')?.running
                  ? instanceBySlot.get('primary')?.email
                  : null;
                if (primEmail && primEmail.toLowerCase() !== confirmCliSwitchEmail.toLowerCase()) {
                  return (
                    <div style={{ marginTop: 6, color: 'var(--status-warn)', fontWeight: 600 }}>
                      当前桌面主窗运行账号为 {primEmail}，与目标 CLI 账号不一致；如需长期并用不同账号，建议优先使用独立 cli-* 隔离槽位。
                    </div>
                  );
                }
                return null;
              })()}
            </div>
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
              <button type="button" className="btn" onClick={() => setConfirmCliSwitchEmail(null)}>
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => {
                  const targetEmail = confirmCliSwitchEmail;
                  setConfirmCliSwitchEmail(null);
                  executeSwitchCliAccount(targetEmail);
                }}
              >
                <ArrowRightLeft size={13} />
                <span>确认切换 CLI 凭据</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Add Account Modal */}
      {showAddModal && (
        <AddAccountModal
          busyAction={busyAction}
          onOAuthLogin={onOAuthLogin}
          onMigrateLegacy={onMigrateLegacy}
          onImported={onAccountsImported}
          onRecheckAccount={onRecheckAccount}
          onNotify={onNotify}
          onRefreshDashboard={onRefreshDashboard}
          onClose={() => setShowAddModal(false)}
        />
      )}

      {/* Restricted Account Launch/Switch Guard Modal */}
      {restrictedGuard && (
        <RestrictedAccountModal
          account={restrictedGuard.account}
          action={restrictedGuard.action}
          slotId={restrictedGuard.slotId}
          reasonOverride={restrictedGuard.reasonOverride}
          onRecheck={onRecheckAccount}
          onOAuthLogin={() => {
            setRestrictedGuard(null);
            onOAuthLogin();
          }}
          onForceProceed={() => {
            const target = restrictedGuard;
            setRestrictedGuard(null);
            if (target.action === 'launch') {
              void triggerLaunchSlot(target.account.email, true);
            } else {
              triggerSwitchSlot(
                target.slotId || 'primary',
                target.account.email,
                target.restart ?? true,
                true,
              );
            }
          }}
          onClose={() => setRestrictedGuard(null)}
          onNotify={onNotify}
        />
      )}

      {/* View / Copy / Download Account JSON Modal */}
      {jsonModalTarget.open && (
        <AccountJsonModal
          email={jsonModalTarget.email}
          onClose={() => setJsonModalTarget({ open: false, email: null })}
          onNotify={(msg) => onAccountsImported(msg)}
        />
      )}
      {/* 2FA TOTP Modal */}
      {totpModal && (
        <TotpVaultModal
          email={totpModal.email}
          initialSecret={totpModal.totp_secret}
          initialBackupCodes={totpModal.backup_codes}
          onSave={async (secret, codes) => {
            await api.saveAccount2FA(totpModal.email, secret, codes);
            setTotpModal(null);
            onRefreshQuotas(true);
          }}
          onClose={() => setTotpModal(null)}
        />
      )}
      {/* One-Way Conversation Migration Modal with Equal-Length UUID Rewrite */}
      {showMigrateConvModal && (
        <div
          role="dialog"
          aria-modal="true"
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 90,
            background: 'rgba(15, 23, 42, 0.48)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            padding: 16,
          }}
          onClick={() => !migBusy && setShowMigrateConvModal(false)}
        >
          <div
            className="card"
            style={{ width: '100%', maxWidth: 480, display: 'flex', flexDirection: 'column', gap: 14 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, fontWeight: 600, fontSize: 15 }}>
                <FolderSync size={16} color="var(--accent-primary)" />
                <span>单向迁移对话历史</span>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                disabled={migBusy}
                onClick={() => setShowMigrateConvModal(false)}
                aria-label="关闭"
              >
                <X size={13} />
              </button>
            </div>

            <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
              采用只读单向复制，不修改也不删除来源目录备份，不建立任何双向软链接。迁移后如需在目标窗口看到列表，重启一次目标窗口即可。
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
              <label style={{ display: 'flex', flexDirection: 'column', gap: 4, fontSize: 12 }}>
                <span style={{ color: 'var(--text-muted)' }}>来源目录</span>
                <select
                  className="input"
                  value={migSourceId}
                  disabled={migBusy}
                  onChange={(e) => setMigSourceId(e.target.value)}
                >
                  {convSources.length === 0 ? (
                    <option value="primary">主账号窗口 (primary)</option>
                  ) : (
                    convSources.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.label} · {s.conversation_count} 条对话
                      </option>
                    ))
                  )}
                </select>
              </label>

              <label style={{ display: 'flex', flexDirection: 'column', gap: 4, fontSize: 12 }}>
                <span style={{ color: 'var(--text-muted)' }}>目标账号</span>
                <select
                  className="input"
                  value={migTargetId}
                  disabled={migBusy}
                  onChange={(e) => setMigTargetId(e.target.value)}
                >
                  <option value="primary">主账号窗口 (primary)</option>
                  {healthyAccounts.map((a) => (
                    <option key={a.email} value={a.email}>
                      {a.email}
                    </option>
                  ))}
                </select>
              </label>

              <label
                style={{
                  display: 'flex',
                  alignItems: 'flex-start',
                  gap: 8,
                  padding: '8px 10px',
                  borderRadius: 8,
                  background: 'var(--bg-surface-muted)',
                  border: '1px solid var(--border-subtle)',
                  fontSize: 12,
                  cursor: migBusy ? 'not-allowed' : 'pointer',
                }}
              >
                <input
                  type="checkbox"
                  checked={migRewriteIds}
                  disabled={migBusy}
                  onChange={(e) => setMigRewriteIds(e.target.checked)}
                  style={{ marginTop: 2 }}
                />
                <span style={{ lineHeight: 1.5, color: 'var(--text-secondary)' }}>
                  自动重写全新对话 ID（等长替换 cascade_id 与 trajectory_id，不破坏二进制格式且不重复计算费用，推荐）
                </span>
              </label>
            </div>

            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 4 }}>
              <button
                type="button"
                className="btn"
                disabled={migBusy}
                onClick={() => setShowMigrateConvModal(false)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={migBusy || !migSourceId || !migTargetId}
                onClick={handleRunMigrateConversations}
              >
                <FolderSync size={13} />
                <span>{migBusy ? '迁移中...' : '开始单向迁移'}</span>
              </button>
            </div>
          </div>
        </div>
      )}
      {/* Per-Account Proxy Modal */}
      {proxyModalAccount && (
        <AccountProxyModal
          email={proxyModalAccount.email}
          initialProxy={proxyModalAccount.proxy_url}
          onSaved={async () => {
            await onRefreshDashboard();
          }}
          onClose={() => setProxyModalAccount(null)}
          onNotify={onNotify}
        />
      )}
    </div>
  );
}

function normalizeAndSortPools(pools: NamedQuotaPool[]): NamedQuotaPool[] {
  const familyRank = (p: NamedQuotaPool): number => {
    const n = p.name.toLowerCase();
    const b = p.bucket_id.toLowerCase();
    if (n.includes('gemini') || b.includes('gemini')) return 0;
    if (n.includes('claude') || n.includes('3p') || b.startsWith('3p-') || b.includes('3p')) return 1;
    if (n.includes('argon') || b.includes('argon')) return 2;
    return 3;
  };
  const winRank = (w: string): number => (w === '5h' ? 0 : w === '7d' ? 1 : 2);
  return pools
    .map((p) => (p.name === 'Claude/GPT' ? { ...p, name: 'Claude' } : p))
    .sort(
      (a, b) =>
        familyRank(a) - familyRank(b) ||
        winRank(a.window_label) - winRank(b.window_label) ||
        a.name.localeCompare(b.name) ||
        a.bucket_id.localeCompare(b.bucket_id),
    );
}

function resolveAccountPools(acc: AccountView): NamedQuotaPool[] {
  const q = acc.quota;
  if (!q) return [];
  if (q.pools && q.pools.length > 0) return normalizeAndSortPools(q.pools);
  return normalizeAndSortPools([
    ...(q.five_hour.status !== 'unknown'
      ? [{ name: 'Gemini', bucket_id: 'gemini-5h', window_label: '5h', remaining_pct: q.five_hour.remaining_pct, reset_time: q.five_hour.reset_time, status: q.five_hour.status }]
      : []),
    ...(q.seven_day.status !== 'unknown'
      ? [{ name: 'Gemini', bucket_id: 'gemini-weekly', window_label: '7d', remaining_pct: q.seven_day.remaining_pct, reset_time: q.seven_day.reset_time, status: q.seven_day.status }]
      : []),
    ...(q.claude.status !== 'unknown'
      ? [{ name: 'Claude', bucket_id: '3p', window_label: '5h/7d', remaining_pct: q.claude.remaining_pct, reset_time: q.claude.reset_time, status: q.claude.status }]
      : []),
  ]);
}

function DynamicPoolPill({
  pool,
  nowMs,
  compact = false,
}: {
  pool: NamedQuotaPool;
  nowMs: number;
  compact?: boolean;
}) {
  const rounded = Math.round(pool.remaining_pct);
  const col = pctColor(rounded);
  const reset = formatResetCountdown(pool.reset_time, pool.remaining_pct, nowMs);
  const resetColor =
    reset?.tone === 'soon'
      ? 'var(--accent-primary)'
      : reset?.tone === 'stale'
        ? 'var(--status-warn)'
        : 'var(--text-muted)';
  return (
    <div
      style={{
        minWidth: compact ? 0 : 108,
        padding: compact ? '5px 7px' : '5px 8px',
        borderRadius: 8,
        background: compact ? 'var(--bg-surface)' : 'var(--bg-surface-muted)',
        border: '1px solid var(--border-subtle)',
      }}
      title={reset ? `${pool.name} (${pool.window_label}) · ${reset.exact}` : `${pool.name} (${pool.window_label})`}
    >
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 4, fontSize: 11 }}>
        <span
          style={{
            color: 'var(--text-secondary)',
            fontWeight: 500,
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap',
          }}
        >
          {pool.name} {pool.window_label}
        </span>
        <strong style={{ color: col, flexShrink: 0 }}>{rounded}%</strong>
      </div>
      <div className="progress-track" style={{ marginTop: 4, height: 4 }}>
        <div className="progress-fill" style={{ width: `${rounded}%`, background: col }} />
      </div>
      {reset && (
        <div
          style={{
            fontSize: 10,
            color: resetColor,
            marginTop: 3,
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap',
          }}
        >
          {reset.label}
        </div>
      )}
    </div>
  );
}
