import { Layers } from 'lucide-react';
import type { AccountView, QuotaSnapshot } from '../types';

export interface ModelCoverageBaseline {
  maxCount: number;
  minCount: number;
  hasSpread: boolean;
  referenceFamilies: string[];
}

export interface ModelCoverageItemLike {
  disabled?: boolean;
  tos_status?: string;
  model_count?: number;
  recommended_count?: number;
  model_families?: string[];
}

export function computeModelCoverageBaselineFromItems(
  items: ModelCoverageItemLike[],
): ModelCoverageBaseline {
  let maxCount = 0;
  let minCount = Number.POSITIVE_INFINITY;
  let referenceFamilies: string[] = [];

  for (const item of items) {
    if (
      item.disabled ||
      item.tos_status === 'tos_violation' ||
      item.tos_status === 'suspended' ||
      item.tos_status === 'validation_required' ||
      item.tos_status === 'unsupported_location' ||
      item.tos_status === 'auth_expired' ||
      item.tos_status === 'scope_outdated'
    ) {
      continue;
    }
    const c = item.model_count ?? 0;
    if (c > 0) {
      if (c > maxCount) {
        maxCount = c;
        referenceFamilies = item.model_families ?? [];
      } else if (c === maxCount && (item.model_families?.length ?? 0) > referenceFamilies.length) {
        referenceFamilies = item.model_families ?? [];
      }
      if (c < minCount) minCount = c;
    }
  }
  if (!Number.isFinite(minCount)) minCount = 0;
  return {
    maxCount,
    minCount,
    hasSpread: maxCount > 0 && minCount > 0 && maxCount - minCount >= 3,
    referenceFamilies,
  };
}

export function computeModelCoverageBaseline(accounts: AccountView[]): ModelCoverageBaseline {
  return computeModelCoverageBaselineFromItems(
    accounts.map((a) => ({
      disabled: a.disabled,
      tos_status: a.tos_status,
      model_count: a.quota?.model_count,
      recommended_count: a.quota?.recommended_count,
      model_families: a.quota?.model_families,
    })),
  );
}

interface ModelCoverageBadgeProps {
  quota?: QuotaSnapshot | null;
  modelCount?: number;
  recommendedCount?: number;
  modelFamilies?: string[];
  baseline: ModelCoverageBaseline;
  compact?: boolean;
}

export function ModelCoverageBadge({
  quota,
  modelCount,
  recommendedCount,
  modelFamilies,
  baseline,
  compact = false,
}: ModelCoverageBadgeProps) {
  const count = modelCount ?? quota?.model_count ?? 0;
  if (count <= 0) return null;

  const rec = recommendedCount ?? quota?.recommended_count ?? 0;
  const families = modelFamilies ?? quota?.model_families ?? [];
  const isFull = baseline.maxCount > 0 && count >= baseline.maxCount - 2;
  const isPartial = baseline.hasSpread && !isFull;

  const cls =
    isFull && baseline.hasSpread
      ? 'model-badge model-badge-full'
      : isPartial
        ? 'model-badge model-badge-partial'
        : 'model-badge model-badge-neutral';

  const label = compact
    ? isFull && baseline.hasSpread
      ? `全模型 ${count}`
      : isPartial
        ? `部分 ${count}`
        : `${count} 模型`
    : isFull && baseline.hasSpread
      ? `全模型 · ${count}`
      : isPartial
        ? `部分模型 · ${count}`
        : `${count} 个模型`;

  // Dynamically compute missing model families by diffing against the pool's highest-coverage account (zero hardcoding)
  let missingNote = '';
  if (isPartial && baseline.referenceFamilies.length > 0 && families.length > 0) {
    const owned = new Set(families.map((f) => f.toLowerCase()));
    const missing = baseline.referenceFamilies.filter((f) => !owned.has(f.toLowerCase()));
    if (missing.length > 0) {
      missingNote = `\n对比全模型账号缺少: ${missing.slice(0, 8).join('、')}${missing.length > 8 ? ' 等' : ''}`;
    }
  }

  const diffNote =
    isPartial && baseline.maxCount > count
      ? `（比当前全模型账号少 ${baseline.maxCount - count} 个，切号与网关调度已自动降权）`
      : isFull && baseline.hasSpread
        ? '（实时覆盖当前全量模型，切号与网关调度优先）'
        : '';

  const famPreview =
    families.length > 0
      ? `\n实时可用系列 (${families.length}): ${families.slice(0, 12).join('、')}${families.length > 12 ? ' 等' : ''}`
      : '';

  const tooltip = `Google 实时可用模型 ${count} 个${rec > 0 ? `（主力推荐 ${rec} 个）` : ''}${diffNote}${missingNote}${famPreview}`;

  return (
    <span className={`${cls}${compact ? ' compact' : ''}`} title={tooltip}>
      <Layers size={compact ? 10 : 11} />
      <span>{label}</span>
    </span>
  );
}
