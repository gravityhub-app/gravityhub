import { useEffect, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Copy,
  ExternalLink,
  Globe,
  KeyRound,
  Loader2,
  RefreshCw,
  ShieldAlert,
  Wifi,
  X,
} from 'lucide-react';
import { api } from '../api';
import type { AccountView, ProxyTestResult } from '../types';
import { TierBadge } from './TierBadge';

export const COUNTRY_ASSOCIATION_URL = 'https://policies.google.com/country-association-form';

export const RESTRICTED_TOS_STATUSES = [
  'validation_required',
  'unsupported_location',
  'scope_outdated',
  'auth_expired',
  'tos_violation',
  'suspended',
] as const;

export type RestrictedTosStatus = (typeof RESTRICTED_TOS_STATUSES)[number];

export function isRestrictedTosStatus(status?: string | null): boolean {
  if (!status) return false;
  return (RESTRICTED_TOS_STATUSES as readonly string[]).includes(status);
}

export function parseAccountRestrictedError(
  err: unknown,
): { status: string; reason: string } | null {
  const text = err instanceof Error ? err.message : String(err ?? '');
  const idx = text.indexOf('ACCOUNT_RESTRICTED:');
  if (idx < 0) return null;
  const body = text.slice(idx + 'ACCOUNT_RESTRICTED:'.length).trim();
  const sep = body.indexOf(':');
  if (sep < 0) {
    return { status: body || 'validation_required', reason: body };
  }
  return {
    status: body.slice(0, sep).trim(),
    reason: body.slice(sep + 1).trim(),
  };
}

export function formatProxyEgressSummary(res: ProxyTestResult): string {
  const modeLabel =
    res.proxy_mode === 'direct'
      ? '直连'
      : res.proxy_mode === 'custom'
        ? '独立代理'
        : '系统代理';
  const loc = [res.egress_country, res.egress_region].filter(Boolean).join(' / ');
  const parts: string[] = [];
  if (res.egress_ip) {
    parts.push(`${res.egress_ip}${loc ? ` (${loc})` : ''}`);
  } else if (loc) {
    parts.push(loc);
  } else {
    parts.push('已连通');
  }
  parts.push(modeLabel);
  if (res.latency_ms > 0) parts.push(`${res.latency_ms}ms`);
  return parts.join(' · ');
}

export function getRestrictedMeta(status: string, reason?: string | null): {
  badgeLabel: string;
  badgeClass: string;
  title: string;
  description: string;
  copyLabel: string;
  openLabel: string;
} {
  switch (status) {
    case 'unsupported_location':
      return {
        badgeLabel: '地区不支持',
        badgeClass: 'badge-warn',
        title: '账号关联地区不受支持',
        description: '账号关联地区不受支持，非代理问题时需提交地区变更申请',
        copyLabel: '复制地区申请链接',
        openLabel: '打开地区申请',
      };
    case 'validation_required':
      return {
        badgeLabel: '需完成验证',
        badgeClass: 'badge-danger',
        title: '账号需完成身份验证',
        description:
          reason || 'Google 要求完成账号身份验证后才能进入工作台，请先完成验证再重新检测。',
        copyLabel: '复制验证链接',
        openLabel: '打开去验证',
      };
    case 'scope_outdated':
      return {
        badgeLabel: '缺 aicode 权限',
        badgeClass: 'badge-warn',
        title: '缺少 aicode 授权权限',
        description:
          reason || '缺少 aicode 授权权限，切入新版客户端会自动退出登录，需重新 OAuth 登录补齐。',
        copyLabel: '',
        openLabel: '',
      };
    case 'auth_expired':
      return {
        badgeLabel: '凭证过期',
        badgeClass: 'badge-warn',
        title: '登录凭证已过期',
        description: reason || '该账号的 OAuth 登录凭证已过期，需重新进行 Google OAuth 登录。',
        copyLabel: '',
        openLabel: '',
      };
    case 'tos_violation':
    case 'suspended':
    default:
      return {
        badgeLabel: '服务条款受限',
        badgeClass: 'badge-danger',
        title: '账号服务条款受限',
        description:
          reason || '该账号受到 Google 服务条款限制，暂无法进入工作台，请通过官方申诉表单处理。',
        copyLabel: '复制申诉链接',
        openLabel: '打开官方申诉',
      };
  }
}

