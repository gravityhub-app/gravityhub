import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  Activity,
  ArrowUpCircle,
  BarChart3,
  BookOpen,
  KeyRound,
  Languages,
  Layers,
  ListTree,
  Loader2,
  Maximize2,
  Minimize2,
  Minus,
  Moon,
  Settings,
  Sparkles,
  Sun,
  Users,
X,
} from 'lucide-react';
import { isTauriRuntime } from '../api';
import { useI18n } from '../i18n';
import type { NavTab, UpdateStatus } from '../types';

interface TitleBarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  runningCount: number;
  theme: 'light' | 'dark';
  onToggleTheme: () => void;
  onOpenGuide: () => void;
  updateStatus: UpdateStatus | null;
  onOpenUpdate: () => void;
}

const NAV_ITEMS: { id: NavTab; label: string; icon: typeof Layers }[] = [
  { id: 'workspace', label: '工作台', icon: Layers },
{ id: 'family', label: '家庭组', icon: Users },
  { id: 'usage', label: '用量与费用', icon: BarChart3 },
  { id: 'requests', label: '请求记录', icon: ListTree },
  { id: 'totp', label: '2FA 工具', icon: KeyRound },
  { id: 'settings', label: '设置', icon: Settings },
];

export function TitleBar({
  activeTab,
  onSelectTab,
  runningCount,
  theme,
  onToggleTheme,
  onOpenGuide,
  updateStatus,
  onOpenUpdate,
}: TitleBarProps) {
  const [maximized, setMaximized] = useState(false);
  const { locale, toggleLocale } = useI18n();

  useEffect(() => {
    if (!isTauriRuntime()) return;
    const win = getCurrentWindow();
    win.isMaximized().then(setMaximized).catch(() => {});
    const unlistenPromise = win.onResized(() => {
      win.isMaximized().then(setMaximized).catch(() => {});
    });
    return () => {
      unlistenPromise.then((u) => u()).catch(() => {});
    };
  }, []);

  const handleMinimize = () => {
    if (isTauriRuntime()) {
      getCurrentWindow().minimize().catch(() => {});
    }
  };

  const handleToggleMaximize = () => {
    if (isTauriRuntime()) {
      const win = getCurrentWindow();
      win.toggleMaximize().then(() => win.isMaximized().then(setMaximized)).catch(() => {});
    } else {
      setMaximized((v) => !v);
    }
  };

  const handleClose = () => {
    if (isTauriRuntime()) {
      getCurrentWindow().close().catch(() => {});
    }
  };

  return (
    <header className="titlebar" data-tauri-drag-region onDoubleClick={handleToggleMaximize}>
      <div className="titlebar-brand" data-tauri-drag-region>
        <img src="/icon.png" alt="GravityHub" className="brand-logo" />
        <span className="brand-name">GravityHub</span>
        <span className="brand-tag" title="当前在线的 Antigravity 窗口数">
          <Activity size={10} style={{ display: 'inline', marginRight: 3, verticalAlign: '-1px' }} />
          {runningCount} 窗口运行中
        </span>
      </div>

      <nav className="titlebar-nav" aria-label="主导航">
        {NAV_ITEMS.map((item) => {
          const Icon = item.icon;
          return (
            <button
              key={item.id}
              type="button"
              className={`nav-btn ${activeTab === item.id ? 'active' : ''}`}
              onClick={() => onSelectTab(item.id)}
            >
              <Icon size={14} />
              <span>{item.label}</span>
            </button>
          );
        })}
      </nav>

      <div className="titlebar-right">
        {(() => {
          const hasUpdate = Boolean(updateStatus?.has_update && updateStatus?.latest_version);
          const isUpdating =
            updateStatus?.state === 'downloading' || updateStatus?.state === 'installing';
          const curVer = updateStatus?.current_version || '0.3.3';
          const tipTitle = isUpdating
            ? `正在更新 (${Math.round(updateStatus?.progress_pct || 0)}%)`
            : hasUpdate
              ? `发现新版本 v${updateStatus?.latest_version}`
              : `版本更新 · v${curVer}`;
          const tipSub = isUpdating
            ? '正在后台下载校验，完成后自动无感重启'
            : hasUpdate
              ? '点击查看更新内容（1、2、3）并升级'
              : '点击查看更新日志或检查新版本';
          return (
            <div className="titlebar-action-wrap">
              <button
                type="button"
                className={
                  hasUpdate || isUpdating
                    ? `titlebar-update-btn ${hasUpdate ? 'has-update' : ''} ${isUpdating ? 'is-updating' : ''}`
                    : 'titlebar-icon-btn titlebar-update-icon'
                }
                aria-label={tipTitle}
                onClick={onOpenUpdate}
              >
                {isUpdating ? (
                  <>
                    <Loader2 size={13} className="spin" />
                    <span>{Math.round(updateStatus?.progress_pct || 0)}%</span>
                  </>
                ) : hasUpdate ? (
                  <>
                    <span className="update-pulse-dot" aria-hidden="true" />
                    <Sparkles size={13} />
                    <span>更新</span>
                  </>
                ) : (
                  <ArrowUpCircle size={15} />
                )}
              </button>
              <div className="titlebar-hover-tip" role="tooltip">
                <div className="titlebar-hover-tip-title">{tipTitle}</div>
                <div className="titlebar-hover-tip-sub">{tipSub}</div>
              </div>
            </div>
          );
        })()}

        <div className="titlebar-action-wrap">
          <button
            type="button"
            className="titlebar-icon-btn titlebar-guide-icon"
            aria-label="使用指南与安全架构说明"
            onClick={onOpenGuide}
          >
            <BookOpen size={15} />
          </button>
          <div className="titlebar-hover-tip" role="tooltip">
            <div className="titlebar-hover-tip-title">使用指南与安全架构说明</div>
            <div className="titlebar-hover-tip-sub">点击查看快速上手、安全架构原则与多窗说明</div>
          </div>
        </div>

        <button
          type="button"
          className="win-btn"
          data-no-i18n="true"
          style={{ width: 'auto', padding: '0 8px', gap: 4, fontSize: 11.5, fontWeight: 600 }}
          title={locale === 'en' ? 'Switch to Simplified Chinese' : '切换为 English 界面'}
          aria-label={locale === 'en' ? 'Switch to Simplified Chinese' : 'Switch to English'}
          onClick={toggleLocale}
        >
          <Languages size={13} />
          <span>{locale === 'en' ? 'EN' : '中'}</span>
        </button>

        <button
          type="button"
          className="win-btn"
          style={{ width: 34 }}
          title={theme === 'light' ? '切换深色外观' : '切换浅色外观'}
          aria-label="切换主题"
          onClick={onToggleTheme}
        >
          {theme === 'light' ? <Moon size={14} /> : <Sun size={14} />}
        </button>

        <div className="titlebar-controls">
          <button
            type="button"
            className="win-btn"
            title="最小化"
            aria-label="最小化"
            onClick={handleMinimize}
          >
            <Minus size={15} />
          </button>
          <button
            type="button"
            className="win-btn"
            title={maximized ? '还原窗口' : '最大化'}
            aria-label={maximized ? '还原窗口' : '最大化'}
            onClick={handleToggleMaximize}
          >
            {maximized ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          </button>
          <button
            type="button"
            className="win-btn close"
            title="关闭窗口"
            aria-label="关闭"
            onClick={handleClose}
          >
            <X size={15} />
          </button>
        </div>
      </div>
    </header>
  );
}
