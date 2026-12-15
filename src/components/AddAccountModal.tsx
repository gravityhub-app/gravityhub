import { useState } from 'react';
import {
  AlertCircle,
  Check,
  CheckCircle2,
  ClipboardPaste,
  Copy,
  Download,
  Globe,
  Loader2,
  UserPlus,
  X,
} from 'lucide-react';
import { api } from '../api';
import type { PasteImportReport } from '../types';
import { TierBadge } from './TierBadge';

interface AddAccountModalProps {
  busyAction: string | null;
  onOAuthLogin: () => Promise<void> | void;
  onMigrateLegacy: () => Promise<void> | void;
  onImported: (summary: string) => Promise<void> | void;
  onClose: () => void;
}

export function AddAccountModal({
  busyAction,
  onOAuthLogin,
  onMigrateLegacy,
  onImported,
  onClose,
}: AddAccountModalProps) {
  const [pasteText, setPasteText] = useState('');
  const [copiedLink, setCopiedLink] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const [report, setReport] = useState<PasteImportReport | null>(null);
  const [errMsg, setErrMsg] = useState<string | null>(null);

  const handleCopyAuthLink = async () => {
    try {
      const { auth_url } = await api.getOAuthLoginLink();
      await navigator.clipboard.writeText(auth_url);
      setCopiedLink(true);
      window.setTimeout(() => setCopiedLink(false), 2600);
    } catch (err) {
      setErrMsg(`复制链接失败: ${String(err)}`);
    }
  };

  const handleVerifyAndImport = async () => {
    const text = pasteText.trim();
    if (!text) return;
    setVerifying(true);
    setErrMsg(null);
    setReport(null);
    try {
      const res = await api.importPastedAccounts(text);
      setReport(res);
      if (res.added + res.updated > 0) {
        if (res.failed === 0) {
          setPasteText('');
        }
        await onImported(res.summary);
      }
    } catch (err) {
      setErrMsg(String(err));
    } finally {
      setVerifying(false);
    }
  };

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 55,
        background: 'rgba(15, 23, 42, 0.42)',
        backdropFilter: 'blur(2px)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        padding: 18,
      }}
      onClick={onClose}
    >
      <div
        className="card"
        style={{
          width: 620,
          maxWidth: '94vw',
          maxHeight: '86vh',
          overflowY: 'auto',
          boxShadow: 'var(--shadow-modal)',
          display: 'flex',
          flexDirection: 'column',
          gap: 14,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <UserPlus size={16} color="var(--accent-primary)" />
            <span>添加 Google 账号</span>
          </div>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <X size={13} />
          </button>
        </div>

        {/* Method 1: Browser OAuth & Copyable Auth Link */}
        <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ fontWeight: 600, fontSize: 12.5 }}>方式一：浏览器授权登录（推荐）</div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busyAction !== null || verifying}
              onClick={onOAuthLogin}
            >
              <Globe size={13} />
              <span>{busyAction === 'oauth' ? '等待浏览器授权...' : '打开浏览器直接登录'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={verifying}
              onClick={handleCopyAuthLink}
              title="复制到独立浏览器 / 指纹浏览器打开登录，再把跳转后的 localhost 链接粘贴到下方即可"
            >
              {copiedLink ? <Check size={13} color="var(--status-ok)" /> : <Copy size={13} />}
              <span>{copiedLink ? '已复制登录链接' : '复制登录链接（其他浏览器用）'}</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={busyAction !== null || verifying}
              onClick={onMigrateLegacy}
            >
              <Download size={13} />
              <span>{busyAction === 'migrate' ? '导入中...' : '一键导入本机已有账号'}</span>
            </button>
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
            在其他浏览器用「复制登录链接」登录完成后，地址栏会跳转到{' '}
            <code>http://localhost:51121/oauth-callback?code=...</code>，复制整条地址粘贴到下方即可自动核验入库。
          </div>
        </div>

        {/* Method 2: Smart Multi-Format Paste Box */}
        <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <div style={{ fontWeight: 600, fontSize: 12.5, display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <ClipboardPaste size={14} color="var(--accent-indigo)" />
              <span>方式二：智能粘贴导入（自动识别格式并真实验证入库）</span>
            </div>
          </div>

          <div
            style={{
              display: 'grid',
              gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
              gap: 6,
              fontSize: 11,
              color: 'var(--text-secondary)',
              background: 'var(--bg-surface)',
              border: '1px solid var(--border-subtle)',
              borderRadius: 8,
              padding: '8px 10px',
            }}
          >
            <div>
              <strong>1. 回调链接：</strong>
              <code>http://localhost:51121/oauth-callback?code=...</code>
            </div>
            <div>
              <strong>2. 裸 Refresh Token：</strong>
              <code>1//0g...</code>（自动反查邮箱）
            </div>
            <div>
              <strong>3. 分隔符批量行：</strong>
              <code>email----1//0g...</code>（支持 <code>| , : 空格</code>）
            </div>
            <div>
              <strong>4. JSON 对象/数组：</strong>
              <code>{`{"refresh_token":"1//..."}`}</code>
            </div>
          </div>

          <textarea
            className="textarea"
            rows={5}
            placeholder={
              '直接粘贴以上任意格式（支持一次粘贴多行批量导入）：\nhttp://localhost:51121/oauth-callback?code=4/0...\n或 1//0gXXXXXXXX...\n或 user@example.com----1//0gXXXXXXXX...'
            }
            value={pasteText}
            onChange={(e) => setPasteText(e.target.value)}
          />

          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
              每条都会真实向 Google OAuth 核验有效性并实时拉取 Ultra / Pro / Free 档位与额度
            </span>
            <button
              type="button"
              className="btn btn-primary"
              disabled={!pasteText.trim() || verifying}
              onClick={handleVerifyAndImport}
            >
              {verifying ? <Loader2 size={13} className="spin" /> : <CheckCircle2 size={13} />}
              <span>{verifying ? '正在向 Google 核验...' : '验证并加入账号库'}</span>
            </button>
          </div>

          {errMsg && (
            <div
              className="badge badge-danger"
              style={{ borderRadius: 8, padding: '8px 10px', whiteSpace: 'normal', justifyContent: 'flex-start' }}
            >
              <AlertCircle size={14} style={{ flexShrink: 0 }} />
              <span>{errMsg}</span>
            </div>
          )}

          {report && (
            <div
              style={{
                display: 'flex',
                flexDirection: 'column',
                gap: 6,
                background: 'var(--bg-surface)',
                border: '1px solid var(--border-subtle)',
                borderRadius: 8,
                padding: '10px 12px',
              }}
            >
              <div style={{ fontWeight: 600, fontSize: 12, color: 'var(--text-primary)' }}>
                {report.summary}
              </div>
              {report.items.map((it, idx) => (
                <div
                  key={`${it.email}-${idx}`}
                  style={{
                    display: 'flex',
                    alignItems: 'flex-start',
                    justifyContent: 'space-between',
                    gap: 8,
                    fontSize: 11.5,
                    paddingTop: 6,
                    borderTop: idx > 0 ? '1px solid var(--border-subtle)' : 'none',
                  }}
                >
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }}>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                      <strong style={{ color: 'var(--text-primary)', wordBreak: 'break-all' }}>
                        {it.email}
                      </strong>
                      {it.plan_tier && <TierBadge tier={it.plan_tier} />}
                    </div>
                    <span
                      style={{
                        color: it.status === 'failed' ? 'var(--status-danger)' : 'var(--text-secondary)',
                      }}
                    >
                      {it.message}
                    </span>
                  </div>
                  <span
                    className={`badge ${
                      it.status === 'failed'
                        ? 'badge-danger'
                        : it.status === 'updated'
                          ? 'badge-info'
                          : 'badge-ok'
                    }`}
                  >
                    {it.status === 'added' ? '已新增' : it.status === 'updated' ? '已更新' : '失败'}
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
