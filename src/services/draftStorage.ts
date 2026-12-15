// Only plain text belongs on disk, never file handles, preview URLs or live sessions.
type DraftTexts = Record<string, string>;

export function decodeDraftTexts(raw: string | null): DraftTexts {
  try {
    const value: unknown = JSON.parse(raw ?? "null");
    if (value && typeof value === "object" && !Array.isArray(value)) {
      return Object.fromEntries(Object.entries(value).filter((entry): entry is [string, string] =>
        typeof entry[1] === "string"));
    }
  } catch { }
  return {};
}

export function loadDraftTexts(key: string, storage?: Storage): DraftTexts {
  try { return decodeDraftTexts((storage ?? localStorage).getItem(key)); } catch { return {}; }
}

export function updateDraftTexts(key: string, edit: (drafts: DraftTexts) => void | false, storage?: Storage): void {
  try {
    const store = storage ?? localStorage;
    // A failed read is not an empty map: don't erase other composers on a transient error.
    const drafts = decodeDraftTexts(store.getItem(key));
    if (edit(drafts) === false) return;
    if (Object.keys(drafts).length) store.setItem(key, JSON.stringify(drafts));
    else store.removeItem(key);
  } catch { /* Keep the in-memory draft usable when storage is blocked or full. */ }
}
