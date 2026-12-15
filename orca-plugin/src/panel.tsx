import {
  atom,
  Badge,
  Box,
  Button,
  Callout,
  Card,
  Collapsible,
  EmptyState,
  Heading,
  IconButton,
  plugin,
  Progress,
  read,
  Row,
  Select,
  Separator,
  set,
  Spinner,
  Stack,
  Switch,
  Text,
  type PanelContext
} from 'orca'
import type { DashboardData, GravityHubAccount, LaunchMode } from './protocol'

const dashboardAtom = atom<DashboardData | null>(null)
const busyAtom = atom<string | null>(null)
const noticeAtom = atom<{ tone: 'success' | 'danger' | 'neutral'; text: string } | null>(null)

function isHealthy(a: GravityHubAccount): boolean {
  return !a.disabled && a.tos_status !== 'tos_violation' && a.tos_status !== 'validation_required'
}

function tierLabel(tier: string | null): string {
  if (!tier) return 'Free'
  const trimmed = tier.trim()
  const up = trimmed.toUpperCase()
  if (!up || up === 'FREE' || up === 'FREE-TIER' || up === 'FREE_TIER' || up === 'NONE' || up === 'UNKNOWN') {
    return 'Free'
  }
  const parts = trimmed
    .split(/[_\-\s]+/)
    .filter((s) => s.length > 0 && s.toLowerCase() !== 'tier')
    .map((tok) => {
      const low = tok.toLowerCase()
      if (/^\d+x$/.test(low)) return low
      return low.charAt(0).toUpperCase() + low.slice(1)
    })
  return parts.length > 0 ? parts.join(' ') : 'Pro'
}

function tierTone(tier: string | null): 'accent' | 'success' | 'neutral' {
  const t = (tier || '').trim().toUpperCase()
  if (!t || t === 'FREE' || t === 'FREE-TIER' || t === 'FREE_TIER' || t === 'NONE' || t === 'UNKNOWN') {
    return 'neutral'
  }
  const multMatch = t.match(/(?:^|[^A-Z])(\d+)X(?:$|[^A-Z0-9])/)
  if (
    (multMatch && Number(multMatch[1]) >= 5) ||
    t.includes('ULTRA') ||
    t.includes('MAX') ||
    t.includes('TEAM') ||
    t.includes('ENTERPRISE') ||
    t.includes('BUSINESS')
  ) {
    return 'accent'
  }
  return 'success'
}

function quotaTone(pct: number | null): 'success' | 'warning' | 'danger' | 'neutral' {
  if (pct === null || pct === undefined) return 'neutral'
  if (pct <= 10) return 'danger'
  if (pct <= 30) return 'warning'
  return 'success'
}

async function reload(): Promise<void> {
  set(busyAtom, 'reload')
  try {
    const data = await plugin.request('gh.dashboard')
    set(dashboardAtom, data)
  } catch (err) {
    set(noticeAtom, {
      tone: 'danger',
      text: err instanceof Error ? err.message : String(err)
    })
  } finally {
    set(busyAtom, null)
  }
}

async function refreshQuotas(): Promise<void> {
  set(busyAtom, 'refresh-quotas')
  set(noticeAtom, null)
  try {
    const res = await plugin.request('gh.refreshQuotas')
    set(dashboardAtom, res.dashboard)
    set(noticeAtom, { tone: res.ok ? 'success' : 'danger', text: res.message })
  } finally {
    set(busyAtom, null)
  }
}

async function updateMode(mode: LaunchMode, pinnedEmail?: string | null): Promise<void> {
  set(busyAtom, 'policy')
  try {
    const data = await plugin.request('gh.setPolicy', {
      mode,
      ...(pinnedEmail !== undefined ? { pinnedEmail } : {})
    })
    set(dashboardAtom, data)
    if (data.lastMessage) {
      set(noticeAtom, { tone: 'success', text: data.lastMessage })
    }
  } finally {
    set(busyAtom, null)
  }
}

async function toggleProxy(checked: boolean): Promise<void> {
  set(busyAtom, 'policy')
  try {
    const data = await plugin.request('gh.setPolicy', { useAccountProxy: checked })
    set(dashboardAtom, data)
  } finally {
    set(busyAtom, null)
  }
}

async function launchIsolated(email: string, slotId?: string): Promise<void> {
  set(busyAtom, `launch:${email}`)
  set(noticeAtom, null)
  try {
    const payload = slotId ? { email, slotId } : { email }
    const res = await plugin.request('gh.launchIsolated', payload)
    set(dashboardAtom, res.dashboard)
    set(noticeAtom, { tone: res.ok ? 'success' : 'danger', text: res.message })
  } finally {
    set(busyAtom, null)
  }
}

