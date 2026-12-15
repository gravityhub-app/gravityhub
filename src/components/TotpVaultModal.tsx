import { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Clock,
  Copy,
  Eye,
  EyeOff,
  KeyRound,
  Lock,
  ShieldCheck,
  X,
} from 'lucide-react';

interface TotpVaultModalProps {
  email: string;
  initialSecret: string;
  initialBackupCodes: string;
  onSave: (secret: string, backupCodes: string) => Promise<void>;
  onClose: () => void;
}

const BASE32_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
const TOTP_PERIOD_SECS = 30;

export function extractTotpSecret(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';

  let candidate = trimmed;
  if (/^otpauth:\/\//i.test(trimmed)) {
    try {
      const parsed = new URL(trimmed);
      candidate = parsed.searchParams.get('secret') ?? '';
    } catch {
      const match = trimmed.match(/[?&]secret=([^&\s]+)/i);
      candidate = match ? decodeURIComponent(match[1]) : '';
    }
  } else if (/[?&]secret=/i.test(trimmed)) {
    const match = trimmed.match(/[?&]secret=([^&\s]+)/i);
    if (match) {
      candidate = decodeURIComponent(match[1]);
    }
  }

  return candidate.toUpperCase().replace(/[\s\-=]+/g, '');
}

function decodeBase32(normalized: string): Uint8Array<ArrayBuffer> {
  if (!normalized || !/^[A-Z2-7]+$/.test(normalized)) {
    throw new Error('无效的 Base32 密钥');
  }

  const out: number[] = [];
  let bits = 0;
  let value = 0;

  for (let i = 0; i < normalized.length; i += 1) {
    const idx = BASE32_ALPHABET.indexOf(normalized[i]);
    if (idx === -1) {
      throw new Error('密钥包含非法 Base32 字符');
    }
    value = (value << 5) | idx;
    bits += 5;
    if (bits >= 8) {
      out.push((value >>> (bits - 8)) & 0xff);
      bits -= 8;
    }
  }

  if (out.length === 0) {
    throw new Error('Base32 密钥长度过短');
  }

  const buffer = new ArrayBuffer(out.length);
  const bytes = new Uint8Array(buffer);
  bytes.set(out);
  return bytes;
}

export async function computeTotp(
  secret: string,
): Promise<{ code: string; remainingSecs: number }> {
  const normalized = extractTotpSecret(secret);
  const keyBytes = decodeBase32(normalized);

  const epochSecs = Math.floor(Date.now() / 1000);
  const counter = Math.floor(epochSecs / TOTP_PERIOD_SECS);
  const remainingSecs = TOTP_PERIOD_SECS - (epochSecs % TOTP_PERIOD_SECS);

  const counterBuffer = new ArrayBuffer(8);
  const view = new DataView(counterBuffer);
  const high = Math.floor(counter / 0x100000000);
  const low = counter >>> 0;
  view.setUint32(0, high, false);
  view.setUint32(4, low, false);

  const cryptoKey = await crypto.subtle.importKey(
    'raw',
    keyBytes,
    { name: 'HMAC', hash: { name: 'SHA-1' } },
    false,
    ['sign'],
  );

  const hmacBuffer = await crypto.subtle.sign('HMAC', cryptoKey, counterBuffer);
  const sig = new Uint8Array(hmacBuffer);
  const offset = sig[sig.length - 1] & 0x0f;
  const binary =
    ((sig[offset] & 0x7f) << 24) |
    ((sig[offset + 1] & 0xff) << 16) |
    ((sig[offset + 2] & 0xff) << 8) |
    (sig[offset + 3] & 0xff);

  const code = String(binary % 1_000_000).padStart(6, '0');
  return { code, remainingSecs };
}

