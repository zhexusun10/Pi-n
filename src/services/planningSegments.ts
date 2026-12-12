import type { TranscriptItem } from '../types';
import type { ParseTranscriptChunkState } from './transcriptParser';

const markerPrefix = '{"type":"pi_n_planning_source"';
export interface PlanningSegment { source: string; startOffset: number; text: string }

/** Row ids derive from the revision id and absolute file byte offsets. */
export interface SegmentParseState extends ParseTranscriptChunkState {
  startOffset: number;
  text: string;
  parsedChars: number;
  items: TranscriptItem[];
  pendingTools: Map<string, TranscriptItem>;
}

export function freshSegmentState(segment: PlanningSegment): SegmentParseState {
  return {
    ...segment, byteOffset: segment.startOffset, leadingFragment: segment.startOffset > 0,
    inTagThinking: false, inFinalResponse: false, finalResponseSuppressed: false,
    seenFirstUser: false, pendingUserStart: false, assistantStartIndex: 0,
    userMessageStarts: new Set(), compacting: false, noticeTracker: {},
    parsedChars: 0, items: [], pendingTools: new Map(),
  };
}

/** Search only for newline-prefixed markers. Ordinary lines and embedded
 * marker text remain byte-for-byte intact, including the final line break. */
export function splitPlanningSegments(output: string): PlanningSegment[] | null {
  if (!output.startsWith(markerPrefix)) return null;
  const segments: PlanningSegment[] = [];
  let cursor = 0;
  while (cursor < output.length) {
    const end = output.indexOf('\n', cursor);
    const content = end < 0 ? output.length : end + 1;
    let source = 'planner';
    let startOffset = 0;
    try {
      const marker = JSON.parse(output.slice(cursor, end < 0 ? output.length : end));
      if (marker?.type === 'pi_n_planning_source') {
        if (typeof marker.planningId === 'string' && marker.planningId) source = marker.planningId;
        if (typeof marker.startOffset === 'number') startOffset = marker.startOffset;
      }
    } catch { /* Retain a partial marker as a default segment until the next read. */ }
    const next = end < 0 ? -1 : output.indexOf(`\n${markerPrefix}`, end);
    cursor = next < 0 ? output.length : next + 1;
    segments.push({ source, startOffset, text: output.slice(content, cursor) });
  }
  return segments;
}
