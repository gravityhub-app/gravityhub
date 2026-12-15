import type { OrcaWorkerApi } from 'orca/worker'
import type {
  ActionResult,
  CliSlotItem,
  DashboardData,
  GravityHubAccount,
  LaunchMode,
  LaunchPolicy,
  OrcaNativeAccountItem,
  OrcaNativeSummary,
  WorkspaceSummary
} from './protocol'

const STORAGE_PINNED_EMAIL = 'pinnedEmail'
const STORAGE_RECENT_LAUNCHED = 'recentLaunchedEmails'
const DEFAULT_BRIDGE_URL = 'http://127.0.0.1:3428'

interface RawAccountsResp {
  ok?: boolean
  active_email?: string | null
  accounts?: GravityHubAccount[]
  error?: string
}

interface RawCliSlotsResp {
  ok?: boolean
  slots?: CliSlotItem[]
}

interface RawCliSlotResp {
  ok?: boolean
  slot_id?: string
  email?: string
  effective_cli_email?: string | null
  windows_keyring_shared?: boolean
  warning?: string | null
  proxy?: string | null
  env?: Record<string, string>
  shell_cmd?: string
  error?: string
}

interface RawSwitchResp {
  ok?: boolean
  message?: string
  error?: string
}

interface RawOrcaAccountsResp {
  ok?: boolean
  available?: boolean
  error?: string | null
  active_email?: string | null
  accounts?: OrcaNativeAccountItem[]
}

interface RawOrcaSyncResp {
  ok?: boolean
  added?: string[]
  skipped?: string[]
  failed?: { email: string; error: string }[]
  restored_primary?: boolean
  error?: string
}

const EMPTY_ORCA_NATIVE: OrcaNativeSummary = {
  available: false,
  error: null,
  activeEmail: null,
  accounts: []
}

function normalizeBridgeUrl(raw: unknown): string {
  if (typeof raw !== 'string') return DEFAULT_BRIDGE_URL
  const trimmed = raw.trim().replace(/\/+$/, '')
  return trimmed.startsWith('http://') || trimmed.startsWith('https://')
    ? trimmed
    : DEFAULT_BRIDGE_URL
}

function normalizeMode(raw: unknown): LaunchMode {
  if (raw === 'auto' || raw === 'pinned' || raw === 'off') return raw
  return 'off'
}

function shortEmail(email: string | null | undefined): string {
  if (!email) return '--'
  const idx = email.indexOf('@')
  return idx > 0 ? email.slice(0, idx) : email
}

async function readPolicy(orca: OrcaWorkerApi): Promise<LaunchPolicy> {
  const settings = await orca.settings.get().catch(() => ({} as Record<string, unknown>))
  const pinnedRaw = await orca.storage.get(STORAGE_PINNED_EMAIL).catch(() => null)
  return {
    mode: normalizeMode(settings.launchMode),
    pinnedEmail: typeof pinnedRaw === 'string' && pinnedRaw.trim() ? pinnedRaw.trim().toLowerCase() : null,
    useAccountProxy: settings.useAccountProxy !== false,
    bridgeUrl: normalizeBridgeUrl(settings.bridgeUrl)
  }
}

async function readFocusedWorkspace(orca: OrcaWorkerApi): Promise<WorkspaceSummary | null> {
  try {
    const ctx = await orca.host.call('workspace.readContext')
    if (!ctx) return null
    return {
      workspaceId: ctx.workspaceId ?? null,
      displayName: ctx.displayName || '当前工作区',
      branch: ctx.branch || ''
    }
  } catch {
    return null
  }
}

