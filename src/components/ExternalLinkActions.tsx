import { useEffect, useState, type ReactNode } from 'react';
import { Check, Copy, ExternalLink } from 'lucide-react';
import { api } from '../api';

interface ExternalLinkActionsProps {
  url: string;
  label: string;
  onNotify: (msg: string) => void;
  primary?: boolean;
  compact?: boolean;
  icon?: ReactNode;
  title?: string;
  copyLabel?: string;
}

/**
 * Unified external link action group: open directly + one-click copy URL.
 */
export function ExternalLinkActions({
  url,
  label,
  onNotify,
  primary = false,
  compact = true,
  icon,
  title,
  copyLabel,
}: ExternalLinkActionsProps) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(url);
      setCopied(true);
      onNotify(`已复制「${label}」链接`);
    } catch {
      onNotify('复制链接失败，请检查剪贴板权限');
    }
  };

  const btnStyle = compact ? { height: 28, fontSize: 11.5, padding: '0 9px' } : undefined;
  const copyBtnStyle = compact
    ? { height: 28, padding: '0 8px', minWidth: 28 }
    : { padding: '0 10px' };

  return (
    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4, maxWidth: '100%', flexWrap: 'nowrap' }}>
      <button
        type="button"
        className={`btn ${primary ? 'btn-primary' : ''}`}
        style={btnStyle}
        title={title || `在浏览器中打开：${url}`}
        onClick={() => api.openExternalUrl(url)}
      >
        {icon || <ExternalLink size={12} />}
        <span>{label}</span>
      </button>
      <button
        type="button"
        className="btn"
        style={copyBtnStyle}
        title={`复制链接：${url}`}
        aria-label={`复制${label}链接`}
        onClick={handleCopy}
      >
        {copied ? <Check size={12} style={{ color: 'var(--status-ok)' }} /> : <Copy size={12} />}
        {copyLabel ? <span>{copied ? '已复制' : copyLabel}</span> : null}
      </button>
    </div>
  );
}
