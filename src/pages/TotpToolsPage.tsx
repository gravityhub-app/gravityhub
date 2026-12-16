import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  BookmarkPlus,
  Check,
  ChevronDown,
  ChevronUp,
  Clock,
  Copy,
  Eye,
  EyeOff,
  FileKey2,
  KeyRound,
  Lock,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  X,
  Zap,
} from 'lucide-react';
import { api } from '../api';
import { computeTotp, extractTotpSecret } from '../components/TotpVaultModal';

export interface StandaloneTotpItem {
  id: string;
  name: string;
  issuer: string;
  secret: string;
  backup_codes: string;
  created_at: number;
}

const TOTP_PERIOD_SECS = 30;
const MONO_FONT =
  "'JetBrains Mono', 'Cascadia Code', 'Fira Code', ui-monospace, SFMono-Regular, Menlo, monospace";

interface ParsedOtpAuthMeta {
  secret: string;
  issuer: string;
  label: string;
  isOtpAuth: boolean;
}

function parseOtpAuthInput(raw: string): ParsedOtpAuthMeta {
  const trimmed = raw.trim();
  const secret = extractTotpSecret(trimmed);
  const isOtpAuth = /^otpauth:\/\//i.test(trimmed) || /[?&]secret=/i.test(trimmed);

  if (!/^otpauth:\/\//i.test(trimmed)) {
    return { secret, issuer: '', label: '', isOtpAuth };
  }

  try {
    const parsed = new URL(trimmed);
    const paramIssuer = (parsed.searchParams.get('issuer') ?? '').trim();
    const rawPath = decodeURIComponent(parsed.pathname.replace(/^\/+/, '')).trim();
    const colonIdx = rawPath.indexOf(':');
    if (colonIdx !== -1) {
      const pathIssuer = rawPath.slice(0, colonIdx).trim();
      const accountLabel = rawPath.slice(colonIdx + 1).trim();
      return {
        secret,
        issuer: paramIssuer || pathIssuer,
        label: accountLabel || rawPath,
        isOtpAuth: true,
      };
    }
    return {
      secret,
      issuer: paramIssuer,
      label: rawPath,
      isOtpAuth: true,
    };
  } catch {
    return { secret, issuer: '', label: '', isOtpAuth: true };
  }
}

function getCurrentRemainingSecs(): number {
  const epochSecs = Math.floor(Date.now() / 1000);
  return TOTP_PERIOD_SECS - (epochSecs % TOTP_PERIOD_SECS);
}

function formatTotpCode(code: string): string {
  if (!code || code.length < 6) return '--- ---';
  return `${code.slice(0, 3)} ${code.slice(3)}`;
}

async function copyToClipboard(text: string): Promise<boolean> {
  if (!text) return false;
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const textarea = document.createElement('textarea');
    textarea.value = text;
    textarea.style.position = 'fixed';
    textarea.style.opacity = '0';
    document.body.appendChild(textarea);
    textarea.select();
    try {
      return document.execCommand('copy');
    } catch {
      return false;
    } finally {
      document.body.removeChild(textarea);
    }
  }
}