async function copyToClipboard(text: string): Promise<void> {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Fallback for WebView environments without async clipboard permission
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

interface RestrictedAccountPanelProps {
  account: AccountView;
  reasonOverride?: string | null;
  onRecheck: (email: string) => Promise<void> | void;
  onOAuthLogin?: () => Promise<void> | void;
  onNotify?: (msg: string) => void;
  onRecovered?: () => void;
  compact?: boolean;
}

export function RestrictedAccountPanel({
  account,
  reasonOverride,
  onRecheck,
  onOAuthLogin,
  onNotify,
  onRecovered,
  compact = false,
}: RestrictedAccountPanelProps) {
  const status = account.tos_status;
  const meta = getRestrictedMeta(status, reasonOverride ?? account.tos_reason);
  const isUnsupported = status === 'unsupported_location';
  const isValidation = status === 'validation_required';
  const isTos = status === 'tos_violation' || status === 'suspended';
  const needsRelogin = status === 'scope_outdated' || status === 'auth_expired';
  const hasLink = isUnsupported || isValidation || isTos;

  const initialUrl = isUnsupported
    ? account.appeal_url || COUNTRY_ASSOCIATION_URL
    : account.appeal_url || '';

  const [actionUrl, setActionUrl] = useState<string>(initialUrl);
  const [linkBusy, setLinkBusy] = useState<'copy' | 'open' | null>(null);
  const [copied, setCopied] = useState(false);
  const [rechecking, setRechecking] = useState(false);
  const [proxyTesting, setProxyTesting] = useState(false);
  const [proxyResult, setProxyResult] = useState<ProxyTestResult | null>(null);

  useEffect(() => {
    setActionUrl(
      status === 'unsupported_location'
        ? account.appeal_url || COUNTRY_ASSOCIATION_URL
        : account.appeal_url || '',
    );
    setProxyResult(null);
  }, [account.email, account.appeal_url, status]);

  const resolveLink = async (mode: 'copy' | 'open'): Promise<string | null> => {
    if (isUnsupported) {
      return actionUrl || COUNTRY_ASSOCIATION_URL;
    }
    setLinkBusy(mode);
    try {
      const res = await api.getAccountActionLink(account.email, false);
      if (res.kind === 'ok') {
        onNotify?.(res.message || `复核通过：${account.email} 已恢复可用`);
        onRecovered?.();
        return null;
      }
      if (res.url) {
        setActionUrl(res.url);
        return res.url;
      }
      onNotify?.(res.message || `未获取到 ${account.email} 的有效链接`);
      return null;
    } catch (err) {
      onNotify?.(`获取链接失败: ${String(err)}`);
      return null;
    } finally {
      setLinkBusy(null);
    }
  };

  const handleCopy = async () => {
    const url = await resolveLink('copy');
    if (!url) return;
    await copyToClipboard(url);
    setCopied(true);
    onNotify?.(
      isUnsupported
        ? '已复制地区变更申请链接'
        : isValidation
          ? `已复制 ${account.email} 的验证链接`
          : `已复制 ${account.email} 的官方申诉链接`,
    );
    window.setTimeout(() => setCopied(false), 2200);
  };

  const handleOpen = async () => {
    const url = await resolveLink('open');
    if (!url) return;
    await api.openExternalUrl(url);
  };

  const handleTestProxy = async () => {
    setProxyTesting(true);
    try {
      const res = await api.testAccountProxy(account.proxy_url ?? null);
      setProxyResult(res);
    } catch (err) {
      setProxyResult({
        ok: false,
        proxy_mode: account.proxy_url ? 'custom' : 'system',
        normalized_proxy: account.proxy_url ?? null,
        latency_ms: 0,
        egress_ip: null,
        http_status: null,
        error: String(err),
      });
    } finally {
      setProxyTesting(false);
    }
  };

  const handleRecheck = async () => {
    setRechecking(true);
    try {
      await onRecheck(account.email);
    } finally {
      setRechecking(false);
    }
  };

  return (
    <div
      className="sub-card"
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: compact ? 8 : 10,
        padding: compact ? '10px 12px' : '12px 14px',
        borderColor: isUnsupported || needsRelogin ? 'rgba(217, 119, 6, 0.35)' : 'rgba(220, 38, 38, 0.3)',
        background:
          isUnsupported || needsRelogin
            ? 'rgba(245, 158, 11, 0.06)'
            : 'rgba(239, 68, 68, 0.05)',
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap', minWidth: 0 }}>
          {isUnsupported || needsRelogin ? (
            <AlertTriangle size={14} color="var(--status-warn)" style={{ flexShrink: 0 }} />
          ) : (
            <ShieldAlert size={14} color="var(--status-danger)" style={{ flexShrink: 0 }} />
          )}
          <strong style={{ fontSize: 12.5, color: 'var(--text-primary)', wordBreak: 'break-all' }}>
            {account.email}
          </strong>
          {account.quota?.plan_tier && <TierBadge tier={account.quota.plan_tier} />}
        </div>
        <span className={`badge ${meta.badgeClass}`}>{meta.badgeLabel}</span>
      </div>

      <div style={{ fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
        {meta.description}
      </div>

      {hasLink && actionUrl && (
        <div
          style={{
            fontSize: 11.5,
            fontFamily: 'monospace',
            color: 'var(--text-secondary)',
            background: 'var(--bg-surface)',
            border: '1px solid var(--border-subtle)',
            borderRadius: 6,
            padding: '6px 8px',
            wordBreak: 'break-all',
          }}
        >
          {actionUrl}
        </div>
      )}

      {isUnsupported && (
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
          <button
            type="button"
            className="btn btn-sm"
            disabled={proxyTesting}
            onClick={handleTestProxy}
            title="仅检测当前账号代理出口 IP（零 Google 请求）"
          >
            {proxyTesting ? <Loader2 size={12} className="spin" /> : <Wifi size={12} />}
            <span>{proxyTesting ? '检测中...' : '检测出口 IP'}</span>
          </button>
          {proxyResult && (
            <span
              className={`badge ${proxyResult.ok ? 'badge-ok' : 'badge-danger'}`}
              style={{ maxWidth: '100%', whiteSpace: 'normal', wordBreak: 'break-all' }}
            >
              {proxyResult.ok
                ? formatProxyEgressSummary(proxyResult)
                : proxyResult.error || '出口 IP 检测失败'}
            </span>
          )}
        </div>
      )}

      <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap', marginTop: 2 }}>
        {hasLink && (
          <>
            <button
              type="button"
              className="btn btn-sm"
              disabled={linkBusy !== null || rechecking}
              onClick={handleCopy}
            >
              {copied ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
              <span>
                {linkBusy === 'copy'
                  ? isValidation
                    ? '续签中...'
                    : '获取中...'
                  : copied
                    ? '已复制'
                    : meta.copyLabel}
              </span>
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={linkBusy !== null || rechecking}
              onClick={handleOpen}
            >
              <ExternalLink size={12} />
              <span>{linkBusy === 'open' ? '续签中...' : meta.openLabel}</span>
            </button>
          </>
        )}

        {needsRelogin && onOAuthLogin && (
          <button
            type="button"
            className="btn btn-sm btn-primary"
            disabled={rechecking}
            onClick={() => onOAuthLogin()}
          >
            <KeyRound size={12} />
            <span>重新 OAuth 登录</span>
          </button>
        )}

        <button
          type="button"
          className="btn btn-sm"
          disabled={rechecking || linkBusy !== null}
          onClick={handleRecheck}
          title="仅对当前单个账号执行只读检测，不影响其他账号"
        >
          <RefreshCw size={12} className={rechecking ? 'spin' : undefined} />
          <span>{rechecking ? '检测中...' : '已完成处理，重新检测'}</span>
        </button>
      </div>
    </div>
  );
}

interface RestrictedAccountModalProps {
  account: AccountView;
  action: 'launch' | 'switch';
  slotId?: string;
  reasonOverride?: string | null;
  onRecheck: (email: string) => Promise<void> | void;
  onOAuthLogin?: () => Promise<void> | void;
  onForceProceed: () => void;
  onClose: () => void;
  onNotify?: (msg: string) => void;
}

export function RestrictedAccountModal({
  account,
  action,
  slotId,
  reasonOverride,
  onRecheck,
  onOAuthLogin,
  onForceProceed,
  onClose,
  onNotify,
}: RestrictedAccountModalProps) {
  const meta = getRestrictedMeta(account.tos_status, reasonOverride ?? account.tos_reason);
  const targetLabel =
    action === 'launch'
      ? '新开独立窗口'
      : slotId === 'primary'
        ? '切换主账号窗口'
        : `切换至 ${slotId || '目标窗口'}`;

  return (
    <div
      role="dialog"
      aria-modal="true"
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 72,
        background: 'rgba(15, 23, 42, 0.48)',
        backdropFilter: 'blur(2px)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        padding: 16,
      }}
      onClick={onClose}
    >
      <div
        className="card"
        style={{
          width: 510,
          maxWidth: '94vw',
          maxHeight: '86vh',
          overflowY: 'auto',
          boxShadow: 'var(--shadow-modal)',
          display: 'flex',
          flexDirection: 'column',
          gap: 12,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <Globe size={16} color="var(--status-warn)" />
            <span>{meta.title}</span>
          </div>
          <button type="button" className="btn btn-sm" onClick={onClose} aria-label="关闭弹窗">
            <X size={13} />
          </button>
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-muted)', lineHeight: 1.5 }}>
          已拦截「{targetLabel}」，避免直接打开失效的 Google 登录页。请先按下方提示完成处理后再重新检测。
        </div>

        <RestrictedAccountPanel
          account={account}
          reasonOverride={reasonOverride}
          onRecheck={onRecheck}
          onOAuthLogin={onOAuthLogin}
          onNotify={onNotify}
          onRecovered={onClose}
        />

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 10,
            flexWrap: 'wrap',
            paddingTop: 4,
            borderTop: '1px solid var(--border-subtle)',
          }}
        >
          <button
            type="button"
            className="btn btn-sm"
            style={{ color: 'var(--text-muted)', fontSize: 11.5 }}
            onClick={onForceProceed}
            title="跳过拦截直接继续执行（可能会打开 Continue with Google 登录页）"
          >
            <span>{action === 'launch' ? '仍强制打开窗口' : '仍强制继续切换'}</span>
          </button>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <span>关闭</span>
          </button>
        </div>
      </div>
    </div>
  );
}