async function fetchJson<T>(
  url: string,
  init?: { method?: string; body?: unknown; timeoutMs?: number }
): Promise<T> {
  const ctrl = new AbortController()
  const timer = setTimeout(() => ctrl.abort(), init?.timeoutMs ?? 6000)
  try {
    const resp = await fetch(url, {
      method: init?.method ?? 'GET',
      headers: init?.body !== undefined ? { 'Content-Type': 'application/json' } : undefined,
      body: init?.body !== undefined ? JSON.stringify(init.body) : undefined,
      signal: ctrl.signal
    })
    const text = await resp.text()
    let parsed: unknown = {}
    try {
      parsed = text ? JSON.parse(text) : {}
    } catch {
      throw new Error(`响应非合法 JSON (HTTP ${resp.status})`)
    }
    if (!resp.ok) {
      const errMsg =
        parsed && typeof parsed === 'object' && 'error' in parsed && typeof (parsed as { error?: unknown }).error === 'string'
          ? (parsed as { error: string }).error
          : `HTTP ${resp.status}`
      throw new Error(errMsg)
    }
    return parsed as T
  } finally {
    clearTimeout(timer)
  }
}

function isHealthyAccount(a: GravityHubAccount): boolean {
  return !a.disabled && a.tos_status !== 'tos_violation' && a.tos_status !== 'validation_required'
}

async function updateStatusBar(orca: OrcaWorkerApi, data: DashboardData): Promise<void> {
  if (!orca.host.has('statusBar.update')) return
  const healthy = data.accounts.filter(isHealthyAccount)
  let text = 'GH · 未连接'
  let tone: 'neutral' | 'accent' | 'success' | 'warning' | 'danger' = 'warning'
  let tooltip = data.error || '请确认本机 GravityHub 已启动'

  if (data.connected) {
    if (data.policy.mode === 'pinned' && data.policy.pinnedEmail) {
      const pinnedAcc = healthy.find((a) => a.email.toLowerCase() === data.policy.pinnedEmail)
      const pct = pinnedAcc?.quota_5h != null ? ` ${Math.round(pinnedAcc.quota_5h)}%` : ''
      text = `GH · ${shortEmail(data.policy.pinnedEmail)}${pct}`
      tone = 'accent'
      tooltip = `已锁定 Orca 启动账号：${data.policy.pinnedEmail}（可用健康号 ${healthy.length} 个）`
    } else if (data.policy.mode === 'auto') {
      text = `GH · 自动隔离 (${healthy.length})`
      tone = healthy.length > 0 ? 'success' : 'warning'
      tooltip = `Orca 启动 Antigravity 时自动分配高余量空闲号（可用 ${healthy.length} 个）`
    } else {
      text = `GH · 就绪 (${healthy.length})`
      tone = 'neutral'
      tooltip = `GravityHub 已连接（可用 ${healthy.length} 个健康号，自动拦截已关闭）`
    }
  }

  await orca.host
    .call('statusBar.update', { id: 'gh-status', text, tone, tooltip, visible: true })
    .catch(() => {})
}

async function loadDashboard(
  orca: OrcaWorkerApi,
  lastMessage: string | null = null
): Promise<DashboardData> {
  const [policy, workspace] = await Promise.all([readPolicy(orca), readFocusedWorkspace(orca)])
  try {
    const [accResp, slotsResp, orcaResp] = await Promise.all([
      fetchJson<RawAccountsResp>(`${policy.bridgeUrl}/api/accounts`, { timeoutMs: 5000 }),
      fetchJson<RawCliSlotsResp>(`${policy.bridgeUrl}/api/cli/slots`, { timeoutMs: 5000 }).catch(
        () => ({ ok: true, slots: [] } as RawCliSlotsResp)
      ),
      fetchJson<RawOrcaAccountsResp>(`${policy.bridgeUrl}/api/orca/accounts`, {
        timeoutMs: 5000
      }).catch(() => ({ ok: false, available: false, accounts: [] } as RawOrcaAccountsResp))
    ])
    const orcaNative: OrcaNativeSummary = {
      available: Boolean(orcaResp.available),
      error: orcaResp.error ?? null,
      activeEmail: orcaResp.active_email ?? null,
      accounts: Array.isArray(orcaResp.accounts) ? orcaResp.accounts : []
    }
    const data: DashboardData = {
      connected: true,
      error: null,
      activePrimaryEmail: accResp.active_email ?? null,
      accounts: Array.isArray(accResp.accounts) ? accResp.accounts : [],
      cliSlots: Array.isArray(slotsResp.slots) ? slotsResp.slots : [],
      orcaNative,
      policy,
      workspace,
      lastMessage
    }
    await updateStatusBar(orca, data)
    return data
  } catch (err) {
    const reason = err instanceof Error ? err.message : String(err)
    const data: DashboardData = {
      connected: false,
      error: `无法连接 GravityHub (${policy.bridgeUrl})：${reason}`,
      activePrimaryEmail: null,
      accounts: [],
      cliSlots: [],
      orcaNative: EMPTY_ORCA_NATIVE,
      policy,
      workspace,
      lastMessage
    }
    await updateStatusBar(orca, data)
    return data
  }
}

