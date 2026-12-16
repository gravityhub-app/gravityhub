import { useEffect, useState } from 'react';
import {
  AlertCircle,
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Clock,
  Copy,
  Download,
  Loader2,
  RefreshCw,
  Settings,
  ShieldCheck,
  Sparkles,
  X,
} from 'lucide-react';
import type { UpdateStatus } from '../types';

interface UpdateModalProps {
  status: UpdateStatus;
  silentAutoInstall: boolean;
  checking: boolean;
  installing: boolean;
  onClose: () => void;
  onCheckNow: () => void;
  onInstallNow: () => void;
  onToggleSilentAutoInstall: (enabled: boolean) => void;
  onOpenSettings: () => void;
}

function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return '';
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(0)} KB`;
  }
  return `${bytes} B`;
}

function formatCheckTime(ts?: number | null): string {
  if (!ts) return '尚未检查';
  try {
    const d = new Date(ts * 1000);
    return d.toLocaleString('zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
    });
  } catch {
    return '刚刚';
  }
}

export function UpdateModal({
  status,
  silentAutoInstall,
  checking,
  installing,
  onClose,
  onCheckNow,
  onInstallNow,
  onToggleSilentAutoInstall,
  onOpenSettings,
}: UpdateModalProps) {
  const [copiedDownloadUrl, setCopiedDownloadUrl] = useState(false);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onClose]);

  useEffect(() => {
    if (!copiedDownloadUrl) return;
    const timer = window.setTimeout(() => setCopiedDownloadUrl(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copiedDownloadUrl]);

  const isBusy = checking || installing || status.state === 'downloading' || status.state === 'installing';
  const hasUpdate = status.has_update && Boolean(status.latest_version);
  const currentEntry =
    status.current_notes.find((c) => c.version === status.current_version) ||
    status.current_notes[0] ||
    null;
  const olderEntries = status.current_notes.filter((c) => c.version !== currentEntry?.version);
  const primaryNotes = hasUpdate
    ? status.release_notes.length > 0
      ? status.release_notes
      : ['包含稳定性改进与问题修复']
    : currentEntry?.notes || [];

  const canInstallDirectly = hasUpdate && Boolean(status.download_url);

  return (
    <div
      className="guide-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="GravityHub 版本更新中心"
      onClick={onClose}
    >
      <div className="update-modal-shell" onClick={(e) => e.stopPropagation()}>
        {/* Header */}
        <div className="update-modal-header">
          <div className="update-modal-header-left">
            <div className={`update-modal-icon ${hasUpdate ? 'is-available' : ''}`}>
              {hasUpdate ? <Sparkles size={18} /> : <ArrowUpCircle size={18} />}
            </div>
            <div style={{ minWidth: 0 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                <h2 className="update-modal-title">
                  {hasUpdate
                    ? `发现新版本 v${status.latest_version}`
                    : `版本更新中心 · v${status.current_version}`}
                </h2>
                {hasUpdate ? (
                  <span className="badge badge-info">可升级</span>
                ) : status.state === 'error' ? (
                  <span className="badge badge-danger">检查异常</span>
                ) : (
                  <span className="badge badge-ok">已是最新</span>
                )}
              </div>
              <div className="update-modal-meta">
                <span>当前版本 v{status.current_version}</span>
                <span aria-hidden="true">·</span>
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                  <Clock size={11} />
                  上次检查：{formatCheckTime(status.last_checked_at)}
                </span>
                {hasUpdate && status.artifact_size ? (
                  <>
                    <span aria-hidden="true">·</span>
                    <span>更新包 {formatBytes(status.artifact_size)}</span>
                  </>
                ) : null}
              </div>
            </div>
          </div>

          <button
            type="button"
            className="btn btn-sm"
            onClick={onClose}
            aria-label="关闭更新弹窗"
            style={{ flexShrink: 0 }}
          >
            <X size={14} />
            <span>关闭</span>
          </button>
        </div>

        {/* Body */}
        <div className="update-modal-body">
          {/* Error Banner */}
          {status.error && (
            <div className="update-modal-alert is-error">
              <AlertCircle size={15} style={{ flexShrink: 0, marginTop: 1 }} />
              <div style={{ minWidth: 0 }}>
                <strong>检查或安装更新时遇到问题</strong>
                <div style={{ marginTop: 2, wordBreak: 'break-word' }}>{status.error}</div>
              </div>
            </div>
          )}

          {/* Download / Install Progress */}
          {(status.state === 'downloading' || status.state === 'installing' || installing) && (
            <div className="update-progress-card">
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 7, fontWeight: 600 }}>
                  <Loader2 size={14} className="spin" />
                  <span>{status.message || '正在下载并校验更新包...'}</span>
                </span>
                <span style={{ fontVariantNumeric: 'tabular-nums', fontWeight: 600, color: 'var(--accent-primary)' }}>
                  {Math.round(status.progress_pct || 0)}%
                </span>
              </div>
              <div className="update-progress-track">
                <div
                  className="update-progress-fill"
                  style={{ width: `${Math.max(4, Math.min(100, status.progress_pct || 0))}%` }}
                />
              </div>
              <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                完成后将通过 SHA-256 校验并原地原子替换重启，不会关闭或打断正在运行的 Antigravity 窗口。
              </div>
            </div>
          )}

          {/* Primary Release Notes (1, 2, 3...) */}
          <section className={`update-notes-card ${hasUpdate ? 'is-highlight' : ''}`}>
            <div className="update-notes-head">
              <div style={{ minWidth: 0 }}>
                <div className="update-notes-label">
                  {hasUpdate ? '新版本更新内容' : `当前版本 v${status.current_version} 更新内容`}
                </div>
                <div className="update-notes-title">
                  {hasUpdate
                    ? status.release_title || `GravityHub v${status.latest_version}`
                    : currentEntry?.title || `GravityHub v${status.current_version}`}
                </div>
              </div>
              {(hasUpdate ? status.published_at : currentEntry?.published_at) && (
                <span className="update-notes-date">
                  {hasUpdate ? status.published_at : currentEntry?.published_at}
                </span>
              )}
            </div>

            <ol className="update-notes-list">
              {primaryNotes.map((item, idx) => (
                <li key={`${idx}-${item.slice(0, 16)}`} className="update-notes-item">
                  <span className="update-notes-index">{idx + 1}</span>
                  <span className="update-notes-text">{item}</span>
                </li>
              ))}
            </ol>
          </section>

          {/* Quick Toggle for Silent Auto-Install (immediately visible below primary notes) */}
          <div className="update-silent-row">
            <div style={{ display: 'flex', alignItems: 'flex-start', gap: 9, minWidth: 0 }}>
              <ShieldCheck size={15} color="var(--status-ok)" style={{ flexShrink: 0, marginTop: 2 }} />
              <div style={{ minWidth: 0 }}>
                <div style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text-primary)' }}>
                  静默自动安装更新
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>
                  开启后发现新版本将在后台静默下载、SHA-256 校验并在空闲时机原地无感热重启（不碰 Antigravity 主副窗）
                </div>
              </div>
            </div>
            <button
              type="button"
              className={`toggle-switch ${silentAutoInstall ? 'on' : ''}`}
              aria-label="静默自动安装更新"
              onClick={() => onToggleSilentAutoInstall(!silentAutoInstall)}
            />
          </div>

          {/* If a new version is available, also show current version notes below */}
          {hasUpdate && currentEntry && (
            <section className="update-history-section">
              <div className="update-history-heading">
                当前运行版本 v{currentEntry.version}（{currentEntry.published_at}）
              </div>
              <ol className="update-notes-list compact">
                {currentEntry.notes.map((item, idx) => (
                  <li key={`cur-${idx}`} className="update-notes-item">
                    <span className="update-notes-index muted">{idx + 1}</span>
                    <span className="update-notes-text">{item}</span>
                  </li>
                ))}
              </ol>
            </section>
          )}

          {/* Older Builtin Changelog */}
          {olderEntries.length > 0 && (
            <section className="update-history-section">
              <div className="update-history-heading">更早版本记录</div>
              {olderEntries.map((entry) => (
                <div key={entry.version} style={{ marginTop: 8 }}>
                  <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 6 }}>
                    v{entry.version} · {entry.title}（{entry.published_at}）
                  </div>
                  <ol className="update-notes-list compact">
                    {entry.notes.map((item, idx) => (
                      <li key={`${entry.version}-${idx}`} className="update-notes-item">
                        <span className="update-notes-index muted">{idx + 1}</span>
                        <span className="update-notes-text">{item}</span>
                      </li>
                    ))}
                  </ol>
                </div>
              ))}
            </section>
          )}
        </div>

        {/* Footer */}
        <div className="update-modal-footer">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => {
              onClose();
              onOpenSettings();
            }}
          >
            <Settings size={13} />
            <span>更新源设置</span>
          </button>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button
              type="button"
              className="btn"
              disabled={isBusy}
              onClick={onCheckNow}
            >
              <RefreshCw size={13} className={checking ? 'spin' : ''} />
              <span>{checking ? '检查中...' : '立即检查更新'}</span>
            </button>

            {canInstallDirectly ? (
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                {status.download_url && (
                  <button
                    type="button"
                    className="btn"
                    title={`复制更新包下载链接：${status.download_url}`}
                    onClick={async () => {
                      try {
                        await navigator.clipboard.writeText(status.download_url || '');
                        setCopiedDownloadUrl(true);
                      } catch {
                        // ignore clipboard errors
                      }
                    }}
                  >
                    {copiedDownloadUrl ? (
                      <Check size={13} style={{ color: 'var(--status-ok)' }} />
                    ) : (
                      <Copy size={13} />
                    )}
                    <span>{copiedDownloadUrl ? '已复制链接' : '复制下载链接'}</span>
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={isBusy}
                  onClick={onInstallNow}
                >
                  {installing || status.state === 'downloading' || status.state === 'installing' ? (
                    <Loader2 size={13} className="spin" />
                  ) : (
                    <Download size={13} />
                  )}
                  <span>
                    {installing || status.state === 'downloading' || status.state === 'installing'
                      ? '正在更新...'
                      : `立即更新至 v${status.latest_version}`}
                  </span>
                </button>
              </div>
            ) : (
              <span
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 5,
                  fontSize: 12,
                  color: 'var(--status-ok)',
                  padding: '0 6px',
                }}
              >
                <CheckCircle2 size={14} />
                <span>当前已是最新</span>
              </span>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
