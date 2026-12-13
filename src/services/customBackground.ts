import type { CustomCodeLanguage, CustomLandingBackground } from "./displayPreferences";

export const MAX_CUSTOM_CODE_BYTES = 512 * 1024;
export const MAX_CUSTOM_IMAGE_RAW_BYTES = 20 * 1024 * 1024;
export const MAX_CUSTOM_IMAGE_DATA_URL_CHARS = 2_500_000;
const SOFT_CUSTOM_IMAGE_DATA_URL_CHARS = 1_800_000;
const MAX_CUSTOM_IMAGE_DIMENSION = 2560;

export type CustomBackgroundErrorCode = "unsupported" | "empty" | "too-large" | "read-failed";

export class CustomBackgroundError extends Error {
  readonly code: CustomBackgroundErrorCode;

  constructor(code: CustomBackgroundErrorCode, message?: string) {
    super(message ?? code);
    this.name = "CustomBackgroundError";
    this.code = code;
  }
}

const RASTER_IMAGE_EXTENSIONS: Readonly<Record<string, string>> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  webp: "image/webp",
  gif: "image/gif",
  avif: "image/avif",
  bmp: "image/bmp",
};

const CODE_EXTENSIONS: Readonly<Record<string, CustomCodeLanguage>> = {
  html: "html",
  htm: "html",
  css: "css",
  js: "js",
  mjs: "js",
  glsl: "glsl",
  frag: "glsl",
  fs: "glsl",
};

export type CustomBackgroundFileKind =
  | { kind: "image"; mimeType: string; compressible: boolean }
  | { kind: "code"; language: CustomCodeLanguage };

export function classifyCustomBackgroundFile(
  name: string,
  mimeType: string,
  options?: { preferSvgAsCode?: boolean },
): CustomBackgroundFileKind | null {
  const ext = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "";
  const normalizedMime = mimeType.trim().toLowerCase().split(";")[0] ?? "";

  if (Object.hasOwn(CODE_EXTENSIONS, ext)) {
    return { kind: "code", language: CODE_EXTENSIONS[ext] };
  }
  if (normalizedMime === "text/html") return { kind: "code", language: "html" };
  if (normalizedMime === "text/css") return { kind: "code", language: "css" };
  if (normalizedMime === "text/javascript" || normalizedMime === "application/javascript") {
    return { kind: "code", language: "js" };
  }
  if (ext === "svg" || normalizedMime === "image/svg+xml") {
    if (options?.preferSvgAsCode) {
      return { kind: "code", language: "svg" };
    }
    return { kind: "image", mimeType: "image/svg+xml", compressible: false };
  }
  if (Object.hasOwn(RASTER_IMAGE_EXTENSIONS, ext)) {
    const resolvedMime = normalizedMime.startsWith("image/") ? normalizedMime : RASTER_IMAGE_EXTENSIONS[ext];
    return { kind: "image", mimeType: resolvedMime, compressible: resolvedMime !== "image/gif" };
  }
  if (normalizedMime.startsWith("image/")) {
    return { kind: "image", mimeType: normalizedMime, compressible: normalizedMime !== "image/gif" };
  }
  return null;
}

