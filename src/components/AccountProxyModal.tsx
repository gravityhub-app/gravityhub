import { useState } from 'react';
import { Globe, Loader2, ShieldCheck, Wifi, X } from 'lucide-react';
import { api } from '../api';
import type { ProxyTestResult } from '../types';

interface AccountProxyModalProps {
  email: string;
  initialProxy: string | null | undefined;
  onSaved: (nextProxy: string | null) => Promise<void> | void;
  onClose: () => void;
  onNotify: (msg: string) => void;
}

export function formatProxyBadgeLabel(proxyUrl?: string | null): string | null {
  const raw = (proxyUrl || '').trim();
  if (!raw) return null;
  if (raw.toLowerCase() === 'direct') return '直连';
  try {
    const parsed = new URL(raw);
    return parsed.host || raw;
  } catch {
    const noScheme = raw.replace(/^[a-z0-9+.-]+:\/\//i, '');
    const atIdx = noScheme.lastIndexOf('@');
    return atIdx >= 0 ? noScheme.slice(atIdx + 1) : noScheme;
  }
}

export function AccountProxyModal({
  email,
  initialProxy,
  onSaved,
  onClose,
  onNotify,
}: AccountProxyModalProps) {
  const [proxyInput, setProxyInput] = useState<string>(() => initialProxy || '');
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<ProxyTestResult | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const handleTest = async () => {
    setTesting(true);
    setErrorMsg(null);
    try {
      const val = proxyInput.trim() || null;
      const res = await api.testAccountProxy(val);
      setTestResult(res);
      if (!res.ok && res.error) {
        setErrorMsg(res.error);
      }
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async (overrideVal?: string | null) => {
    setSaving(true);
    setErrorMsg(null);
    try {
      const target = overrideVal !== undefined ? overrideVal : proxyInput.trim() || null;
      const saved = await api.setAccountProxy(email, target);
      await onSaved(saved);
      onNotify(
        saved === 'direct'
          ? `已设置 ${email} 为强制直连模式`
          : saved
            ? `已保存 ${email} 独立代理 (${formatProxyBadgeLabel(saved)})`
            : `已将 ${email} 恢复为跟随系统默认网络`,
      );
      onClose();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 65,
        background: 'rgba(15, 23, 42, 0.44)',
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
          width: 490,
          maxWidth: '94vw',
          maxHeight: '88vh',
          overflowY: 'auto',
          boxShadow: 'var(--shadow-modal)',
          display: 'flex',
          flexDirection: 'column',
          gap: 12,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <div className="section-title" style={{ margin: 0 }}>
            <Globe size={16} color="var(--accent-primary)" />
            <span>账号独立网络代理（可选）</span>
          </div>
          <button type="button" className="btn btn-sm" onClick={onClose} aria-label="关闭代理设置">
            <X size={13} />
          </button>
        </div>

        <div style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
          目标账号：<strong>{email}</strong>
        </div>

        <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
          <button
            type="button"
            className={`btn btn-sm ${proxyInput.trim() === '' ? 'btn-primary' : ''}`}
            onClick={() => {
              setProxyInput('');
              setTestResult(null);
              setErrorMsg(null);
            }}
          >
            跟随系统默认（留空）
          </button>
          <button
            type="button"
            className={`btn btn-sm ${proxyInput.trim().toLowerCase() === 'direct' ? 'btn-primary' : ''}`}
            onClick={() => {
              setProxyInput('direct');
              setTestResult(null);
              setErrorMsg(null);
            }}
          >
            强制直连（direct）
          </button>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 5 }}>
          <label style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
            标准代理地址（支持 http / https / socks5 / socks5h）
          </label>
          <input
            type="text"
            className="input"
            value={proxyInput}
            onChange={(e) => {
              setProxyInput(e.target.value);
              setErrorMsg(null);
            }}
            placeholder="留空走系统默认；或填 http://127.0.0.1:7890 / socks5h://user:pass@host:port / direct"
          />
          <span style={{ fontSize: 11, color: 'var(--text-muted)', lineHeight: 1.45 }}>
            不绑定特定代理软件，兼容 Clash、Sing-box、V2Ray 或住宅代理 URL。若仅留空，零配置即可安全使用。
          </span>
        </div>

        <div
          style={{
            padding: '8px 10px',
            borderRadius: 8,
            background: 'var(--bg-subtle)',
            border: '1px solid var(--border-subtle)',
            fontSize: 11.5,
            color: 'var(--text-secondary)',
            lineHeight: 1.55,
            display: 'flex',
            gap: 8,
            alignItems: 'flex-start',
          }}
        >
          <ShieldCheck size={15} color="var(--status-ok)" style={{ flexShrink: 0, marginTop: 2 }} />
          <div>
            <strong>Fail-Closed 防串线策略：</strong>
            若显式配置了代理但该节点不可达，请求将直接报错并进入退避，绝不静默回退到本机默认 IP。配置同时作用于后台刷新、独立多开副窗与 <code>agy</code> CLI（官方主窗默认遵循系统代理）。
          </div>
        </div>

        {testResult && (
          <div
            style={{
              padding: '8px 10px',
              borderRadius: 8,
              border: `1px solid ${testResult.ok ? 'var(--status-ok)' : 'var(--status-danger)'}`,
              background: 'var(--bg-surface-muted)',
              fontSize: 12,
              lineHeight: 1.5,
            }}
          >
            {testResult.ok ? (
              <div style={{ color: 'var(--status-ok)', fontWeight: 500 }}>
                连通正常 · 耗时 {testResult.latency_ms}ms
                {testResult.egress_ip ? ` · 出口 IP: ${testResult.egress_ip}` : ''}
                {testResult.http_status ? ` · HTTP ${testResult.http_status}` : ''}
              </div>
            ) : (
              <div style={{ color: 'var(--status-danger)' }}>
                {testResult.error || '连通性测试失败（已按 Fail-Closed 阻止回退）'}
              </div>
            )}
          </div>
        )}

        {errorMsg && !testResult && (
          <div style={{ fontSize: 12, color: 'var(--status-danger)' }}>{errorMsg}</div>
        )}

        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap', marginTop: 4 }}>
          <button
            type="button"
            className="btn btn-sm"
            disabled={testing || saving}
            onClick={handleTest}
            title="仅请求轻量出口检测地址，不触碰 Google OAuth 或推理接口"
          >
            {testing ? <Loader2 size={13} className="spin" /> : <Wifi size={13} />}
            <span>{testing ? '测试中...' : '测试连通与出口 IP'}</span>
          </button>

          <div style={{ display: 'inline-flex', gap: 8 }}>
            {initialProxy && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving || testing}
                onClick={() => handleSave(null)}
              >
                恢复默认
              </button>
            )}
            <button type="button" className="btn btn-sm" onClick={onClose} disabled={saving}>
              取消
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={saving || testing}
              onClick={() => handleSave()}
            >
              {saving ? '保存中...' : '保存'}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