async function readRecentExcludedEmails(orca: OrcaWorkerApi): Promise<string[]> {
  const raw = await orca.storage.get(STORAGE_RECENT_LAUNCHED).catch(() => null)
  if (!Array.isArray(raw)) return []
  return raw.filter((x): x is string => typeof x === 'string' && x.includes('@')).slice(-4)
}

async function recordLaunchedEmail(orca: OrcaWorkerApi, email: string): Promise<void> {
  const prev = await readRecentExcludedEmails(orca)
  const next = [...prev.filter((e) => e !== email), email].slice(-4)
  await orca.storage.set(STORAGE_RECENT_LAUNCHED, next).catch(() => {})
}

async function requestCliSlot(
  policy: LaunchPolicy,
  email: string,
  slotId?: string,
  excludeEmails?: string[]
): Promise<RawCliSlotResp> {
  const resp = await fetchJson<RawCliSlotResp>(`${policy.bridgeUrl}/api/cli/slot`, {
    method: 'POST',
    timeoutMs: 20000,
    body: {
      email,
      ...(slotId ? { slot_id: slotId } : {}),
      use_account_proxy: policy.useAccountProxy,
      ...(excludeEmails && excludeEmails.length > 0 ? { exclude_emails: excludeEmails } : {})
    }
  })
  if (!resp.ok || !resp.env || !resp.email) {
    throw new Error(resp.error || 'GravityHub 未返回有效的隔离槽位环境')
  }
  return resp
}

