import { BoundedLruCache } from "../lib/BoundedLruCache";

// Share dimensions, not pixels or object URLs, between an inline chart and
// the deck it can join later. The key includes both run and execution scope.
type ImageSize = { width: number; height: number };
const sizes = new BoundedLruCache<string, ImageSize>(() => 16, 256);

export function markdownImageSize(img: HTMLImageElement, key?: string): ImageSize | undefined {
  if (img.naturalWidth && img.naturalHeight) {
    const size = { width: img.naturalWidth, height: img.naturalHeight };
    if (key) sizes.set(key, size);
    return size;
  }
  const cached = key && sizes.get(key);
  if (cached) return cached;
  const width = Number(img.getAttribute("width"));
  const height = Number(img.getAttribute("height"));
  if (width > 0 && width <= 65535 && height > 0 && height <= 65535) return { width, height };
}
