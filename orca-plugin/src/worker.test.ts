import { assert, mockHost, mountWorker, test } from 'orca/testing'
import * as main from './worker'

function mockJsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })
}

test('injects isolated slot env and per-account proxy on antigravity launch hook', async () => {
  const originalFetch = globalThis.fetch
  const calls: { url: string; method: string; body?: string }[] = []

  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input)
    const method = init?.method || 'GET'
    calls.push({ url, method, body: typeof init?.body === 'string' ? init.body : undefined })

    if (url.endsWith('/api/accounts')) {
      return mockJsonResponse({
        ok: true,
        active_email: 'alpha@example.com',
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
          }
        ]
      })
    }
    if (url.endsWith('/api/cli/slots')) {
      return mockJsonResponse({ ok: true, slots: [] })
    }
    if (url.endsWith('/api/orca/accounts')) {
      return mockJsonResponse({
        ok: true,
        available: true,
        active_email: 'primary@example.com',
        accounts: [{ id: 'orca-1', email: 'primary@example.com', subject: '100', active: true }]
      })
    }
    if (url.endsWith('/api/orca/sync')) {
      return mockJsonResponse({
        ok: true,
        added: ['alpha@example.com'],
        skipped: [],
        failed: [],
        restored_primary: true
      })
    }
    if (url.endsWith('/api/orca/open-panel')) {
      return mockJsonResponse({ ok: true, result: { kind: 'panel' } })
    }
    if (url.endsWith('/api/cli/slot')) {
      return mockJsonResponse({
        ok: true,
        slot_id: 'cli-alpha-example-com',
        email: 'alpha@example.com',
        proxy: 'http://127.0.0.1:7891',
        env: {
          HOME: 'C:\\Users\\demo\\.antigravity_instances\\cli-alpha-example-com\\home',
          USERPROFILE: 'C:\\Users\\demo\\.antigravity_instances\\cli-alpha-example-com\\home',
          SSH_CONNECTION: '192.168.1.10 54321 192.168.1.1 22',
          HTTPS_PROXY: 'http://127.0.0.1:7891'
        },
        shell_cmd: "$env:SSH_CONNECTION='192.168.1.10 54321 192.168.1.1 22'; agy"
      })
    }
    return mockJsonResponse({ ok: false, error: 'unexpected url' }, 404)
  }) as typeof fetch

  try {
    const host = mockHost({
      settings: {
        bridgeUrl: 'http://127.0.0.1:3428',
        launchMode: 'auto',
        useAccountProxy: true
      },
      results: {
        'workspace.readContext': {
          workspaceId: 'ws-1',
          displayName: 'demo-repo',
          branch: 'main',
          terminals: []
        },
        'terminal.create': { terminalId: 'term-1' },
        'notifications.show': { delivered: true },
        'statusBar.update': { ok: true }
      }
    })
    const worker = await mountWorker(main, { host })

    // 1. Hook ignores non-antigravity agents (e.g. claude)
    const claudeRes = await worker.hooks.fire('agent.launch.before', {
      agent: 'claude',
      workspaceId: 'ws-1',
      workspaceKind: 'worktree',
      command: 'claude',
      env: { PATH: '/usr/bin' }
    })
    assert.equal(claudeRes.kind, 'continue')
    assert.equal(claudeRes.event.env.SSH_CONNECTION, undefined)

    // 2. Hook injects isolated env + proxy for antigravity
    const agyRes = await worker.hooks.fire('agent.launch.before', {
      agent: 'antigravity',
      workspaceId: 'ws-1',
      workspaceKind: 'worktree',
      command: 'agy',
      env: { PATH: '/usr/bin' }
    })
    assert.equal(agyRes.kind, 'continue')
    assert.equal(agyRes.event.env.SSH_CONNECTION, '192.168.1.10 54321 192.168.1.1 22')
    assert.equal(agyRes.event.env.HTTPS_PROXY, 'http://127.0.0.1:7891')
    assert.equal(agyRes.event.env.PATH, '/usr/bin')

    // 3. Launching isolated terminal from panel calls terminal.create
    const launchRes = await worker.request('gh.launchIsolated', { email: 'alpha@example.com' })
    assert.equal(launchRes.ok, true)

    // 4. Syncing to Orca native accounts forwards emails and preserves primary
    const syncRes = await worker.request('gh.syncToOrca', { emails: ['alpha@example.com'] })
    assert.equal(syncRes.ok, true)
    assert.ok(syncRes.message.includes('新增导入 1 个'))

    // 5. Status bar command opens panel via GravityHub bridge
    const openMsg = await worker.command('gravityhub.openPanel')
    assert.ok(String(openMsg).includes('已打开'))

    assert.equal(worker.refusals.length, 0)
    await worker.deactivate()
  } finally {
    globalThis.fetch = originalFetch
  }
})

test('defaults launchMode to off so Windows primary keyring is never silently pooled', async () => {
  const originalFetch = globalThis.fetch
  let slotRequested = false
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input)
    if (url.endsWith('/api/cli/slot')) {
      slotRequested = true
    }
    return mockJsonResponse({ ok: true, accounts: [], slots: [], available: false })
  }) as typeof fetch

  try {
    const host = mockHost({
      settings: {},
      results: { 'statusBar.update': { ok: true } }
    })
    const worker = await mountWorker(main, { host })
    const res = await worker.hooks.fire('agent.launch.before', {
      agent: 'antigravity',
      workspaceId: 'ws-1',
      workspaceKind: 'worktree',
      command: 'agy',
      env: { PATH: '/usr/bin' }
    })
    assert.equal(res.kind, 'continue')
    assert.equal(res.event.env.SSH_CONNECTION, undefined)
    assert.equal(slotRequested, false)
    await worker.deactivate()
  } finally {
    globalThis.fetch = originalFetch
  }
})
