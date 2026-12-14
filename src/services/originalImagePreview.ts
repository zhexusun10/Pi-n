import type { GraphEvent, ImageAttachment } from "../types";
import { BoundedLruCache } from "../lib/BoundedLruCache";

const MAX_FINGERPRINT_ENTRIES = 512;
const fingerprintToOriginalPath = new Map<string, { path: string; runId?: string }>();
const pathOwner = (path: string) => path.match(/\/attachment-inputs\/([^/]+)\/[^/]+\/[^/]+$/)?.[1];
// Only cache bytes. A mounted preview owns its object URL independently of eviction.
interface Original { blob: Blob; runId?: string; draft?: WeakRef<object> }
const originals = new BoundedLruCache<string, Original>(entry => entry.blob.size, 24, 96 * 1024 * 1024);
// An unpersisted source can be as large as the 100 MiB composer input limit.
const sessionOriginals = new BoundedLruCache<string, Original>(entry => entry.blob.size, 8, 100 * 1024 * 1024);
const sessionKey = (fingerprint: string, runId?: string) => JSON.stringify([runId || null, fingerprint]);
const inFlightLoads = new Map<string, { runId?: string; promise: Promise<Blob | null> }>();
const registeredBlobUrls = new Map<string, Blob>();

export function registerImageBlobUrl(url: string, blob: Blob): string {
  registeredBlobUrls.set(url, blob);
  return url;
}

export function unregisterImageBlobUrl(url: string | null | undefined): void {
  if (!url) return;
  registeredBlobUrls.delete(url);
}

export function getRegisteredImageBlob(url: string | null | undefined): Blob | null {
  if (!url) return null;
  return registeredBlobUrls.get(url) ?? null;
}

export interface OriginalPreviewTarget {
  originalPath?: string;
  runId?: string;
  sessionOriginalKey?: string;
}

export function imageAttachmentFingerprint(
  image: Pick<ImageAttachment, "mimeType" | "data">,
): string {
  const data = image.data || "";
  const len = data.length;
  const head = data.slice(0, 64);
  const midStart = Math.max(0, Math.floor((len - 64) / 2));
  const mid = len > 128 ? data.slice(midStart, midStart + 64) : "";
  const tail = len > 64 ? data.slice(-64) : "";
  return `${image.mimeType || "image/png"}:${len}:${head}:${mid}:${tail}`;
}

export function indexOriginalImagePath(
  image: Pick<ImageAttachment, "mimeType" | "data" | "originalPath"> | null | undefined, runId?: string,
): void {
  if (!image?.data) return;
  if (!image.originalPath) {
    if (!runId || !sessionOriginals.size) return;
    // Only the submitted attachment can transfer an unpersisted draft. A
    // replayed message may have identical thumbnail bytes, but is not it.
    const fingerprint = imageAttachmentFingerprint(image);
    const draft = sessionKey(fingerprint);
    const entry = sessionOriginals.get(draft);
    if (entry?.draft?.deref() === image) {
      sessionOriginals.delete(draft);
      sessionOriginals.set(sessionKey(fingerprint, runId), { blob: entry.blob, runId });
    }
    return;
  }
  const path = image.originalPath;
  const owner = runId || pathOwner(path);
  const fingerprint = imageAttachmentFingerprint(image);
  const key = sessionKey(fingerprint, owner);
  const draft = sessionKey(fingerprint);
  if (owner && fingerprintToOriginalPath.get(draft)?.path === path) {
    fingerprintToOriginalPath.delete(draft);
    const anonymous = JSON.stringify([null, path]);
    originals.delete(anonymous);
    inFlightLoads.delete(anonymous);
  }
  fingerprintToOriginalPath.delete(key);
  fingerprintToOriginalPath.set(key, { path, runId: owner });
  if (fingerprintToOriginalPath.size > MAX_FINGERPRINT_ENTRIES) {
    const oldest = fingerprintToOriginalPath.keys().next().value;
    if (oldest !== undefined) fingerprintToOriginalPath.delete(oldest);
  }
}

export function indexOriginalImagePathsFromEvents(
  events: readonly GraphEvent[] | undefined, runId?: string,
): void {
  if (!events?.length) return;
  for (const event of events) {
    if (!event.images?.length) continue;
    for (const image of event.images) indexOriginalImagePath(image, runId);
  }
}

export function resolveOriginalImagePath(
  image: Pick<ImageAttachment, "mimeType" | "data" | "originalPath">,
  runId?: string,
): string | undefined {
  if (image.originalPath) {
    indexOriginalImagePath(image, runId);
    return image.originalPath;
  }
  if (!image.data) return undefined;
  return fingerprintToOriginalPath.get(sessionKey(imageAttachmentFingerprint(image), runId))?.path;
}

export function rememberSessionOriginalImage(
  image: Pick<ImageAttachment, "mimeType" | "data">,
  blob: Blob,
  runId?: string,
): string {
  const key = imageAttachmentFingerprint(image);
  sessionOriginals.set(sessionKey(key, runId), { blob, runId, draft: runId ? undefined : new WeakRef(image) });
  return key;
}

export async function readOriginalImage(
  { originalPath, runId, sessionOriginalKey }: OriginalPreviewTarget,
  read: (path: string, runId?: string) => Promise<Blob>,
): Promise<Blob | null> {
  // A compressed preview fingerprint is not an identity for the original.
  // Never substitute a session fallback for an explicitly managed file.
  if (!originalPath) {
    return sessionOriginalKey ? sessionOriginals.get(sessionKey(sessionOriginalKey, runId))?.blob ?? null : null;
  }
  const key = JSON.stringify([runId, originalPath]);
  const cached = originals.get(key);
  if (cached) return cached.blob;
  const pending = inFlightLoads.get(key);
  if (pending) return pending.promise;

  let owner = runId || pathOwner(originalPath);
  if (!owner) {
    // An unscoped request may reference a pre-Run upload already adopted by a Run.
    for (const entry of fingerprintToOriginalPath.values()) {
      if (entry.path === originalPath && entry.runId) { owner = entry.runId; break; }
    }
  }
  const promise: Promise<Blob | null> = read(originalPath, runId).then(blob => {
    // Deletion or a newer read can retire this request before it finishes.
    if (inFlightLoads.get(key)?.promise !== promise) return null;
    originals.set(key, { blob, runId: owner });
    return blob;
  }).catch(() => null).finally(() => {
    if (inFlightLoads.get(key)?.promise === promise) inFlightLoads.delete(key);
  });
  inFlightLoads.set(key, { runId: owner, promise });
  return promise;
}

export function invalidateOriginalImages(runId?: string): void {
  for (const cache of [originals, sessionOriginals, inFlightLoads, fingerprintToOriginalPath]) {
    for (const [key, entry] of cache) {
      if (!runId || entry.runId === runId) cache.delete(key);
    }
  }
}