export function TotpToolsPage() {
  const [items, setItems] = useState<StandaloneTotpItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  // Unified 30s countdown & computed 6-digit codes
  const [remainingSecs, setRemainingSecs] = useState<number>(() => getCurrentRemainingSecs());
  const [itemCodes, setItemCodes] = useState<Record<string, { code?: string; error?: string }>>({});

  // Block 1: Quick test bar (ephemeral, not persisted)
  const [quickInput, setQuickInput] = useState('');
  const [quickCode, setQuickCode] = useState('');
  const [quickError, setQuickError] = useState<string | null>(null);

  // Block 2: Collapsible add form
  const [formOpen, setFormOpen] = useState(false);
  const [formName, setFormName] = useState('');
  const [formIssuer, setFormIssuer] = useState('');
  const [formSecret, setFormSecret] = useState('');
  const [formBackupCodes, setFormBackupCodes] = useState('');
  const [showFormSecret, setShowFormSecret] = useState(false);
  const [formExtractedHint, setFormExtractedHint] = useState(false);
  const [formSaving, setFormSaving] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  // Block 3: List controls & card states
  const [searchQuery, setSearchQuery] = useState('');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [expandedBackupIds, setExpandedBackupIds] = useState<Record<string, boolean>>({});
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  const formSectionRef = useRef<HTMLElement | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  const quickMeta = useMemo(() => parseOtpAuthInput(quickInput), [quickInput]);
  const formNormalizedSecret = useMemo(() => extractTotpSecret(formSecret), [formSecret]);

  const formBackupCount = useMemo(
    () =>
      formBackupCodes
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean).length,
    [formBackupCodes],
  );

  const loadItems = useCallback(async () => {
    setLoadError(null);
    try {
      const list = await api.listStandaloneTotps();
      setItems(Array.isArray(list) ? list : []);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : '读取 2FA 密钥列表失败');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadItems();
  }, [loadItems]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const markCopied = useCallback((key: string) => {
    setCopiedKey(key);
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = window.setTimeout(() => {
      setCopiedKey((cur) => (cur === key ? null : cur));
    }, 2000);
  }, []);

  const handleCopy = useCallback(
    async (key: string, value: string) => {
      const ok = await copyToClipboard(value);
      if (ok) {
        markCopied(key);
      }
    },
    [markCopied],
  );

  // Recompute all saved items + quick test code together on every second tick
  const refreshAllCodes = useCallback(async () => {
    setRemainingSecs(getCurrentRemainingSecs());

    if (!quickMeta.secret) {
      setQuickCode('');
      setQuickError(quickInput.trim() ? '未检测到有效的 Base32 密钥' : null);
    } else {
      try {
        const res = await computeTotp(quickMeta.secret);
        setQuickCode(res.code);
        setQuickError(null);
        setRemainingSecs(res.remainingSecs);
      } catch (err) {
        setQuickCode('');
        setQuickError(err instanceof Error ? err.message : '密钥解析失败');
      }
    }

    if (items.length === 0) {
      setItemCodes({});
      return;
    }

    const entries = await Promise.all(
      items.map(async (item) => {
        try {
          const res = await computeTotp(item.secret);
          return [item.id, { code: res.code }] as const;
        } catch (err) {
          return [
            item.id,
            { error: err instanceof Error ? err.message : '密钥无效' },
          ] as const;
        }
      }),
    );

    const nextMap: Record<string, { code?: string; error?: string }> = {};
    for (const [id, result] of entries) {
      nextMap[id] = result;
    }
    setItemCodes(nextMap);
  }, [items, quickInput, quickMeta.secret]);

  useEffect(() => {
    let active = true;
    let lastEpoch = Math.floor(Date.now() / 1000);

    const run = () => {
      if (!active) return;
      refreshAllCodes();
    };

    run();
    const timer = window.setInterval(() => {
      const nowEpoch = Math.floor(Date.now() / 1000);
      if (nowEpoch !== lastEpoch) {
        lastEpoch = nowEpoch;
        run();
      }
    }, 250);

    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [refreshAllCodes]);

  const handleSaveQuickAsItem = () => {
    if (!quickMeta.secret) return;
    setFormOpen(true);
    setFormError(null);
    setFormSecret(quickMeta.secret);
    setFormExtractedHint(quickMeta.isOtpAuth);
    if (quickMeta.issuer) {
      setFormIssuer(quickMeta.issuer);
    }
    if (quickMeta.label) {
      setFormName(quickMeta.label);
    }
    window.setTimeout(() => {
      formSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    }, 40);
  };

  const handleFormSecretChange = (rawValue: string) => {
    setFormError(null);
    const meta = parseOtpAuthInput(rawValue);
    if (meta.isOtpAuth && meta.secret) {
      setFormSecret(meta.secret);
      setFormExtractedHint(true);
      if (!formIssuer.trim() && meta.issuer) {
        setFormIssuer(meta.issuer);
      }
      if (!formName.trim() && meta.label) {
        setFormName(meta.label);
      }
      return;
    }
    setFormExtractedHint(false);
    setFormSecret(rawValue);
  };

  const resetForm = () => {
    setFormName('');
    setFormIssuer('');
    setFormSecret('');
    setFormBackupCodes('');
    setFormExtractedHint(false);
    setFormError(null);
  };

  const handleSaveItem = async (e: React.FormEvent) => {
    e.preventDefault();
    setFormError(null);

    const trimmedName = formName.trim();
    const trimmedIssuer = formIssuer.trim();
    const normalizedSecret = extractTotpSecret(formSecret);

    if (!trimmedName) {
      setFormError('请填写 2FA 项目名称（如 GitHub 主号）');
      return;
    }
    if (!normalizedSecret) {
      setFormError('请填写有效的 Base32 密钥或 otpauth:// 链接');
      return;
    }

    try {
      await computeTotp(normalizedSecret);
    } catch (err) {
      setFormError(err instanceof Error ? err.message : 'Base32 密钥格式不正确');
      return;
    }

    setFormSaving(true);
    try {
      await api.saveStandaloneTotp(
        trimmedName,
        trimmedIssuer,
        normalizedSecret,
        formBackupCodes.trim(),
      );
      resetForm();
      setFormOpen(false);
      await loadItems();
    } catch (err) {
      setFormError(err instanceof Error ? err.message : '加密保存失败，请重试');
    } finally {
      setFormSaving(false);
    }
  };

  const handleDeleteItem = async (id: string) => {
    setDeletingId(id);
    try {
      await api.deleteStandaloneTotp(id);
      setConfirmDeleteId((cur) => (cur === id ? null : cur));
      await loadItems();
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : '删除失败，请重试');
    } finally {
      setDeletingId(null);
    }
  };

  const filteredItems = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (item) =>
        item.name.toLowerCase().includes(q) ||
        item.issuer.toLowerCase().includes(q),
    );
  }, [items, searchQuery]);

  const progressPct = Math.max(0, Math.min(100, (remainingSecs / TOTP_PERIOD_SECS) * 100));
  const isExpiring = remainingSecs <= 5;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* Block 1: Quick Test Bar (Ephemeral, not persisted) */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <Zap size={15} color="var(--accent-primary)" />
            <span>快速验码</span>
            <span className="section-subtitle">
              临时测试，不保存 — 粘贴任意 Base32 密钥或 otpauth:// 链接立即算码
            </span>
          </div>
          <span className="badge badge-neutral">
            <Clock size={11} />
            <span>{remainingSecs}s 后刷新</span>
          </span>
        </div>

        <div
          style={{
            display: 'flex',
            alignItems: 'stretch',
            gap: 12,
            flexWrap: 'wrap',
          }}
        >
          {/* Left: Secret / otpauth input */}
          <div style={{ flex: '1 1 320px', minWidth: 0, display: 'flex', flexDirection: 'column', gap: 5 }}>
            <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
              <KeyRound
                size={14}
                color="var(--text-muted)"
                style={{ position: 'absolute', left: 10, pointerEvents: 'none' }}
              />
              <input
                className="input"
                value={quickInput}
                onChange={(e) => setQuickInput(e.target.value)}
                placeholder="粘贴 Base32 密钥或 otpauth://totp/...?secret=XXXX"
                autoComplete="off"
                spellCheck={false}
                style={{
                  width: '100%',
                  height: 38,
                  paddingLeft: 32,
                  paddingRight: quickInput ? 34 : 10,
                  fontFamily: MONO_FONT,
                }}
              />
              {quickInput && (
                <button
                  type="button"
                  onClick={() => setQuickInput('')}
                  title="清空输入"
                  aria-label="清空输入"
                  style={{
                    position: 'absolute',
                    right: 6,
                    width: 24,
                    height: 24,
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
                  <X size={13} />
                </button>
              )}
            </div>
            {quickError && (
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  gap: 5,
                  fontSize: 11.5,
                  color: 'var(--status-danger)',
                }}
              >
                <AlertTriangle size={12} />
                <span>{quickError}（需有效 Base32 字符 A-Z, 2-7）</span>
              </div>
            )}
          </div>

          {/* Right: Live 6-digit code + countdown + copy + save */}
          <div
            className="sub-card"
            style={{
              flex: '0 0 auto',
              maxWidth: '100%',
              padding: '6px 12px',
              display: 'flex',
              alignItems: 'center',
              gap: 12,
              flexWrap: 'wrap',
              borderColor: quickCode ? 'var(--accent-border)' : 'var(--border-subtle)',
            }}
          >
            <div style={{ display: 'flex', flexDirection: 'column', gap: 3, minWidth: 124 }}>
              <div
                style={{
                  fontFamily: MONO_FONT,
                  fontSize: 21,
                  fontWeight: 700,
                  letterSpacing: '0.08em',
                  lineHeight: 1.1,
                  fontVariantNumeric: 'tabular-nums',
                  color: quickCode
                    ? isExpiring
                      ? 'var(--status-warn)'
                      : 'var(--text-primary)'
                    : 'var(--text-muted)',
                  userSelect: quickCode ? 'all' : 'none',
                }}
              >
                {formatTotpCode(quickCode)}
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                <div className="progress-track" style={{ flex: 1, height: 3 }}>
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
                    fontSize: 11,
                    fontWeight: 600,
                    fontVariantNumeric: 'tabular-nums',
                    color: isExpiring ? 'var(--status-warn)' : 'var(--text-muted)',
                    minWidth: 24,
                    textAlign: 'right',
                  }}
                >
                  {remainingSecs}s
                </span>
              </div>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <button
                type="button"
                className={`btn btn-sm ${copiedKey === 'quick' ? '' : 'btn-primary'}`}
                disabled={!quickCode}
                onClick={() => handleCopy('quick', quickCode)}
                style={
                  copiedKey === 'quick'
                    ? {
                        color: 'var(--status-ok)',
                        borderColor: 'rgba(5, 150, 105, 0.35)',
                        background: 'rgba(5, 150, 105, 0.1)',
                      }
                    : undefined
                }
              >
                {copiedKey === 'quick' ? <Check size={13} /> : <Copy size={13} />}
                <span>{copiedKey === 'quick' ? '已复制' : '复制'}</span>
              </button>

              <button
                type="button"
                className="btn btn-sm"
                disabled={!quickCode}
                onClick={handleSaveQuickAsItem}
                title="将当前密钥填入下方表单并保存"
              >
                <BookmarkPlus size={13} />
                <span>保存为常用项</span>
              </button>
            </div>
          </div>
        </div>
      </section>

      {/* Block 2: Collapsible Add Form */}
      <section
        ref={formSectionRef}
        className="card"
        style={{ display: 'flex', flexDirection: 'column', gap: formOpen ? 14 : 0 }}
      >
        <div
          className="section-header"
          style={{ marginBottom: 0, cursor: 'pointer' }}
          onClick={() => setFormOpen((v) => !v)}
        >
          <div className="section-title">
            <Plus size={15} color="var(--accent-indigo)" />
            <span>添加常用 2FA</span>
            <span className="badge badge-info">
              <Lock size={10} />
              <span>AES-256-GCM 独立加密</span>
            </span>
            <span className="section-subtitle">
              支持 GitHub、Cloudflare、备用 Google 号、服务器等外部平台密钥
            </span>
          </div>

          <button
            type="button"
            className="btn btn-sm"
            onClick={(e) => {
              e.stopPropagation();
              setFormOpen((v) => !v);
            }}
          >
            {formOpen ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
            <span>{formOpen ? '收起表单' : '展开添加'}</span>
          </button>
        </div>

        {formOpen && (
          <form
            onSubmit={handleSaveItem}
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: 12,
              paddingTop: 12,
              borderTop: '1px solid var(--border-subtle)',
            }}
          >
            <div className="grid-2">
              <div style={{ display: 'flex', flexDirection: 'column', gap: 5 }}>
                <label
                  htmlFor="standalone-totp-name"
                  style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}
                >
                  名称 <span style={{ color: 'var(--status-danger)' }}>*</span>
                </label>
                <input
                  id="standalone-totp-name"
                  className="input"
                  placeholder="例如：GitHub 主号、Cloudflare 账号"
                  value={formName}
                  onChange={(e) => {
                    setFormError(null);
                    setFormName(e.target.value);
                  }}
                />
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: 5 }}>
                <label
                  htmlFor="standalone-totp-issuer"
                  style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}
                >
                  平台 / 备注（可选）
                </label>
                <input
                  id="standalone-totp-issuer"
                  className="input"
                  placeholder="例如：GitHub、Google、香港服务器"
                  value={formIssuer}
                  onChange={(e) => setFormIssuer(e.target.value)}
                />
              </div>
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 5 }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
                <label
                  htmlFor="standalone-totp-secret"
                  style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}
                >
                  2FA 密钥 (Base32 或 otpauth:// 链接){' '}
                  <span style={{ color: 'var(--status-danger)' }}>*</span>
                </label>
                {formExtractedHint && <span className="badge badge-ok">已自动提取密钥</span>}
              </div>
              <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
                <input
                  id="standalone-totp-secret"
                  type={showFormSecret ? 'text' : 'password'}
                  className="input"
                  placeholder="输入 Base32 密钥或粘贴 otpauth://totp/...?secret=XXXX"
                  value={formSecret}
                  onChange={(e) => handleFormSecretChange(e.target.value)}
                  autoComplete="off"
                  spellCheck={false}
                  style={{ width: '100%', paddingRight: 36, fontFamily: MONO_FONT }}
                />
                <button
                  type="button"
                  onClick={() => setShowFormSecret((v) => !v)}
                  title={showFormSecret ? '隐藏密钥' : '显示明文密钥'}
                  aria-label={showFormSecret ? '隐藏密钥' : '显示明文密钥'}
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
                  {showFormSecret ? <EyeOff size={14} /> : <Eye size={14} />}
                </button>
              </div>
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 5 }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
                <label
                  htmlFor="standalone-totp-backup"
                  style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}
                >
                  备用恢复码（可选，每行一个）
                </label>
                <span className="badge badge-neutral">
                  {formBackupCount > 0 ? `${formBackupCount} 条` : '未填写'}
                </span>
              </div>
              <textarea
                id="standalone-totp-backup"
                className="input"
                rows={3}
                placeholder={'每行输入一个备用恢复码，例如：\n8392-1044\n4920-8813'}
                value={formBackupCodes}
                onChange={(e) => setFormBackupCodes(e.target.value)}
                spellCheck={false}
                style={{
                  width: '100%',
                  height: 'auto',
                  minHeight: 74,
                  padding: '8px 10px',
                  resize: 'vertical',
                  lineHeight: 1.5,
                  fontFamily: MONO_FONT,
                }}
              />
            </div>

            {formError && (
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
                <span>{formError}</span>
              </div>
            )}

            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 10,
                flexWrap: 'wrap',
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
                <span>所有密钥与备用码均通过 AES-256-GCM 加密保存在本地</span>
              </span>

              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <button
                  type="button"
                  className="btn"
                  disabled={formSaving}
                  onClick={() => {
                    resetForm();
                    setFormOpen(false);
                  }}
                >
                  取消
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={formSaving || !formName.trim() || !formNormalizedSecret}
                >
                  <Lock size={13} />
                  <span>{formSaving ? '保存中...' : '加密保存'}</span>
                </button>
              </div>
            </div>
          </form>
        )}
      </section>

      {/* Block 3: Saved 2FA Cards Grid */}
      <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div className="section-title">
            <ShieldCheck size={15} color="var(--accent-primary)" />
            <span>已保存的 2FA</span>
            <span className="badge badge-neutral">{items.length} 项</span>
            <span className="section-subtitle">每 30 秒自动刷新动态验证码</span>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            {items.length > 0 && (
              <div
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 8,
                  padding: '4px 10px',
                  borderRadius: 999,
                  background: 'var(--bg-surface-muted)',
                  border: '1px solid var(--border-subtle)',
                  fontSize: 11.5,
                  color: isExpiring ? 'var(--status-warn)' : 'var(--text-secondary)',
                  fontVariantNumeric: 'tabular-nums',
                }}
              >
                <Clock size={12} />
                <span>剩余 {remainingSecs}s</span>
                <div className="progress-track" style={{ width: 46, height: 4 }}>
                  <div
                    className="progress-fill"
                    style={{
                      width: `${progressPct}%`,
                      background: isExpiring ? 'var(--status-warn)' : 'var(--accent-primary)',
                    }}
                  />
                </div>
              </div>
            )}

            {items.length > 0 && (
              <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
                <Search
                  size={13}
                  color="var(--text-muted)"
                  style={{ position: 'absolute', left: 9, pointerEvents: 'none' }}
                />
                <input
                  className="input"
                  style={{ paddingLeft: 28, width: 190 }}
                  placeholder="筛选名称或平台..."
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                />
              </div>
            )}

            {!formOpen && (
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => setFormOpen(true)}
              >
                <Plus size={13} />
                <span>添加 2FA</span>
              </button>
            )}
          </div>
        </div>

        {loadError && (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
              padding: '9px 12px',
              borderRadius: 8,
              background: 'rgba(220, 38, 38, 0.08)',
              border: '1px solid rgba(220, 38, 38, 0.25)',
              color: 'var(--status-danger)',
              fontSize: 12,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <AlertTriangle size={14} />
              <span>{loadError}</span>
            </div>
            <button type="button" className="btn btn-sm" onClick={loadItems}>
              <RefreshCw size={12} />
              <span>重试</span>
            </button>
          </div>
        )}

        {loading ? (
          <div
            className="sub-card"
            style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)' }}
          >
            正在解密并加载本地 2FA 密钥库...
          </div>
        ) : filteredItems.length === 0 ? (
          <div
            className="sub-card"
            style={{
              padding: '34px 20px',
              display: 'flex',
              flexDirection: 'column',
              alignItems: 'center',
              gap: 10,
              textAlign: 'center',
            }}
          >
            <div
              style={{
                width: 40,
                height: 40,
                borderRadius: 12,
                background: 'var(--accent-soft)',
                border: '1px solid var(--accent-border)',
                color: 'var(--accent-primary)',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <KeyRound size={18} />
            </div>
            <div style={{ fontSize: 13.5, fontWeight: 600, color: 'var(--text-primary)' }}>
              {items.length === 0 ? '暂未保存任何外部 2FA 验证项' : '没有匹配的 2FA 项目'}
            </div>
            <div style={{ fontSize: 12, color: 'var(--text-muted)', maxWidth: 420 }}>
              {items.length === 0
                ? '你可以点击下方按钮添加 GitHub、Cloudflare、备用 Google 号或服务器 2FA；如果只是临时验码，也可以直接用顶部的快速验码条。'
                : '请尝试修改搜索关键词，或清空筛选条件查看全部项目。'}
            </div>
            {items.length === 0 && !formOpen && (
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => setFormOpen(true)}
              >
                <Plus size={13} />
                <span>立即添加 2FA</span>
              </button>
            )}
          </div>
        ) : (
          <div className="grid-3">
            {filteredItems.map((item) => {
              const codeState = itemCodes[item.id];
              const code = codeState?.code ?? '';
              const codeError = codeState?.error;
              const isCopied = copiedKey === item.id;
              const backupLines = item.backup_codes
                .split(/\r?\n/)
                .map((l) => l.trim())
                .filter(Boolean);
              const hasBackupCodes = backupLines.length > 0;
              const backupExpanded = Boolean(expandedBackupIds[item.id]);
              const isBackupCopied = copiedKey === `backup-${item.id}`;
              const isConfirmingDelete = confirmDeleteId === item.id;
              const isDeleting = deletingId === item.id;

              return (
                <article
                  key={item.id}
                  className="sub-card"
                  style={{
                    display: 'flex',
                    flexDirection: 'column',
                    gap: 10,
                    justifyContent: 'space-between',
                  }}
                >
                  {/* Card Header: Name + Issuer Badge + Delete Action */}
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'flex-start',
                      justifyContent: 'space-between',
                      gap: 8,
                    }}
                  >
                    <div style={{ minWidth: 0, display: 'flex', flexDirection: 'column', gap: 4 }}>
                      <div
                        style={{
                          fontSize: 13.5,
                          fontWeight: 600,
                          color: 'var(--text-primary)',
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                          whiteSpace: 'nowrap',
                        }}
                        title={item.name}
                      >
                        {item.name}
                      </div>
                      {item.issuer ? (
                        <div>
                          <span className="badge badge-info">{item.issuer}</span>
                        </div>
                      ) : (
                        <div>
                          <span className="badge badge-neutral">通用 2FA</span>
                        </div>
                      )}
                    </div>

                    {isConfirmingDelete ? (
                      <div style={{ display: 'flex', alignItems: 'center', gap: 4, flexShrink: 0 }}>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          disabled={isDeleting}
                          onClick={() => handleDeleteItem(item.id)}
                        >
                          {isDeleting ? '删除中' : '确认'}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={isDeleting}
                          onClick={() => setConfirmDeleteId(null)}
                        >
                          取消
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        className="btn btn-sm"
                        title="删除此 2FA 项"
                        aria-label={`删除 ${item.name}`}
                        onClick={() => setConfirmDeleteId(item.id)}
                        style={{
                          padding: '0 7px',
                          color: 'var(--text-muted)',
                          flexShrink: 0,
                        }}
                      >
                        <Trash2 size={13} />
                      </button>
                    )}
                  </div>

                  {/* Live 6-digit Code Box + Copy */}
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 10,
                      padding: '10px 12px',
                      borderRadius: 8,
                      background: 'var(--bg-surface)',
                      border: '1px solid var(--border-subtle)',
                    }}
                  >
                    {codeError ? (
                      <div
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: 6,
                          color: 'var(--status-danger)',
                          fontSize: 12,
                        }}
                      >
                        <AlertTriangle size={14} />
                        <span>{codeError}</span>
                      </div>
                    ) : (
                      <div
                        style={{
                          fontFamily: MONO_FONT,
                          fontSize: 24,
                          fontWeight: 700,
                          letterSpacing: '0.08em',
                          lineHeight: 1.15,
                          fontVariantNumeric: 'tabular-nums',
                          color: isExpiring ? 'var(--status-warn)' : 'var(--text-primary)',
                          userSelect: 'all',
                        }}
                      >
                        {formatTotpCode(code)}
                      </div>
                    )}

                    <button
                      type="button"
                      className={`btn btn-sm ${isCopied ? '' : 'btn-primary'}`}
                      disabled={!code}
                      onClick={() => handleCopy(item.id, code)}
                      style={
                        isCopied
                          ? {
                              color: 'var(--status-ok)',
                              borderColor: 'rgba(5, 150, 105, 0.35)',
                              background: 'rgba(5, 150, 105, 0.1)',
                            }
                          : undefined
                      }
                    >
                      {isCopied ? <Check size={13} /> : <Copy size={13} />}
                      <span>{isCopied ? '已复制' : '复制'}</span>
                    </button>
                  </div>

                  {/* 30s Countdown Bar */}
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                    <div className="progress-track" style={{ flex: 1, height: 4 }}>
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
                        fontSize: 11,
                        fontWeight: 600,
                        fontVariantNumeric: 'tabular-nums',
                        color: isExpiring ? 'var(--status-warn)' : 'var(--text-muted)',
                        minWidth: 26,
                        textAlign: 'right',
                      }}
                    >
                      {remainingSecs}s
                    </span>
                  </div>

                  {/* Optional Backup Codes Drawer */}
                  {hasBackupCodes && (
                    <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ justifyContent: 'space-between', width: '100%' }}
                        onClick={() =>
                          setExpandedBackupIds((prev) => ({
                            ...prev,
                            [item.id]: !prev[item.id],
                          }))
                        }
                      >
                        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                          <FileKey2 size={12} />
                          <span>查看备用码 ({backupLines.length})</span>
                        </span>
                        {backupExpanded ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
                      </button>

                      {backupExpanded && (
                        <div
                          style={{
                            padding: '8px 10px',
                            borderRadius: 8,
                            background: 'var(--bg-surface)',
                            border: '1px solid var(--border-subtle)',
                            display: 'flex',
                            flexDirection: 'column',
                            gap: 6,
                          }}
                        >
                          <div
                            style={{
                              display: 'flex',
                              alignItems: 'center',
                              justifyContent: 'space-between',
                            }}
                          >
                            <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                              备用恢复码
                            </span>
                            <button
                              type="button"
                              className="btn btn-sm"
                              style={{ height: 22, padding: '0 7px', fontSize: 11 }}
                              onClick={() =>
                                handleCopy(`backup-${item.id}`, backupLines.join('\n'))
                              }
                            >
                              {isBackupCopied ? <Check size={11} /> : <Copy size={11} />}
                              <span>{isBackupCopied ? '已复制' : '复制全部'}</span>
                            </button>
                          </div>
                          <div
                            style={{
                              display: 'grid',
                              gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
                              gap: '3px 8px',
                              fontFamily: MONO_FONT,
                              fontSize: 11.5,
                              color: 'var(--text-primary)',
                              userSelect: 'all',
                            }}
                          >
                            {backupLines.map((line, idx) => (
                              <span
                                key={`${item.id}-bk-${idx}`}
                                style={{
                                  overflow: 'hidden',
                                  textOverflow: 'ellipsis',
                                  whiteSpace: 'nowrap',
                                }}
                                title={line}
                              >
                                {line}
                              </span>
                            ))}
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
