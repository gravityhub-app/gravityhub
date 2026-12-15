import { assert, mockHost, mount, test } from 'orca/testing'
import * as panel from './panel'
import type { DashboardData } from './protocol'

const SAMPLE_DASHBOARD: DashboardData = {
  connected: true,
  error: null,
  activePrimaryEmail: 'alpha@example.com',
  accounts: [
    {
      email: 'alpha@example.com',
      label: '主力',
      plan_tier: 'ULTRA_20X',
      tos_status: 'ok',
      tos_reason: null,
      disabled: false,
      quota_5h: 92,
      quota_7d: 88,
      model_count: 39,
      proxy: 'http://127.0.0.1:7891',
      active_slot: null,
      active_label: null,
      is_active: false,
      sort_score: 1800
    },
    {
      email: 'blocked@example.com',
      label: null,
      plan_tier: 'PRO',
      tos_status: 'validation_required',
      tos_reason: '需要验证',
      disabled: false,
      quota_5h: null,
      quota_7d: null,
      model_count: 0,
      proxy: null,
      active_slot: null,
      active_label: null,
      is_active: false,
      sort_score: -1000
    }
  ],
  cliSlots: [
    {
      slot_id: 'cli-alpha-example-com',
      email: 'alpha@example.com',
      slot_home: 'C:\\Users\\demo\\.antigravity_instances\\cli-alpha-example-com\\home',
      updated_at: 1796280000
    }
  ],
  orcaNative: {
    available: true,
    error: null,
    activeEmail: 'primary@example.com',
    accounts: [
      {
        id: 'orca-1',
        email: 'primary@example.com',
        subject: '100',
        active: true
      }
    ]
  },
  policy: {
    mode: 'auto',
    pinnedEmail: null,
    useAccountProxy: true,
    bridgeUrl: 'http://127.0.0.1:3428'
  },
  workspace: {
    workspaceId: 'ws-1',
    displayName: 'demo-repo',
    branch: 'main'
  },
  lastMessage: null
}

test('renders account cards and launches isolated agy terminal', async () => {
  let launchedEmail: string | null = null
  let syncedEmails: string[] | undefined = undefined
  const host = mockHost({
    requests: {
      'gh.dashboard': () => SAMPLE_DASHBOARD,
      'gh.launchIsolated': ({ email }) => {
        launchedEmail = email
        return {
          ok: true,
          message: `已在「demo-repo」新开隔离 agy：${email}`,
          dashboard: SAMPLE_DASHBOARD
        }
      },
      'gh.syncToOrca': (input) => {
        syncedEmails = input?.emails
        return {
          ok: true,
          message: '同步 Orca 原生列表完成：新增导入 1 个，原主号已保留',
          dashboard: SAMPLE_DASHBOARD
        }
      },
      'gh.setPolicy': (input) => ({
        ...SAMPLE_DASHBOARD,
        policy: {
          ...SAMPLE_DASHBOARD.policy,
          mode: input.mode ?? SAMPLE_DASHBOARD.policy.mode,
          pinnedEmail: input.pinnedEmail !== undefined ? input.pinnedEmail : SAMPLE_DASHBOARD.policy.pinnedEmail
        }
      })
    }
  })

  const view = await mount(panel, { host })
  assert.ok(view.find({ text: 'alpha@example.com' }))
  assert.ok(view.find({ text: 'Ultra 20x' }))
  assert.ok(view.find({ text: '独立代理' }))

  await view.press({ text: '开隔离 agy' })
  assert.equal(launchedEmail, 'alpha@example.com')

  await view.press({ text: '导入 Orca' })
  assert.deepEqual(syncedEmails, ['alpha@example.com'])

  assert.deepEqual(view.errors, [])
  assert.deepEqual(view.refusals, [])
  await view.unmount()
})
