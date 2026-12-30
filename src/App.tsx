import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { CheckCircle2, Info, ShieldCheck } from 'lucide-react';
import { api, isTauriRuntime } from './api';
import { TitleBar } from './components/TitleBar';
import { UpdateModal } from './components/UpdateModal';
import { UserGuideModal } from './components/UserGuideModal';
import { WindowResizeHandles } from './components/WindowResizeHandles';
import { FamilyPage } from './pages/FamilyPage';
import { RequestsPage } from './pages/RequestsPage';
import { SettingsPage } from './pages/SettingsPage';
import { TotpToolsPage } from './pages/TotpToolsPage';
import { UsagePage } from './pages/UsagePage';
import { WorkspacePage } from './pages/WorkspacePage';
import type {
  AppSettings,
  DashboardSnapshot,
  MigrationResult,
  NavTab,
  QuotaRefreshProgress,
  RequestsJumpFilter,
  UpdateStatus,
} from './types';

function formatMigrationSummary(r: MigrationResult): string {
  const revived = r.revived ?? 0;
  const skippedBad = r.skipped_deleted_invalid ?? 0;
  const parts = [
    revived > 0
      ? `新增 ${r.imported} 个账号（含自动复原可用号 ${revived} 个）`
      : `新增 ${r.imported} 个账号`,
    `已存在 ${r.skipped} 个`,
  ];
  if (skippedBad > 0) {
    parts.push(`跳过失效已删号 ${skippedBad} 个`);
  }
  return `导入完成：${parts.join('，')}`;
}

