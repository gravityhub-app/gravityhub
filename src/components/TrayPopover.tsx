import { useCallback, useEffect, useMemo, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Activity,
  ArrowRightLeft,
  Check,
  Cloud,
  DollarSign,
  ExternalLink,
  KeyRound,
  Languages,
  Loader2,
  Maximize2,
  Power,
  RefreshCw,
} from 'lucide-react';
import { api, isTauriRuntime } from '../api';
import { useI18n } from '../i18n';
import type { AccountView, DashboardSnapshot, NamedQuotaPool, QuotaSnapshot, UsageSummary } from '../types';
import { computeModelCoverageBaseline, ModelCoverageBadge } from './ModelCoverageBadge';
import { TierBadge } from './TierBadge';
import { computeTotp } from './TotpVaultModal';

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

function resolveDynamicPools(q: QuotaSnapshot | null | undefined): NamedQuotaPool[] {
  if (!q) return [];
  if (q.pools && q.pools.length > 0) return normalizeAndSortPools(q.pools);
  const fallback: NamedQuotaPool[] = [];
  if (q.five_hour.status !== 'unknown') {
    fallback.push({
      name: 'Gemini',
      bucket_id: 'gemini-5h',
      window_label: '5h',
      remaining_pct: q.five_hour.remaining_pct,
      reset_time: q.five_hour.reset_time,
      status: q.five_hour.status,
    });
  }
  if (q.seven_day.status !== 'unknown') {
    fallback.push({
      name: 'Gemini',
      bucket_id: 'gemini-weekly',
      window_label: '7d',
      remaining_pct: q.seven_day.remaining_pct,
      reset_time: q.seven_day.reset_time,
      status: q.seven_day.status,
    });
  }
  if (q.claude.status !== 'unknown') {
    fallback.push({
      name: 'Claude',
      bucket_id: '3p',
      window_label: '7d',
      remaining_pct: q.claude.remaining_pct,
      reset_time: q.claude.reset_time,
      status: q.claude.status,
    });
  }
  return normalizeAndSortPools(fallback);
}

function quotaTone(pct: number | null | undefined): 'ok' | 'warn' | 'danger' | 'muted' {
  if (pct == null || Number.isNaN(pct)) return 'muted';
  if (pct >= 50) return 'ok';
  if (pct >= 20) return 'warn';
  return 'danger';
}

function formatRelativeTime(tsSec?: number | null): string {
  if (!tsSec) return '尚未同步';
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - tsSec);
  if (diff < 60) return '刚刚同步';
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  return `${Math.floor(diff / 86400)} 天前`;
}

function formatCompactCount(n: number): string {
  if (n >= 10000) return `${(n / 1000).toFixed(1)}k`;
  return n.toLocaleString();
}

