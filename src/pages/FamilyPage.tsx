import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  AlertTriangle,
  BellRing,
  Bot,
  CheckCircle2,
  Cloud,
  Copy,
  Eye,
  ExternalLink,
  HardDrive,
  Link2,
  Loader2,
  Lock,
  Plus,
  RefreshCw,
  Rocket,
  Send,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Unlock,
  UserPlus,
  Users,
} from 'lucide-react';
import { api } from '../api';
import type {
  AccountView,
  DecodedInvitePreview,
  FamilyBoardResponse,
  FamilyLocalState,
  FamilyMemberBoardRow,
  FamilyPoolSummary,
} from '../types';

interface FamilyPageProps {
  accounts: AccountView[];
  onNotify: (msg: string) => void;
  onRefreshDashboard: () => Promise<void>;
}

function fmtTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0';
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function fmtResetCountdown(resetAt?: number | null, serverNow?: number): string {
  if (!resetAt || resetAt <= 0) return '待校准';
  const now = serverNow || Math.floor(Date.now() / 1000);
  const diff = resetAt - now;
  if (diff <= 0) return '即将重置';
  const days = Math.floor(diff / 86400);
  const hrs = Math.floor((diff % 86400) / 3600);
  const mins = Math.floor((diff % 3600) / 60);
  if (days > 0) return `${days}天 ${hrs}时`;
  if (hrs > 0) return `${hrs}时 ${mins}分`;
  return `${mins}分钟`;
}

function fmtAgo(ts?: number | null): string {
  if (!ts || ts <= 0) return '从未上报';
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - ts);
  if (diff < 60) return `${diff}秒前`;
  if (diff < 3600) return `${Math.floor(diff / 60)}分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}小时前`;
  return `${Math.floor(diff / 86400)}天前`;
}