async function switchNativePrimary(email: string): Promise<void> {
  set(busyAtom, `primary:${email}`)
  set(noticeAtom, null)
  try {
    const res = await plugin.request('gh.switchNativePrimary', { email })
    set(dashboardAtom, res.dashboard)
    set(noticeAtom, { tone: res.ok ? 'success' : 'danger', text: res.message })
  } finally {
    set(busyAtom, null)
  }
}

async function rebindSlot(slotId: string, email: string): Promise<void> {
  set(busyAtom, `rebind:${slotId}`)
  set(noticeAtom, null)
  try {
    const res = await plugin.request('gh.rebindSlot', { slotId, email })
    set(dashboardAtom, res.dashboard)
    set(noticeAtom, { tone: res.ok ? 'success' : 'danger', text: res.message })
  } finally {
    set(busyAtom, null)
  }
}

async function syncToOrca(emails?: string[]): Promise<void> {
  const key = emails && emails.length === 1 ? `sync:${emails[0]}` : 'sync:all'
  set(busyAtom, key)
  set(noticeAtom, null)
  try {
    const payload = emails && emails.length > 0 ? { emails } : {}
    const res = await plugin.request('gh.syncToOrca', payload, { timeoutMs: 90000 })
    set(dashboardAtom, res.dashboard)
    set(noticeAtom, { tone: res.ok ? 'success' : 'danger', text: res.message })
  } catch (err) {
    set(noticeAtom, {
      tone: 'danger',
      text: err instanceof Error ? err.message : String(err)
    })
  } finally {
    set(busyAtom, null)
  }
}

export function setup(ctx: PanelContext): void {
  ctx.subscriptions.push(
    plugin.on('gh.updated', (data) => {
      set(dashboardAtom, data)
    })
  )
  void reload()
}