/** Infer the best background code language from pasted source text. */
export function detectCustomCodeLanguage(code: string): CustomCodeLanguage {
  const trimmed = code.trim();
  if (!trimmed) return "css";

  if (
    /\bvoid\s+mainImage\s*\(/i.test(trimmed)
    || (/\bgl_FragColor\b/.test(trimmed) && /\bvoid\s+main\s*\(/.test(trimmed))
    || /^\s*(precision\s+(lowp|mediump|highp)\s+float|#version\b)/m.test(trimmed)
  ) {
    return "glsl";
  }

  if (
    /^<svg\b/i.test(trimmed)
    || (/<svg\b/i.test(trimmed) && !/<(!doctype|html|head|body|script|style|div|canvas)\b/i.test(trimmed))
  ) {
    return "svg";
  }

  if (/<(!doctype|html|head|body|style|script|canvas|div|section|main|header|svg)\b/i.test(trimmed)) {
    return "html";
  }

  if (
    /\b(?:const|let|var|class)\s+[\w$]|\b(?:function|requestAnimationFrame)\b/.test(trimmed)
    || /\b(document|window|Math)\./.test(trimmed)
    || /\.getContext\s*\(/.test(trimmed)
    || /=>\s*\{/.test(trimmed)
  ) {
    return "js";
  }

  return "css";
}

const RESET_STYLE = "<style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;}</style>";

/**
 * When a user pastes CSS targeting a class or id (e.g. `.pattern { ... }` or
 * `.container { ... }` from a CSS background generator) without styling `body`
 * or `html`, mount a matching full-viewport element so the background shows immediately.
 */
function inferCssHostMarkup(css: string): string {
  const stripped = css
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/@keyframes\s+[^{]+\{[\s\S]*?\}\s*\}/gi, "");

  const selectors: string[] = [];
  // Start only at a rule boundary, not at every byte of an embedded data URL.
  const ruleRegex = /(?:^|[{}@])([^{}@]+)(?=\{)/g;
  let match: RegExpExecArray | null;
  while ((match = ruleRegex.exec(stripped)) !== null) {
    const rawSelector = match[1].trim();
    if (!rawSelector) continue;
    for (const part of rawSelector.split(",")) {
      const cleaned = part.trim();
      if (cleaned) selectors.push(cleaned);
    }
  }

  const targetsRoot = selectors.some((sel) => /(^|[\s>+~])(html|body|:root|\*)(?=($|[\s>+~.:#\[]))/i.test(sel));
  if (targetsRoot) return "";

  const classes = new Set<string>();
  let firstId = "";
  for (const sel of selectors) {
    const base = sel.split(/[\s>+~]/)[0]?.replace(/:+[\w-]+(\([^)]*\))?/g, "") ?? "";
    for (const cls of base.matchAll(/\.([a-zA-Z_-][\w-]*)/g)) {
      classes.add(cls[1]);
    }
    if (!firstId) {
      const idMatch = /#([a-zA-Z_-][\w-]*)/.exec(base);
      if (idMatch) firstId = idMatch[1];
    }
  }

  if (classes.size === 0 && !firstId) return "";
  const idAttr = firstId ? ` id="${firstId}"` : "";
  const classAttr = classes.size > 0 ? ` class="${Array.from(classes).join(" ")}"` : "";
  return `<div${idAttr}${classAttr} style="position:fixed;inset:0;width:100%;height:100%;"></div>`;
}

type CodeBackground = Extract<CustomLandingBackground, { kind: "code" }>;

// The desktop WebView's script-src 'self' also applies to srcdoc. Never
// grant same-origin access or let preview execute more than the saved frame.
export function backgroundSandbox(language: CustomCodeLanguage, desktop: boolean): string {
  return !desktop && (language === "js" || language === "html") ? "allow-scripts" : "";
}

export function buildCustomCodeBackgroundDocument(background: CodeBackground): string {
  // Restrict the opaque frame to self-contained backgrounds. Put the policy
  // before all imported markup, including HTML supplied with its own head.
  const policy = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; base-uri 'none'; form-action 'none'";
  const html = backgroundDocument(background).replace(/^\s*<!doctype\s+html\s*>/i, "");
  return `<!doctype html><meta http-equiv="Content-Security-Policy" content="${policy}">${html}`;
}

function backgroundDocument(background: CodeBackground): string {
  if (background.language === "css") {
    const safeCss = background.code.trim().replace(/<\/style/gi, "<\\/style");
    if (!safeCss.includes("{")) {
      return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;${safeCss}}</style></head><body></body></html>`;
    }
    const hostMarkup = inferCssHostMarkup(safeCss);
    return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;}\n${safeCss}</style></head><body>${hostMarkup}</body></html>`;
  }

  if (background.language === "svg") {
    const safeSvg = background.code.trim().replace(/<script\b[\s\S]*?<\/script>/gi, "");
    return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;}body>svg{display:block;width:100%;height:100%;}</style></head><body>${safeSvg}</body></html>`;
  }

  if (background.language === "js") {
    const serializedJs = JSON.stringify(background.code).replace(/<\//g, "<\\/");
    return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;}#canvas{position:fixed;inset:0;width:100%;height:100%;display:block;z-index:0;}body>*:not(#canvas){position:relative;z-index:1;}</style></head><body><canvas id="canvas"></canvas><script>(function(){var c=document.getElementById("canvas");function fit(){if(!c)return;var w=window.innerWidth||document.documentElement.clientWidth||0;var h=window.innerHeight||document.documentElement.clientHeight||0;if(w>0&&h>0&&(c.width!==w||c.height!==h)){c.width=w;c.height=h;}}function runUser(){fit();var s=document.createElement("script");s.textContent=${serializedJs};document.body.appendChild(s);}function waitLayout(){var w=window.innerWidth||document.documentElement.clientWidth||0;var h=window.innerHeight||document.documentElement.clientHeight||0;if(w>0&&h>0){runUser();}else{requestAnimationFrame(waitLayout);}}window.addEventListener("resize",fit);if(document.readyState==="complete"){waitLayout();}else{window.addEventListener("load",waitLayout,{once:true});}})();</script></body></html>`;
  }

  if (background.language === "glsl") {
    return `<!doctype html><html><head><meta charset="utf-8">${RESET_STYLE}</head><body></body></html>`;
  }

  const raw = background.code;
  const headMatch = /<head\b[^>]*>/i.exec(raw);
  if (headMatch) {
    const insertAt = headMatch.index + headMatch[0].length;
    return `${raw.slice(0, insertAt)}${RESET_STYLE}${raw.slice(insertAt)}`;
  }
  const htmlMatch = /<html\b[^>]*>/i.exec(raw);
  if (htmlMatch) {
    const insertAt = htmlMatch.index + htmlMatch[0].length;
    return `${raw.slice(0, insertAt)}<head><meta charset="utf-8">${RESET_STYLE}</head>${raw.slice(insertAt)}`;
  }
  if (/<!doctype\s+html/i.test(raw)) {
    return `${RESET_STYLE}${raw}`;
  }
  return `<!doctype html><html><head><meta charset="utf-8">${RESET_STYLE}</head><body>${raw}</body></html>`;
}

/**
 * Wrap a user's GLSL fragment shader (Shadertoy `mainImage` or standard `main`)
 * into a WebGL 1 fragment shader with standard resolution/time/mouse uniforms.
 */
export function buildGlslFragmentSource(rawCode: string): string {
  const trimmed = rawCode.trim();
  const versionMatch = /^#version\b[^\n]*\n?/.exec(trimmed);
  const versionLine = versionMatch ? versionMatch[0].trim() : "";
  const code = versionMatch ? trimmed.slice(versionMatch[0].length) : trimmed;
  const precision = /\bprecision\s+(lowp|mediump|highp)\s+float\b/.exec(code)?.[1] ?? "highp";
  const isShadertoy = /\bvoid\s+mainImage\s*\(/.test(code);

  const preamble: string[] = [];
  if (versionLine) preamble.push(versionLine);
  // Fragment uniforms need a default precision before their declarations,
  // even when the original source declares one later.
  preamble.push(`precision ${precision} float;`);

  const uniformDefs: Array<[RegExp, string]> = [
    [/\buniform\s+vec3\s+iResolution\b/, "uniform vec3 iResolution;"],
    [/\buniform\s+float\s+iTime\b/, "uniform float iTime;"],
    [/\buniform\s+vec4\s+iMouse\b/, "uniform vec4 iMouse;"],
    [/\buniform\s+vec2\s+u_resolution\b/, "uniform vec2 u_resolution;"],
    [/\buniform\s+float\s+u_time\b/, "uniform float u_time;"],
    [/\buniform\s+vec2\s+u_mouse\b/, "uniform vec2 u_mouse;"],
    [/\buniform\s+vec2\s+resolution\b/, "uniform vec2 resolution;"],
    [/\buniform\s+float\s+time\b/, "uniform float time;"],
  ];

  for (const [pattern, decl] of uniformDefs) {
    if (!pattern.test(code)) preamble.push(decl);
  }

  const trailer = isShadertoy && !/\bvoid\s+main\s*\(/.test(code)
    ? "\nvoid main() {\n  vec4 color = vec4(0.0);\n  mainImage(color, gl_FragCoord.xy);\n  gl_FragColor = color;\n}\n"
    : "";

  return `${preamble.join("\n")}\n${code}\n${trailer}`;
}

function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new CustomBackgroundError("read-failed"));
    reader.readAsDataURL(file);
  });
}

function normalizeImageDataUrl(dataUrl: string, mimeType: string): string {
  if (dataUrl.startsWith("data:image/")) return dataUrl;
  const commaIndex = dataUrl.indexOf(",");
  if (commaIndex === -1) return dataUrl;
  return `data:${mimeType};base64,${dataUrl.slice(commaIndex + 1)}`;
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new CustomBackgroundError("read-failed"));
    img.src = src;
  });
}

async function compressRasterImageDataUrl(dataUrl: string): Promise<string> {
  const img = await loadImage(dataUrl);
  const srcWidth = img.naturalWidth || img.width;
  const srcHeight = img.naturalHeight || img.height;
  if (srcWidth <= 0 || srcHeight <= 0) {
    throw new CustomBackgroundError("read-failed");
  }

  let scale = Math.min(1, MAX_CUSTOM_IMAGE_DIMENSION / Math.max(srcWidth, srcHeight));
  const qualities = [0.88, 0.8, 0.72];

  for (let round = 0; round < 3; round += 1) {
    const width = Math.max(1, Math.round(srcWidth * scale));
    const height = Math.max(1, Math.round(srcHeight * scale));
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new CustomBackgroundError("read-failed");
    ctx.drawImage(img, 0, 0, width, height);

    for (const mime of ["image/webp", "image/jpeg"]) {
      for (const quality of qualities) {
        const candidate = canvas.toDataURL(mime, quality);
        if (candidate.startsWith(`data:${mime};`) && candidate.length <= MAX_CUSTOM_IMAGE_DATA_URL_CHARS) {
          return candidate;
        }
      }
    }
    scale *= 0.75;
  }

  throw new CustomBackgroundError("too-large");
}

export async function parseCustomBackgroundFile(
  file: File,
  options?: { preferSvgAsCode?: boolean },
): Promise<CustomLandingBackground> {
  const kind = classifyCustomBackgroundFile(file.name, file.type, options);
  if (!kind) {
    throw new CustomBackgroundError("unsupported");
  }

  const displayName = file.name.trim() || (kind.kind === "image" ? "image" : `background.${kind.language}`);

  if (kind.kind === "code") {
    if (file.size > MAX_CUSTOM_CODE_BYTES) {
      throw new CustomBackgroundError("too-large");
    }
    let code: string;
    try {
      code = await file.text();
    } catch {
      throw new CustomBackgroundError("read-failed");
    }
    if (code.trim().length === 0) {
      throw new CustomBackgroundError("empty");
    }
    return {
      kind: "code",
      name: displayName,
      language: kind.language,
      code,
    };
  }

  if (file.size > MAX_CUSTOM_IMAGE_RAW_BYTES) {
    throw new CustomBackgroundError("too-large");
  }
  const rawDataUrl = normalizeImageDataUrl(await readFileAsDataUrl(file), kind.mimeType);
  if (!rawDataUrl.startsWith("data:image/")) {
    throw new CustomBackgroundError("read-failed");
  }

  if (rawDataUrl.length <= SOFT_CUSTOM_IMAGE_DATA_URL_CHARS) {
    return { kind: "image", name: displayName, dataUrl: rawDataUrl };
  }
  if (!kind.compressible) {
    if (rawDataUrl.length <= MAX_CUSTOM_IMAGE_DATA_URL_CHARS) {
      return { kind: "image", name: displayName, dataUrl: rawDataUrl };
    }
    throw new CustomBackgroundError("too-large");
  }

  const compressed = await compressRasterImageDataUrl(rawDataUrl);
  return { kind: "image", name: displayName, dataUrl: compressed };
}