export function TrayPopover() {
  const [snapshot, setSnapshot] = useState<DashboardSnapshot | null>(null);
  const [todayUsage, setTodayUsage] = useState<UsageSummary | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; ok: boolean } | null>(null);
  const [copiedTotp, setCopiedTotp] = useState<{ email: string; code: string } | null>(null);

  const syncThemeFromStorage = useCallback(() => {
    const params = new URLSearchParams(window.location.search);
    const qTheme = params.get('theme');
    const saved = qTheme || window.localStorage.getItem('gravityhub-theme');
    const resolved = saved === 'dark' ? 'dark' : 'light';
    document.documentElement.setAttribute('data-theme', resolved);
  }, []);

  const flashNotice = useCallback((text: string, ok = true) => {
    setNotice({ text, ok });
    window.setTimeout(() => {
      setNotice((cur) => (cur?.text === text ? null : cur));
    }, 2800);
  }, []);

  const loadData = useCallback(async () => {
    syncThemeFromStorage();
    try {
      const [dash, usage] = await Promise.all([
        api.getDashboard(),
        api.getUsageSummary(1, false).catch(() => null),
      ]);
      setSnapshot(dash);
      if (usage) setTodayUsage(usage);
    } catch (err) {
      flashNotice(`加载失败: ${String(err)}`, false);
    }
  }, [flashNotice, syncThemeFromStorage]);

  useEffect(() => {
    loadData();
    const onStorage = (e: StorageEvent) => {
      if (e.key === 'gravityhub-theme') syncThemeFromStorage();
    };
    window.addEventListener('storage', onStorage);
    const interval = window.setInterval(() => {
      if (document.visibilityState === 'hidden') return;
      loadData();
    }, 30000);

    let unlisten: (() => void) | null = null;
    let unlistenInstances: (() => void) | null = null;
    if (isTauriRuntime()) {
      listen('tray-popover-shown', () => {
        loadData();
      })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});
      listen('instances-changed', () => {
        if (document.visibilityState === 'hidden') return;
        loadData();
      })
        .then((fn) => {
          unlistenInstances = fn;
        })
        .catch(() => {});
    }

    return () => {
      window.removeEventListener('storage', onStorage);
      window.clearInterval(interval);
      if (unlisten) unlisten();
      if (unlistenInstances) unlistenInstances();
    };
  }, [loadData, syncThemeFromStorage]);

  const primaryInstance = useMemo(
    () => snapshot?.instances.find((i) => i.is_primary) ?? snapshot?.instances[0] ?? null,
    [snapshot],
  );

  const healthyAccounts = useMemo(() => {
    if (!snapshot) return [];
    const primaryEmail = primaryInstance?.email?.toLowerCase() ?? '';
    return snapshot.accounts
      .filter(
        (a) =>
          !a.disabled &&
          a.tos_status !== 'tos_violation' &&
          a.tos_status !== 'suspended' &&
          a.tos_status !== 'validation_required' &&
          a.tos_status !== 'unsupported_location' &&
          a.tos_status !== 'auth_expired' &&
          a.tos_status !== 'scope_outdated',
      )
      .slice()
      .sort((a, b) => {
        const aPrimary = a.email.toLowerCase() === primaryEmail ? 1 : 0;
        const bPrimary = b.email.toLowerCase() === primaryEmail ? 1 : 0;
        if (aPrimary !== bPrimary) return bPrimary - aPrimary;
        return b.sort_score - a.sort_score;
      });
  }, [snapshot, primaryInstance]);

  const modelBaseline = useMemo(
    () => computeModelCoverageBaseline(healthyAccounts),
    [healthyAccounts],
  );

  const activeAccount: AccountView | null = useMemo(() => {
    if (!snapshot) return null;
    if (primaryInstance?.email) {
      const found = snapshot.accounts.find(
        (a) => a.email.toLowerCase() === primaryInstance.email?.toLowerCase(),
      );
      if (found) return found;
    }
    return healthyAccounts[0] ?? null;
  }, [snapshot, primaryInstance, healthyAccounts]);

  const runningCount = useMemo(
    () => snapshot?.instances.filter((i) => i.running).length ?? 0,
    [snapshot],
  );

  const handleRefreshQuotas = async () => {
    if (busyKey) return;
    setBusyKey('quota');
    try {
      await api.refreshQuotas();
      await loadData();
      flashNotice('配额已刷新');
    } catch (err) {
      flashNotice(`刷新失败: ${String(err)}`, false);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSync = async () => {
    if (busyKey) return;
    setBusyKey('sync');
    try {
      const msg = await api.runPeerSync(false);
      await loadData();
      flashNotice(msg.length > 34 ? '多设备同步已完成' : msg);
    } catch (err) {
      flashNotice(`同步失败: ${String(err)}`, false);
    } finally {
      setBusyKey(null);
    }
  };

  const handleSwitchPrimary = async (email: string) => {
    if (busyKey) return;
    setBusyKey(`switch:${email}`);
    try {
      await api.switchSlot('primary', email, true);
      await loadData();
      flashNotice(`已切换主窗至 ${email.split('@')[0]}`);
    } catch (err) {
      flashNotice(`切换失败: ${String(err)}`, false);
    } finally {
      setBusyKey(null);
    }
  };

  const handleCopyTotp = async (email: string) => {
    if (busyKey) return;
    setBusyKey(`totp:${email}`);
    try {
      const info = await api.getAccount2FA(email);
      if (!info.totp_secret?.trim()) {
        flashNotice('该账号暂未绑定 2FA 密钥', false);
        return;
      }
      const { code } = await computeTotp(info.totp_secret);
      const formatted = `${code.slice(0, 3)} ${code.slice(3)}`;
      await navigator.clipboard.writeText(code).catch(() => {});
      setCopiedTotp({ email, code: formatted });
      flashNotice(`已复制 2FA 验证码 ${formatted}`);
      window.setTimeout(() => {
        setCopiedTotp((cur) => (cur?.email === email ? null : cur));
      }, 4500);
    } catch (err) {
      flashNotice(`生成验证码失败: ${String(err)}`, false);
    } finally {
      setBusyKey(null);
    }
  };

  const syncMode = snapshot?.settings.peer_sync?.sync_mode === 'cloud' ? '云端中继' : '直连同步';
  const lastSyncAt = snapshot?.settings.peer_sync?.last_sync_at;

  const activeQuotaBars = useMemo(() => {
    const pools = resolveDynamicPools(activeAccount?.quota).slice(0, 4);
    if (pools.length > 0) {
      return pools.map((p) => ({
        key: `${p.bucket_id}-${p.window_label}`,
        label: `${p.name.split('/')[0]} ${p.window_label}`,
        pct: p.remaining_pct,
      }));
    }
    return [
      { key: '5h', label: '5h 额度', pct: activeAccount?.quota?.five_hour?.remaining_pct ?? null },
      { key: '7d', label: '7d 额度', pct: activeAccount?.quota?.seven_day?.remaining_pct ?? null },
    ];
  }, [activeAccount]);

  return (
    <div className="tray-popover">
      <header className="tray-header">
        <div className="tray-brand">
          <img src="/icon.png" alt="GravityHub" className="tray-brand-logo" />
          <span className="tray-brand-title">GravityHub</span>
          <span className={`tray-live-pill ${runningCount > 0 ? 'on' : ''}`}>
            <span className="tray-live-dot" />
            {runningCount > 0 ? `${runningCount} 运行中` : '待机'}
          </span>
        </div>

        <div className="tray-header-actions">
          <TrayLocaleToggle />
          <button
            type="button"
            className="tray-icon-btn"
            title="刷新全部配额"
            disabled={busyKey !== null}
            onClick={handleRefreshQuotas}
          >
            <RefreshCw size={14} className={busyKey === 'quota' ? 'spin' : ''} />
          </button>
          <button
            type="button"
            className="tray-icon-btn"
            title="立即多设备同步"
            disabled={busyKey !== null}
            onClick={handleSync}
          >
            <Cloud size={14} className={busyKey === 'sync' ? 'pulse-opacity' : ''} />
          </button>
          <button
            type="button"
            className="tray-icon-btn"
            title="展开完整主窗口"
            onClick={() => api.openMainWindow()}
          >
            <Maximize2 size={14} />
          </button>
        </div>
      </header>

      {notice && (
        <div className={`tray-notice ${notice.ok ? 'ok' : 'err'}`}>{notice.text}</div>
      )}

      <div className="tray-body">
        <section className="tray-active-card">
          <div className="tray-active-top">
            <div className="tray-active-identity">
              <div className="tray-active-email-row">
                <span className="tray-active-email" title={activeAccount?.email || ''}>
                  {activeAccount ? activeAccount.email : '暂无已连接账号'}
                </span>
              </div>
              <div className="tray-active-meta">
                <span className="tray-slot-tag">
                  {primaryInstance?.running ? '主窗当前' : '主窗未运行'}
                </span>
                <TierBadge tier={activeAccount?.quota?.plan_tier} />
                <ModelCoverageBadge quota={activeAccount?.quota} baseline={modelBaseline} compact />
                {activeAccount?.label && (
                  <span className="tray-label-chip">{activeAccount.label}</span>
                )}
              </div>
            </div>

            {activeAccount && (activeAccount.has_totp || !isTauriRuntime()) && (
              <button
                type="button"
                className={`tray-totp-btn ${copiedTotp?.email === activeAccount.email ? 'copied' : ''}`}
                title="复制当前账号 2FA 动态码"
                disabled={busyKey !== null}
                onClick={() => handleCopyTotp(activeAccount.email)}
              >
                {copiedTotp?.email === activeAccount.email ? (
                  <>
                    <Check size={12} />
                    <span>{copiedTotp.code}</span>
                  </>
                ) : (
                  <>
                    <KeyRound size={12} />
                    <span>2FA</span>
                  </>
                )}
              </button>
            )}
          </div>

          <div
            className="tray-quota-grid"
            style={{
              gridTemplateColumns: `repeat(${activeQuotaBars.length === 4 ? 2 : Math.min(3, Math.max(1, activeQuotaBars.length))}, minmax(0, 1fr))`,
            }}
          >
            {activeQuotaBars.map((bar) => {
              const tone = quotaTone(bar.pct);
              const val = bar.pct == null ? 0 : Math.max(0, Math.min(100, Math.round(bar.pct)));
              return (
                <div key={bar.key} className="tray-quota-item">
                  <div className="tray-quota-head">
                    <span title={bar.label}>{bar.label}</span>
                    <strong className={`tone-${tone}`}>
                      {bar.pct == null ? '--' : `${val}%`}
                    </strong>
                  </div>
                  <div className="tray-quota-track">
                    <div
                      className={`tray-quota-fill tone-${tone}`}
                      style={{ width: `${val}%` }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </section>

        <section
          className="tray-stats-row"
          role="button"
          tabIndex={0}
          title="点击展开完整用量面板"
          onClick={() => api.openMainWindow()}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') api.openMainWindow();
          }}
        >
          <div className="tray-stat-box">
            <span className="tray-stat-label">
              <Activity size={12} />
              今日请求
            </span>
            <strong className="tray-stat-val">
              {todayUsage ? formatCompactCount(todayUsage.total_requests) : '--'}
            </strong>
          </div>
          <div className="tray-stat-divider" />
          <div className="tray-stat-box">
            <span className="tray-stat-label">
              <DollarSign size={12} />
              今日估算
            </span>
            <div className="tray-stat-money">
              <strong className="tray-stat-val">
                {todayUsage ? `$${todayUsage.total_cost_usd.toFixed(2)}` : '--'}
              </strong>
              {todayUsage && (
                <span className="tray-stat-sub">¥{todayUsage.total_cost_cny.toFixed(1)}</span>
              )}
            </div>
          </div>
        </section>

        <section className="tray-accounts-section">
          <div className="tray-section-head">
            <span>快捷切换账号</span>
            <span className="tray-section-count">{healthyAccounts.length} 可用</span>
          </div>

          <div className="tray-account-list">
            {healthyAccounts.length === 0 ? (
              <div className="tray-empty">暂无可用健康账号，请打开主窗口导入</div>
            ) : (
              healthyAccounts.slice(0, 12).map((acc) => {
                const isPrimary =
                  primaryInstance?.email?.toLowerCase() === acc.email.toLowerCase();
                const pools = resolveDynamicPools(acc.quota);
                const topTwo = pools.slice(0, 2);
                const minPct =
                  pools.length > 0
                    ? Math.min(...pools.map((p) => p.remaining_pct))
                    : acc.quota?.five_hour?.remaining_pct ?? null;
                const tone = quotaTone(minPct);
                const switching = busyKey === `switch:${acc.email}`;

                return (
                  <div
                    key={acc.email}
                    className={`tray-account-row ${isPrimary ? 'active' : ''}`}
                  >
                    <div className="tray-account-main">
                      <div className="tray-account-email-line">
                        <span className={`tray-quota-dot tone-${tone}`} />
                        <span className="tray-account-email" title={acc.email}>
                          {acc.email}
                        </span>
                      </div>
                      <div className="tray-account-sub">
                        <TierBadge tier={acc.quota?.plan_tier} />
                        <ModelCoverageBadge quota={acc.quota} baseline={modelBaseline} compact />
                        {topTwo.length > 0 ? (
                          topTwo.map((p, idx) => (
                            <span key={`${p.bucket_id}-${p.window_label}`} style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                              {idx > 0 && <span className="tray-pct-sep">·</span>}
                              <span className={`tray-pct-text ${idx === 0 ? `tone-${quotaTone(p.remaining_pct)}` : ''}`}>
                                {p.name.split('/')[0]} {p.window_label} {Math.round(p.remaining_pct)}%
                              </span>
                            </span>
                          ))
                        ) : (
                          <span className="tray-pct-text">配额待刷新</span>
                        )}
                      </div>
                    </div>

                    <div className="tray-account-ops">
                      {isPrimary ? (
                        <span className="tray-current-badge">当前</span>
                      ) : (
                        <button
                          type="button"
                          className="tray-switch-btn"
                          disabled={busyKey !== null}
                          onClick={() => handleSwitchPrimary(acc.email)}
                        >
                          {switching ? (
                            <Loader2 size={12} className="spin" />
                          ) : (
                            <ArrowRightLeft size={12} />
                          )}
                          <span>切换</span>
                        </button>
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </section>
      </div>

      <footer className="tray-footer">
        <button
          type="button"
          className="tray-sync-status"
          disabled={busyKey !== null}
          onClick={handleSync}
          title="点击立即触发同步"
        >
          <Cloud size={13} />
          <span>
            {busyKey === 'sync' ? '正在同步...' : `${syncMode} · ${formatRelativeTime(lastSyncAt)}`}
          </span>
        </button>

        <div className="tray-footer-btns">
          <button
            type="button"
            className="tray-footer-btn primary"
            onClick={() => api.openMainWindow()}
          >
            <ExternalLink size={12} />
            <span>主窗口</span>
          </button>
          <button
            type="button"
            className="tray-footer-btn danger"
            title="退出 GravityHub"
            onClick={() => api.quitApp()}
          >
            <Power size={12} />
          </button>
        </div>
      </footer>
    </div>
  );
}

function TrayLocaleToggle() {
  const { locale, toggleLocale } = useI18n();
  return (
    <button
      type="button"
      className="tray-icon-btn"
      data-no-i18n="true"
      title={locale === 'en' ? 'Switch to Simplified Chinese' : '切换为 English'}
      onClick={toggleLocale}
      style={{ width: 'auto', padding: '0 6px', fontSize: 11, fontWeight: 600, gap: 3 }}
    >
      <Languages size={12} />
      <span>{locale === 'en' ? 'EN' : '中'}</span>
    </button>
  );
}
