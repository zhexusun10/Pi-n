// A rejected import stays in the browser's module map. Use the same build's
// Vite preload (never a URL from an exception) and change only its fragment.
export function retryModuleUrl(name: string, attempt: number): string | undefined {
  if (!attempt || typeof document === "undefined") return;
  const prefix = new URL(/* @vite-ignore */ ".", import.meta.url).href + name + "-";
  const links = document.querySelectorAll<HTMLLinkElement>('link[rel="modulepreload"], link[rel="preload"][as="script"]');
  for (const link of links) {
    if (link.href.startsWith(prefix) && /^[\w-]+\.js$/.test(link.href.slice(prefix.length))) {
      return `${link.href}#retry-${attempt}`;
    }
  }
}
