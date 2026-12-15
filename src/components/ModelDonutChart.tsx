import { useMemo, useState } from 'react';
import { PieChart } from 'lucide-react';

export interface DonutSlice {
  label: string;
  value: number;
  displayValue: string;
  subText?: string;
}

interface ModelDonutChartProps {
  slices: DonutSlice[];
  centerLabel: string;
  centerValue: string;
}

const PALETTE = [
  '#2563eb',
  '#4f46e5',
  '#0891b2',
  '#059669',
  '#d97706',
  '#db2777',
  '#94a3b8',
];

const SVG_SIZE = 184;
const STROKE_WIDTH = 26;
const HOVER_STROKE_WIDTH = 30;
const CENTER = SVG_SIZE / 2;
const RADIUS = (SVG_SIZE - HOVER_STROKE_WIDTH) / 2 - 2;
const CIRCUMFERENCE = 2 * Math.PI * RADIUS;

function formatMergedDisplayValue(restSlices: DonutSlice[], sumValue: number): string {
  const sample = restSlices.find((s) => s.displayValue.trim().length > 0)?.displayValue.trim() ?? '';
  if (sample.startsWith('$')) {
    return `$${sumValue.toFixed(2)}`;
  }
  if (sample.startsWith('¥')) {
    return `¥${sumValue.toFixed(2)}`;
  }
  if (/[KMB]$/i.test(sample)) {
    if (sumValue >= 1_000_000_000) return `${(sumValue / 1_000_000_000).toFixed(2)}B`;
    if (sumValue >= 1_000_000) return `${(sumValue / 1_000_000).toFixed(2)}M`;
    if (sumValue >= 1_000) return `${(sumValue / 1_000).toFixed(1)}K`;
    return String(Math.round(sumValue));
  }
  if (Number.isInteger(sumValue)) {
    return sumValue.toLocaleString();
  }
  return sumValue.toFixed(2);
}

interface ComputedSlice extends DonutSlice {
  color: string;
  pct: number;
  dashLength: number;
  dashOffset: number;
}

