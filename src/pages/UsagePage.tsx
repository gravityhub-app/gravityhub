import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowUpRight,
  BarChart3,
  Calendar,
  ChevronLeft,
  ChevronRight,
  Clock,
  Coins,
  Cpu,
  Database,
  Flag,
  Gauge,
  History,
  PieChart,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
  TrendingUp,
  X,
  Zap,
} from 'lucide-react';
import { api } from '../api';
import { ModelDonutChart } from '../components/ModelDonutChart';
import { TierBadge } from '../components/TierBadge';
import type {
  AccountResetCycleStat,
  RequestsJumpFilter,
  ResetCycleReport,
  UsageHourStat,
  UsageModelStat,
  UsageSummary,
} from '../types';

type UsageViewMode = 'today' | '7d' | '30d' | 'all' | 'day' | 'reset';

function fmtTok(n: number): string {
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function fmtTokZh(n: number): string {
  if (n >= 100_000_000) return `${(n / 100_000_000).toFixed(2)} 亿`;
  if (n >= 10_000) return `${(n / 10_000).toFixed(1)} 万`;
  return Math.round(n).toLocaleString();
}

function fmtTtft(ms?: number | null): string {
  if (!ms || ms <= 0) return '--';
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)}s`;
  return `${Math.round(ms)}ms`;
}

function formatLocalDayStr(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

function todayLocalDayStr(): string {
  return formatLocalDayStr(new Date());
}

function shiftDayStr(dayStr: string, deltaDays: number): string {
  const parts = dayStr.split('-').map((x) => Number(x));
  if (parts.length !== 3 || parts.some((x) => !Number.isFinite(x))) {
    return todayLocalDayStr();
  }
  const dt = new Date(parts[0], parts[1] - 1, parts[2]);
  dt.setDate(dt.getDate() + deltaDays);
  return formatLocalDayStr(dt);
}

function fmtTsShort(ts: number): string {
  const d = new Date(ts * 1000);
  return `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(
    d.getHours(),
  ).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

