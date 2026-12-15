import { useEffect, useMemo, useRef, useState } from 'react';
import { Calendar, ListTree, Pause, Play, RefreshCw, Search, X, Zap } from 'lucide-react';
import { api, IS_GATEWAY_ENABLED } from '../api';
import type { RequestsJumpFilter, UsageRequestItem } from '../types';

let cachedRequests: UsageRequestItem[] = [];
let cachedKnownModels: string[] = [];
let cachedKnownAccounts: string[] = [];

function fmtTime(ts: number): string {
  const d = new Date(ts * 1000);
  return `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(
    d.getHours(),
  ).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}`;
}

function fmtTtft(ms?: number | null): string {
  if (!ms || ms <= 0) return '--';
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)}s`;
  return `${Math.round(ms)}ms`;
}

function effortBadgeClass(effort?: string): string {
  const e = (effort || '').toLowerCase();
  if (e === 'xhigh') return 'effort-badge effort-xhigh';
  if (e === 'high') return 'effort-badge effort-high';
  if (e === 'medium') return 'effort-badge effort-medium';
  if (e === 'low' || e === 'minimal') return 'effort-badge effort-low';
  if (e === 'orchestrator') return 'effort-badge effort-orchestrator';
  return 'effort-badge effort-standard';
}

export function RequestsPage({
  externalFilter,
  onClearExternalFilter,
}: {
  externalFilter?: RequestsJumpFilter | null;
  onClearExternalFilter?: () => void;
} = {}) {
  const [items, setItems] = useState<UsageRequestItem[]>(() => cachedRequests);
  const [limit, setLimit] = useState(100);
  const [search, setSearch] = useState('');
  const [modelFilter, setModelFilter] = useState('');
  const [dayFilter, setDayFilter] = useState<string>(() => externalFilter?.day || '');
  const [accountFilter, setAccountFilter] = useState<string>(() => externalFilter?.account || '');
  const [windowRange, setWindowRange] = useState<{
    startTs?: number;
    endTs?: number;
    label?: string;
  } | null>(() =>
    externalFilter && (externalFilter.startTs || externalFilter.endTs)
      ? {
          startTs: externalFilter.startTs,
          endTs: externalFilter.endTs,
          label: externalFilter.label,
        }
      : null,
  );
  const [knownModels, setKnownModels] = useState<string[]>(() => cachedKnownModels);
  const [knownAccounts, setKnownAccounts] = useState<string[]>(() => cachedKnownAccounts);
  const [sourceFilter, setSourceFilter] = useState<string>('');
  const [loading, setLoading] = useState(false);
  const [liveFollow, setLiveFollow] = useState(() => !externalFilter);
  const debounceRef = useRef<number | null>(null);

  useEffect(() => {
    if (!externalFilter) return;
    setDayFilter(externalFilter.day || '');
    setAccountFilter(externalFilter.account || '');
    setWindowRange(
      externalFilter.startTs || externalFilter.endTs
        ? {
            startTs: externalFilter.startTs,
            endTs: externalFilter.endTs,
            label: externalFilter.label,
          }
        : null,
    );
    setLiveFollow(false);
  }, [externalFilter?.nonce]);

  useEffect(() => {
    api
      .getUsageSummary(30, false)
      .then((sum) => {
        const list = (sum.by_model || [])
          .map((m) => m.model.trim())
          .filter(Boolean);
        if (list.length > 0) {
          cachedKnownModels = list;
          setKnownModels(list);
        }
        const accList = (sum.by_account || [])
          .map((a) => a.account.trim())
          .filter(Boolean);
        if (accList.length > 0) {
          cachedKnownAccounts = accList;
          setKnownAccounts(accList);
        }
      })
      .catch(() => {});
  }, []);

  const modelOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const m of knownModels) {
      if (m && !seen.has(m)) {
        seen.add(m);
        out.push(m);
      }
    }
    for (const row of items) {
      const m = row.model.trim();
      if (m && !seen.has(m)) {
        seen.add(m);
        out.push(m);
      }
    }
    return out;
  }, [knownModels, items]);

  const accountOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const a of knownAccounts) {
      if (a && !seen.has(a)) {
        seen.add(a);
        out.push(a);
      }
    }
    for (const row of items) {
      const a = row.account.trim();
      if (a && !seen.has(a)) {
        seen.add(a);
        out.push(a);
      }
    }
    if (accountFilter && !seen.has(accountFilter)) {
      out.unshift(accountFilter);
    }
    return out;
  }, [knownAccounts, items, accountFilter]);

  const load = async (
    q = search,
    mf = modelFilter,
    lim = limit,
    silent = false,
    day = dayFilter,
    acc = accountFilter,
    win = windowRange,
    sf = sourceFilter,
  ) => {
    if (!silent) setLoading(true);
    try {
      const hasExtra = Boolean(day || acc || win?.startTs || win?.endTs);
      const effectiveSearch = q.trim() || sf || undefined;
      const rows = await api.getUsageRequests(
        lim,
        mf || undefined,
        effectiveSearch,
        hasExtra
          ? {
              day: day || undefined,
              account: acc || undefined,
              startTs: !day ? win?.startTs : undefined,
              endTs: !day ? win?.endTs : undefined,
            }
          : undefined,
      );
      if (!q && !mf && !sf && !hasExtra) cachedRequests = rows;
      setItems(rows);
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load(
      search,
      modelFilter,
      limit,
      !dayFilter && !accountFilter && !windowRange && !sourceFilter && cachedRequests.length > 0,
      dayFilter,
      accountFilter,
      windowRange,
      sourceFilter,
    );
  }, [modelFilter, limit, dayFilter, accountFilter, windowRange, sourceFilter]);

  useEffect(() => {
    if (!liveFollow) return;
    const timer = window.setInterval(() => {
      load(search, modelFilter, limit, true, dayFilter, accountFilter, windowRange, sourceFilter);
    }, 5000);
    return () => window.clearInterval(timer);
  }, [liveFollow, search, modelFilter, limit, dayFilter, accountFilter, windowRange, sourceFilter]);

  const handleSearchChange = (val: string) => {
    setSearch(val);
    if (debounceRef.current) window.clearTimeout(debounceRef.current);
    debounceRef.current = window.setTimeout(() => {
      load(val, modelFilter, limit, true, dayFilter, accountFilter, windowRange, sourceFilter);
    }, 220);
  };

  const visibleItems = useMemo(() => {
    if (!sourceFilter) return items;
    const target = sourceFilter.toLowerCase();
    return items.filter((r) => {
      const src = (r.source || 'antigravity').toLowerCase();
      return target === 'antigravity' ? src !== 'gateway' : src === target;
    });
  }, [items, sourceFilter]);

  const hasScopedFilter = Boolean(dayFilter || accountFilter || windowRange || sourceFilter);

  const clearScopedFilters = () => {
    setDayFilter('');
    setAccountFilter('');
    setSourceFilter('');
    setWindowRange(null);
    onClearExternalFilter?.();
  };

  return (
    <section className="card" style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      <div className="section-header" style={{ marginBottom: 0 }}>
        <div className="section-title">
          <ListTree size={15} color="var(--accent-primary)" />
          <span>请求记录</span>
          <span className="section-subtitle">
            {dayFilter
              ? `${dayFilter} 共展示 ${visibleItems.length} 条记录`
              : windowRange?.label
                ? `${windowRange.label} · ${visibleItems.length} 条记录`
                : `共展示最近 ${visibleItems.length} 条模型调用与速率明细`}
          </span>
          <span className={`badge ${liveFollow ? 'badge-ok' : 'badge-neutral'}`} style={{ marginLeft: 4 }}>
            <span
              className="pulse-dot"
              style={{
                width: 6,
                height: 6,
                opacity: liveFollow ? 1 : 0.35,
              }}
            />
            <span>{liveFollow ? '每 5 秒实时跟进' : '已暂停自动刷新'}</span>
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => setLiveFollow((v) => !v)}
            title={liveFollow ? '暂停 5 秒自动刷新' : '开启 5 秒自动实时刷新'}
          >
            {liveFollow ? <Pause size={12} /> : <Play size={12} />}
            <span>{liveFollow ? '暂停' : '实时'}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={loading}
            onClick={() => load(search, modelFilter, limit, false, dayFilter, accountFilter, windowRange, sourceFilter)}
            title="立即刷新最新请求记录"
          >
            <RefreshCw size={12} className={loading ? 'spin-icon' : ''} />
          </button>
          <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
            <Calendar size={13} color="var(--text-muted)" style={{ position: 'absolute', left: 9, pointerEvents: 'none' }} />
            <input
              type="date"
              className="input"
              style={{ paddingLeft: 28, width: 148 }}
              value={dayFilter}
              title="按本地自然日筛选请求记录"
              onChange={(e) => {
                setDayFilter(e.target.value);
                if (e.target.value) {
                  setWindowRange(null);
                  setLiveFollow(false);
                }
              }}
            />
          </div>
          <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
            <Search size={13} color="var(--text-muted)" style={{ position: 'absolute', left: 9 }} />
            <input
              className="input"
              style={{ paddingLeft: 28, width: 200 }}
              placeholder="搜索账号、模型或会话..."
              value={search}
              onChange={(e) => handleSearchChange(e.target.value)}
            />
          </div>
          <select
            className="select"
            value={accountFilter}
            title="按账号筛选本地会话与调用明细"
            onChange={(e) => setAccountFilter(e.target.value)}
          >
            <option value="">全部账号</option>
            {accountOptions.map((a) => (
              <option key={a} value={a}>
                {a}
              </option>
            ))}
          </select>
          <select
            className="select"
            value={modelFilter}
            onChange={(e) => setModelFilter(e.target.value)}
          >
            <option value="">全部模型</option>
            {modelOptions.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
          {IS_GATEWAY_ENABLED && (
            <select
              className="select"
              value={sourceFilter}
              title="按数据来源筛选"
              onChange={(e) => setSourceFilter(e.target.value)}
            >
              <option value="">全部来源</option>
              <option value="antigravity">本地会话</option>
              <option value="gateway">API 网关</option>
            </select>
          )}
        </div>
      </div>

      {hasScopedFilter && (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 8,
            flexWrap: 'wrap',
            padding: '7px 10px',
            borderRadius: 8,
            background: 'var(--bg-subtle)',
            border: '1px solid var(--border-subtle)',
            fontSize: 12,
          }}
        >
          <span style={{ color: 'var(--text-muted)' }}>当前限定条件：</span>
          {dayFilter && <span className="badge badge-info">自然日 {dayFilter}</span>}
          {windowRange?.label && <span className="badge badge-info">{windowRange.label}</span>}
          {accountFilter && <span className="badge badge-ok">账号 {accountFilter}</span>}
          {sourceFilter && (
            <span className="badge badge-neutral">
              来源 {sourceFilter === 'gateway' ? 'API 网关' : '本地会话'}
            </span>
          )}
          <button
            type="button"
            className="btn btn-sm"
            style={{ marginLeft: 'auto', padding: '2px 8px', height: 24 }}
            onClick={clearScopedFilters}
          >
            <X size={12} />
            <span>清除筛选</span>
          </button>
        </div>
      )}

      <div style={{ overflowX: 'auto' }}>
        <table className="data-table">
          <thead>
            <tr>
              <th>时间</th>
              <th>模型</th>
              <th>推理强度</th>
              <th>账号</th>
              <th>会话编号</th>
              <th style={{ textAlign: 'right' }}>输入</th>
              <th style={{ textAlign: 'right' }}>缓存命中</th>
              <th style={{ textAlign: 'right' }}>命中率</th>
              <th style={{ textAlign: 'right' }}>输出</th>
              <th style={{ textAlign: 'right' }}>输出速率</th>
              <th style={{ textAlign: 'right' }}>首字 TTFT</th>
              <th style={{ textAlign: 'right' }}>等价费用</th>
            </tr>
          </thead>
          <tbody>
            {visibleItems.length === 0 ? (
              <tr>
                <td colSpan={12} style={{ textAlign: 'center', padding: 32, color: 'var(--text-muted)' }}>
                  暂无匹配的请求记录
                </td>
              </tr>
            ) : (
              visibleItems.map((r) => {
                const denom = r.input_tokens + r.cache_read_tokens;
                const hitPct = denom > 0 ? (r.cache_read_tokens / denom) * 100 : 0;
                const hitColor =
                  hitPct >= 80
                    ? 'var(--status-ok)'
                    : hitPct >= 50
                      ? 'var(--text-secondary)'
                      : 'var(--status-warn)';
                const effort = (r.reasoning_effort || '').trim();
                const tps = r.tokens_per_sec ?? 0;
                const isGateway = (r.source || '').toLowerCase() === 'gateway';
                return (
                  <tr key={r.event_key}>
                    <td style={{ color: 'var(--text-secondary)', whiteSpace: 'nowrap' }}>{fmtTime(r.ts)}</td>
                    <td style={{ whiteSpace: 'nowrap' }}>
                      <div style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                        <span className="badge badge-neutral">{r.model}</span>
                        {isGateway ? (
                          <span className="badge badge-info" style={{ fontSize: 10, padding: '1px 6px' }}>
                            网关
                          </span>
                        ) : (
                          <span className="badge badge-neutral" style={{ fontSize: 10, padding: '1px 6px' }}>
                            本地
                          </span>
                        )}
                      </div>
                    </td>
                    <td style={{ whiteSpace: 'nowrap' }}>
                      {effort ? (
                        <span className={effortBadgeClass(effort)}>{effort}</span>
                      ) : (
                        <span style={{ color: 'var(--text-muted)' }}>--</span>
                      )}
                    </td>
                    <td style={{ color: 'var(--text-primary)' }}>{r.account}</td>
                    <td style={{ fontFamily: 'monospace', fontSize: 11.5, color: 'var(--text-muted)' }}>
                      {r.session_id.slice(0, 14)}
                    </td>
                    <td style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums' }}>
                      {r.input_tokens.toLocaleString()}
                    </td>
                    <td style={{ textAlign: 'right', color: 'var(--status-ok)', fontVariantNumeric: 'tabular-nums' }}>
                      {r.cache_read_tokens.toLocaleString()}
                    </td>
                    <td style={{ textAlign: 'right', fontWeight: 600, color: hitColor, fontVariantNumeric: 'tabular-nums' }}>
                      {denom > 0 ? `${hitPct.toFixed(1)}%` : '--'}
                    </td>
                    <td style={{ textAlign: 'right', color: 'var(--status-warn)', fontVariantNumeric: 'tabular-nums' }}>
                      {r.output_tokens.toLocaleString()}
                    </td>
                    <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                      {tps > 0 ? (
                        <span
                          className="speed-chip"
                          title={`输出 ${r.output_tokens.toLocaleString()} tok ÷ 总耗时 ${(((r.ttft_ms ?? 0) + (r.gen_duration_ms ?? 0)) / 1000).toFixed(2)}s（首字 ${((r.ttft_ms ?? 0) / 1000).toFixed(2)}s + 流式 ${((r.gen_duration_ms ?? 0) / 1000).toFixed(2)}s）`}
                        >
                          <Zap size={10} />
                          <span>{tps.toFixed(1)} tok/s</span>
                        </span>
                      ) : (
                        <span style={{ color: 'var(--text-muted)' }}>--</span>
                      )}
                    </td>
                    <td
                      style={{
                        textAlign: 'right',
                        color: 'var(--text-secondary)',
                        fontVariantNumeric: 'tabular-nums',
                        whiteSpace: 'nowrap',
                      }}
                    >
                      {fmtTtft(r.ttft_ms)}
                    </td>
                    <td
                      style={{
                        textAlign: 'right',
                        fontWeight: 600,
                        color: 'var(--accent-primary)',
                        fontVariantNumeric: 'tabular-nums',
                      }}
                    >
                      ${r.cost_usd.toFixed(4)}
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>
      {items.length >= limit && (
        <div style={{ display: 'flex', justifyContent: 'center', paddingTop: 4 }}>
          <button
            type="button"
            className="btn btn-sm"
            disabled={loading}
            onClick={() => setLimit((l) => l + 150)}
          >
            {loading ? '加载中...' : `加载更多（当前已展示 ${visibleItems.length} 条）`}
          </button>
        </div>
      )}
    </section>
  );
}
