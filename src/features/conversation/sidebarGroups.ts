import type { PinDotColor } from '../../types';

interface GroupOptions {
  runs: readonly string[];
  archivedRunIds?: ReadonlySet<string>;
  showArchivedRuns: boolean;
  hookRuns?: ReadonlySet<string>;
  pinnedRuns: Readonly<Record<string, PinDotColor>>;
  runCardKeys: Readonly<Record<string, string>>;
  runUpdatedAt: Readonly<Record<string, number>>;
  today: number;
}

/** Preserve the saved drag order within each group. Calendar days, not 24-hour
 * durations, keep local midnight stable across daylight saving transitions. */
export function groupSidebarRuns({ runs, archivedRunIds, showArchivedRuns, hookRuns,
  pinnedRuns, runCardKeys, runUpdatedAt, today }: GroupOptions) {
  const yesterday = new Date(today);
  yesterday.setDate(yesterday.getDate() - 1);
  const buckets: Record<string, string[]> = { '置顶': [], Ambient: [], '今天': [], '昨天': [], '更早': [] };
  for (const id of runs) {
    if (Boolean(archivedRunIds?.has(id)) !== showArchivedRuns) continue;
    const key = runCardKeys[id] ?? id;
    const updated = runUpdatedAt[id] ?? (key.startsWith('pending-') ? Number(key.slice(8)) : 0);
    const label = !showArchivedRuns && pinnedRuns[id] ? '置顶'
      : !showArchivedRuns && hookRuns?.has(id) ? 'Ambient'
      : updated >= today ? '今天' : updated >= yesterday.getTime() ? '昨天' : '更早';
    buckets[label].push(id);
  }
  let start = 0;
  return Object.entries(buckets).filter(([, ids]) => ids.length).map(([label, ids]) => {
    const group = { label, ids, start };
    start += ids.length;
    return group;
  });
}