export default function Panel() {
  const data = read(dashboardAtom)
  const busy = read(busyAtom)
  const notice = read(noticeAtom)

  if (!data) {
    return (
      <Stack gap="md" align="center">
        <Spinner label="正在连接本地 GravityHub..." />
        <Text muted size="xs">
          正在连接 GravityHub (127.0.0.1:3428)...
        </Text>
      </Stack>
    )
  }

  const healthyAccounts = data.accounts.filter(isHealthy)
  const blockedAccounts = data.accounts.filter((a) => !isHealthy(a))
  const pinnedEmail = data.policy.pinnedEmail
  const orcaEmailSet = new Set(
    (data.orcaNative?.accounts || [])
      .map((a) => (a.email || '').trim().toLowerCase())
      .filter((e) => e.length > 0)
  )
  const syncedHealthyCount = healthyAccounts.filter((a) =>
    orcaEmailSet.has(a.email.trim().toLowerCase())
  ).length
  const missingHealthyCount = Math.max(0, healthyAccounts.length - syncedHealthyCount)

  return (
    <Stack gap="md">
      {/* Header & Quick Actions */}
      <Row justify="between" align="center" wrap>
        <Row gap="xs" align="center">
          <Heading level={2}>GravityHub</Heading>
          <Badge tone={data.connected ? 'success' : 'danger'}>
            {data.connected ? `${healthyAccounts.length} 可用` : '未连接'}
          </Badge>
        </Row>
        <Row gap="xs" align="center">
          <IconButton
            icon="refresh"
            label="刷新配额"
            tooltip="从 Google 刷新实时配额与合规状态"
            variant="outline"
            size="sm"
            disabled={busy !== null}
            onPress={refreshQuotas}
          />
          <Button
            icon="terminal"
            variant="solid"
            tone="accent"
            size="sm"
            disabled={!data.connected || healthyAccounts.length === 0 || busy !== null}
            onPress={() => launchIsolated('auto')}
          >
            {busy === 'launch:auto' ? '启动中...' : '自动新开 agy'}
          </Button>
        </Row>
      </Row>

      {!data.connected && (
        <Callout tone="danger" title="未检测到 GravityHub 运行" icon="warning">
          <Stack gap="xs">
            <Text size="xs">{data.error || '请先启动本机 GravityHub 桌面端。'}</Text>
            <Button size="xs" variant="outline" onPress={reload}>
              重新连接
            </Button>
          </Stack>
        </Callout>
      )}

      {notice && (
        <Callout
          tone={notice.tone === 'danger' ? 'danger' : notice.tone === 'success' ? 'success' : 'neutral'}
          icon={notice.tone === 'danger' ? 'warning' : 'info'}
        >
          <Text size="xs">{notice.text}</Text>
        </Callout>
      )}

      {/* Orca Native Launch Hook Policy */}
      <Card
        title="Orca 启动隔离策略"
        description={
          data.workspace
            ? `当前工作区：${data.workspace.displayName}${data.workspace.branch ? ` (${data.workspace.branch})` : ''}`
            : '请先在左侧聚焦一个工作区再新开隔离终端'
        }
      >
        <Stack gap="sm">
          <Select
            label="点击 Orca 原生新建 Antigravity 时"
            value={data.policy.mode}
            disabled={busy !== null}
            options={[
              { value: 'off', label: '跟随系统主窗账号（默认推荐）' },
              { value: 'pinned', label: '固定使用下方锁定的账号' },
              { value: 'auto', label: '自动分配隔离槽位（macOS/Linux 多号 CLI）' }
            ]}
            onChange={(val) => {
              const nextMode = val as LaunchMode
              const fallbackPin =
                nextMode === 'pinned' && !pinnedEmail && healthyAccounts.length > 0
                  ? healthyAccounts[0].email
                  : undefined
              void updateMode(nextMode, fallbackPin)
            }}
          />

          {data.policy.mode === 'pinned' && (
            <Row justify="between" align="center" gap="xs">
              <Text size="xs" muted>
                当前锁定账号
              </Text>
              <Badge tone="accent">{pinnedEmail || '未选择'}</Badge>
            </Row>
          )}

          <Switch
            label="优先注入账号专属独立代理 (HTTPS_PROXY)"
            checked={data.policy.useAccountProxy}
            disabled={busy !== null}
            onChange={(checked) => void toggleProxy(checked)}
          />

          {data.activePrimaryEmail && (
            <Stack gap="xs">
              <Row justify="between" align="center" gap="xs">
                <Text size="xs" muted>
                  桌面/系统主号
                </Text>
                <Text size="xs" weight="medium" truncate>
                  {data.activePrimaryEmail}
                </Text>
              </Row>
              <Text size="xs" muted>
                提示：Orca 原生账号与 Antigravity 主窗共用系统凭据（切换将同步生效，不影响独立桌面副窗）。
              </Text>
            </Stack>
          )}

          <Separator />

          <Row justify="between" align="center" gap="xs" wrap>
            <Stack gap="xs">
              <Text size="xs" weight="medium">
                Orca 原生账号列表 ({data.orcaNative.accounts.length})
              </Text>
              <Text size="xs" muted>
                {data.orcaNative.available
                  ? `健康号已入 Orca ${syncedHealthyCount}/${healthyAccounts.length}，导入过程自动保留原主号`
                  : data.orcaNative.error || '暂未连接到本机 Orca 运行时'}
              </Text>
            </Stack>
            <Button
              size="xs"
              variant={missingHealthyCount > 0 ? 'solid' : 'outline'}
              tone={missingHealthyCount > 0 ? 'accent' : 'neutral'}
              icon="upload"
              disabled={!data.connected || healthyAccounts.length === 0 || busy !== null}
              onPress={() => syncToOrca()}
            >
              {busy === 'sync:all'
                ? '同步中...'
                : missingHealthyCount > 0
                  ? `一键同步 (${missingHealthyCount})`
                  : '重新校对同步'}
            </Button>
          </Row>
        </Stack>
      </Card>

      {/* Healthy Account Pool */}
      <Stack gap="sm">
        <Row justify="between" align="center">
          <Heading level={3}>可用账号池 ({healthyAccounts.length})</Heading>
          <Text size="xs" muted>
            点击即可隔离多开或无重启切换
          </Text>
        </Row>

        {healthyAccounts.length === 0 ? (
          <EmptyState
            icon="layers"
            title="暂无可用健康账号"
            description="请在 GravityHub 中导入账号或点击右上角刷新状态。"
          />
        ) : (
          healthyAccounts.map((acc) => {
            const isPinned =
              data.policy.mode === 'pinned' &&
              pinnedEmail !== null &&
              pinnedEmail === acc.email.toLowerCase()
            const inOrcaNative = orcaEmailSet.has(acc.email.trim().toLowerCase())
            const q5 = acc.quota_5h !== null ? Math.round(acc.quota_5h) : null
            const q7 = acc.quota_7d !== null ? Math.round(acc.quota_7d) : null
            return (
              <Box
                key={acc.email}
                padding="sm"
                gap="xs"
                border={isPinned ? 'accent' : true}
                radius="md"
                background="card"
              >
                <Row justify="between" align="center" gap="xs">
                  <Text size="sm" weight="semibold" truncate>
                    {acc.email}
                  </Text>
                  <Row gap="xs" align="center">
                    <Badge tone={tierTone(acc.plan_tier)}>{tierLabel(acc.plan_tier)}</Badge>
                    {inOrcaNative && <Badge tone="success">已入 Orca</Badge>}
                    {isPinned && <Badge tone="accent">已锁定</Badge>}
                  </Row>
                </Row>

                <Row gap="xs" align="center" wrap>
                  {acc.model_count > 0 && <Badge tone="neutral">{acc.model_count} 模型</Badge>}
                  {acc.proxy ? (
                    <Badge tone="success">独立代理</Badge>
                  ) : (
                    <Badge tone="neutral">默认出口</Badge>
                  )}
                  {acc.is_active && (
                    <Badge tone="warning">{acc.active_label || '桌面占用中'}</Badge>
                  )}
                </Row>

                <Stack gap="xs">
                  <Row justify="between" align="center">
                    <Text size="xs" muted>
                      5h 余量 {q5 !== null ? `${q5}%` : '--'}
                    </Text>
                    <Text size="xs" tone={quotaTone(q7)}>
                      7d 余量 {q7 !== null ? `${q7}%` : '--'}
                    </Text>
                  </Row>
                  {q5 !== null && <Progress label="5h 余量" labelHidden value={q5} />}
                </Stack>

                <Separator />

                <Row gap="xs" wrap>
                  <Button
                    size="xs"
                    variant="solid"
                    tone="accent"
                    icon="terminal"
                    disabled={busy !== null}
                    onPress={() => launchIsolated(acc.email)}
                  >
                    {busy === `launch:${acc.email}` ? '启动中...' : '开隔离 agy'}
                  </Button>
                  <Button
                    size="xs"
                    variant={isPinned ? 'solid' : 'outline'}
                    tone={isPinned ? 'success' : 'neutral'}
                    icon="flag"
                    disabled={busy !== null}
                    onPress={() => updateMode('pinned', acc.email)}
                  >
                    {isPinned ? '已锁为启动号' : '设为启动号'}
                  </Button>
                  {!inOrcaNative && (
                    <Button
                      size="xs"
                      variant="outline"
                      icon="upload"
                      tooltip="安全导入 Orca 设置中的 Antigravity 原生账号列表（不重启且保留原主号）"
                      disabled={busy !== null}
                      onPress={() => syncToOrca([acc.email])}
                    >
                      {busy === `sync:${acc.email}` ? '导入中...' : '导入 Orca'}
                    </Button>
                  )}
                  <Button
                    size="xs"
                    variant="ghost"
                    icon="zap"
                    tooltip="仅写入系统主凭据（不重启桌面主窗），供 Orca 原生 Chat 使用"
                    disabled={busy !== null}
                    onPress={() => switchNativePrimary(acc.email)}
                  >
                    {busy === `primary:${acc.email}` ? '切换中...' : '切原生主号'}
                  </Button>
                </Row>
              </Box>
            )
          })
        )}
      </Stack>

      {/* Existing CLI Isolated Slots */}
      {data.cliSlots.length > 0 && (
        <Collapsible title={`已创建的隔离槽位 (${data.cliSlots.length})`} defaultOpen={false}>
          <Stack gap="xs">
            {data.cliSlots.map((slot) => (
              <Box key={slot.slot_id} padding="xs" gap="xs" border radius="sm" background="muted">
                <Row justify="between" align="center" gap="xs">
                  <Text size="xs" weight="semibold" truncate>
                    {slot.slot_id}
                  </Text>
                  <Badge tone="neutral">{slot.email || '未绑定'}</Badge>
                </Row>
                <Row gap="xs" wrap>
                  {slot.email && (
                    <Button
                      size="xs"
                      variant="outline"
                      icon="play"
                      disabled={busy !== null}
                      onPress={() => launchIsolated(slot.email!, slot.slot_id)}
                    >
                      用此槽位启动
                    </Button>
                  )}
                  {healthyAccounts.length > 0 && (
                    <Button
                      size="xs"
                      variant="ghost"
                      icon="refresh"
                      disabled={busy !== null}
                      onPress={() => rebindSlot(slot.slot_id, 'auto')}
                    >
                      热切至最优空闲号
                    </Button>
                  )}
                </Row>
              </Box>
            ))}
          </Stack>
        </Collapsible>
      )}

      {/* Blocked / Restricted Accounts (Read-only visibility) */}
      {blockedAccounts.length > 0 && (
        <Collapsible title={`异常 / 受限账号 (${blockedAccounts.length})`} defaultOpen={false}>
          <Stack gap="xs">
            {blockedAccounts.map((acc) => (
              <Row key={acc.email} justify="between" align="center" gap="xs">
                <Text size="xs" muted truncate>
                  {acc.email}
                </Text>
                <Badge tone="danger">
                  {acc.tos_status === 'tos_violation'
                    ? 'TOS 受限'
                    : acc.tos_status === 'validation_required'
                      ? '需验证'
                      : '已禁用'}
                </Badge>
              </Row>
            ))}
          </Stack>
        </Collapsible>
      )}
    </Stack>
  )
}