export default function activate(orca: OrcaWorkerApi): void {
  const notify = async (title: string, body: string) => {
    await orca.host.call('notifications.show', { title, body }).catch(() => {})
  }

  const broadcastDashboard = async (lastMessage: string | null = null): Promise<DashboardData> => {
    const data = await loadDashboard(orca, lastMessage)
    orca.panels.post('gh.updated', data)
    return data
  }

  // Initial status bar sync on worker startup
  void loadDashboard(orca).catch(() => {})

  // Intercept Orca native Antigravity CLI launches and inject isolated slot env (+ optional per-account proxy)
  orca.hooks.on('agent.launch.before', async (event, next) => {
    if (event.agent !== 'antigravity') {
      return undefined
    }
    const policy = await readPolicy(orca)
    if (policy.mode === 'off') {
      return undefined
    }
    const targetEmail = policy.mode === 'pinned' && policy.pinnedEmail ? policy.pinnedEmail : 'auto'
    const excludeEmails = targetEmail === 'auto' ? await readRecentExcludedEmails(orca) : []
    try {
      const slot = await requestCliSlot(policy, targetEmail, undefined, excludeEmails)
      if (slot.email) {
        await recordLaunchedEmail(orca, slot.email)
      }
      const proxyNote = slot.proxy ? ` · 独立代理 ${slot.proxy}` : ''
      orca.log(
        `[agent.launch.before] injected isolated slot=${slot.slot_id} email=${slot.email}${proxyNote}`
      )
      void notify(
        'GravityHub 已分配隔离账号',
        `本次 Antigravity 启动已绑定 ${slot.email}（槽位 ${slot.slot_id}${proxyNote}）`
      )
      void broadcastDashboard(`已为本次启动分配 ${slot.email}（${slot.slot_id}）`)
      return next({
        ...event,
        env: {
          ...event.env,
          ...(slot.env || {})
        }
      })
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      orca.log(`[agent.launch.before] skipped isolation due to error: ${msg}`)
      return undefined
    }
  })

  orca.panels.handle('gh.dashboard', async () => loadDashboard(orca))

  orca.panels.handle('gh.refreshQuotas', async (): Promise<ActionResult> => {
    const policy = await readPolicy(orca)
    try {
      await fetchJson(`${policy.bridgeUrl}/api/refresh_quotas`, {
        method: 'POST',
        body: {},
        timeoutMs: 30000
      })
      const dashboard = await broadcastDashboard('已完成全池配额与合规状态刷新')
      return { ok: true, message: '配额已刷新', dashboard }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      const dashboard = await broadcastDashboard(`刷新失败：${msg}`)
      return { ok: false, message: msg, dashboard }
    }
  })

  orca.panels.handle('gh.setPolicy', async (input): Promise<DashboardData> => {
    if (input.mode !== undefined) {
      await orca.settings.set('launchMode', input.mode)
    }
    if (input.useAccountProxy !== undefined) {
      await orca.settings.set('useAccountProxy', input.useAccountProxy)
    }
    if (input.pinnedEmail !== undefined) {
      if (input.pinnedEmail && input.pinnedEmail.trim()) {
        await orca.storage.set(STORAGE_PINNED_EMAIL, input.pinnedEmail.trim().toLowerCase())
      } else {
        await orca.storage.delete(STORAGE_PINNED_EMAIL)
      }
    }
    const modeLabel =
      input.mode === 'pinned'
        ? `已锁定启动账号：${input.pinnedEmail || ''}`
        : input.mode === 'auto'
          ? '已切为自动分配高余量空闲号'
          : input.mode === 'off'
            ? '已关闭自动启动拦截'
            : '策略已更新'
    return broadcastDashboard(modeLabel)
  })

  const launchIsolatedInFocusedWorkspace = async (
    email: string,
    slotId?: string
  ): Promise<ActionResult> => {
    const [policy, workspace] = await Promise.all([readPolicy(orca), readFocusedWorkspace(orca)])
    if (!workspace?.workspaceId) {
      const dashboard = await loadDashboard(orca, '请先在 Orca 左侧选择一个工作区（Worktree / 文件夹）')
      return { ok: false, message: '未检测到聚焦的工作区，请先点击任意工作区', dashboard }
    }
    try {
      const excludeEmails = email === 'auto' ? await readRecentExcludedEmails(orca) : []
      const slot = await requestCliSlot(policy, email, slotId, excludeEmails)
      if (!slot.shell_cmd) {
        throw new Error('GravityHub 未返回启动命令')
      }
      const title = `agy · ${shortEmail(slot.email)}`
      await orca.host.call('terminal.create', {
        workspaceId: workspace.workspaceId,
        title,
        command: slot.shell_cmd
      })
      if (slot.email) {
        await recordLaunchedEmail(orca, slot.email)
      }
      const proxyNote = slot.proxy ? `（代理 ${slot.proxy}）` : '（系统默认网络）'
      const warnSuffix = slot.warning ? ` · 注意：${slot.warning}` : ''
      const msg = `已在「${workspace.displayName}」新开 agy：${slot.email}${proxyNote}${warnSuffix}`
      await notify('GravityHub 隔离终端已启动', msg)
      const dashboard = await broadcastDashboard(msg)
      return { ok: true, message: msg, dashboard }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      const dashboard = await broadcastDashboard(`启动隔离终端失败：${msg}`)
      return { ok: false, message: msg, dashboard }
    }
  }

  orca.panels.handle('gh.launchIsolated', async ({ email, slotId }) =>
    launchIsolatedInFocusedWorkspace(email, slotId)
  )

  orca.panels.handle('gh.rebindSlot', async ({ slotId, email }): Promise<ActionResult> => {
    const policy = await readPolicy(orca)
    try {
      const slot = await requestCliSlot(policy, email, slotId)
      const msg = `槽位 ${slot.slot_id} 已原地热切至 ${slot.email}`
      await notify('GravityHub 槽位已热切', msg)
      const dashboard = await broadcastDashboard(msg)
      return { ok: true, message: msg, dashboard }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      const dashboard = await broadcastDashboard(`槽位热切失败：${msg}`)
      return { ok: false, message: msg, dashboard }
    }
  })

  orca.panels.handle('gh.switchNativePrimary', async ({ email }): Promise<ActionResult> => {
    const policy = await readPolicy(orca)
    try {
      const resp = await fetchJson<RawSwitchResp>(`${policy.bridgeUrl}/api/agy/switch`, {
        method: 'POST',
        timeoutMs: 20000,
        body: {
          email,
          slot_id: 'primary',
          restart_primary: false,
          restart_window: false,
          force: true
        }
      })
      if (!resp.ok) {
        throw new Error(resp.error || '切换原生主号失败')
      }
      const msg = `原生主号已切换至 ${email}（未重启桌面主窗，Orca 新建原生会话立即生效）`
      await notify('GravityHub 原生主号已切换', msg)
      const dashboard = await broadcastDashboard(msg)
      return { ok: true, message: msg, dashboard }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      const dashboard = await broadcastDashboard(`切换原生主号失败：${msg}`)
      return { ok: false, message: msg, dashboard }
    }
  })

  const syncToOrcaNative = async (emails?: string[]): Promise<ActionResult> => {
    const policy = await readPolicy(orca)
    try {
      const resp = await fetchJson<RawOrcaSyncResp>(`${policy.bridgeUrl}/api/orca/sync`, {
        method: 'POST',
        timeoutMs: 90000,
        body: emails && emails.length > 0 ? { emails } : {}
      })
      const added = Array.isArray(resp.added) ? resp.added : []
      const skipped = Array.isArray(resp.skipped) ? resp.skipped : []
      const failed = Array.isArray(resp.failed) ? resp.failed : []
      const parts: string[] = []
      if (added.length > 0) parts.push(`新增导入 ${added.length} 个`)
      if (skipped.length > 0) parts.push(`已有跳过 ${skipped.length} 个`)
      if (failed.length > 0) {
        parts.push(`失败 ${failed.length} 个（${failed[0].email}: ${failed[0].error}）`)
      }
      if (parts.length === 0) {
        parts.push('无可同步的新健康账号')
      }
      const restoreNote = resp.restored_primary === false ? '（注意：原主号恢复异常）' : '，原主号已保留'
      const msg = `同步 Orca 原生列表完成：${parts.join('，')}${restoreNote}`
      const ok = failed.length === 0 && resp.restored_primary !== false
      await notify(ok ? '已同步至 Orca 账号列表' : 'Orca 账号同步部分失败', msg)
      const dashboard = await broadcastDashboard(msg)
      return { ok, message: msg, dashboard }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      const dashboard = await broadcastDashboard(`同步 Orca 列表失败：${msg}`)
      return { ok: false, message: msg, dashboard }
    }
  }

  orca.panels.handle('gh.syncToOrca', async (input) => syncToOrcaNative(input?.emails))

  orca.commands.register('gravityhub.openPanel', async () => {
    const policy = await readPolicy(orca)
    try {
      await fetchJson(`${policy.bridgeUrl}/api/orca/open-panel`, {
        method: 'POST',
        timeoutMs: 5000,
        body: {
          pluginKey: 'local.gravityhub-switcher',
          panelId: 'gravityhub-accounts'
        }
      })
      void broadcastDashboard(null)
      return '已打开 GravityHub 账号面板'
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      await notify(
        '无法自动打开面板',
        `请点击 Orca 右侧边栏的图层图标打开 GravityHub（${msg}）`
      )
      return `打开面板失败：${msg}`
    }
  })

  orca.commands.register('gravityhub.refresh', async () => {
    const data = await broadcastDashboard('已刷新 GravityHub 账号状态')
    const healthyCount = data.accounts.filter(isHealthyAccount).length
    return data.connected
      ? `GravityHub 已连接：${healthyCount} 个健康账号可用`
      : data.error || 'GravityHub 未连接'
  })

  orca.commands.register('gravityhub.syncOrca', async () => {
    const res = await syncToOrcaNative()
    return res.message
  })

  orca.commands.register('gravityhub.launchAuto', async () => {
    const res = await launchIsolatedInFocusedWorkspace('auto')
    return res.message
  })
}