export function App() {
  const [tab, setTab] = useState<NavTab>('workspace');
  const [theme, setTheme] = useState<'light' | 'dark'>(() => {
    const saved = window.localStorage.getItem('gravityhub-theme');
    return saved === 'dark' ? 'dark' : 'light';
  });
  const [snapshot, setSnapshot] = useState<DashboardSnapshot | null>(null);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [quotaRefreshMode, setQuotaRefreshMode] = useState<'active' | 'all' | null>(null);
  const [quotaRefreshProgress, setQuotaRefreshProgress] = useState<QuotaRefreshProgress | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [showGuideModal, setShowGuideModal] = useState(false);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [requestsFilter, setRequestsFilter] = useState<RequestsJumpFilter | null>(null);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    window.localStorage.setItem('gravityhub-theme', theme);
  }, [theme]);

  useEffect(() => {
    const syncViewportDensity = () => {
      const w = window.innerWidth || document.documentElement.clientWidth || 1320;
      const layout =
        w < 940 ? 'compact' : w < 1240 ? 'medium' : w < 1640 ? 'wide' : 'ultrawide';
      document.documentElement.setAttribute('data-layout', layout);
      document.documentElement.style.setProperty('--gh-viewport-w', `${w}px`);
    };
    syncViewportDensity();
    const ro =
      typeof ResizeObserver !== 'undefined'
        ? new ResizeObserver(() => syncViewportDensity())
        : null;
    if (ro) {
      ro.observe(document.documentElement);
    }
    window.addEventListener('resize', syncViewportDensity);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', syncViewportDensity);
    };
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? null : cur));
    }, 3600);
  }, []);

  const lastFocusRefreshRef = useRef<number>(0);

  const refreshDashboard = useCallback(
    async (refreshInstances = false) => {
      try {
        const data = await api.getDashboard(refreshInstances);
        setSnapshot(data);
        if (data.update_status) {
          setUpdateStatus(data.update_status);
        }
      } catch (err) {
        showToast(`读取状态失败: ${String(err)}`);
      }
    },
    [showToast],
  );

  const handleRefreshDashboardSilent = useCallback(
    () => refreshDashboard(false),
    [refreshDashboard],
  );

  useEffect(() => {
    refreshDashboard(false);
    const timer = window.setInterval(() => {
      if (document.hidden || document.visibilityState === 'hidden') return;
      refreshDashboard(false);
    }, 12000);

    const onWindowActive = () => {
      if (document.visibilityState === 'hidden') return;
      const now = Date.now();
      if (now - lastFocusRefreshRef.current < 1500) return;
      lastFocusRefreshRef.current = now;
      refreshDashboard(true);
    };
    window.addEventListener('focus', onWindowActive);
    document.addEventListener('visibilitychange', onWindowActive);

    let unlistenInstances: (() => void) | null = null;
    let unlistenUpdate: (() => void) | null = null;
    let unlistenQuotaProgress: (() => void) | null = null;
    if (isTauriRuntime()) {
      listen('instances-changed', () => {
        refreshDashboard(false);
      })
        .then((fn) => {
          unlistenInstances = fn;
        })
        .catch(() => {});
      listen<QuotaRefreshProgress>('quota-refresh-progress', (event) => {
        const p = event.payload;
        if (!p) return;
        if (p.running) {
          setQuotaRefreshMode(p.active_only ? 'active' : 'all');
          setQuotaRefreshProgress(p);
          if (p.current > 0) {
            refreshDashboard(false);
          }
        } else {
          setQuotaRefreshProgress(null);
          refreshDashboard(false);
        }
      })
        .then((fn) => {
          unlistenQuotaProgress = fn;
        })
        .catch(() => {});
      listen<UpdateStatus>('update-status-changed', (event) => {
        if (event.payload) {
          setUpdateStatus(event.payload);
        }
      })
        .then((fn) => {
          unlistenUpdate = fn;
        })
        .catch(() => {});
    }

    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', onWindowActive);
      document.removeEventListener('visibilitychange', onWindowActive);
      if (unlistenInstances) unlistenInstances();
      if (unlistenUpdate) unlistenUpdate();
      if (unlistenQuotaProgress) unlistenQuotaProgress();
    };
  }, [refreshDashboard]);

  const handleRefreshQuotas = useCallback(
    async (activeOnly = true) => {
      if (quotaRefreshMode !== null) return;
      setQuotaRefreshMode(activeOnly ? 'active' : 'all');
      setQuotaRefreshProgress(null);
      try {
        const msg = await api.refreshQuotas(activeOnly);
        if (msg) showToast(msg);
        await refreshDashboard(false);
      } catch (err) {
        showToast(`操作失败: ${String(err)}`);
      } finally {
        setQuotaRefreshMode(null);
        setQuotaRefreshProgress(null);
      }
    },
    [quotaRefreshMode, refreshDashboard, showToast],
  );

  const runAction = async (key: string, fn: () => Promise<string | void>) => {
    setBusyAction(key);
    try {
      const msg = await fn();
      if (msg) showToast(msg);
      await refreshDashboard();
    } catch (err) {
      showToast(`操作失败: ${String(err)}`);
    } finally {
      setBusyAction(null);
    }
  };

  const handleUpdateSettings = async (next: AppSettings) => {
    await runAction('settings', async () => {
      await api.updateSettings(next);
      return '设置已保存';
    });
  };

  const handleCheckForUpdates = useCallback(
    async (manifestUrlOverride?: string, quiet = false) => {
      setCheckingUpdate(true);
      try {
        const st = await api.checkForUpdates(manifestUrlOverride);
        setUpdateStatus(st);
        if (!quiet) {
          showToast(
            st.has_update && st.latest_version
              ? `发现新版本 v${st.latest_version}`
              : `当前已是最新版本 v${st.current_version}`,
          );
        }
      } catch (err) {
        const msg = String(err);
        setUpdateStatus((cur) =>
          cur
            ? { ...cur, state: 'error', error: msg, message: msg }
            : cur,
        );
        if (!quiet) {
          showToast(`检查更新失败: ${msg}`);
        }
      } finally {
        setCheckingUpdate(false);
      }
    },
    [showToast],
  );

  const handleInstallUpdate = useCallback(async () => {
    setInstallingUpdate(true);
    try {
      const msg = await api.installLatestUpdate();
      showToast(msg);
    } catch (err) {
      showToast(`安装更新失败: ${String(err)}`);
    } finally {
      setInstallingUpdate(false);
    }
  }, [showToast]);

  const handleToggleSilentAutoInstall = useCallback(
    async (enabled: boolean) => {
      if (!snapshot) return;
      const curUpd = snapshot.settings.update || {
        auto_check: true,
        silent_auto_install: false,
        manifest_url: '',
        auth_token: null,
        last_checked_at: null,
      };
      await handleUpdateSettings({
        ...snapshot.settings,
        update: {
          ...curUpd,
          auto_check: enabled ? true : curUpd.auto_check,
          silent_auto_install: enabled,
        },
      });
    },
    [snapshot],
  );

  const effectiveUpdateStatus: UpdateStatus | null = updateStatus || snapshot?.update_status || null;
  const appVersionLabel = snapshot?.app_version || effectiveUpdateStatus?.current_version || '0.3.3';
  const runningCount = snapshot?.instances.filter((i) => i.running).length ?? 0;

  return (
    <div className="app-shell">
      <WindowResizeHandles />
      <TitleBar
        activeTab={tab}
        onSelectTab={setTab}
        runningCount={runningCount}
        theme={theme}
        onToggleTheme={() => setTheme((t) => (t === 'light' ? 'dark' : 'light'))}
        onOpenGuide={() => setShowGuideModal(true)}
        updateStatus={effectiveUpdateStatus}
        onOpenUpdate={() => setShowUpdateModal(true)}
      />

      <main className="main-content">
        {!snapshot ? (
          <div style={{ padding: 60, textAlign: 'center', color: 'var(--text-muted)' }}>
            正在加载工作台...
          </div>
        ) : (
          <>
            {tab === 'workspace' && (
              <WorkspacePage
                snapshot={snapshot}
                busyAction={busyAction}
                quotaRefreshMode={quotaRefreshMode}
                quotaRefreshProgress={quotaRefreshProgress}
                onRefreshQuotas={handleRefreshQuotas}
                onRecheckAccount={(email) =>
                  runAction(`recheck:${email}`, () => api.recheckAccount(email))
                }
                onOAuthLogin={() => runAction('oauth', () => api.oauthLoginAccount())}
                onMigrateLegacy={() =>
                  runAction('migrate', async () => {
                    const r = await api.migrateLegacy();
                    return formatMigrationSummary(r);
                  })
                }
                onAccountsImported={async (summary) => {
                  showToast(summary);
                  await refreshDashboard();
                }}
                onSwitchSlot={async (slotId, email, restartPrimary = true) => {
                  setBusyAction('switch');
                  try {
                    const msg = await api.switchSlot(slotId, email, restartPrimary);
                    if (msg) showToast(msg);
                    await refreshDashboard();
                  } catch (err) {
                    const raw = String(err);
                    if (raw.includes('ACCOUNT_RESTRICTED:')) {
                      await refreshDashboard();
                      throw err;
                    }
                    showToast(`操作失败: ${raw}`);
                  } finally {
                    setBusyAction(null);
                  }
                }}
                onLaunchSlot={async (email, force = false) => {
                  setBusyAction('launch');
                  try {
                    const msg = await api.launchSlot(email, force);
                    if (msg) showToast(msg);
                    await refreshDashboard();
                  } catch (err) {
                    const raw = String(err);
                    if (raw.includes('ACCOUNT_RESTRICTED:')) {
                      await refreshDashboard();
                      throw err;
                    }
                    showToast(`操作失败: ${raw}`);
                  } finally {
                    setBusyAction(null);
                  }
                }}
                onFocusInstance={(pid) => {
                  api.focusInstance(pid).catch(() => {});
                }}
                onCloseInstance={(slotId, pid) =>
                  runAction('close', async () => {
                    await api.closeInstance(slotId, pid);
                    return slotId === 'primary' ? '已关闭主账号窗口' : `已关闭 ${slotId}`;
                  })
                }
                onRefreshInstances={() =>
                  runAction('instances', async () => {
                    await refreshDashboard(true);
                  })
                }
                onSyncLayout={() => runAction('layout', () => api.syncPrimaryLayout())}
                onRemoveAccount={(email) =>
                  runAction('remove', () => api.removeAccount(email))
                }
                onUpdateSettings={handleUpdateSettings}
                onNotify={showToast}
                onRefreshDashboard={handleRefreshDashboardSilent}
              />
            )}
{tab === 'family' && (
              <FamilyPage
                accounts={snapshot.accounts}
                onNotify={showToast}
                onRefreshDashboard={handleRefreshDashboardSilent}
              />
            )}
            {tab === 'usage' && (
              <UsagePage
                onNotify={showToast}
                onOpenRequests={(filter) => {
                  setRequestsFilter({ ...filter, nonce: Date.now() });
                  setTab('requests');
                }}
              />
            )}
            {tab === 'requests' && (
              <RequestsPage
                externalFilter={requestsFilter}
                onClearExternalFilter={() => setRequestsFilter(null)}
              />
            )}
            {tab === 'totp' && <TotpToolsPage />}
            {tab === 'settings' && (
              <SettingsPage
                snapshot={snapshot}
                busyAction={busyAction}
                onMigrateLegacy={() =>
                  runAction('migrate', async () => {
                    const r = await api.migrateLegacy();
                    return formatMigrationSummary(r);
                  })
                }
                onOAuthLogin={() => runAction('oauth', () => api.oauthLoginAccount())}
                onCompleteOAuthCallback={async (url) => {
                  await runAction('oauth-callback', () => api.completeOAuthCallbackUrl(url));
                }}
                onImportHistoryDb={async (dbPath) => {
                  await runAction('import-history', () => api.importAgentUsageHistory(dbPath));
                }}
                onAccountsImported={async (summary) => {
                  showToast(summary);
                  await refreshDashboard();
                }}
                onUpdateSettings={handleUpdateSettings}
                onRunPeerSync={(forceFull = false) =>
                  runAction('peer-sync', () => api.runPeerSync(forceFull))
                }
                onSyncSsh={() => runAction('ssh-sync', () => api.syncSshAccounts())}
                onOpenGuide={() => setShowGuideModal(true)}
                updateStatus={effectiveUpdateStatus}
                checkingUpdate={checkingUpdate}
                onCheckUpdates={(url) => handleCheckForUpdates(url, false)}
                onOpenUpdateModal={() => setShowUpdateModal(true)}
              />
            )}
          </>
        )}
      </main>

      <footer className="statusbar">
        <div style={{ display: 'flex', alignItems: 'center', gap: 14 }}>
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
            <ShieldCheck size={12} color="var(--status-ok)" />
            本地加密存储 · 后台自动体检
          </span>
          {!isTauriRuntime() && (
            <span style={{ color: 'var(--status-warn)', display: 'inline-flex', alignItems: 'center', gap: 4 }}>
              <Info size={12} />
              预览模式
            </span>
          )}
        </div>
        <span>GravityHub v{appVersionLabel}</span>
      </footer>

      {showGuideModal && <UserGuideModal onClose={() => setShowGuideModal(false)} />}

      {showUpdateModal && effectiveUpdateStatus && (
        <UpdateModal
          status={effectiveUpdateStatus}
          silentAutoInstall={Boolean(snapshot?.settings.update?.silent_auto_install)}
          checking={checkingUpdate}
          installing={installingUpdate}
          onClose={() => setShowUpdateModal(false)}
          onCheckNow={() => handleCheckForUpdates(snapshot?.settings.update?.manifest_url, false)}
          onInstallNow={handleInstallUpdate}
          onToggleSilentAutoInstall={handleToggleSilentAutoInstall}
          onOpenSettings={() => setTab('settings')}
        />
      )}

      {toast && (
        <div className="toast-banner" role="status">
          <CheckCircle2 size={15} color="var(--accent-primary)" />
          <span>{toast}</span>
        </div>
      )}
    </div>
  );
}