export function ModelDonutChart({
  slices,
  centerLabel,
  centerValue,
}: ModelDonutChartProps) {
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);

  const { items, total } = useMemo(() => {
    const valid = slices.filter((s) => Number.isFinite(s.value) && s.value > 0);
    if (valid.length === 0) {
      return { items: [] as ComputedSlice[], total: 0 };
    }

    const head = valid.slice(0, 6);
    const tail = valid.slice(6);
    const grouped: DonutSlice[] = [...head];

    if (tail.length > 0) {
      const otherValue = tail.reduce((acc, s) => acc + s.value, 0);
      grouped.push({
        label: '其他模型',
        value: otherValue,
        displayValue: formatMergedDisplayValue(tail, otherValue),
        subText: `含 ${tail.length} 个其余模型`,
      });
    }

    const sum = grouped.reduce((acc, s) => acc + s.value, 0);
    if (sum <= 0) {
      return { items: [] as ComputedSlice[], total: 0 };
    }

    const gapPx = grouped.length > 1 ? 1.8 : 0;
    let accumulatedLength = 0;

    const computed: ComputedSlice[] = grouped.map((slice, idx) => {
      const ratio = slice.value / sum;
      const arcLength = ratio * CIRCUMFERENCE;
      const visibleLength = Math.max(0, arcLength - gapPx);
      const dashOffset = -accumulatedLength;
      accumulatedLength += arcLength;

      return {
        ...slice,
        color: PALETTE[idx] ?? PALETTE[PALETTE.length - 1],
        pct: ratio * 100,
        dashLength: visibleLength,
        dashOffset,
      };
    });

    return { items: computed, total: sum };
  }, [slices]);

  const activeSlice = hoveredIdx !== null ? items[hoveredIdx] ?? null : null;

  return (
    <div
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 20,
        flexWrap: 'wrap',
      }}
    >
      {/* Donut Ring */}
      <div
        style={{
          position: 'relative',
          width: SVG_SIZE,
          height: SVG_SIZE,
          flexShrink: 0,
        }}
        onMouseLeave={() => setHoveredIdx(null)}
      >
        <svg
          width={SVG_SIZE}
          height={SVG_SIZE}
          viewBox={`0 0 ${SVG_SIZE} ${SVG_SIZE}`}
          role="img"
          aria-label={centerLabel}
          style={{ display: 'block', overflow: 'visible' }}
        >
          {/* Base Track */}
          <circle
            cx={CENTER}
            cy={CENTER}
            r={RADIUS}
            fill="none"
            stroke="var(--bg-surface-elevated)"
            strokeWidth={STROKE_WIDTH}
          />

          {/* Slices */}
          {items.map((item, idx) => {
            const isHovered = hoveredIdx === idx;
            const isDimmed = hoveredIdx !== null && !isHovered;

            return (
              <circle
                key={`${item.label}-${idx}`}
                cx={CENTER}
                cy={CENTER}
                r={RADIUS}
                fill="none"
                stroke={item.color}
                strokeWidth={isHovered ? HOVER_STROKE_WIDTH : STROKE_WIDTH}
                strokeDasharray={`${item.dashLength} ${CIRCUMFERENCE}`}
                strokeDashoffset={item.dashOffset}
                strokeLinecap="butt"
                transform={`rotate(-90 ${CENTER} ${CENTER})`}
                style={{
                  cursor: 'pointer',
                  opacity: isDimmed ? 0.38 : 1,
                  transition: 'stroke-width 0.16s ease, opacity 0.16s ease',
                }}
                onMouseEnter={() => setHoveredIdx(idx)}
              />
            );
          })}
        </svg>

        {/* Center Readout */}
        <div
          style={{
            position: 'absolute',
            inset: 28,
            display: 'flex',
            flexDirection: 'column',
            alignItems: 'center',
            justifyContent: 'center',
            textAlign: 'center',
            pointerEvents: 'none',
            padding: 6,
          }}
        >
          <span
            style={{
              fontSize: 11,
              fontWeight: 500,
              color: 'var(--text-muted)',
              maxWidth: '100%',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {activeSlice ? activeSlice.label : centerLabel}
          </span>
          <span
            style={{
              fontSize: 18,
              fontWeight: 700,
              color: 'var(--text-primary)',
              lineHeight: 1.25,
              marginTop: 2,
              fontVariantNumeric: 'tabular-nums',
              maxWidth: '100%',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {activeSlice ? activeSlice.displayValue : centerValue}
          </span>
          {activeSlice && (
            <span
              style={{
                fontSize: 10.5,
                fontWeight: 600,
                color: activeSlice.color,
                marginTop: 2,
                fontVariantNumeric: 'tabular-nums',
              }}
            >
              {activeSlice.pct.toFixed(1)}%
            </span>
          )}
        </div>
      </div>

      {/* Legend */}
      <div
        style={{
          flex: 1,
          minWidth: 210,
          display: 'flex',
          flexDirection: 'column',
          gap: 5,
        }}
      >
        {total === 0 ? (
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              gap: 8,
              padding: '18px 12px',
              color: 'var(--text-muted)',
              fontSize: 12.5,
            }}
          >
            <PieChart size={15} />
            <span>暂无模型分布数据</span>
          </div>
        ) : (
          items.map((item, idx) => {
            const isHovered = hoveredIdx === idx;
            const isDimmed = hoveredIdx !== null && !isHovered;

            return (
              <div
                key={`${item.label}-${idx}`}
                onMouseEnter={() => setHoveredIdx(idx)}
                onMouseLeave={() => setHoveredIdx(null)}
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 10,
                  padding: '6px 9px',
                  borderRadius: 8,
                  border: `1px solid ${isHovered ? 'var(--accent-border)' : 'transparent'}`,
                  background: isHovered ? 'var(--bg-hover)' : 'transparent',
                  opacity: isDimmed ? 0.58 : 1,
                  cursor: 'pointer',
                  transition: 'all 0.14s ease',
                }}
              >
                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    gap: 8,
                    minWidth: 0,
                    flex: 1,
                  }}
                >
                  <span
                    style={{
                      width: 9,
                      height: 9,
                      borderRadius: 3,
                      background: item.color,
                      flexShrink: 0,
                      boxShadow: isHovered ? `0 0 0 3px ${item.color}28` : 'none',
                      transition: 'box-shadow 0.14s ease',
                    }}
                  />
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div
                      style={{
                        fontSize: 12.5,
                        fontWeight: isHovered ? 600 : 500,
                        color: 'var(--text-primary)',
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                      }}
                      title={item.label}
                    >
                      {item.label}
                    </div>
                    {item.subText && (
                      <div
                        style={{
                          fontSize: 11,
                          color: 'var(--text-muted)',
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                          whiteSpace: 'nowrap',
                        }}
                      >
                        {item.subText}
                      </div>
                    )}
                  </div>
                </div>

                <div
                  style={{
                    display: 'flex',
                    alignItems: 'baseline',
                    gap: 8,
                    flexShrink: 0,
                    fontVariantNumeric: 'tabular-nums',
                  }}
                >
                  <span
                    style={{
                      fontSize: 11.5,
                      color: 'var(--text-muted)',
                      minWidth: 40,
                      textAlign: 'right',
                    }}
                  >
                    {item.pct.toFixed(1)}%
                  </span>
                  <span
                    style={{
                      fontSize: 12.5,
                      fontWeight: 600,
                      color: 'var(--text-primary)',
                      minWidth: 54,
                      textAlign: 'right',
                    }}
                  >
                    {item.displayValue}
                  </span>
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