export function TotpVaultModal({
  email,
  initialSecret,
  initialBackupCodes,
  onSave,
  onClose,
}: TotpVaultModalProps) {
  const [secretInput, setSecretInput] = useState(() => extractTotpSecret(initialSecret));
  const [backupCodes, setBackupCodes] = useState(initialBackupCodes);
  const [showSecret, setShowSecret] = useState(false);
  const [extractedHint, setExtractedHint] = useState(false);

  const [totpCode, setTotpCode] = useState<string>('');
  const [remainingSecs, setRemainingSecs] = useState<number>(TOTP_PERIOD_SECS);
  const [totpError, setTotpError] = useState<string | null>(null);

  const [copied, setCopied] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  const normalizedSecret = useMemo(() => extractTotpSecret(secretInput), [secretInput]);

  const backupCodeCount = useMemo(
    () =>
      backupCodes
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean).length,
    [backupCodes],
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !saving) {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onClose, saving]);

  useEffect(() => {
    let cancelled = false;

    if (!normalizedSecret) {
      setTotpCode('');
      setTotpError(null);
      setRemainingSecs(TOTP_PERIOD_SECS);
      return;
    }

    const refresh = async () => {
      try {
        const res = await computeTotp(normalizedSecret);
        if (!cancelled) {
          setTotpCode(res.code);
          setRemainingSecs(res.remainingSecs);
          setTotpError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setTotpCode('');
          setTotpError(err instanceof Error ? err.message : '密钥解析失败');
        }
      }
    };

    refresh();
    const timer = window.setInterval(refresh, 1000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [normalizedSecret]);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const handleSecretChange = (rawValue: string) => {
    setSaveError(null);
    if (/^otpauth:\/\//i.test(rawValue.trim()) || /[?&]secret=/i.test(rawValue)) {
      const extracted = extractTotpSecret(rawValue);
      if (extracted) {
        setSecretInput(extracted);
        setExtractedHint(true);
        return;
      }
    }
    setExtractedHint(false);
    setSecretInput(rawValue);
  };

  const handleCopyCode = async () => {
    if (!totpCode) return;
    try {
      await navigator.clipboard.writeText(totpCode);
      setCopied(true);
    } catch {
      const textarea = document.createElement('textarea');
      textarea.value = totpCode;
      textarea.style.position = 'fixed';
      textarea.style.opacity = '0';
      document.body.appendChild(textarea);
      textarea.select();
      try {
        document.execCommand('copy');
        setCopied(true);
      } finally {
        document.body.removeChild(textarea);
      }
    }
  };

  const handleSave = async () => {
    setSaveError(null);
    if (secretInput.trim().length > 0 && totpError) {
      setSaveError(totpError);
      return;
    }

    setSaving(true);
    try {
      await onSave(normalizedSecret, backupCodes);
      onClose();
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : '保存失败，请重试');
    } finally {
      setSaving(false);
    }
  };

  const progressPct = Math.max(0, Math.min(100, (remainingSecs / TOTP_PERIOD_SECS) * 100));
  const isExpiring = remainingSecs <= 5;
  const formattedCode = totpCode ? `${totpCode.slice(0, 3)} ${totpCode.slice(3)}` : '--- ---';

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        zIndex: 55,
        background: 'rgba(15, 23, 42, 0.42)',
        backdropFilter: 'blur(3px)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        padding: 16,
      }}
      onClick={() => {
        if (!saving) onClose();
      }}
    >
      <div
        className="card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="totp-vault-title"
        style={{
          width: 490,
          maxWidth: '100%',
          maxHeight: '86vh',
          overflowY: 'auto',
          boxShadow: 'var(--shadow-modal)',
          display: 'flex',
          flexDirection: 'column',
          gap: 14,
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0 }}>
            <div
              style={{
                width: 34,
                height: 34,
                borderRadius: 10,
                background: 'var(--accent-soft)',
                border: '1px solid var(--accent-border)',
                color: 'var(--accent-primary)',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
              }}
            >
              <ShieldCheck size={18} />
            </div>
            <div style={{ minWidth: 0 }}>
              <div id="totp-vault-title" className="section-title" style={{ fontSize: 14.5 }}>
                <span>2FA 验证码与密钥管理</span>
              </div>
              <div
                style={{
                  fontSize: 11.5,
                  color: 'var(--text-muted)',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  whiteSpace: 'nowrap',
                }}
                title={email}
              >
                {email}
              </div>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            onClick={onClose}
            disabled={saving}
            aria-label="关闭弹窗"
          >
            <X size={14} />
          </button>
        </div>

        {/* Live 6-digit TOTP Display */}
        <div
          className="sub-card"
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: 10,
            borderColor: totpCode ? 'var(--accent-border)' : 'var(--border-subtle)',
          }}
        >
          {totpCode ? (
            <>
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 12,
                }}
              >
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 2 }}>
                    实时 6 位动态验证码
                  </div>
                  <div
                    style={{
                      fontFamily:
                        "'JetBrains Mono', 'Cascadia Code', 'Fira Code', ui-monospace, SFMono-Regular, Menlo, monospace",
                      fontSize: 30,
                      fontWeight: 700,
                      letterSpacing: '0.08em',
                      color: isExpiring ? 'var(--status-warn)' : 'var(--text-primary)',
                      lineHeight: 1.15,
                      fontVariantNumeric: 'tabular-nums',
                      userSelect: 'all',
                    }}
                  >
                    {formattedCode}
                  </div>
                </div>

                <button
                  type="button"
                  className={`btn ${copied ? '' : 'btn-primary'}`}
                  onClick={handleCopyCode}
                  style={
                    copied
                      ? {
                          color: 'var(--status-ok)',
                          borderColor: 'rgba(5, 150, 105, 0.35)',
                          background: 'rgba(5, 150, 105, 0.1)',
                        }
                      : undefined
                  }
                >
                  {copied ? <Check size={14} /> : <Copy size={14} />}
                  <span>{copied ? '已复制' : '复制验证码'}</span>
                </button>
              </div>

              <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                <div className="progress-track" style={{ flex: 1, height: 5 }}>
                  <div
                    className="progress-fill"
                    style={{
                      width: `${progressPct}%`,
                      background: isExpiring ? 'var(--status-warn)' : 'var(--accent-primary)',
                    }}
                  />
                </div>
                <span
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: 4,
                    fontSize: 11.5,
                    fontWeight: 600,
                    color: isExpiring ? 'var(--status-warn)' : 'var(--text-secondary)',
                    fontVariantNumeric: 'tabular-nums',
                    minWidth: 42,
                    justifyContent: 'flex-end',
                  }}
                >
                  <Clock size={12} />
                  {remainingSecs}s
                </span>
              </div>
            </>
          ) : (
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: 8,
                color: totpError ? 'var(--status-danger)' : 'var(--text-muted)',
                fontSize: 12.5,
                padding: '6px 0',
              }}
            >
              {totpError ? <AlertTriangle size={15} /> : <KeyRound size={15} />}
              <span>
                {totpError
                  ? `${totpError}，请检查输入的 Base32 字符 (A-Z, 2-7)`
                  : '暂未配置 2FA 密钥，请在下方录入 Base32 密钥或粘贴 otpauth:// 链接'}
              </span>
            </div>
          )}
        </div>

        {/* Secret Input */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
            <label
              htmlFor="totp-secret-input"
              style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text-primary)' }}
            >
              2FA 密钥 (Base32 / otpauth 链接)
            </label>
            {extractedHint && (
              <span className="badge badge-ok">已自动提取密钥</span>
            )}
          </div>
          <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
            <input
              id="totp-secret-input"
              type={showSecret ? 'text' : 'password'}
              className="input"
              value={secretInput}
              onChange={(e) => handleSecretChange(e.target.value)}
              placeholder="输入 Base32 密钥或粘贴 otpauth://totp/...?secret=XXXX"
              autoComplete="off"
              spellCheck={false}
              style={{
                width: '100%',
                paddingRight: 38,
                fontFamily:
                  "'JetBrains Mono', 'Cascadia Code', ui-monospace, SFMono-Regular, Menlo, monospace",
              }}
            />
            <button
              type="button"
              onClick={() => setShowSecret((v) => !v)}
              title={showSecret ? '隐藏密钥' : '显示明文密钥'}
              aria-label={showSecret ? '隐藏密钥' : '显示明文密钥'}
              style={{
                position: 'absolute',
                right: 6,
                width: 26,
                height: 26,
                border: 'none',
                borderRadius: 6,
                background: 'transparent',
                color: 'var(--text-muted)',
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                cursor: 'pointer',
              }}
            >
              {showSecret ? <EyeOff size={14} /> : <Eye size={14} />}
            </button>
          </div>
          <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
            支持带空格、横杠或大小写混合的 Base32 密钥；粘贴 otpauth 链接时将自动解析出密钥。
          </span>
        </div>

        {/* Backup Codes Textarea */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
            <label
              htmlFor="totp-backup-codes"
              style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text-primary)' }}
            >
              备用验证码（每行一个，加密保存）
            </label>
            <span className="badge badge-neutral">
              {backupCodeCount > 0 ? `${backupCodeCount} 条` : '未填写'}
            </span>
          </div>
          <textarea
            id="totp-backup-codes"
            className="input"
            rows={4}
            value={backupCodes}
            onChange={(e) => {
              setSaveError(null);
              setBackupCodes(e.target.value);
            }}
            placeholder={'每行输入一个备用恢复码，例如：\n8392 1044\n4920 8813'}
            spellCheck={false}
            style={{
              width: '100%',
              height: 'auto',
              minHeight: 92,
              padding: '8px 10px',
              resize: 'vertical',
              lineHeight: 1.55,
              fontFamily:
                "'JetBrains Mono', 'Cascadia Code', ui-monospace, SFMono-Regular, Menlo, monospace",
            }}
          />
        </div>

        {/* Save Error */}
        {saveError && (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 8,
              padding: '8px 10px',
              borderRadius: 8,
              background: 'rgba(220, 38, 38, 0.08)',
              border: '1px solid rgba(220, 38, 38, 0.25)',
              color: 'var(--status-danger)',
              fontSize: 12,
            }}
          >
            <AlertTriangle size={14} style={{ flexShrink: 0 }} />
            <span>{saveError}</span>
          </div>
        )}

        {/* Footer */}
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 10,
            paddingTop: 4,
            borderTop: '1px solid var(--border-subtle)',
          }}
        >
          <span
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 5,
              fontSize: 11.5,
              color: 'var(--text-muted)',
            }}
          >
            <Lock size={12} />
            <span>AES-256-GCM 加密落盘</span>
          </span>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button type="button" className="btn" onClick={onClose} disabled={saving}>
              取消
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={handleSave}
              disabled={saving || (secretInput.trim().length > 0 && Boolean(totpError))}
            >
              <Lock size={13} />
              <span>{saving ? '保存中...' : '加密保存'}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