function fmtTsFull(ts: number): string {
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(
    d.getHours(),
  ).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

function toDateTimeLocalValue(ts: number): string {
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}T${String(
    d.getHours(),
  ).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

function fmtCountdown(targetTs?: number | null): string {
  if (!targetTs) return '--';
  const diff = targetTs - Math.floor(Date.now() / 1000);
  if (diff <= 0) return '即将重置';
  const days = Math.floor(diff / 86400);
  const hours = Math.floor((diff % 86400) / 3600);
  const mins = Math.floor((diff % 3600) / 60);
  if (days > 0) return `${days}天${hours}时后`;
  if (hours > 0) return `${hours}时${mins}分后`;
  return `${Math.max(1, mins)}分后`;
}

function resetSourceBadge(source: string): { label: string; cls: string } {
  switch (source) {
    case 'official_manual':
      return { label: '官方手动重置', cls: 'badge-info' };
    case 'user_manual':
      return { label: '手动校正', cls: 'badge-warn' };
    case 'natural_7d':
      return { label: '自然周重置', cls: 'badge-ok' };
    case 'inferred_7d':
      return { label: '7天推算', cls: 'badge-neutral' };
    default:
      return { label: '全池基准', cls: 'badge-neutral' };
  }
}

function effortBadgeClass(effort?: string): string {
  const e = (effort || 'Standard').toLowerCase();
  if (e === 'xhigh') return 'effort-badge effort-xhigh';
  if (e === 'high') return 'effort-badge effort-high';
  if (e === 'medium') return 'effort-badge effort-medium';
  if (e === 'low' || e === 'minimal') return 'effort-badge effort-low';
  if (e === 'orchestrator') return 'effort-badge effort-orchestrator';
  return 'effort-badge effort-standard';
}

function deriveModelDisplay(m: UsageModelStat): { base: string; effort: string } {
  if (m.base_model && m.base_model.trim()) {
    return {
      base: m.base_model.trim(),
      effort: (m.reasoning_effort || 'Standard').trim() || 'Standard',
    };
  }
  const match = m.model.match(/^(.*?)\s*\((XHigh|High|Medium|Low|Minimal|Orchestrator|Standard)\)\s*$/i);
  if (match) {
    return { base: match[1].trim(), effort: match[2] };
  }
  return { base: m.model, effort: (m.reasoning_effort || 'Standard').trim() || 'Standard' };
}

const usageSummaryCache = new Map<string, UsageSummary>();
const resetReportCache = new Map<string, ResetCycleReport>();

interface ResetMarkerModalState {
  scope: 'global' | 'account';
  account: string | null;
  datetimeLocal: string;
  note: string;
}

export function UsagePage({
  onNotify,
  onOpenRequests,
}: {
  onNotify?: (msg: string) => void;
  onOpenRequests?: (filter: Omit<RequestsJumpFilter, 'nonce'>) => void;
} = {}) {
  const [viewMode, setViewMode] = useState<UsageViewMode>('30d');
  const [selectedDay, setSelectedDay] = useState<string>(() => todayLocalDayStr());
  const [resetMode, setResetMode] = useState<'per_account' | 'global_cycle'>('per_account');
  const [selectedCycleId, setSelectedCycleId] = useState<string>('current');
  const [showZeroAccounts, setShowZeroAccounts] = useState<boolean>(false);
  const [showResetEvents, setShowResetEvents] = useState<boolean>(false);

  const [modelSort, setModelSort] = useState<'tokens' | 'cost' | 'speed'>('tokens');
  const [speedTableSort, setSpeedTableSort] = useState<'speed' | 'requests' | 'cost'>('speed');

  const [summary, setSummary] = useState<UsageSummary | null>(
    () => usageSummaryCache.get('30d') || null,
  );
  const [cycleReport, setCycleReport] = useState<ResetCycleReport | null>(
    () => resetReportCache.get('per_account:current') || null,
  );
  const [loading, setLoading] = useState(false);

  const [markerModal, setMarkerModal] = useState<ResetMarkerModalState | null>(null);
  const [savingMarker, setSavingMarker] = useState(false);

  const loadData = useCallback(
    async (
      mode: UsageViewMode,
      dayStr: string,
      rMode: 'per_account' | 'global_cycle',
      cId: string,
      refresh = false,
      silent = false,
    ) => {
      if (!silent) setLoading(true);
      try {
        if (mode === 'reset') {
          const rep = await api.getResetCycleReport(rMode, cId, refresh);
          const key = `${rMode}:${cId}`;
          resetReportCache.set(key, rep);
          setCycleReport(rep);
          setSummary(rep.summary);
        } else {
          const days =
            mode === 'today' || mode === 'day'
              ? 1
              : mode === '7d'
                ? 7
                : mode === '30d'
                  ? 30
                  : 0;
          const explicitDay = mode === 'day' ? dayStr : mode === 'today' ? todayLocalDayStr() : undefined;
          const res = await api.getUsageSummary(days, refresh, explicitDay ? { day: explicitDay } : undefined);
          const key = mode === 'day' ? `day:${dayStr}` : mode;
          usageSummaryCache.set(key, res);
          setSummary(res);
        }
      } catch (err) {
        if (!silent) {
          onNotify?.(`读取用量数据失败: ${String(err)}`);
        }
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [onNotify],
  );

  useEffect(() => {
    if (viewMode === 'reset') {
      const key = `${resetMode}:${selectedCycleId}`;
      const cached = resetReportCache.get(key);
      if (cached) {
        setCycleReport(cached);
        setSummary(cached.summary);
        loadData(viewMode, selectedDay, resetMode, selectedCycleId, false, true);
      } else {
        loadData(viewMode, selectedDay, resetMode, selectedCycleId, false, false);
      }
    } else {
      const key = viewMode === 'day' ? `day:${selectedDay}` : viewMode;
      const cached = usageSummaryCache.get(key);
      if (cached) {
        setSummary(cached);
        loadData(viewMode, selectedDay, resetMode, selectedCycleId, false, true);
      } else {
        loadData(viewMode, selectedDay, resetMode, selectedCycleId, false, false);
      }
    }
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'hidden') return;
      loadData(viewMode, selectedDay, resetMode, selectedCycleId, false, true);
    }, 30000);
    return () => window.clearInterval(timer);
  }, [viewMode, selectedDay, resetMode, selectedCycleId, loadData]);

  const jumpToDay = (dayStr: string) => {
    setSelectedDay(dayStr);
    setViewMode('day');
  };

  const openMarkerModal = (scope: 'global' | 'account', account: string | null = null, defaultTs?: number) => {
    const baseTs = defaultTs && defaultTs > 0 ? defaultTs : Math.floor(Date.now() / 1000);
    setMarkerModal({
      scope,
      account,
      datetimeLocal: toDateTimeLocalValue(baseTs),
      note: scope === 'global' ? '官方手动重置' : '',
    });
  };

  const submitMarkerModal = async () => {
    if (!markerModal) return;
    const parsedMs = new Date(markerModal.datetimeLocal).getTime();
    if (!Number.isFinite(parsedMs) || parsedMs <= 0) {
      onNotify?.('请输入有效的重置日期与时间');
      return;
    }
    const resetTs = Math.floor(parsedMs / 1000);
    setSavingMarker(true);
    try {
      await api.addQuotaResetMarker(
        markerModal.scope,
        markerModal.account,
        resetTs,
        markerModal.note.trim() || null,
      );
      setMarkerModal(null);
      resetReportCache.clear();
      if (markerModal.scope === 'global') {
        setSelectedCycleId('current');
      }
      onNotify?.(
        markerModal.scope === 'global'
          ? `已记录全池重置起点（${fmtTsFull(resetTs)}）`
          : `已校正 ${markerModal.account} 重置起点（${fmtTsFull(resetTs)}）`,
      );
      await loadData('reset', selectedDay, resetMode, 'current', false, false);
    } catch (err) {
      onNotify?.(`保存重置起点失败: ${String(err)}`);
    } finally {
      setSavingMarker(false);
    }
  };

  const handleDeleteMarker = async (id: number) => {
    try {
      await api.deleteQuotaResetMarker(id);
      resetReportCache.clear();
      onNotify?.('已移除该手动重置记录');
      await loadData('reset', selectedDay, resetMode, selectedCycleId, false, false);
    } catch (err) {
      onNotify?.(`删除失败: ${String(err)}`);
    }
  };

  const sortedModels = useMemo(() => {
    const list = [...(summary?.by_model || [])];
    list.sort((a, b) => {
      if (modelSort === 'speed') {
        const diff = (b.avg_tokens_per_sec ?? 0) - (a.avg_tokens_per_sec ?? 0);
        return diff !== 0 ? diff : b.total_tokens - a.total_tokens;
      }
      return modelSort === 'tokens' ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd;
    });
    return list;
  }, [summary, modelSort]);

  const donutMetric: 'tokens' | 'cost' = modelSort === 'cost' ? 'cost' : 'tokens';
  const donutModels = useMemo(() => {
    const list = [...(summary?.by_model || [])];
    list.sort((a, b) =>
      donutMetric === 'tokens' ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd,
    );
    return list;
  }, [summary, donutMetric]);

  const speedTableRows = useMemo(() => {
    const list = [...(summary?.by_model || [])];
    list.sort((a, b) => {
      if (speedTableSort === 'speed') {
        const diff = (b.avg_tokens_per_sec ?? 0) - (a.avg_tokens_per_sec ?? 0);
        return diff !== 0 ? diff : b.requests - a.requests;
      }
      if (speedTableSort === 'requests') {
        return b.requests - a.requests;
      }
      return b.cost_usd - a.cost_usd;
    });
    return list;
  }, [summary, speedTableSort]);

  const visibleCycleRows = useMemo(() => {
    const rows = cycleReport?.per_account_cycles || [];
    if (showZeroAccounts) return rows;
    const active = rows.filter((r) => r.total_tokens > 0 || (r.used_7d_pct ?? 0) >= 0.5);
    return active.length > 0 ? active : rows;
  }, [cycleReport, showZeroAccounts]);

  const isSingleDayMode = viewMode === 'today' || viewMode === 'day';
  const activeDayStr = viewMode === 'day' ? selectedDay : summary?.selected_day || todayLocalDayStr();
  const todayStr = todayLocalDayStr();
  const canStepNextDay = activeDayStr < todayStr;

  const maxDayCost = Math.max(...(summary?.by_day.map((d) => d.cost_usd) || [1]), 0.01);
  const maxModelVal = Math.max(
    ...sortedModels.map((m) =>
      modelSort === 'speed'
        ? m.avg_tokens_per_sec ?? 0
        : modelSort === 'tokens'
          ? m.total_tokens
          : m.cost_usd,
    ),
    1,
  );

  const avgSpeed = summary?.avg_tokens_per_sec ?? 0;
  const timedReqs = summary?.timed_requests ?? 0;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* Top Header & View Switcher */}
      <div className="section-header" style={{ marginBottom: 0 }}>
        <div className="section-title">
          <BarChart3 size={16} color="var(--accent-primary)" />
          <span>用量统计与费用核算</span>
          <span className="section-subtitle">
            本地自然日精准对齐 · 全生态会话去重扫描 · 支持单日分时、周重置周期核算与官方手动重置追踪
          </span>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
          {(
            [
              ['today', '今日'],
              ['7d', '近 7 天'],
              ['30d', '近 30 天'],
              ['all', '全部'],
            ] as [UsageViewMode, string][]
          ).map(([m, label]) => (
            <button
              key={m}
              type="button"
              className={`btn btn-sm ${viewMode === m ? 'btn-primary' : ''}`}
              onClick={() => setViewMode(m)}
            >
              {label}
            </button>
          ))}
          <button
            type="button"
            className={`btn btn-sm ${viewMode === 'day' ? 'btn-primary' : ''}`}
            onClick={() => setViewMode('day')}
            title="选择任意本地自然日查看当日全量 Token 消耗与 24 小时分时分布"
          >
            <Calendar size={12} />
            <span>按天选择</span>
          </button>
          <button
            type="button"
            className={`btn btn-sm ${viewMode === 'reset' ? 'btn-primary' : ''}`}
            onClick={() => setViewMode('reset')}
            title="按周重置与官方手动重置周期精准统计每个账号的消耗与配额单耗"
          >
            <RotateCcw size={12} />
            <span>重置后周期</span>
          </button>
          <button
            type="button"
            className="btn btn-sm"
            disabled={loading}
            onClick={() => loadData(viewMode, selectedDay, resetMode, selectedCycleId, true, false)}
          >
            <RefreshCw size={12} className={loading ? 'spin-icon' : ''} />
            <span>{loading ? '同步中...' : '同步最新'}</span>
          </button>
        </div>
      </div>

      {/* Single-Day Picker Bar */}
      {isSingleDayMode && (
        <div className="usage-toolbar-bar">
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn btn-sm"
              title="查看前一天"
              onClick={() => jumpToDay(shiftDayStr(activeDayStr, -1))}
            >
              <ChevronLeft size={13} />
              <span>前一天</span>
            </button>
            <div style={{ position: 'relative', display: 'inline-flex', alignItems: 'center' }}>
              <Calendar
                size={13}
                color="var(--text-muted)"
                style={{ position: 'absolute', left: 9, pointerEvents: 'none' }}
              />
              <input
                type="date"
                className="input usage-date-input"
                value={activeDayStr}
                min={summary?.available_min_day || undefined}
                max={todayStr}
                onChange={(e) => {
                  if (e.target.value) jumpToDay(e.target.value);
                }}
              />
            </div>
            <button
              type="button"
              className="btn btn-sm"
              disabled={!canStepNextDay}
              title="查看后一天"
              onClick={() => jumpToDay(shiftDayStr(activeDayStr, 1))}
            >
              <span>后一天</span>
              <ChevronRight size={13} />
            </button>
            <button
              type="button"
              className={`btn btn-sm ${activeDayStr === shiftDayStr(todayStr, -1) ? 'btn-primary' : ''}`}
              onClick={() => jumpToDay(shiftDayStr(todayStr, -1))}
            >
              昨天
            </button>
            <button
              type="button"
              className={`btn btn-sm ${activeDayStr === todayStr ? 'btn-primary' : ''}`}
              onClick={() => {
                setSelectedDay(todayStr);
                setViewMode('today');
              }}
            >
              今天
            </button>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <span style={{ fontSize: 11.5, color: 'var(--text-muted)', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
              <Clock size={12} />
              <span>
                自然日 {activeDayStr} 00:00 ~ 23:59
                {summary?.available_min_day ? ` · 历史跨度 ${summary.available_min_day} 起` : ''}
              </span>
            </span>
            {onOpenRequests && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() =>
                  onOpenRequests({
                    day: activeDayStr,
                    label: `自然日 ${activeDayStr}`,
                  })
                }
              >
                <span>查看当日明细</span>
                <ArrowUpRight size={12} />
              </button>
            )}
          </div>
        </div>
      )}

      {/* Reset-Cycle Control Bar */}
      {viewMode === 'reset' && (
        <div className="usage-toolbar-bar">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <div className="usage-segmented">
              <button
                type="button"
                className={`usage-seg-btn ${resetMode === 'per_account' ? 'active' : ''}`}
                onClick={() => setResetMode('per_account')}
                title="每个账号严格按自己的最新重置起点（手动校正 / 官方手动重置 / 自然 7 天重置）独立统计，避免错开重置的号串周"
              >
                各账号独立周期
              </button>
              <button
                type="button"
                className={`usage-seg-btn ${resetMode === 'global_cycle' ? 'active' : ''}`}
                onClick={() => setResetMode('global_cycle')}
                title="按统一全池周期时间窗汇总，支持下拉回看过去每一周与每次手动重置周期"
              >
                全池周期回看
              </button>
            </div>

            {resetMode === 'global_cycle' && cycleReport && cycleReport.global_cycles.length > 0 && (
              <select
                className="select"
                style={{ minWidth: 260, maxWidth: 420 }}
                value={selectedCycleId}
                onChange={(e) => setSelectedCycleId(e.target.value)}
              >
                {cycleReport.global_cycles.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.label} · {fmtTok(c.total_tokens)} · ${c.cost_usd.toFixed(1)}
                  </option>
                ))}
              </select>
            )}

            {resetMode === 'per_account' && cycleReport && (
              <span style={{ fontSize: 11.5, color: 'var(--text-muted)', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                <Clock size={12} />
                <span>
                  全池主基准起点 {fmtTsShort(cycleReport.active_window_start_ts)} · 错开重置的账号已自动独立切分
                </span>
              </span>
            )}
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            {cycleReport && cycleReport.normalized_day_fixes > 0 && (
              <span
                className="badge badge-ok"
                title="已自动按本机时区规范校正历史自然日错位记录"
                style={{ fontWeight: 500 }}
              >
                <ShieldCheck size={11} />
                <span>已归位 {cycleReport.normalized_day_fixes} 条历史日期</span>
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => openMarkerModal('global', null)}
              title="当官方工作人员全员手动重置配额，或想从指定时刻重开一轮周期统计时点击"
            >
              <Flag size={12} />
              <span>标记全池重置</span>
            </button>
          </div>
        </div>
      )}

      {/* 5-Column Adaptive KPI Cards */}
      <div className="grid-5">
        <div
          className="card"
          title="按 cc-switch 官方模型挂牌价核算，包含未缓存输入、缓存读取、缓存写入（Anthropic）与输出（已含思考）"
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--text-muted)', fontSize: 12 }}>
            <Coins size={13} color="var(--accent-primary)" />
            <span>{viewMode === 'reset' ? '本周期等价费用' : '等价官方费用'}</span>
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: 'var(--text-primary)', marginTop: 6 }}>
            ${(summary?.total_cost_usd ?? 0).toFixed(2)}
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 4 }}>
            约 ¥{(summary?.total_cost_cny ?? 0).toFixed(2)} CNY
          </div>
        </div>

        <div
          className="card"
          title="总 Token = 未缓存输入 + 缓存读取 + 缓存写入 + 输出（已含思考，不重复叠加）"
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--text-muted)', fontSize: 12 }}>
            <Cpu size={13} color="var(--accent-indigo)" />
            <span>{viewMode === 'reset' ? '重置后总 Token（含缓存）' : '总 Token 消耗（含缓存）'}</span>
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: 'var(--text-primary)', marginTop: 6 }}>
            {fmtTok(summary?.total_tokens ?? 0)}
            <span style={{ fontSize: 11.5, fontWeight: 500, color: 'var(--text-muted)', marginLeft: 5 }}>
              ({fmtTokZh(summary?.total_tokens ?? 0)})
            </span>
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 4 }}>
            共 {(summary?.total_requests ?? 0).toLocaleString()} 次生成调用
          </div>
        </div>

        <div className="card">
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--text-muted)', fontSize: 12 }}>
            <Database size={13} color="var(--status-ok)" />
            <span>真实缓存命中率</span>
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: 'var(--status-ok)', marginTop: 6 }}>
            {(summary?.cache_hit_rate ?? 0).toFixed(1)}%
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 4 }}>
            命中 {fmtTok(summary?.total_cache_read_tokens ?? 0)} / 未缓存 {fmtTok(summary?.total_input_tokens ?? 0)}
          </div>
        </div>

        <div
          className="card"
          title="输出 Token 已包含思考过程（Thinking），汇总与计费不重复叠加"
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--text-muted)', fontSize: 12 }}>
            <TrendingUp size={13} color="var(--status-warn)" />
            <span>输出 Token</span>
          </div>
          <div style={{ fontSize: 22, fontWeight: 700, color: 'var(--status-warn)', marginTop: 6 }}>
            {fmtTok(summary?.total_output_tokens ?? 0)}
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 4 }}>
            思考 {fmtTok(summary?.total_thinking_tokens ?? 0)} · 未缓存 {fmtTok(summary?.total_input_tokens ?? 0)}
          </div>
        </div>

        <div className="card" title="有效输出速率 = 有效样本总输出 Token ÷ 端到端总耗时（含首字等待 TTFT + 流式吐字）">
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--text-muted)', fontSize: 12 }}>
            <Gauge size={13} color="var(--accent-primary)" />
            <span>有效输出速率</span>
          </div>
          <div
            style={{
              fontSize: 22,
              fontWeight: 700,
              color: avgSpeed > 0 ? 'var(--accent-primary)' : 'var(--text-muted)',
              marginTop: 6,
              fontVariantNumeric: 'tabular-nums',
            }}
          >
            {avgSpeed > 0 ? `${avgSpeed.toFixed(1)} tok/s` : '--'}
          </div>
          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 4 }}>
            平均首字 TTFT {fmtTtft(summary?.avg_ttft_ms)} · 共 {timedReqs.toLocaleString()} 次测速
          </div>
        </div>
      </div>

      {/* Per-Account Reset Cycle Accounting Table (shown in reset mode) */}
      {viewMode === 'reset' && cycleReport && (
        <section className="card">
          <div className="section-header" style={{ marginBottom: 10 }}>
            <div className="section-title">
              <RotateCcw size={15} color="var(--accent-primary)" />
              <span>各账号重置后周周期精准核算</span>
              <span className="section-subtitle">
                自动侦测官方 7 天重置与半路手动跳涨重置 · 对照 7d 已用比例测算每 1% 配额实际 Token 容量
              </span>
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <button
                type="button"
                className={`btn btn-sm ${showZeroAccounts ? 'btn-primary' : ''}`}
                onClick={() => setShowZeroAccounts((v) => !v)}
              >
                {showZeroAccounts
                  ? `已展示全部 (${cycleReport.per_account_cycles.length})`
                  : `仅看活跃 (${visibleCycleRows.length}/${cycleReport.per_account_cycles.length})`}
              </button>
              <button
                type="button"
                className={`btn btn-sm ${showResetEvents ? 'btn-primary' : ''}`}
                onClick={() => setShowResetEvents((v) => !v)}
              >
                <History size={12} />
                <span>重置记录 ({cycleReport.recent_reset_events.length})</span>
              </button>
            </div>
          </div>

          <div style={{ overflowX: 'auto' }}>
            <table className="data-table">
              <thead>
                <tr>
                  <th>账号 / 套餐</th>
                  <th>周期起点与来源</th>
                  <th>7d 配额消耗</th>
                  <th style={{ textAlign: 'right' }}>重置后 Token</th>
                  <th style={{ textAlign: 'right' }}>等价费用 / 次数</th>
                  <th style={{ textAlign: 'right' }}>每 1% 单耗 / 推算满周</th>
                  <th style={{ textAlign: 'right' }}>操作</th>
                </tr>
              </thead>
              <tbody>
                {visibleCycleRows.length === 0 ? (
                  <tr>
                    <td colSpan={7} style={{ textAlign: 'center', padding: 28, color: 'var(--text-muted)' }}>
                      当前周期暂无账号消耗记录
                    </td>
                  </tr>
                ) : (
                  visibleCycleRows.map((row: AccountResetCycleStat) => {
                    const srcBadge = resetSourceBadge(row.reset_source);
                    const usedPct = row.used_7d_pct;
                    const remPct = row.remaining_7d_pct;
                    const fillColor =
                      remPct !== null && remPct !== undefined
                        ? remPct <= 15
                          ? 'var(--status-danger)'
                          : remPct <= 40
                            ? 'var(--status-warn)'
                            : 'var(--accent-primary)'
                        : 'var(--border-strong)';
                    return (
                      <tr key={row.email}>
                        <td>
                          <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
                            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                              <span style={{ fontWeight: 600, color: 'var(--text-primary)' }}>{row.email}</span>
                              {row.plan_tier !== 'UNKNOWN' && <TierBadge tier={row.plan_tier} />}
                            </div>
                            {row.label && (
                              <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>{row.label}</span>
                            )}
                          </div>
                        </td>
                        <td title={row.reset_note}>
                          <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
                            <div style={{ display: 'flex', alignItems: 'center', gap: 5, flexWrap: 'wrap' }}>
                              <span style={{ fontSize: 12, fontWeight: 600, fontVariantNumeric: 'tabular-nums' }}>
                                {fmtTsShort(row.cycle_start_ts)}
                              </span>
                              <span className={`badge ${srcBadge.cls}`} style={{ fontSize: 10.5, padding: '1px 6px' }}>
                                {srcBadge.label}
                              </span>
                            </div>
                            <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                              {row.cycle_end_ts
                                ? `下次重置 ${fmtTsShort(row.cycle_end_ts)}（${fmtCountdown(row.cycle_end_ts)}）`
                                : '持续累计中'}
                            </span>
                          </div>
                        </td>
                        <td style={{ minWidth: 132 }}>
                          {usedPct !== null && usedPct !== undefined && remPct !== null && remPct !== undefined ? (
                            <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11.5, fontVariantNumeric: 'tabular-nums' }}>
                                <span style={{ fontWeight: 600, color: 'var(--text-primary)' }}>
                                  已用 {usedPct.toFixed(1)}%
                                </span>
                                <span style={{ color: 'var(--text-muted)' }}>剩 {remPct.toFixed(1)}%</span>
                              </div>
                              <div className="progress-track" style={{ height: 5 }}>
                                <div
                                  className="progress-fill"
                                  style={{
                                    width: `${Math.min(100, Math.max(0, usedPct))}%`,
                                    background: fillColor,
                                  }}
                                />
                              </div>
                            </div>
                          ) : (
                            <span style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>历史快照</span>
                          )}
                        </td>
                        <td style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }}>
                          <div style={{ fontWeight: 650, color: 'var(--text-primary)' }}>
                            {fmtTok(row.total_tokens)}
                          </div>
                          <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                            入 {fmtTok(row.input_tokens)} · 出 {fmtTok(row.output_tokens)} · 命中 {row.cache_hit_rate.toFixed(0)}%
                          </div>
                        </td>
                        <td style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }}>
                          <div style={{ fontWeight: 650, color: 'var(--accent-primary)' }}>
                            ${row.cost_usd.toFixed(2)}
                          </div>
                          <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                            {row.requests.toLocaleString()} 次
                          </div>
                        </td>
                        <td style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }}>
                          {row.tokens_per_1pct && row.est_full_cycle_tokens ? (
                            <div>
                              <div style={{ fontWeight: 600, color: 'var(--status-ok)' }}>
                                {fmtTok(row.tokens_per_1pct)} / 1%
                              </div>
                              <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                                满周约 {fmtTok(row.est_full_cycle_tokens)}
                                {row.cost_per_1pct ? ` · $${(row.cost_per_1pct * 100).toFixed(0)}` : ''}
                              </div>
                            </div>
                          ) : (
                            <span
                              style={{ fontSize: 11.5, color: 'var(--text-muted)' }}
                              title="需本周期 7d 已用比例 ≥ 1% 且有本机消耗记录后自动推算"
                            >
                              样本不足
                            </span>
                          )}
                        </td>
                        <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                            <button
                              type="button"
                              className="btn btn-sm"
                              style={{ padding: '3px 7px', fontSize: 11 }}
                              title="校正此账号的重置起点时间（如官方客服手动重置）"
                              onClick={() => openMarkerModal('account', row.email, row.cycle_start_ts)}
                            >
                              <SlidersHorizontal size={11} />
                              <span>校正</span>
                            </button>
                            {onOpenRequests && row.requests > 0 && (
                              <button
                                type="button"
                                className="btn btn-sm"
                                style={{ padding: '3px 7px', fontSize: 11 }}
                                title="查看该账号在本重置周期内的全部请求明细"
                                onClick={() =>
                                  onOpenRequests({
                                    account: row.email,
                                    startTs: row.cycle_start_ts,
                                    endTs:
                                      resetMode === 'global_cycle'
                                        ? cycleReport.active_window_end_ts ?? undefined
                                        : undefined,
                                    label: `${row.email} 周期 (${fmtTsShort(row.cycle_start_ts)} 起)`,
                                  })
                                }
                              >
                                <span>明细</span>
                                <ArrowUpRight size={11} />
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>

          {cycleReport.unattributed_requests > 0 && (
            <div className="usage-unattr-note">
              <span>
                另有 <strong>{cycleReport.unattributed_requests.toLocaleString()}</strong> 次未归属邮箱的历史会话记录（约{' '}
                <strong>{fmtTok(cycleReport.unattributed_tokens)}</strong> ·{' '}
                <strong>${cycleReport.unattributed_cost_usd.toFixed(2)}</strong>），
                {resetMode === 'per_account'
                  ? '为保证各账号单耗精准，未混入上方账号独立汇总。'
                  : '已计入全池周期总览。'}
              </span>
            </div>
          )}

          {showResetEvents && (
            <div className="usage-events-drawer">
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 8 }}>
                <span style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text-primary)' }}>
                  已记录的重置事件与手动锚点（最近 {cycleReport.recent_reset_events.length} 条）
                </span>
                <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                  后台轮询自动捕获自然周重置与官方手动重置，历史永不覆盖
                </span>
              </div>
              {cycleReport.recent_reset_events.length === 0 ? (
                <div style={{ fontSize: 12, color: 'var(--text-muted)', padding: '12px 0' }}>
                  暂未产生重置事件记录。系统会在检测到 7 天周期推进或余量骤增（官方手动重置）时自动记档，你也可随时点击上方「标记全池重置」或行内「校正」。
                </div>
              ) : (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  {cycleReport.recent_reset_events.map((ev) => {
                    const b = resetSourceBadge(ev.source);
                    return (
                      <div key={ev.id} className="usage-event-item">
                        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap', minWidth: 0 }}>
                          <span className={`badge ${b.cls}`} style={{ fontSize: 10.5 }}>
                            {b.label}
                          </span>
                          <span style={{ fontSize: 12, fontWeight: 600, fontVariantNumeric: 'tabular-nums' }}>
                            {fmtTsFull(ev.reset_ts)}
                          </span>
                          <span className="badge badge-neutral" style={{ fontSize: 10.5 }}>
                            {ev.scope === 'global' ? '全池范围' : ev.account}
                          </span>
                          <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>{ev.note}</span>
                        </div>
                        {ev.source === 'user_manual' && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            style={{ padding: '2px 7px', color: 'var(--status-danger)' }}
                            title="删除这条手动标记的重置起点"
                            onClick={() => handleDeleteMarker(ev.id)}
                          >
                            <Trash2 size={11} />
                            <span>删除</span>
                          </button>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </section>
      )}

      {/* Model Share Donut Chart */}
      <section className="card">
        <div className="section-header" style={{ marginBottom: 12 }}>
          <div className="section-title">
            <PieChart size={15} color="var(--accent-primary)" />
            <span>模型消耗占比（饼状图）</span>
          </div>
          <div style={{ display: 'flex', gap: 4 }}>
            <button
              type="button"
              className={`btn btn-sm ${donutMetric === 'tokens' ? 'btn-primary' : ''}`}
              onClick={() => setModelSort('tokens')}
            >
              按总 Token
            </button>
            <button
              type="button"
              className={`btn btn-sm ${donutMetric === 'cost' ? 'btn-primary' : ''}`}
              onClick={() => setModelSort('cost')}
            >
              按等价费用
            </button>
          </div>
        </div>
        <ModelDonutChart
          slices={donutModels.map((m) => ({
            label: m.model,
            value: donutMetric === 'tokens' ? m.total_tokens : m.cost_usd,
            displayValue: donutMetric === 'tokens' ? fmtTok(m.total_tokens) : `$${m.cost_usd.toFixed(2)}`,
            subText: `${
              m.avg_tokens_per_sec && m.avg_tokens_per_sec > 0
                ? `${m.avg_tokens_per_sec.toFixed(1)} tok/s · `
                : ''
            }命中 ${m.cache_hit_rate.toFixed(1)}% · ${m.requests}次`,
          }))}
          centerLabel={donutMetric === 'tokens' ? '总 Token' : '等价费用'}
          centerValue={
            donutMetric === 'tokens'
              ? fmtTok(summary?.total_tokens ?? 0)
              : `$${(summary?.total_cost_usd ?? 0).toFixed(0)}`
          }
        />
      </section>

      {/* Hourly/Daily Trend & Model Breakdown */}
      <div className="grid-2">
        <section className="card">
          <div className="section-header" style={{ marginBottom: 10 }}>
            <div className="section-title">
              <TrendingUp size={14} color="var(--accent-primary)" />
              <span>
                {isSingleDayMode ? `当日 24 小时分时消耗 (${activeDayStr})` : '每日费用趋势 (USD)'}
              </span>
              {!isSingleDayMode && summary && summary.by_day.length > 0 && (
                <span className="section-subtitle">
                  共 {summary.by_day.length} 天（{summary.by_day[0].day} ~ {summary.by_day[summary.by_day.length - 1].day}）· 点击任意一天可下钻
                </span>
              )}
            </div>
          </div>

          {isSingleDayMode ? (
            summary?.by_hour && summary.by_hour.length > 0 ? (
              <HourlyDistributionChart hours={summary.by_hour} dayStr={activeDayStr} />
            ) : (
              <div style={{ padding: 40, textAlign: 'center', color: 'var(--text-muted)' }}>
                {activeDayStr} 暂无 Token 消耗记录。
              </div>
            )
          ) : summary && summary.by_day.length > 0 ? (
            summary.by_day.length <= 16 ? (
              <div style={{ display: 'flex', alignItems: 'flex-end', gap: 8, height: 180, paddingTop: 12 }}>
                {summary.by_day.map((d) => {
                  const h = Math.max(8, Math.round((d.cost_usd / maxDayCost) * 136));
                  return (
                    <button
                      key={d.day}
                      type="button"
                      className="usage-day-bar-btn"
                      onClick={() => jumpToDay(d.day)}
                      title={`${d.day}: $${d.cost_usd.toFixed(2)} · ${d.requests} 次调用 · ${fmtTok(d.input_tokens + d.cache_read_tokens + d.output_tokens)}（点击查看当日详情）`}
                    >
                      <span style={{ fontSize: 10.5, color: 'var(--text-secondary)' }}>
                        ${d.cost_usd.toFixed(0)}
                      </span>
                      <div
                        className="usage-day-bar-fill"
                        style={{
                          width: '100%',
                          maxWidth: 32,
                          height: h,
                          borderRadius: '6px 6px 2px 2px',
                          background: 'var(--accent-gradient)',
                        }}
                      />
                      <span style={{ fontSize: 10.5, color: 'var(--text-muted)', whiteSpace: 'nowrap' }}>
                        {d.day.slice(-5)}
                      </span>
                    </button>
                  );
                })}
              </div>
            ) : (
              <FullRangeTrendChart days={summary.by_day} maxCost={maxDayCost} onSelectDay={jumpToDay} />
            )
          ) : (
            <div style={{ padding: 40, textAlign: 'center', color: 'var(--text-muted)' }}>
              暂无统计数据，点击右上角「同步最新」更新记录。
            </div>
          )}
        </section>

        <section className="card">
          <div className="section-header" style={{ marginBottom: 12 }}>
            <div className="section-title">
              <Cpu size={14} color="var(--accent-indigo)" />
              <span>模型消耗分布</span>
            </div>
            <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
              <button
                type="button"
                className={`btn btn-sm ${modelSort === 'tokens' ? 'btn-primary' : ''}`}
                onClick={() => setModelSort('tokens')}
              >
                按总 Token
              </button>
              <button
                type="button"
                className={`btn btn-sm ${modelSort === 'cost' ? 'btn-primary' : ''}`}
                onClick={() => setModelSort('cost')}
              >
                按等价费用
              </button>
              <button
                type="button"
                className={`btn btn-sm ${modelSort === 'speed' ? 'btn-primary' : ''}`}
                onClick={() => setModelSort('speed')}
              >
                按输出速率 (tok/s)
              </button>
            </div>
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 11 }}>
            {sortedModels.slice(0, 10).map((m) => {
              const curVal =
                modelSort === 'speed'
                  ? m.avg_tokens_per_sec ?? 0
                  : modelSort === 'tokens'
                    ? m.total_tokens
                    : m.cost_usd;
              const { base, effort } = deriveModelDisplay(m);
              const thinkTokens = m.thinking_tokens ?? 0;
              const thinkShare =
                m.output_tokens > 0 && thinkTokens > 0
                  ? Math.min(100, Math.round((thinkTokens / m.output_tokens) * 100))
                  : null;
              return (
                <div key={m.model}>
                  <div className="usage-model-row-head">
                    <div className="usage-model-name-wrap">
                      <span style={{ fontWeight: 600, color: 'var(--text-primary)' }}>{base}</span>
                      <span className={effortBadgeClass(effort)}>{effort}</span>
                      {m.avg_tokens_per_sec && m.avg_tokens_per_sec > 0 ? (
                        <span className="speed-chip">
                          <Zap size={10} />
                          <span>{m.avg_tokens_per_sec.toFixed(1)} tok/s</span>
                        </span>
                      ) : null}
                    </div>
                    <div className="usage-model-metrics">
                      {m.avg_ttft_ms && m.avg_ttft_ms > 0 ? (
                        <span>TTFT {fmtTtft(m.avg_ttft_ms)}</span>
                      ) : null}
                      {thinkShare !== null && <span>思考 {thinkShare}%</span>}
                      <span>{fmtTok(m.total_tokens)}</span>
                      <span>${m.cost_usd.toFixed(2)}</span>
                      <span>
                        命中 <strong style={{ color: 'var(--status-ok)' }}>{m.cache_hit_rate.toFixed(1)}%</strong>
                      </span>
                    </div>
                  </div>
                  <div className="progress-track">
                    <div
                      className="progress-fill"
                      style={{
                        width: `${curVal > 0 ? Math.max(4, Math.round((curVal / maxModelVal) * 100)) : 0}%`,
                        background:
                          modelSort === 'speed'
                            ? 'linear-gradient(135deg, #059669 0%, #0ea5e9 100%)'
                            : 'var(--accent-gradient)',
                      }}
                    />
                  </div>
                </div>
              );
            })}
            {sortedModels.length === 0 && (
              <div style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)' }}>
                暂无模型分布数据
              </div>
            )}
          </div>
        </section>
      </div>

      {/* Model & Reasoning Effort Speed Detail Table */}
      <section className="card">
        <div className="section-header" style={{ marginBottom: 10 }}>
          <div className="section-title">
            <Gauge size={15} color="var(--accent-primary)" />
            <span>各模型与推理强度速率明细表</span>
            <span className="section-subtitle">
              有效输出速率 = 总输出 Token ÷ 端到端总耗时（含首字 TTFT + 流式吐字，过滤 &lt;200ms 异常短包）
            </span>
          </div>
          <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
            <button
              type="button"
              className={`btn btn-sm ${speedTableSort === 'speed' ? 'btn-primary' : ''}`}
              onClick={() => setSpeedTableSort('speed')}
            >
              按输出速率
            </button>
            <button
              type="button"
              className={`btn btn-sm ${speedTableSort === 'requests' ? 'btn-primary' : ''}`}
              onClick={() => setSpeedTableSort('requests')}
            >
              按调用次数
            </button>
            <button
              type="button"
              className={`btn btn-sm ${speedTableSort === 'cost' ? 'btn-primary' : ''}`}
              onClick={() => setSpeedTableSort('cost')}
            >
              按等价费用
            </button>
          </div>
        </div>
        <div style={{ overflowX: 'auto' }}>
          <table className="data-table">
            <thead>
              <tr>
                <th>模型</th>
                <th>推理强度</th>
                <th style={{ textAlign: 'right' }}>调用次数</th>
                <th style={{ textAlign: 'right' }}>输出速率 (tok/s)</th>
                <th style={{ textAlign: 'right' }}>平均首字 TTFT</th>
                <th style={{ textAlign: 'right' }}>输出 / 思考 Token</th>
                <th style={{ textAlign: 'right' }}>缓存命中率</th>
                <th style={{ textAlign: 'right' }}>等价费用</th>
              </tr>
            </thead>
            <tbody>
              {speedTableRows.length === 0 ? (
                <tr>
                  <td colSpan={8} style={{ textAlign: 'center', padding: 28, color: 'var(--text-muted)' }}>
                    暂无模型速率明细数据
                  </td>
                </tr>
              ) : (
                speedTableRows.map((m) => {
                  const { base, effort } = deriveModelDisplay(m);
                  const speed = m.avg_tokens_per_sec ?? 0;
                  const thinkTok = m.thinking_tokens ?? 0;
                  const timed = m.timed_requests ?? 0;
                  return (
                    <tr key={`speed-${m.model}`}>
                      <td style={{ fontWeight: 600, color: 'var(--text-primary)', whiteSpace: 'nowrap' }}>
                        {base}
                      </td>
                      <td>
                        <span className={effortBadgeClass(effort)}>{effort}</span>
                      </td>
                      <td
                        style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums' }}
                        title={timed > 0 ? `含 ${timed.toLocaleString()} 次有效测速样本` : '暂无耗时测速样本'}
                      >
                        {m.requests.toLocaleString()}
                      </td>
                      <td style={{ textAlign: 'right', whiteSpace: 'nowrap' }}>
                        {speed > 0 ? (
                          <span
                            className="speed-chip"
                            title={
                              m.avg_duration_ms && m.avg_duration_ms > 0
                                ? `按端到端总耗时计算：平均单次总耗时 ${(m.avg_duration_ms / 1000).toFixed(2)}s（含首字 ${fmtTtft(m.avg_ttft_ms)}）`
                                : '按端到端总耗时（首字 TTFT + 流式吐字）计算'
                            }
                          >
                            <Zap size={10} />
                            <span>{speed.toFixed(1)} tok/s</span>
                          </span>
                        ) : (
                          <span style={{ color: 'var(--text-muted)' }}>--</span>
                        )}
                      </td>
                      <td
                        style={{
                          textAlign: 'right',
                          fontVariantNumeric: 'tabular-nums',
                          color: 'var(--text-secondary)',
                          whiteSpace: 'nowrap',
                        }}
                      >
                        {fmtTtft(m.avg_ttft_ms)}
                      </td>
                      <td
                        style={{
                          textAlign: 'right',
                          fontVariantNumeric: 'tabular-nums',
                          whiteSpace: 'nowrap',
                        }}
                      >
                        <span style={{ color: 'var(--status-warn)', fontWeight: 600 }}>
                          {fmtTok(m.output_tokens)}
                        </span>
                        <span style={{ color: 'var(--text-muted)', margin: '0 4px' }}>/</span>
                        <span style={{ color: 'var(--text-secondary)' }}>
                          {thinkTok > 0 ? fmtTok(thinkTok) : '--'}
                        </span>
                      </td>
                      <td
                        style={{
                          textAlign: 'right',
                          fontWeight: 600,
                          color: 'var(--status-ok)',
                          fontVariantNumeric: 'tabular-nums',
                        }}
                      >
                        {m.cache_hit_rate.toFixed(1)}%
                      </td>
                      <td
                        style={{
                          textAlign: 'right',
                          fontWeight: 600,
                          color: 'var(--accent-primary)',
                          fontVariantNumeric: 'tabular-nums',
                        }}
                      >
                        ${m.cost_usd.toFixed(2)}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </section>

      {/* Per-Account Breakdown (hidden in reset mode to avoid duplicating the richer reset table) */}
      {viewMode !== 'reset' && (
        <section className="card">
          <div className="section-header" style={{ marginBottom: 10 }}>
            <div className="section-title">
              <span>按账号消耗排行</span>
              <span className="section-subtitle">
                真实归属邮箱优先置顶，历史未记录项自动置底
              </span>
            </div>
          </div>
          <div style={{ overflowX: 'auto' }}>
            <table className="data-table">
              <thead>
                <tr>
                  <th>账号</th>
                  <th>调用次数</th>
                  <th>总 Token（含缓存）</th>
                  <th style={{ textAlign: 'right' }}>等价费用</th>
                  {onOpenRequests && <th style={{ textAlign: 'right' }}>明细</th>}
                </tr>
              </thead>
              <tbody>
                {[...(summary?.by_account || [])]
                  .sort((a, b) => {
                    const aUnknown = !a.account.includes('@');
                    const bUnknown = !b.account.includes('@');
                    if (aUnknown !== bUnknown) return aUnknown ? 1 : -1;
                    return b.total_tokens - a.total_tokens;
                  })
                  .map((a) => {
                    const isUnknown = !a.account.includes('@');
                    return (
                      <tr key={a.account} style={{ opacity: isUnknown ? 0.72 : 1 }}>
                        <td style={{ fontWeight: isUnknown ? 500 : 600 }}>
                          <span>{a.account}</span>
                          {isUnknown && (
                            <span
                              className="badge badge-neutral"
                              style={{ marginLeft: 8, fontWeight: 500, fontSize: 10.5 }}
                            >
                              历史记录
                            </span>
                          )}
                        </td>
                        <td>{a.requests.toLocaleString()}</td>
                        <td>{fmtTok(a.total_tokens)}</td>
                        <td
                          style={{
                            textAlign: 'right',
                            fontWeight: 600,
                            color: isUnknown ? 'var(--text-secondary)' : 'var(--accent-primary)',
                          }}
                        >
                          ${a.cost_usd.toFixed(2)}
                        </td>
                        {onOpenRequests && (
                          <td style={{ textAlign: 'right' }}>
                            {!isUnknown ? (
                              <button
                                type="button"
                                className="btn btn-sm"
                                style={{ padding: '2px 7px', fontSize: 11 }}
                                onClick={() =>
                                  onOpenRequests({
                                    day: isSingleDayMode ? activeDayStr : undefined,
                                    account: a.account,
                                    label: isSingleDayMode
                                      ? `${a.account} · ${activeDayStr}`
                                      : `${a.account} 请求记录`,
                                  })
                                }
                              >
                                <span>查看</span>
                                <ArrowUpRight size={11} />
                              </button>
                            ) : (
                              <span style={{ color: 'var(--text-muted)', fontSize: 11 }}>--</span>
                            )}
                          </td>
                        )}
                      </tr>
                    );
                  })}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {/* Reset Marker Modal (Global or Per-Account) */}
      {markerModal && (
        <div
          className="gw-modal-backdrop"
          role="dialog"
          aria-modal="true"
          onClick={(e) => {
            if (e.target === e.currentTarget && !savingMarker) setMarkerModal(null);
          }}
        >
          <div className="gw-modal" style={{ width: 460 }}>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <Flag size={15} color="var(--accent-primary)" />
                <strong style={{ fontSize: 14, color: 'var(--text-primary)' }}>
                  {markerModal.scope === 'global'
                    ? '标记全池重置起点'
                    : `校正账号重置起点`}
                </strong>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                style={{ padding: '3px 6px' }}
                disabled={savingMarker}
                onClick={() => setMarkerModal(null)}
              >
                <X size={13} />
              </button>
            </div>

            {markerModal.scope === 'account' && markerModal.account && (
              <div className="badge badge-info" style={{ alignSelf: 'flex-start' }}>
                目标账号：{markerModal.account}
              </div>
            )}

            <div className="gw-form-field">
              <label className="gw-form-label">重置生效时间（支持回填官方重置时刻）</label>
              <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
                <input
                  type="datetime-local"
                  className="input"
                  style={{ flex: 1 }}
                  value={markerModal.datetimeLocal}
                  onChange={(e) =>
                    setMarkerModal((cur) => (cur ? { ...cur, datetimeLocal: e.target.value } : cur))
                  }
                />
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() =>
                    setMarkerModal((cur) =>
                      cur ? { ...cur, datetimeLocal: toDateTimeLocalValue(Math.floor(Date.now() / 1000)) } : cur,
                    )
                  }
                >
                  设为此刻
                </button>
              </div>
              <span className="gw-form-hint">
                {markerModal.scope === 'global'
                  ? '打点后，上一周期将自动封存进历史下拉列表，新周期从该精准时刻起重新累加。'
                  : '若官方客服单独重置了该账号，可在此回填准确重置时间，不影响其他账号周期。'}
              </span>
            </div>

            <div className="gw-form-field">
              <label className="gw-form-label">备注说明（可选）</label>
              <input
                type="text"
                className="input"
                placeholder={
                  markerModal.scope === 'global'
                    ? '例如：官方公告手动补偿重置'
                    : '例如：客服提前清零周额度'
                }
                value={markerModal.note}
                onChange={(e) =>
                  setMarkerModal((cur) => (cur ? { ...cur, note: e.target.value } : cur))
                }
              />
            </div>

            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 4 }}>
              <button
                type="button"
                className="btn btn-sm"
                disabled={savingMarker}
                onClick={() => setMarkerModal(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={savingMarker}
                onClick={submitMarkerModal}
              >
                {savingMarker ? '保存中...' : '确认记录重置点'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

function HourlyDistributionChart({ hours, dayStr }: { hours: UsageHourStat[]; dayStr: string }) {
  const [hoverHour, setHoverHour] = useState<number | null>(null);
  const maxTokens = Math.max(
    ...hours.map((h) => h.input_tokens + h.cache_read_tokens + h.output_tokens),
    1,
  );
  const hasAny = hours.some((h) => h.requests > 0);
  const hovered = hoverHour !== null ? hours[hoverHour] : null;

  if (!hasAny) {
    return (
      <div style={{ padding: 44, textAlign: 'center', color: 'var(--text-muted)', fontSize: 12.5 }}>
        {dayStr} 全天无 Token 消耗记录。
      </div>
    );
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
      <div style={{ height: 18, fontSize: 11.5, color: 'var(--text-secondary)' }}>
        {hovered ? (
          <span>
            <strong>
              {dayStr} {String(hovered.hour).padStart(2, '0')}:00 ~ {String(hovered.hour).padStart(2, '0')}:59
            </strong>
            ：{fmtTok(hovered.input_tokens + hovered.cache_read_tokens + hovered.output_tokens)} · $
            {hovered.cost_usd.toFixed(2)} · {hovered.requests.toLocaleString()} 次（出{' '}
            {fmtTok(hovered.output_tokens)}）
          </span>
        ) : (
          <span style={{ color: 'var(--text-muted)' }}>悬停任意小时柱查看该时段精确 Token 与费用</span>
        )}
      </div>
      <div className="usage-hour-chart" onMouseLeave={() => setHoverHour(null)}>
        {hours.map((h) => {
          const total = h.input_tokens + h.cache_read_tokens + h.output_tokens;
          const pct = total > 0 ? Math.max(6, Math.round((total / maxTokens) * 100)) : 2;
          const active = hoverHour === h.hour;
          return (
            <div
              key={h.hour}
              className={`usage-hour-col ${active ? 'active' : ''}`}
              onMouseEnter={() => setHoverHour(h.hour)}
            >
              <div className="usage-hour-track">
                <div
                  className="usage-hour-bar"
                  style={{
                    height: `${pct}%`,
                    opacity: total > 0 ? (active ? 1 : 0.85) : 0.16,
                  }}
                />
              </div>
              <span className="usage-hour-label">
                {h.hour % 3 === 0 ? String(h.hour).padStart(2, '0') : ''}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function FullRangeTrendChart({
  days,
  maxCost,
  onSelectDay,
}: {
  days: UsageSummary['by_day'];
  maxCost: number;
  onSelectDay: (day: string) => void;
}) {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const W = 560;
  const H = 164;
  const padL = 34;
  const padR = 10;
  const padT = 14;
  const padB = 24;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;
  const n = days.length;

  const pts = days.map((d, i) => {
    const x = padL + (n === 1 ? plotW / 2 : (i / (n - 1)) * plotW);
    const y = padT + plotH - (d.cost_usd / maxCost) * plotH;
    return { x, y, d };
  });

  const linePath = pts.map((p, i) => `${i === 0 ? 'M' : 'L'}${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ');
  const areaPath = `${linePath} L${pts[pts.length - 1].x.toFixed(1)},${(padT + plotH).toFixed(1)} L${pts[0].x.toFixed(1)},${(padT + plotH).toFixed(1)} Z`;

  const tickIndices = [0, Math.floor((n - 1) / 3), Math.floor(((n - 1) * 2) / 3), n - 1].filter(
    (v, idx, arr) => arr.indexOf(v) === idx,
  );
  const hovered = hoverIdx !== null ? pts[hoverIdx] : null;

  return (
    <div style={{ position: 'relative' }}>
      <div style={{ height: 18, fontSize: 11.5, color: 'var(--text-secondary)', marginBottom: 4 }}>
        {hovered ? (
          <span>
            <strong>{hovered.d.day}</strong>：${hovered.d.cost_usd.toFixed(2)} ·{' '}
            {hovered.d.requests.toLocaleString()} 次调用 ·{' '}
            {fmtTok(hovered.d.input_tokens + hovered.d.cache_read_tokens + hovered.d.output_tokens)}（点击下钻）
          </span>
        ) : (
          <span style={{ color: 'var(--text-muted)' }}>悬停曲线查看当日费用，点击任意位置下钻该自然日</span>
        )}
      </div>
      <svg
        viewBox={`0 0 ${W} ${H}`}
        style={{ width: '100%', height: 164, display: 'block', cursor: 'pointer' }}
        onMouseLeave={() => setHoverIdx(null)}
      >
        <defs>
          <linearGradient id="gh-trend-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="#2563eb" stopOpacity="0.28" />
            <stop offset="100%" stopColor="#2563eb" stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {[0, 0.5, 1].map((ratio) => {
          const y = padT + plotH * (1 - ratio);
          return (
            <g key={ratio}>
              <line
                x1={padL}
                y1={y}
                x2={W - padR}
                y2={y}
                stroke="var(--border-subtle)"
                strokeDasharray="3 3"
              />
              <text x={padL - 5} y={y + 3} textAnchor="end" fontSize="9.5" fill="var(--text-muted)">
                ${Math.round(maxCost * ratio)}
              </text>
            </g>
          );
        })}

        <path d={areaPath} fill="url(#gh-trend-fill)" />
        <path d={linePath} fill="none" stroke="var(--accent-primary)" strokeWidth="2" strokeLinejoin="round" />

        {tickIndices.map((idx) => (
          <text
            key={idx}
            x={pts[idx].x}
            y={H - 6}
            textAnchor={idx === 0 ? 'start' : idx === n - 1 ? 'end' : 'middle'}
            fontSize="9.5"
            fill="var(--text-muted)"
          >
            {days[idx].day.slice(-5)}
          </text>
        ))}

        {hovered && (
          <g>
            <line
              x1={hovered.x}
              y1={padT}
              x2={hovered.x}
              y2={padT + plotH}
              stroke="var(--accent-primary)"
              strokeDasharray="2 2"
              strokeOpacity="0.6"
            />
            <circle cx={hovered.x} cy={hovered.y} r="4" fill="var(--accent-primary)" stroke="#ffffff" strokeWidth="1.5" />
          </g>
        )}

        {/* Clickable hover hit zones per day */}
        {pts.map((p, idx) => {
          const stepW = plotW / Math.max(1, n - 1);
          return (
            <rect
              key={p.d.day}
              x={Math.max(padL, p.x - stepW / 2)}
              y={padT}
              width={Math.max(4, stepW)}
              height={plotH}
              fill="transparent"
              onMouseEnter={() => setHoverIdx(idx)}
              onClick={() => onSelectDay(p.d.day)}
            />
          );
        })}
      </svg>
    </div>
  );
}
