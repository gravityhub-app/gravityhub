import { Crown, Sparkles, Zap } from 'lucide-react';

interface TierBadgeProps {
  tier?: string | null;
}

export function extractTierMultiplier(tier?: string | null): number | null {
  if (!tier) return null;
  const m = tier.trim().match(/(?:^|[^a-zA-Z])(\d+)[xX](?:$|[^a-zA-Z0-9])/);
  if (!m) return null;
  const val = Number(m[1]);
  return Number.isFinite(val) && val > 0 ? val : null;
}

export function isFreeTier(tier?: string | null): boolean {
  if (!tier) return true;
  const up = tier.trim().toUpperCase();
  return (
    !up ||
    up === 'FREE' ||
    up === 'FREE-TIER' ||
    up === 'FREE_TIER' ||
    up === 'NONE' ||
    up === 'UNKNOWN'
  );
}

export function isHighCapacityTier(tier?: string | null): boolean {
  if (!tier || isFreeTier(tier)) return false;
  const mult = extractTierMultiplier(tier);
  if (mult !== null && mult >= 5) return true;
  const up = tier.trim().toUpperCase();
  return (
    up.includes('ULTRA') ||
    up.includes('MAX') ||
    up.includes('ENTERPRISE') ||
    up.includes('TEAM') ||
    up.includes('BUSINESS')
  );
}

export function planTierScore(tier?: string | null): number {
  if (isFreeTier(tier)) return 0;
  const mult = extractTierMultiplier(tier);
  if (mult !== null) {
    const clamped = Math.min(mult, 200);
    return mult >= 5 ? 310 + clamped * 9.5 : 200 + clamped * 25;
  }
  if (isHighCapacityTier(tier)) return 380;
  return 200;
}

export function formatTierLabel(tier?: string | null): string {
  if (isFreeTier(tier)) return 'Free';
  const raw = (tier || '').trim();
  const parts = raw
    .split(/[_\-\s]+/)
    .filter((s) => s.length > 0 && s.toLowerCase() !== 'tier')
    .map((tok) => {
      const low = tok.toLowerCase();
      if (/^\d+x$/.test(low)) return low;
      return low.charAt(0).toUpperCase() + low.slice(1);
    });
  return parts.length > 0 ? parts.join(' ') : 'Pro';
}

export function normalizeTier(tier?: string | null): 'ULTRA_20X' | 'ULTRA_5X' | 'PRO' | 'FREE' | null {
  if (!tier) return null;
  const t = tier.trim().toUpperCase();
  if (!t) return null;
  if (isFreeTier(t)) return 'FREE';
  const mult = extractTierMultiplier(t);
  if (mult !== null && mult >= 10) return 'ULTRA_20X';
  if (isHighCapacityTier(t)) {
    if (mult !== null && mult < 10) return 'ULTRA_5X';
    if (t.includes('LITE')) return 'ULTRA_5X';
    return 'ULTRA_20X';
  }
  return 'PRO';
}

export function TierBadge({ tier }: TierBadgeProps) {
  if (!tier || !tier.trim()) return null;
  const kind = normalizeTier(tier);
  if (!kind) return null;
  const label = formatTierLabel(tier);

  if (kind === 'ULTRA_20X') {
    return (
      <span className="tier-badge tier-badge-ultra-20x" title={`${label} 高额套餐档位`}>
        <Crown size={11} />
        <span>{label}</span>
      </span>
    );
  }
  if (kind === 'ULTRA_5X') {
    return (
      <span className="tier-badge tier-badge-ultra-5x" title={`${label} 进阶套餐档位`}>
        <Sparkles size={11} />
        <span>{label}</span>
      </span>
    );
  }
  if (kind === 'PRO') {
    return (
      <span className="tier-badge tier-badge-pro" title={`${label} 付费套餐档位`}>
        <Zap size={10} />
        <span>{label}</span>
      </span>
    );
  }
  return (
    <span className="tier-badge tier-badge-free" title="Free 基础档位">
      <span>{label}</span>
    </span>
  );
}