function fmtDateTime(ts?: number | null): string {
  if (!ts || ts <= 0) return '--';
  return new Date(ts * 1000).toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

export function FamilyPage({ accounts, onNotify, onRefreshDashboard }: FamilyPageProps) {
  const [localState, setLocalState] = useState<FamilyLocalState | null>(null);
  const [activeGroupId, setActiveGroupId] = useState<string>('');
  const [board, setBoard] = useState<FamilyBoardResponse | null>(null);
  const [loadingBoard, setLoadingBoard] = useState(false);
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [subTab, setSubTab] = useState<'board' | 'manage' | 'audit'>('board');
  const [previewJson, setPreviewJson] = useState<string | null>(null);

  // Create group form
  const [createMode, setCreateMode] = useState<'cloudflare' | 'embedded'>('cloudflare');
  const [createEndpoint, setCreateEndpoint] = useState('');
  const [createSecret, setCreateSecret] = useState('');
  const [createGroupName, setCreateGroupName] = useState('Google AI Ultra 家庭组');
  const [createManagerName, setCreateManagerName] = useState('管理员');
  const [createManagerEmail, setCreateManagerEmail] = useState('');
  const [createPolicy, setCreatePolicy] = useState<'warn_only' | 'auto_lock' | 'manual_lock'>('warn_only');
  const [createWebhook, setCreateWebhook] = useState('');
  const [creating, setCreating] = useState(false);
  const [deployingCf, setDeployingCf] = useState(false);
  const [cfDeployHint, setCfDeployHint] = useState('');

  // Join group form
  const [inviteInput, setInviteInput] = useState('');
  const [invitePreview, setInvitePreview] = useState<DecodedInvitePreview | null>(null);
  const [joinEmail, setJoinEmail] = useState('');
  const [joinName, setJoinName] = useState('');
  const [joining, setJoining] = useState(false);

  // Manager invite form
  const [invMemberName, setInvMemberName] = useState('');
  const [invExpectedEmail, setInvExpectedEmail] = useState('');
  const [invGemShare, setInvGemShare] = useState('20');
  const [invClaShare, setInvClaShare] = useState('20');
  const [invPendingJoin, setInvPendingJoin] = useState(false);
  const [invPublicEndpoint, setInvPublicEndpoint] = useState('');
  const [generatedInvite, setGeneratedInvite] = useState<string>('');
  const [busyCmd, setBusyCmd] = useState<string | null>(null);

  // Rules editor state
  const [rulePolicy, setRulePolicy] = useState('warn_only');
  const [ruleWarnPct, setRuleWarnPct] = useState('80');
  const [ruleBhPct, setRuleBhPct] = useState('5');
  const [ruleOfflineHrs, setRuleOfflineHrs] = useState('24');
  const [ruleEndgame, setRuleEndgame] = useState(false);
  const [ruleEndgameHrs, setRuleEndgameHrs] = useState('24');
  const [ruleWebhook, setRuleWebhook] = useState('');

  const healthyAccounts = useMemo(
    () => accounts.filter((a) => !a.disabled && a.tos_status !== 'tos_violation'),
    [accounts],
  );

  useEffect(() => {
    if (!createManagerEmail && healthyAccounts.length > 0) {
      setCreateManagerEmail(healthyAccounts[0].email);
    }
  }, [createManagerEmail, healthyAccounts]);

  const onNotifyRef = useRef(onNotify);
  onNotifyRef.current = onNotify;
  const onRefreshDashboardRef = useRef(onRefreshDashboard);
  onRefreshDashboardRef.current = onRefreshDashboard;
  const subTabRef = useRef(subTab);
  subTabRef.current = subTab;
  const syncingBoardRef = useRef(false);
  const didInitialBootRef = useRef(false);
  const hydratedRulesGroupRef = useRef<string>('');

  const loadLocal = useCallback(async () => {
    const st = await api.getFamilyState();
    setLocalState(st);
    setActiveGroupId((prev) => {
      if (prev && st.groups.some((g) => g.group_id === prev)) return prev;
      return st.groups[0]?.group_id || '';
    });
    if (st.groups.length === 0) {
      setShowOnboarding(true);
    }
    return st;
  }, []);

  const syncActiveBoard = useCallback(
    async (gid: string, silent = false, forceHydrateRules = false) => {
      if (!gid || syncingBoardRef.current) return;
      syncingBoardRef.current = true;
      setLoadingBoard(true);
      try {
        const b = await api.syncFamilyGroup(gid);
        setBoard(b);
        const shouldHydrateRules =
          forceHydrateRules ||
          hydratedRulesGroupRef.current !== gid ||
          subTabRef.current !== 'manage';
        if (b?.group?.rules && shouldHydrateRules) {
          hydratedRulesGroupRef.current = gid;
          setRulePolicy(b.group.rules.policy_mode || 'warn_only');
          setRuleWarnPct(String(b.group.rules.warn_pct ?? 80));
          setRuleBhPct(String(b.group.rules.blackhole_drop_pct ?? 5));
          setRuleOfflineHrs(String(b.group.rules.offline_alert_hours ?? 24));
          setRuleEndgame(Boolean(b.group.rules.endgame_reclaim_enabled));
          setRuleEndgameHrs(String(b.group.rules.endgame_reclaim_hours ?? 24));
          setRuleWebhook(b.group.rules.webhook_url || '');
        }
        await loadLocal();
        await onRefreshDashboardRef.current();
        if (!silent) onNotifyRef.current('家庭组数据与共享池水位已同步');
      } catch (err) {
        if (!silent) onNotifyRef.current(`同步家庭组失败: ${String(err)}`);
      } finally {
        syncingBoardRef.current = false;
        setLoadingBoard(false);
      }
    },
    [loadLocal],
  );

  useEffect(() => {
    if (didInitialBootRef.current) return;
    didInitialBootRef.current = true;
    loadLocal().then((st) => {
      const firstId = st.groups[0]?.group_id;
      if (firstId) {
        syncActiveBoard(firstId, true, true);
      }
    });
  }, [loadLocal, syncActiveBoard]);

  const activeProfile = useMemo(
    () => localState?.groups.find((g) => g.group_id === activeGroupId) || null,
    [localState, activeGroupId],
  );

  const handleDecodeInvite = async (rawCode: string) => {
    setInviteInput(rawCode);
    const trimmed = rawCode.trim();
    if (!trimmed.startsWith('GHFAM1.')) {
      setInvitePreview(null);
      return;
    }
    try {
      const prev = await api.previewFamilyInvite(trimmed);
      setInvitePreview(prev);
      if (prev.recommended_email) {
        setJoinEmail(prev.recommended_email);
      } else if (prev.candidates.length > 0) {
        setJoinEmail(prev.candidates[0].email);
      }
      if (!joinName && prev.suggested_display_name) {
        setJoinName(prev.suggested_display_name);
      }
    } catch (err) {
      setInvitePreview(null);
      onNotify(`解析邀请码失败: ${String(err)}`);
    }
  };

  const handleDeployCloudflare = async () => {
    setDeployingCf(true);
    setCfDeployHint('正在调用 Wrangler 自动建 D1 数据库、执行建表并部署 Worker（首次未登录将自动弹出 Cloudflare 授权页点 Authorize）...');
    try {
      const res = await api.deployFamilyCloudflareWorker();
      setCreateEndpoint(res.worker_url);
      setCreateSecret(res.deploy_secret);
      setCfDeployHint(
        `已部署上线：${res.worker_url}（D1 ${res.reused_db ? '已复用' : '新建'} ${res.db_name}，地址与安全密钥已自动回填）`,
      );
      onNotify(res.message || 'Cloudflare 家庭组服务端部署成功，已自动回填地址与密钥');
    } catch (err) {
      const msg = String(err);
      setCfDeployHint(`自动部署未完成：${msg}`);
      onNotify(`一键部署失败: ${msg}`);
    } finally {
      setDeployingCf(false);
    }
  };

  const handleCreateGroup = async () => {
    if (!createGroupName.trim() || !createManagerEmail.trim()) {
      onNotify('请填写家庭组名称并选择管理员账号');
      return;
    }
    const targetEndpoint =
      createMode === 'embedded'
        ? localState?.local_loopback_url || 'http://127.0.0.1:3428'
        : createEndpoint.trim();
    if (createMode === 'cloudflare' && !targetEndpoint.startsWith('http')) {
      onNotify('请先填入你的 Cloudflare Worker 地址（以 https:// 开头），或切换到本机内嵌服务端模式');
      return;
    }
    setCreating(true);
    try {
      const res = await api.createFamilyGroup({
        mode: createMode,
        endpoint: targetEndpoint,
        deploy_secret: createSecret.trim() || undefined,
        group_name: createGroupName.trim(),
        manager_name: createManagerName.trim() || '管理员',
        manager_email: createManagerEmail.trim(),
        policy_mode: createPolicy,
        webhook_url: createWebhook.trim() || undefined,
      });
      onNotify(`家庭组「${res.group_name}」已创建`);
      setShowOnboarding(false);
      await loadLocal();
      setActiveGroupId(res.group_id);
      await syncActiveBoard(res.group_id, true);
    } catch (err) {
      onNotify(`创建家庭组失败: ${String(err)}`);
    } finally {
      setCreating(false);
    }
  };

  const handleJoinGroup = async () => {
    if (!inviteInput.trim() || !joinEmail.trim()) {
      onNotify('请粘贴有效邀请码并选择绑定账号');
      return;
    }
    setJoining(true);
    try {
      const res = await api.joinFamilyGroup({
        invite_code: inviteInput.trim(),
        bound_email: joinEmail.trim(),
        display_name: joinName.trim() || undefined,
      });
      onNotify(`已加入家庭组「${res.group_name}」并完成账号首绑锁定`);
      setInviteInput('');
      setInvitePreview(null);
      setShowOnboarding(false);
      await loadLocal();
      setActiveGroupId(res.group_id);
      await syncActiveBoard(res.group_id, true);
    } catch (err) {
      onNotify(`加入家庭组失败: ${String(err)}`);
    } finally {
      setJoining(false);
    }
  };

  const handleGenerateInvite = async () => {
    if (!activeGroupId || !invMemberName.trim()) {
      onNotify('请先填写成员昵称');
      return;
    }
    setBusyCmd('invite');
    try {
      const pubEp =
        invPublicEndpoint.trim() ||
        (activeProfile?.mode === 'embedded' ? localState?.lan_embedded_url : undefined);
      const res = await api.createFamilyInvite({
        group_id: activeGroupId,
        display_name: invMemberName.trim(),
        expected_email: invExpectedEmail.trim() || undefined,
        gemini_share_pct: Number(invGemShare) || 20,
        claude_share_pct: Number(invClaShare) || 20,
        pending_join: invPendingJoin,
        public_endpoint: pubEp,
      });
      setGeneratedInvite(res.invite_code);
      await copyText(res.invite_code);
      onNotify(`已为 ${invMemberName.trim()} 生成一次性邀请码并复制到剪贴板`);
      setInvMemberName('');
      setInvExpectedEmail('');
      await syncActiveBoard(activeGroupId, true);
    } catch (err) {
      onNotify(`生成邀请码失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const handleSaveRules = async () => {
    if (!activeGroupId) return;
    setBusyCmd('rules');
    try {
      await api.updateFamilyRules(activeGroupId, {
        rules: {
          policy_mode: rulePolicy,
          warn_pct: Number(ruleWarnPct) || 80,
          blackhole_drop_pct: Number(ruleBhPct) || 5,
          offline_alert_hours: Number(ruleOfflineHrs) || 24,
          endgame_reclaim_enabled: ruleEndgame,
          endgame_reclaim_hours: Number(ruleEndgameHrs) || 24,
          webhook_url: ruleWebhook.trim(),
        },
      });
      onNotify('家庭组治理规则与 Webhook 已保存');
      await syncActiveBoard(activeGroupId, true);
    } catch (err) {
      onNotify(`保存规则失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const handleTestWebhook = async () => {
    if (!activeGroupId) return;
    setBusyCmd('webhook');
    try {
      const res = await api.testFamilyWebhook(activeGroupId, ruleWebhook.trim() || undefined);
      if (res.ok || res.sent) {
        onNotify(`Webhook 测试发送成功（识别平台：${res.platform || 'generic'}，HTTP ${res.status || 200}）`);
      } else {
        onNotify(`Webhook 发送未成功：${res.error || `HTTP ${res.status || 0}`}`);
      }
    } catch (err) {
      onNotify(`Webhook 测试失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const handleCopyAgentConfig = async () => {
    const prompt = localState?.agent_prompt || '';
    if (!prompt) {
      onNotify('暂无可复制的 Agent 配置指令');
      return;
    }
    const ok = await copyText(prompt);
    onNotify(ok ? '已复制「一键复制Agent配置」指令，直接发给 WorkBuddy / Codex / Antigravity 即可自动配置' : '复制失败');
  };

  const handleToggleLocalOption = async (opts: {
    local_server_enabled?: boolean;
    watchdog_enabled?: boolean;
    native_hook_enabled?: boolean;
  }) => {
    setBusyCmd('local-opt');
    try {
      const msg = await api.updateFamilyLocalOptions(opts);
      await loadLocal();
      onNotify(msg);
    } catch (err) {
      onNotify(`切换失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const handleMemberAction = async (
    member: FamilyMemberBoardRow,
    patch: Record<string, unknown>,
    successMsg: string,
  ) => {
    if (!activeGroupId) return;
    setBusyCmd(`mem-${member.id}`);
    try {
      await api.updateFamilyMember(activeGroupId, member.id, patch);
      onNotify(successMsg);
      await syncActiveBoard(activeGroupId, true);
    } catch (err) {
      onNotify(`更新成员失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const handleCopyAuditEvidence = async () => {
    if (!board) return;
    const g7 = board.pools.gemini_7d;
    const c7 = board.pools.claude_7d;
    const lines: string[] = [
      `[GravityHub 家庭组对账证据 · ${board.group.name}]`,
      `生成时间：${new Date().toLocaleString('zh-CN')}`,
      `管理员：${board.group.manager_name} (${board.group.manager_email_masked || '已隐藏'})`,
      `共享池现状：Gemini 周池剩余 ${g7.remaining_pct ?? '--'}%（已耗 ${g7.consumed_pct}%，未归属黑洞 ${g7.unattributed_pct ?? 0}%）；Claude 周池剩余 ${c7.remaining_pct ?? '--'}%（已耗 ${c7.consumed_pct}%，未归属黑洞 ${c7.unattributed_pct ?? 0}%）`,
      '',
      '【本周期成员消耗明细】',
      ...board.members.map(
        (m, idx) =>
          `${idx + 1}. ${m.display_name} (${m.role === 'manager' ? '管理员' : '成员'}) | Gemini ${m.gemini_used_pool_pct}%/${m.gemini_share_pct}% | Claude ${m.claude_used_pool_pct}%/${m.claude_share_pct}% | 等价 $${m.total_usd.toFixed(2)} | 对齐：${m.alignment.label} | 状态：${m.active_state}`,
      ),
    ];
    if (board.audit?.blackhole_suspects?.length) {
      lines.push('', '【近14天黑洞掉额交集排查】');
      for (const s of board.audit.blackhole_suspects.slice(0, 6)) {
        lines.push(
          `- ${s.display_name}：命中 ${s.suspect_hits}/${s.total_drops} 次（${s.hit_ratio_pct}%），其中离线 ${s.offline_hits} 次、切号 ${s.other_account_hits} 次`,
        );
      }
    }
    if (board.audit?.recent_events?.length) {
      lines.push('', '【近期高危审计事件】');
      for (const ev of board.audit.recent_events.filter((e) => e.severity !== 'info').slice(0, 8)) {
        lines.push(`- [${fmtDateTime(ev.created_at)}] ${ev.kind}：${ev.summary}`);
      }
    }
    const ok = await copyText(lines.join('\n'));
    onNotify(ok ? '已复制完整对账证据摘要至剪贴板' : '复制失败');
  };

  const handleOpenReportPreview = async () => {
    if (!activeGroupId) return;
    setBusyCmd('preview');
    try {
      const payload = await api.getFamilyReportPreview(activeGroupId);
      setPreviewJson(JSON.stringify(payload, null, 2));
    } catch (err) {
      onNotify(`生成透明预览失败: ${String(err)}`);
    } finally {
      setBusyCmd(null);
    }
  };

  const renderPoolCard = (
    title: string,
    weekly: FamilyPoolSummary,
    fiveHour: FamilyPoolSummary,
    accent: string,
  ) => (
    <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <div className="section-title" style={{ margin: 0 }}>
          <Activity size={15} style={{ color: accent }} />
          <span>{title}</span>
        </div>
        <span className="pill" style={{ fontSize: 11 }}>
          {weekly.witness_count || 0} 方见证 · 重置 {fmtResetCountdown(weekly.reset_at, board?.server_time)}
        </span>
      </div>

      <div style={{ display: 'flex', alignItems: 'baseline', justifyContent: 'space-between', gap: 12 }}>
        <div>
          <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>7天共享池剩余</div>
          <div className="family-kpi-value" style={{ fontWeight: 700, color: accent }}>
            {weekly.available && weekly.remaining_pct !== null ? `${weekly.remaining_pct.toFixed(1)}%` : '--'}
          </div>
        </div>
        <div style={{ textAlign: 'right' }}>
          <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>5h 窗口 / 本周期上报等价</div>
          <div style={{ fontSize: 13, fontWeight: 600, fontVariantNumeric: 'tabular-nums' }}>
            {fiveHour.available && fiveHour.remaining_pct !== null ? `${fiveHour.remaining_pct.toFixed(0)}%` : '--'}
            {' · '}${(weekly.reported_usd || 0).toFixed(2)}
          </div>
        </div>
      </div>

      <div className="progress-track" style={{ height: 8 }}>
        <div
          className="progress-fill"
          style={{
            width: `${Math.min(100, Math.max(0, weekly.remaining_pct ?? 0))}%`,
            background: accent,
          }}
        />
      </div>

      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', fontSize: 11.5, color: 'var(--text-secondary)', flexWrap: 'wrap', gap: 6 }}>
        <span>已消耗 {weekly.consumed_pct.toFixed(1)}%（已归属 {(weekly.attributed_pct ?? 0).toFixed(1)}%）</span>
        {(weekly.unattributed_pct ?? 0) > 0 ? (
          <span style={{ color: weekly.gap_warning ? 'var(--status-danger)' : 'var(--status-warn)', fontWeight: 600 }}>
            未归属黑洞 {(weekly.unattributed_pct ?? 0).toFixed(1)}%
          </span>
        ) : (
          <span style={{ color: 'var(--status-ok)' }}>账目守恒 · 无黑洞</span>
        )}
      </div>
    </div>
  );

  const isManager = activeProfile?.role === 'manager' || board?.self_role === 'manager';

  return (
    <div className="family-page">
      {/* Top Group Switcher & Global Actions Bar */}
      <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div className="section-header" style={{ marginBottom: 0 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap', minWidth: 0 }}>
            <Users size={16} style={{ color: 'var(--accent-primary)', flexShrink: 0 }} />
            <span className="section-title">家庭组共享额度治理</span>
            {localState && localState.groups.length > 0 && (
              <div className="usage-seg-group">
                {localState.groups.map((g) => (
                  <button
                    key={g.group_id}
                    type="button"
                    className={`usage-seg-btn ${activeGroupId === g.group_id && !showOnboarding ? 'active' : ''}`}
                    onClick={() => {
                      setShowOnboarding(false);
                      setActiveGroupId(g.group_id);
                      syncActiveBoard(g.group_id, true);
                    }}
                  >
                    {g.group_name} ({g.role === 'manager' ? '管理员' : '成员'})
                  </button>
                ))}
              </div>
            )}
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="btn"
              onClick={handleCopyAgentConfig}
              title="复制给 WorkBuddy / Codex / Antigravity 自动配置 Webhook 与规则"
            >
              <Bot size={13} />
              <span>一键复制Agent配置</span>
            </button>
            {activeGroupId && !showOnboarding && (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={busyCmd === 'preview'}
                  onClick={handleOpenReportPreview}
                  title="查看即将上报的纯数值原始 JSON，核验绝无隐私泄露"
                >
                  <Eye size={13} />
                  <span>透明预览</span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={loadingBoard}
                  onClick={() => syncActiveBoard(activeGroupId, false)}
                >
                  <RefreshCw size={13} className={loadingBoard ? 'spin' : ''} />
                  <span>立即同步</span>
                </button>
              </>
            )}
            <button
              type="button"
              className="btn"
              onClick={() => setShowOnboarding((v) => !v)}
            >
              <Plus size={13} />
              <span>{showOnboarding && localState?.groups.length ? '返回看板' : '建组 / 加入'}</span>
            </button>
          </div>
        </div>

        {/* Active Group Identity & Alignment Bar */}
        {activeProfile && !showOnboarding && (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              flexWrap: 'wrap',
              gap: 8,
              paddingTop: 8,
              borderTop: '1px solid var(--border-subtle)',
              fontSize: 12,
              color: 'var(--text-secondary)',
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
              <span>
                管理员：<strong>{activeProfile.manager_name || board?.group.manager_name || '管理员'}</strong>
                {activeProfile.manager_email_masked ? ` (${activeProfile.manager_email_masked})` : ''}
              </span>
              <span>
                本机锁定账号：<strong>{activeProfile.bound_email_masked || activeProfile.bound_email}</strong>
              </span>
              <span
                className={`family-align-pill ${
                  activeProfile.align_status === 'mismatch'
                    ? 'warn'
                    : activeProfile.align_status === 'aligned' || activeProfile.align_status === 'manager'
                      ? 'aligned'
                      : 'warn'
                }`}
              >
                <ShieldCheck size={11} />
                <span>{activeProfile.align_label || '待同步校验'}</span>
              </span>
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <span>最近同步：{fmtAgo(activeProfile.last_sync_at)}</span>
              {board && (
                <div className="usage-seg-group">
                  <button
                    type="button"
                    className={`usage-seg-btn ${subTab === 'board' ? 'active' : ''}`}
                    onClick={() => setSubTab('board')}
                  >
                    透明看板
                  </button>
                  {isManager && (
                    <>
                      <button
                        type="button"
                        className={`usage-seg-btn ${subTab === 'manage' ? 'active' : ''}`}
                        onClick={() => setSubTab('manage')}
                      >
                        邀请与规则
                      </button>
                      <button
                        type="button"
                        className={`usage-seg-btn ${subTab === 'audit' ? 'active' : ''}`}
                        onClick={() => setSubTab('audit')}
                      >
                        防篡改审计
                      </button>
                    </>
                  )}
                </div>
              )}
            </div>
          </div>
        )}
      </div>

      {/* Onboarding View: Manager Create vs Member Join */}
      {(showOnboarding || !localState || localState.groups.length === 0) && (
        <div className="family-hero-grid">
          {/* Card 1: Manager Create Group */}
          <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <div className="section-title">
              <Cloud size={16} style={{ color: 'var(--accent-primary)' }} />
              <span>我是管理员 · 创建家庭组</span>
            </div>
            <p style={{ margin: 0, fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
              谁当车主谁用自己的免费 Cloudflare 部署（其余 5 名成员零账号直接粘邀请码加入）；也可以选择本机内嵌服务端零云账号运行。
            </p>

            <div className="usage-seg-group" style={{ width: 'fit-content' }}>
              <button
                type="button"
                className={`usage-seg-btn ${createMode === 'cloudflare' ? 'active' : ''}`}
                onClick={() => setCreateMode('cloudflare')}
              >
                Cloudflare 免费自托管（推荐 24h）
              </button>
              <button
                type="button"
                className={`usage-seg-btn ${createMode === 'embedded' ? 'active' : ''}`}
                onClick={() => setCreateMode('embedded')}
              >
                本机内嵌服务端（零云账号）
              </button>
            </div>

            {createMode === 'cloudflare' ? (
              <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 6 }}>
                  <span style={{ fontSize: 12, fontWeight: 600 }}>Cloudflare Worker + D1 地址</span>
                  <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ height: 26, fontSize: 11.5 }}
                      disabled={deployingCf}
                      onClick={handleDeployCloudflare}
                    >
                      {deployingCf ? <Loader2 size={12} className="spin" /> : <Rocket size={12} />}
                      <span>{deployingCf ? '正在一键部署...' : '一键部署 Worker + D1'}</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      style={{ height: 26, fontSize: 11.5 }}
                      onClick={() => api.openExternalUrl('https://dash.cloudflare.com/?to=/:account/workers-and-pages')}
                    >
                      <ExternalLink size={12} />
                      <span>Workers 控制台</span>
                    </button>
                    <button
                      type="button"
                      className="btn"
                      style={{ height: 26, fontSize: 11.5 }}
                      onClick={async () => {
                        await copyText('cd deploy/cloudflare-worker; .\\deploy.ps1');
                        onNotify('已复制 PowerShell 兼容部署命令（macOS/Linux 用 ./deploy.sh）');
                      }}
                    >
                      <Copy size={12} />
                      <span>复制脚本命令</span>
                    </button>
                  </div>
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                  {cfDeployHint ||
                    '点击「一键部署 Worker + D1」即可零源码自动建免费 D1 数据库、部署家庭组服务端并回填下方地址与密钥（首次将自动弹出浏览器点一次 Authorize）。'}
                </div>
                <input
                  className="input"
                  placeholder="https://gravityhub-hub.your-name.workers.dev"
                  value={createEndpoint}
                  onChange={(e) => setCreateEndpoint(e.target.value)}
                />
                <input
                  className="input"
                  placeholder="部署密钥 FAMILY_DEPLOY_SECRET（一键部署自动回填，未设可留空）"
                  value={createSecret}
                  onChange={(e) => setCreateSecret(e.target.value)}
                />
              </div>
            ) : (
              <div className="sub-card" style={{ fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                <div style={{ fontWeight: 600, color: 'var(--text-primary)', marginBottom: 4 }}>
                  零云账号模式（SQLite 落盘于本机 ~/.gravityhub/family_server.db）
                </div>
                <div>
                  自动开启本机服务端监听，发给局域网 / Tailscale 成员的地址将默认为：
                  <code style={{ marginLeft: 4 }}>{localState?.lan_embedded_url || 'http://127.0.0.1:3429'}</code>
                </div>
              </div>
            )}

            <div className="grid-2" style={{ gap: 8 }}>
              <input
                className="input"
                placeholder="家庭组名称（如 Ultra 20x 家庭组）"
                value={createGroupName}
                onChange={(e) => setCreateGroupName(e.target.value)}
              />
              <input
                className="input"
                placeholder="管理员昵称（成员端可见归属）"
                value={createManagerName}
                onChange={(e) => setCreateManagerName(e.target.value)}
              />
            </div>

            <div className="grid-2" style={{ gap: 8 }}>
              <select
                className="select"
                value={createManagerEmail}
                onChange={(e) => setCreateManagerEmail(e.target.value)}
              >
                <option value="">选择管理员主号邮箱...</option>
                {healthyAccounts.map((a) => (
                  <option key={a.email} value={a.email}>
                    {a.email} ({a.quota?.plan_tier || 'FREE'})
                  </option>
                ))}
              </select>
              <select
                className="select"
                value={createPolicy}
                onChange={(e) => setCreatePolicy(e.target.value as 'warn_only' | 'auto_lock' | 'manual_lock')}
              >
                <option value="warn_only">策略：仅提醒（默认）</option>
                <option value="auto_lock">策略：超额 0-Token 自动拦截</option>
                <option value="manual_lock">策略：仅管理员手动锁定</option>
              </select>
            </div>

            <input
              className="input"
              placeholder="可选：告警 Webhook URL（自动识别钉钉/飞书/企微/Telegram/Discord）"
              value={createWebhook}
              onChange={(e) => setCreateWebhook(e.target.value)}
            />

            <button
              type="button"
              className="btn btn-primary"
              disabled={creating}
              onClick={handleCreateGroup}
            >
              <ShieldCheck size={14} />
              <span>{creating ? '正在创建并同步...' : '创建家庭组并绑定主号'}</span>
            </button>
          </div>

          {/* Card 2: Member Join with Smart Matching */}
          <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <div className="section-title">
              <UserPlus size={16} style={{ color: 'var(--status-ok)' }} />
              <span>我是成员 · 粘贴邀请码加入</span>
            </div>
            <p style={{ margin: 0, fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
              无需 Cloudflare 账号，也无需手打邮箱。粘贴管理员发来的 <code>GHFAM1...</code> 一次性邀请码，GravityHub 将自动比对管理员共享池并为你匹配对应家庭组账号。
            </p>

            <textarea
              className="input"
              style={{ height: 76, padding: 10, resize: 'vertical', fontFamily: 'monospace', fontSize: 11.5 }}
              placeholder="粘贴管理员发来的邀请码 GHFAM1...."
              value={inviteInput}
              onChange={(e) => handleDecodeInvite(e.target.value)}
            />

            {invitePreview && (
              <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 6 }}>
                  <span style={{ fontWeight: 600, fontSize: 13 }}>
                    {invitePreview.group_name}
                  </span>
                  <span className="family-align-pill aligned">
                    管理员：{invitePreview.manager_name}
                    {invitePreview.manager_email_masked ? ` (${invitePreview.manager_email_masked})` : ''}
                  </span>
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>
                  服务端：{invitePreview.endpoint} {invitePreview.plan_tier ? `· 主池套餐 ${invitePreview.plan_tier}` : ''}
                </div>

                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  <label style={{ fontSize: 11.5, fontWeight: 600 }}>确认要绑定到该家庭组的本地账号（自动筛选推荐）：</label>
                  <select
                    className="select"
                    value={joinEmail}
                    onChange={(e) => setJoinEmail(e.target.value)}
                  >
                    <option value="">请选择本地账号...</option>
                    {invitePreview.candidates.map((c) => (
                      <option key={c.email} value={c.email}>
                        {c.email} ({c.plan_tier || 'FREE'}) — {c.match_reason}
                      </option>
                    ))}
                  </select>
                  <input
                    className="input"
                    placeholder="显示在看板上的昵称"
                    value={joinName}
                    onChange={(e) => setJoinName(e.target.value)}
                  />
                </div>
              </div>
            )}

            <button
              type="button"
              className="btn btn-primary"
              disabled={joining || !invitePreview || !joinEmail}
              onClick={handleJoinGroup}
            >
              <Link2 size={14} />
              <span>{joining ? '正在绑定并首次同步...' : '确认绑定账号并加入家庭组'}</span>
            </button>
          </div>
        </div>
      )}

      {/* Active Board Sub-Tab */}
      {!showOnboarding && board && subTab === 'board' && (
        <>
          {/* Self Lock Alert if active */}
          {board.my_lock_state.locked_pools.length > 0 && (
            <div className="family-blackhole-banner danger">
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <Lock size={15} style={{ color: 'var(--status-danger)' }} />
                <span>
                  <strong>本机家庭组账号当前处于 0-Token 保护拦截态：</strong>
                  {board.my_lock_state.reason || `锁定池：${board.my_lock_state.locked_pools.join(', ')}`}（切换到未锁定模型池或个人私人账号立即自动放行）
                </span>
              </div>
            </div>
          )}

          {/* Blackhole Warning Banner */}
          {(board.pools.gemini_7d.gap_warning || board.pools.claude_7d.gap_warning) && (
            <div className="family-blackhole-banner">
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <AlertTriangle size={15} style={{ color: 'var(--status-warn)' }} />
                <span>
                  检测到未归属「黑洞消耗」：Gemini 缺口 {board.pools.gemini_7d.unattributed_pct ?? 0}%、Claude 缺口 {board.pools.claude_7d.unattributed_pct ?? 0}%（可能有成员未开启客户端或在未安装设备上运行）
                </span>
              </div>
              {isManager && (
                <button type="button" className="btn" onClick={() => setSubTab('audit')}>
                  <ShieldAlert size={13} />
                  <span>查看黑洞交集排查</span>
                </button>
              )}
            </div>
          )}

          {/* Dual Shared Pool Overview */}
          <div className="family-pool-grid">
            {renderPoolCard('Gemini 共享池', board.pools.gemini_7d, board.pools.gemini_5h, 'var(--accent-primary)')}
            {renderPoolCard('Claude / 3P 共享池', board.pools.claude_7d, board.pools.claude_5h, '#7c3aed')}
          </div>

          {/* Member Cards Grid */}
          <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <Users size={15} />
                <span>成员本周期消耗与份额进度 ({board.members.length}/6 席位)</span>
              </div>
              <span className="section-subtitle">
                策略：{board.group.rules.policy_mode} · 预警线：{board.group.rules.warn_pct}% · 仅汇总纯数值，绝不上传对话内容
              </span>
            </div>

            <div className="family-member-grid">
              {board.members.map((m) => {
                const isOver = m.gemini_share_progress_pct >= 100 || m.claude_share_progress_pct >= 100 || m.locked_pools.length > 0;
                const isWarn = !isOver && (m.gemini_share_progress_pct >= board.group.rules.warn_pct || m.claude_share_progress_pct >= board.group.rules.warn_pct || m.offline_alert);
                return (
                  <div
                    key={m.id}
                    className={`family-member-card ${isOver ? 'is-alert' : isWarn ? 'is-warn' : ''}`}
                  >
                    <div style={{ display: 'flex', alignItems: 'flex-start', justifyContent: 'space-between', gap: 8 }}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                          <strong style={{ fontSize: 13.5 }}>{m.display_name}</strong>
                          <span className="pill" style={{ fontSize: 10.5 }}>
                            {m.role === 'manager' ? '管理员' : '成员'}
                          </span>
                          {m.status === 'pending_invite' && (
                            <span className="family-align-pill warn">待入组认领</span>
                          )}
                          {m.locked_pools.length > 0 && (
                            <span className="family-align-pill locked">
                              <Lock size={10} />
                              <span>已锁 {m.locked_pools.join('/')}</span>
                            </span>
                          )}
                        </div>
                        <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 3 }}>
                          {m.email_masked || '未绑定邮箱'} · {m.online_device_count}/{m.device_count} 设备在线 · 心跳 {fmtAgo(m.last_heartbeat_at)}
                        </div>
                      </div>
                      <div style={{ textAlign: 'right', flexShrink: 0 }}>
                        <div style={{ fontSize: 14, fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>
                          ${m.total_usd.toFixed(2)}
                        </div>
                        <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                          {fmtTokens(m.total_tokens)} tok
                        </div>
                      </div>
                    </div>

                    {/* Alignment Pill */}
                    <div>
                      <span
                        className={`family-align-pill ${
                          m.alignment.status === 'aligned' || m.alignment.status === 'manager'
                            ? 'aligned'
                            : 'warn'
                        }`}
                      >
                        {m.alignment.status === 'aligned' || m.alignment.status === 'manager' ? (
                          <CheckCircle2 size={11} />
                        ) : (
                          <AlertTriangle size={11} />
                        )}
                        <span>{m.alignment.label}</span>
                      </span>
                    </div>

                    {/* Dual Pool Progress Bars */}
                    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                      <div>
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11.5, marginBottom: 4 }}>
                          <span>Gemini 池：{m.gemini_used_pool_pct}% / 约定 {m.gemini_share_pct}%</span>
                          <span style={{ fontWeight: 600 }}>{m.gemini_share_progress_pct}%</span>
                        </div>
                        <div className="family-share-bar-wrap">
                          <div
                            className="family-share-bar-fill"
                            style={{
                              width: `${Math.min(100, m.gemini_share_progress_pct)}%`,
                              background:
                                m.gemini_share_progress_pct >= 100
                                  ? 'var(--status-danger)'
                                  : m.gemini_share_progress_pct >= board.group.rules.warn_pct
                                    ? 'var(--status-warn)'
                                    : 'var(--accent-primary)',
                            }}
                          />
                        </div>
                      </div>
                      <div>
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11.5, marginBottom: 4 }}>
                          <span>Claude 池：{m.claude_used_pool_pct}% / 约定 {m.claude_share_pct}%</span>
                          <span style={{ fontWeight: 600 }}>{m.claude_share_progress_pct}%</span>
                        </div>
                        <div className="family-share-bar-wrap">
                          <div
                            className="family-share-bar-fill"
                            style={{
                              width: `${Math.min(100, m.claude_share_progress_pct)}%`,
                              background:
                                m.claude_share_progress_pct >= 100
                                  ? 'var(--status-danger)'
                                  : m.claude_share_progress_pct >= board.group.rules.warn_pct
                                    ? 'var(--status-warn)'
                                    : '#7c3aed',
                            }}
                          />
                        </div>
                      </div>
                    </div>

                    {/* Manager Quick Controls on Member Card */}
                    {isManager && m.role !== 'manager' && (
                      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', paddingTop: 6, borderTop: '1px solid var(--border-subtle)' }}>
                        <button
                          type="button"
                          className="btn"
                          style={{ height: 26, fontSize: 11.5 }}
                          disabled={busyCmd === `mem-${m.id}`}
                          onClick={() =>
                            handleMemberAction(
                              m,
                              { status: m.status === 'locked' ? 'active' : 'locked' },
                              m.status === 'locked' ? `已解冻成员 ${m.display_name}` : `已手动冻结成员 ${m.display_name}`,
                            )
                          }
                        >
                          {m.status === 'locked' ? <Unlock size={12} /> : <Lock size={12} />}
                          <span>{m.status === 'locked' ? '解冻' : '冻结'}</span>
                        </button>
                        <button
                          type="button"
                          className="btn"
                          style={{ height: 26, fontSize: 11.5 }}
                          disabled={busyCmd === `mem-${m.id}`}
                          onClick={() =>
                            handleMemberAction(
                              m,
                              { reset_email_lock: true },
                              `已重置 ${m.display_name} 的邮箱绑定锁`,
                            )
                          }
                        >
                          <span>重置锁号</span>
                        </button>
                        <button
                          type="button"
                          className="btn"
                          style={{ height: 26, fontSize: 11.5, color: 'var(--status-danger)' }}
                          disabled={busyCmd === `mem-${m.id}`}
                          onClick={() =>
                            handleMemberAction(
                              m,
                              { status: 'revoked' },
                              `已将 ${m.display_name} 移出看板并吊销令牌`,
                            )
                          }
                        >
                          <Trash2 size={12} />
                          <span>移出看板</span>
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </>
      )}

      {/* Manager Sub-Tab: Invites & Governance Rules */}
      {!showOnboarding && board && isManager && subTab === 'manage' && (
        <div className="family-hero-grid">
          <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div className="section-title">
              <UserPlus size={15} />
              <span>开席位并生成一次性邀请码</span>
            </div>
            <div className="grid-2" style={{ gap: 8 }}>
              <input
                className="input"
                placeholder="成员昵称（如 小王）"
                value={invMemberName}
                onChange={(e) => setInvMemberName(e.target.value)}
              />
              <input
                className="input"
                placeholder="成员邮箱（选填，留空则自动匹配首绑）"
                value={invExpectedEmail}
                onChange={(e) => setInvExpectedEmail(e.target.value)}
              />
            </div>
            <div className="grid-2" style={{ gap: 8 }}>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>Gemini 约定份额 (%)</span>
                <input
                  className="input"
                  type="number"
                  min={0}
                  max={100}
                  value={invGemShare}
                  onChange={(e) => setInvGemShare(e.target.value)}
                />
              </label>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>Claude 约定份额 (%)</span>
                <input
                  className="input"
                  type="number"
                  min={0}
                  max={100}
                  value={invClaShare}
                  onChange={(e) => setInvClaShare(e.target.value)}
                />
              </label>
            </div>
            {activeProfile?.mode === 'embedded' && (
              <input
                className="input"
                placeholder={`对外访问地址（默认 ${localState?.lan_embedded_url || 'http://127.0.0.1:3429'}）`}
                value={invPublicEndpoint}
                onChange={(e) => setInvPublicEndpoint(e.target.value)}
              />
            )}
            <label style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 12 }}>
              <input
                type="checkbox"
                checked={invPendingJoin}
                onChange={(e) => setInvPendingJoin(e.target.checked)}
              />
              <span>先装软件待命模式（拉进 Google 家庭组前 0 计费）</span>
            </label>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busyCmd === 'invite'}
              onClick={handleGenerateInvite}
            >
              <UserPlus size={14} />
              <span>生成一次性邀请码并复制</span>
            </button>

            {generatedInvite && (
              <div className="sub-card" style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                  <span style={{ fontSize: 11.5, fontWeight: 600 }}>最新生成的一次性邀请码（用完即废）</span>
                  <button
                    type="button"
                    className="btn"
                    style={{ height: 24, fontSize: 11 }}
                    onClick={async () => {
                      await copyText(generatedInvite);
                      onNotify('已复制邀请码');
                    }}
                  >
                    <Copy size={11} />
                    <span>复制</span>
                  </button>
                </div>
                <div className="family-code-box">{generatedInvite}</div>
              </div>
            )}
          </div>

          <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <BellRing size={15} />
                <span>配额策略与 Webhook 告警</span>
              </div>
              <button type="button" className="btn" style={{ height: 26, fontSize: 11.5 }} onClick={handleCopyAgentConfig}>
                <Bot size={12} />
                <span>一键复制Agent配置</span>
              </button>
            </div>

            <div className="grid-2" style={{ gap: 8 }}>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>超额执行策略</span>
                <select className="select" value={rulePolicy} onChange={(e) => setRulePolicy(e.target.value)}>
                  <option value="warn_only">仅提醒（warn_only）</option>
                  <option value="auto_lock">超额 0-Token 拦截（auto_lock）</option>
                  <option value="manual_lock">仅手动冻结（manual_lock）</option>
                </select>
              </label>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>黄警阈值 (%)</span>
                <input className="input" type="number" value={ruleWarnPct} onChange={(e) => setRuleWarnPct(e.target.value)} />
              </label>
            </div>

            <div className="grid-2" style={{ gap: 8 }}>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>黑洞掉额快照阈值 (%)</span>
                <input className="input" type="number" value={ruleBhPct} onChange={(e) => setRuleBhPct(e.target.value)} />
              </label>
              <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
                <span>心跳离线提醒阈值 (小时)</span>
                <input className="input" type="number" value={ruleOfflineHrs} onChange={(e) => setRuleOfflineHrs(e.target.value)} />
              </label>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap', fontSize: 12 }}>
              <label style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                <input type="checkbox" checked={ruleEndgame} onChange={(e) => setRuleEndgame(e.target.checked)} />
                <span>开启重置前余量回收（自动解禁防浪费）</span>
              </label>
              {ruleEndgame && (
                <input
                  className="input"
                  style={{ width: 90 }}
                  type="number"
                  value={ruleEndgameHrs}
                  onChange={(e) => setRuleEndgameHrs(e.target.value)}
                  title="距离周重置前多少小时启动余量回收"
                />
              )}
            </div>

            <label style={{ fontSize: 12, display: 'flex', flexDirection: 'column', gap: 4 }}>
              <span>Webhook URL（自动识别钉钉 / 飞书 / 企微 / Telegram / Discord / 通用 JSON）</span>
              <input
                className="input"
                placeholder="https://oapi.dingtalk.com/robot/send?access_token=..."
                value={ruleWebhook}
                onChange={(e) => setRuleWebhook(e.target.value)}
              />
            </label>

            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button type="button" className="btn btn-primary" disabled={busyCmd === 'rules'} onClick={handleSaveRules}>
                <ShieldCheck size={14} />
                <span>保存治理规则</span>
              </button>
              <button type="button" className="btn" disabled={busyCmd === 'webhook'} onClick={handleTestWebhook}>
                <Send size={13} />
                <span>测试 Webhook</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Manager Sub-Tab: Anti-Tamper Audit & Evidence Pack */}
      {!showOnboarding && board && isManager && subTab === 'audit' && (
        <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div className="section-header" style={{ marginBottom: 0 }}>
            <div className="section-title">
              <ShieldAlert size={16} style={{ color: 'var(--status-warn)' }} />
              <span>防篡改审计 · 黑洞交集与单人换算率排查</span>
            </div>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button type="button" className="btn btn-primary" onClick={handleCopyAuditEvidence}>
                <Copy size={13} />
                <span>一键复制对账证据</span>
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => api.openExternalUrl('https://families.google.com/families')}
              >
                <ExternalLink size={13} />
                <span>打开 Google 家庭组管理页</span>
              </button>
            </div>
          </div>

          <div className="family-hero-grid">
            <div className="sub-card">
              <div style={{ fontWeight: 600, fontSize: 12.5, marginBottom: 8 }}>
                黑洞掉额多时段交集排查（近 14 天）
              </div>
              {board.audit?.blackhole_suspects?.length ? (
                <div className="table-scroll-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>成员</th>
                        <th>未上报命中</th>
                        <th>离线 / 切号</th>
                        <th>关联度</th>
                      </tr>
                    </thead>
                    <tbody>
                      {board.audit.blackhole_suspects.map((s) => (
                        <tr key={s.member_id}>
                          <td><strong>{s.display_name}</strong></td>
                          <td>{s.suspect_hits}/{s.total_drops}</td>
                          <td>{s.offline_hits} / {s.other_account_hits}</td>
                          <td style={{ color: s.hit_ratio_pct >= 70 ? 'var(--status-danger)' : 'var(--text-primary)', fontWeight: 600 }}>
                            {s.hit_ratio_pct}%
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>暂无未归属黑洞掉额记录，全组账目清晰。</div>
              )}
            </div>

            <div className="sub-card">
              <div style={{ fontWeight: 600, fontSize: 12.5, marginBottom: 8 }}>
                单人活跃窗口换算率校准（抓少报 / 未装机分流）
              </div>
              {board.audit?.solo_rate_audit?.length ? (
                <div className="table-scroll-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>成员 / 池</th>
                        <th>样本</th>
                        <th>个人 $/1%</th>
                        <th>同组比值</th>
                      </tr>
                    </thead>
                    <tbody>
                      {board.audit.solo_rate_audit.map((r) => (
                        <tr key={`${r.member_id}-${r.pool}`}>
                          <td>{r.display_name} ({r.pool === 'third_party' ? 'Claude' : 'Gemini'})</td>
                          <td>{r.samples}</td>
                          <td>${r.usd_per_pct.toFixed(2)}</td>
                          <td style={{ color: r.flagged ? 'var(--status-danger)' : 'var(--status-ok)', fontWeight: 600 }}>
                            {r.ratio !== null ? `${r.ratio}x${r.flagged ? ' 偏低' : ''}` : '样本积累中'}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>等待积累 2 次以上单人干净窗口样本后自动校准。</div>
              )}
            </div>
          </div>

          <div className="sub-card">
            <div style={{ fontWeight: 600, fontSize: 12.5, marginBottom: 8 }}>近期审计事件日志</div>
            {board.audit?.recent_events?.length ? (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                {board.audit.recent_events.slice(0, 12).map((ev) => (
                  <div key={ev.id} className="usage-event-item">
                    <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                      <span
                        className={`family-align-pill ${
                          ev.severity === 'high' ? 'locked' : ev.severity === 'warn' ? 'warn' : 'aligned'
                        }`}
                      >
                        {ev.kind}
                      </span>
                      <span style={{ fontSize: 12, overflowWrap: 'anywhere' }}>{ev.summary}</span>
                    </div>
                    <span style={{ fontSize: 11, color: 'var(--text-muted)', flexShrink: 0 }}>
                      {fmtDateTime(ev.created_at)}
                    </span>
                  </div>
                ))}
              </div>
            ) : (
              <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>暂无审计日志。</div>
            )}
          </div>
        </div>
      )}

      {/* Local Resilience & Crash Watchdog Card */}
      {localState && (
        <div className="card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div className="section-title">
            <HardDrive size={15} />
            <span>本机防崩溃守护、0-Token 拦截与零云端选项</span>
          </div>
          <div className="grid-3" style={{ gap: 10 }}>
            <div className="sub-card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
              <div>
                <div style={{ fontSize: 12.5, fontWeight: 600 }}>系统级无窗保活守护</div>
                <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                  客户端崩溃或误关后自动静默拉起 `--headless` 恢复记账与心跳
                </div>
              </div>
              <button
                type="button"
                className={`toggle-switch ${localState.watchdog_enabled ? 'on' : ''}`}
                disabled={busyCmd === 'local-opt'}
                onClick={() => handleToggleLocalOption({ watchdog_enabled: !localState.watchdog_enabled })}
                aria-label="切换无窗保活守护"
              />
            </div>

            <div className="sub-card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
              <div>
                <div style={{ fontSize: 12.5, fontWeight: 600 }}>原生客户端 0-Token Hook</div>
                <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                  配合 `auto_lock` 在调用前拦截超额池（私人号自动放行）
                </div>
              </div>
              <button
                type="button"
                className={`toggle-switch ${localState.native_hook_enabled ? 'on' : ''}`}
                disabled={busyCmd === 'local-opt'}
                onClick={() => handleToggleLocalOption({ native_hook_enabled: !localState.native_hook_enabled })}
                aria-label="切换原生拦截 Hook"
              />
            </div>

            <div className="sub-card" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
              <div>
                <div style={{ fontSize: 12.5, fontWeight: 600 }}>本机内嵌家庭组服务端</div>
                <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                  零云账号模式 · 对外地址 {localState.lan_embedded_url}
                </div>
              </div>
              <button
                type="button"
                className={`toggle-switch ${localState.local_server_enabled ? 'on' : ''}`}
                disabled={busyCmd === 'local-opt'}
                onClick={() => handleToggleLocalOption({ local_server_enabled: !localState.local_server_enabled })}
                aria-label="切换本机内嵌服务端"
              />
            </div>
          </div>

          {activeProfile && !showOnboarding && (
            <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
              <button
                type="button"
                className="btn"
                style={{ fontSize: 11.5, color: 'var(--status-danger)' }}
                onClick={async () => {
                  await api.removeFamilyGroupLocal(activeProfile.group_id);
                  setBoard(null);
                  onNotify(`已从本机移除家庭组「${activeProfile.group_name}」配置`);
                  await loadLocal();
                  await onRefreshDashboard();
                }}
              >
                <Trash2 size={12} />
                <span>移除当前家庭组本机配置</span>
              </button>
            </div>
          )}
        </div>
      )}

      {/* Transparent JSON Audit Preview Modal */}
      {previewJson !== null && (
        <div
          className="modal-backdrop"
          onClick={() => setPreviewJson(null)}
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 80,
            background: 'rgba(15, 23, 42, 0.45)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            padding: 18,
          }}
        >
          <div
            className="card"
            onClick={(e) => e.stopPropagation()}
            style={{ width: 'min(680px, 95vw)', maxHeight: '82vh', display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            <div className="section-header" style={{ marginBottom: 0 }}>
              <div className="section-title">
                <Eye size={15} />
                <span>透明上报数据预览（仅纯数值 · 零隐私内容）</span>
              </div>
              <button type="button" className="btn" onClick={() => setPreviewJson(null)}>
                关闭
              </button>
            </div>
            <pre className="family-code-box" style={{ flex: 1, margin: 0, maxHeight: '60vh' }}>
              {previewJson}
            </pre>
          </div>
        </div>
      )}
    </div>
  );
}
