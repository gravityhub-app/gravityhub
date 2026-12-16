import { useEffect, useMemo, useState } from 'react';
import { Braces, Check, Copy, Download, ShieldAlert, X } from 'lucide-react';
import { api } from '../api';

interface AccountJsonModalProps {
  /** Single account email, or null for batch export */
  email: string | null;
  onClose: () => void;
  onNotify?: (msg: string) => void;
}

export function AccountJsonModal({ email, onClose, onNotify }: AccountJsonModalProps) {
  const [onlyHealthy, setOnlyHealthy] = useState(true);
  const [includeTotp, setIncludeTotp] = useState(false);
  const [jsonText, setJsonText] = useState('');
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [copiedJson, setCopiedJson] = useState(false);
  const [copiedLine, setCopiedLine] = useState(false);
  const [savedPath, setSavedPath] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setErr(null);
    setSavedPath(null);
    api
      .exportAccountsJson(email, onlyHealthy, includeTotp)
      .then((txt) => {
        if (!cancelled) setJsonText(txt);
      })
      .catch((e) => {
        if (!cancelled) setErr(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [email, onlyHealthy, includeTotp]);

  const parsedMeta = useMemo(() => {
    try {
      const obj = JSON.parse(jsonText);
      if (Array.isArray(obj)) {
        return { count: obj.length, singleLine: null as string | null };
      }
      if (obj && typeof obj === 'object' && obj.email && obj.refresh_token) {
        return { count: 1, singleLine: `${obj.email}----${obj.refresh_token}` };
      }
    } catch {}
    return { count: 0, singleLine: null as string | null };
  }, [jsonText]);

  const handleCopyJson = async () => {
    if (!jsonText) return;
    await navigator.clipboard.writeText(jsonText);
    setCopiedJson(true);
    onNotify?.('已复制账号 JSON 到剪贴板');
    window.setTimeout(() => setCopiedJson(false), 2200);
  };

  const handleCopyCompactLine = async () => {
    if (!parsedMeta.singleLine) return;
    await navigator.clipboard.writeText(parsedMeta.singleLine);
    setCopiedLine(true);
    onNotify?.('已复制 email----refresh_token 格式');
    window.setTimeout(() => setCopiedLine(false), 2200);
  };

  const handleDownloadJson = async () => {
    if (!jsonText) return;
    const now = new Date();
    const stamp = `${now.getFullYear()}${String(now.getMonth() + 1).padStart(2, '0')}${String(
      now.getDate(),
    ).padStart(2, '0')}-${String(now.getHours()).padStart(2, '0')}${String(
      now.getMinutes(),
    ).padStart(2, '0')}`;
    const filename = email
      ? `gravityhub-${email.replace(/[^a-zA-Z0-9._@-]/g, '_')}.json`
      : `gravityhub-accounts-${onlyHealthy ? 'healthy' : 'all'}-${stamp}.json`;
    try {
      const saved = await api.saveJsonExportFile(filename, jsonText);
      setSavedPath(saved);
      onNotify?.(`已导出 JSON 至 ${saved}`);
    } catch (e) {
      setErr(`下载导出失败: ${String(e)}`);
    }
  };

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 58,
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
          width: 680,
          maxWidth: '94vw',
          maxHeight: '86vh',
          overflowY: 'auto',
          display: 'flex',
          flexDirection: 'column',
          gap: 12,
          boxShadow: 'var(--shadow-modal)',
        }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <Braces size={16} color="var(--accent-primary)" />
            <span>
              {email ? `账号 JSON 凭证 · ${email}` : `批量导出账号 JSON (${parsedMeta.count} 个)`}
            </span>
          </div>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <X size={13} />
          </button>
        </div>

        {/* Options & Actions Bar */}
        <div
          className="sub-card"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 10,
            padding: '8px 12px',
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 14, flexWrap: 'wrap', fontSize: 12 }}>
            {!email && (
              <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={onlyHealthy}
                  onChange={(e) => setOnlyHealthy(e.target.checked)}
                />
                <span>仅导出可用账号</span>
              </label>
            )}
            <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, cursor: 'pointer' }}>
              <input
                type="checkbox"
                checked={includeTotp}
                onChange={(e) => setIncludeTotp(e.target.checked)}
              />
              <span>包含 2FA 密钥与备份码</span>
            </label>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            {parsedMeta.singleLine && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={loading || !jsonText}
                onClick={handleCopyCompactLine}
                title="复制为 email----refresh_token 单行格式"
              >
                {copiedLine ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
                <span>{copiedLine ? '已复制精简行' : '复制 email----token'}</span>
              </button>
            )}
            <button
              type="button"
              className="btn btn-sm"
              disabled={loading || !jsonText}
              onClick={handleCopyJson}
            >
              {copiedJson ? <Check size={12} color="var(--status-ok)" /> : <Copy size={12} />}
              <span>{copiedJson ? '已复制 JSON' : '复制 JSON'}</span>
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={loading || !jsonText}
              onClick={handleDownloadJson}
            >
              <Download size={12} />
              <span>下载 .json 文件</span>
            </button>
          </div>
        </div>

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 6,
            fontSize: 11.5,
            color: 'var(--status-warn)',
          }}
        >
          <ShieldAlert size={13} style={{ flexShrink: 0 }} />
          <span>
            JSON 内含敏感 OAuth Refresh Token，请妥善保管；可直接粘贴回本软件「添加账号」或导入其他设备。
          </span>
        </div>

        {err && <div className="badge badge-danger">{err}</div>}

        <textarea
          className="textarea"
          readOnly
          rows={11}
          value={loading ? '正在生成 JSON...' : jsonText}
          style={{ flex: '1 1 auto', minHeight: 150 }}
        />

        {savedPath && (
          <div
            className="badge badge-ok"
            style={{
              borderRadius: 8,
              padding: '7px 10px',
              whiteSpace: 'normal',
              justifyContent: 'flex-start',
            }}
          >
            <Check size={13} style={{ flexShrink: 0 }} />
            <span>已保存至：{savedPath}</span>
          </div>
        )}
      </div>
    </div>
  );
}
