// Material Icon Theme (MIT): see public/link-icons.LICENSE.txt.
// Only bundle the icons used by file references, not the entire theme.
function loadIcons() {
  return import.meta.glob<string>([
    "./{file,typescript,javascript,react_ts,react,vue,svelte,astro,html,css,sass,less}.svg",
    "./{rust,go,python,jupyter,ruby,php,java,kotlin,swift,c,h,cpp,hpp,csharp}.svg",
    "./{objective-c,objective-cpp,dart,scala,lua,r,console,powershell,json,yaml,toml_light}.svg",
    "./{xml,database,graphql,proto,table,markdown,mdx,document,pdf,log,diff,settings,gradle,lock}.svg",
    "./{nodejs,npm,tsconfig,git,tune,docker,makefile,license,changelog}.svg",
  ], {
    base: "/node_modules/material-icon-theme/icons",
    eager: true, import: "default", query: "?raw", exhaustive: true,
  });
}

const byName = new Map(Object.entries({
  rakefile: "ruby", gemfile: "ruby", readme: "markdown", ".editorconfig": "settings",
  "package.json": "nodejs", "package-lock.json": "npm", "tsconfig.json": "tsconfig",
  ".gitignore": "git", ".gitattributes": "git", ".env": "tune", dockerfile: "docker",
  makefile: "makefile", license: "license", changelog: "changelog", "changelog.md": "changelog",
}));

const byExtension = new Map(Object.entries({
  ts: "typescript", mts: "typescript", cts: "typescript", js: "javascript", mjs: "javascript", cjs: "javascript",
  tsx: "react_ts", jsx: "react", vue: "vue", svelte: "svelte", astro: "astro", html: "html", htm: "html",
  css: "css", scss: "sass", sass: "sass", less: "less", rs: "rust", go: "go", py: "python", pyi: "python",
  ipynb: "jupyter", rb: "ruby", php: "php", java: "java", kt: "kotlin", kts: "kotlin", swift: "swift",
  c: "c", h: "h", cpp: "cpp", cc: "cpp", cxx: "cpp", hpp: "hpp", hxx: "hpp", cs: "csharp",
  m: "objective-c", mm: "objective-cpp", dart: "dart", scala: "scala", lua: "lua", r: "r",
  sh: "console", bash: "console", zsh: "console", fish: "console", bat: "console", ps1: "powershell",
  json: "json", jsonc: "json", json5: "json", jsonl: "json", yaml: "yaml", yml: "yaml", toml: "toml_light",
  xml: "xml", sql: "database", graphql: "graphql", proto: "proto", csv: "table", tsv: "table",
  md: "markdown", mdx: "mdx", txt: "document", rst: "document", pdf: "pdf", log: "log", diff: "diff",
  patch: "diff", ini: "settings", cfg: "settings", conf: "settings", gradle: "gradle", lock: "lock",
}));

let sources: Record<string, string> | undefined;
const templates = new Map<string, HTMLElement>();

// Paint paths directly: WebKit can drop SVG image masks during unrelated repaints.
export function fileLinkIcon(name: string): Node {
  const dot = name.lastIndexOf(".");
  const key = name.startsWith(".env.") ? "tune" :
    byName.get(name) ?? (dot < 0 ? undefined : byExtension.get(name.slice(dot + 1))) ?? "file";
  let icon = templates.get(key);
  if (!icon) {
    sources ??= loadIcons();
    icon = document.createElement("span");
    icon.className = "markdown-file-icon";
    icon.setAttribute("aria-hidden", "true");
    // Only bundled SVG markup, never the Markdown or destination. Drop gradient
    // definitions so clones don't introduce duplicate IDs into the document.
    icon.innerHTML = sources[`./${key}.svg`] ?? sources["./file.svg"];
    icon.querySelector("defs")?.remove();
    templates.set(key, icon);
  }
  return icon.cloneNode(true);
}
