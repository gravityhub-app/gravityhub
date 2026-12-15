// Shared panel <-> worker protocol for GravityHub Orca Switcher.
export {}

export type LaunchMode = 'auto' | 'pinned' | 'off'

export interface GravityHubAccount {
  email: string
  label: string | null
  plan_tier: string | null
  tos_status: string
  tos_reason: string | null
  disabled: boolean
  quota_5h: number | null
  quota_7d: number | null
  model_count: number
  proxy: string | null
  active_slot: string | null
  active_label: string | null
  is_active: boolean
  sort_score: number
}

export interface CliSlotItem {
  slot_id: string
  email: string | null
  slot_home: string
  updated_at: number | null
}

export interface LaunchPolicy {
  mode: LaunchMode
  pinnedEmail: string | null
  useAccountProxy: boolean
  bridgeUrl: string
}

export interface WorkspaceSummary {
  workspaceId: string | null
  displayName: string
  branch: string
}

export interface OrcaNativeAccountItem {
  id: string
  email: string | null
  subject: string | null
  active: boolean
}

export interface OrcaNativeSummary {
  available: boolean
  error: string | null
  activeEmail: string | null
  accounts: OrcaNativeAccountItem[]
}

export interface DashboardData {
  connected: boolean
  error: string | null
  activePrimaryEmail: string | null
  accounts: GravityHubAccount[]
  cliSlots: CliSlotItem[]
  orcaNative: OrcaNativeSummary
  policy: LaunchPolicy
  workspace: WorkspaceSummary | null
  lastMessage: string | null
}

export interface ActionResult {
  ok: boolean
  message: string
  dashboard: DashboardData
}

declare module 'orca' {
  interface PluginRequests {
    'gh.dashboard': { output: DashboardData }
    'gh.refreshQuotas': { output: ActionResult }
    'gh.setPolicy': {
      input: {
        mode?: LaunchMode
        pinnedEmail?: string | null
        useAccountProxy?: boolean
      }
      output: DashboardData
    }
    'gh.launchIsolated': {
      input: {
        email: string
        slotId?: string
      }
      output: ActionResult
    }
    'gh.rebindSlot': {
      input: {
        slotId: string
        email: string
      }
      output: ActionResult
    }
    'gh.switchNativePrimary': {
      input: { email: string }
      output: ActionResult
    }
    'gh.syncToOrca': {
      input: { emails?: string[] }
      output: ActionResult
    }
  }

  interface PluginPanelEvents {
    'gh.updated': DashboardData
  }
}
