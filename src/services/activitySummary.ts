import { t } from "../i18n";
import type { TranscriptItem } from "../types";
import { codeModeActivity } from "./codeModeGroups";
import { isActiveCodeModeScript } from "./codeModeOwners";
import { fileActivityPathKey, fileToolKind, isConfirmedFileCreation, observedFileActivityPath } from "./fileChangeActivity";

export type ActivitySummaryIcon =
  | "folder"
  | "search"
  | "read"
  | "image"
  | "write"
  | "edit"
  | "terminal"
  | "web"
  | "graph"
  | "tool"
  | "compaction"
  | "error"
  | "thinking";

export interface ActivitySummary {
  icon: ActivitySummaryIcon;
  text: string;
  isRunning: boolean;
  hasError: boolean;
  itemCount: number;
}

type TranslateFn = (key: string, ...values: unknown[]) => string;

const MAX_INLINE_DETAIL_CHARS = 160;

const LIST_TOOLS = new Set(["ls", "find", "list_dir", "list_files"]);
const SEARCH_TOOLS = new Set(["grep", "search", "search_files", "rg"]);
const WEB_TOOLS = new Set(["web_search", "web_fetch", "fetch"]);

function compactText(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const text = value.replace(/\s+/g, " ").trim();
  if (!text) return undefined;
  return text.length > MAX_INLINE_DETAIL_CHARS ? `${text.slice(0, MAX_INLINE_DETAIL_CHARS)}…` : text;
}

function inlineFilePath(item: TranscriptItem): string | undefined {
  const path = observedFileActivityPath(item);
  if (path === undefined) return compactText(item.args?.path);
  return path.length > MAX_INLINE_DETAIL_CHARS ? `${path.slice(0, MAX_INLINE_DETAIL_CHARS)}…` : path;
}

function webSearchDetail(args: Record<string, unknown>): string | undefined {
  const query = compactText(args.query) || compactText(args.objective);
  if (query) return query;
  if (Array.isArray(args.urls)) {
    const firstUrl = args.urls.map(compactText).find((url): url is string => Boolean(url));
    if (firstUrl) return firstUrl;
  }
  return compactText(args.url);
}

export function isActivitySummaryError(item: TranscriptItem): boolean {
  if (item.errorItems?.length) return true;
  return (item.type === "system" || (item.type === "text" && item.role === "assistant")) &&
    Boolean(item.isError || item.status === "error");
}

/** Build a compact, Codex-style one-line summary for a contiguous group of
 * collapsed transcript cards (thinking, tool calls, compactions, and errors). */
export function summarizeActivityGroup(
  items: readonly TranscriptItem[],
  tr: TranslateFn = t,
  options?: { isOpen?: boolean },
): ActivitySummary {
  if (items.length === 1 && items[0].readImage) {
    const path = inlineFilePath(items[0]);
    return {
      icon: "image",
      text: path ? tr("查看图片 {0}", path) : tr("查看图片"),
      isRunning: false,
      hasError: false,
      itemCount: 1,
    };
  }
  let listCount = 0;
  let searchCount = 0;
  let readCount = 0;
  let writeCount = 0;
  let editCount = 0;
  let bashCount = 0;
  let webCount = 0;
  let readGraphCount = 0;
  let editGraphCount = 0;
  let otherToolCount = 0;
  let compactionCount = 0;
  let errorCount = 0;
  let writeRunning = false;
  let bashRunning = false;
  let isRunning = false;

  const readPaths = new Set<string>();
  const createdPaths = new Set<string>();
  const writePaths = new Set<string>();
  const editPaths = new Set<string>();
  let readWithoutPathCount = 0;
  let createdWithoutPathCount = 0;
  let writeWithoutPathCount = 0;
  let editWithoutPathCount = 0;

  let singleTool: TranscriptItem | null = null;
  let totalTools = 0;

  // Grouping is visual only. Keep file, search and command counts in the
  // collapsed activity line, even when the script owns their cards.
  let scriptCalls = 0;
  let scriptIssues = 0;
  const nestedCalls: TranscriptItem[] = [];
  for (let index = 0; index < items.length + nestedCalls.length; index++) {
    const nested = index >= items.length;
    const item = nested ? nestedCalls[index - items.length] : items[index];
    if (item.status === "running" || isActiveCodeModeScript(item)) isRunning = true;

    if (item.type === "tool_call") {
      totalTools += 1;
      singleTool = totalTools === 1 ? item : null;
      const toolName = (item.toolName || "tool").trim().toLowerCase();
      const fileTool = fileToolKind(toolName);
      if (toolName === "codemode" && (item.codeModeChildren || item.codeModeCalls?.total)) {
        const { total, failed } = codeModeActivity(item);
        scriptCalls += total;
        scriptIssues += failed;
        if (!nested && item.codeModeChildren) {
          for (const child of item.codeModeChildren) nestedCalls.push(child);
        }
      } else if (LIST_TOOLS.has(toolName)) {
        listCount += 1;
      } else if (SEARCH_TOOLS.has(toolName)) {
        searchCount += 1;
      } else if (fileTool === "read") {
        readCount += 1;
        // Generating calls may have empty or partial arguments; wait until the
        // call arguments finalize so file counts stay monotonic (never 2 -> 3 -> 2).
        if (item.toolPhase !== "generating") {
          const path = fileActivityPathKey(item);
          if (path) readPaths.add(path);
          else readWithoutPathCount += 1;
        }
      } else if (fileTool === "write") {
        const path = item.toolPhase === "generating" ? undefined : fileActivityPathKey(item);
        if (isConfirmedFileCreation(item)) {
          if (path) createdPaths.add(path);
          else createdWithoutPathCount += 1;
        } else {
          writeCount += 1;
          if (item.status === "running") writeRunning = true;
          if (item.toolPhase !== "generating") {
            if (path) writePaths.add(path);
            else writeWithoutPathCount += 1;
          }
        }
      } else if (fileTool === "edit") {
        editCount += 1;
        if (item.toolPhase !== "generating") {
          const path = fileActivityPathKey(item);
          if (path) editPaths.add(path);
          else editWithoutPathCount += 1;
        }
      } else if (fileTool === "bash") {
        bashCount += 1;
        if (item.status === "running") bashRunning = true;
      } else if (WEB_TOOLS.has(toolName)) {
        webCount += 1;
      } else if (toolName === "read_graph") {
        readGraphCount += 1;
      } else if (toolName === "edit_graph") {
        editGraphCount += 1;
      } else if (!nested && item.toolPhase !== "generating") {
        // Code Mode already counts nested tools without a more specific category.
        // Generating calls may carry the placeholder name "tool" or a partial
        // name until toolcall_end / tool_execution_start finalizes the real
        // tool name. Wait until the call leaves "generating" so "Called 1 tool"
        // never flashes and then disappears once the real name arrives.
        otherToolCount += 1;
      }
      continue;
    }

    if (item.type === "compaction") {
      compactionCount += 1;
      continue;
    }

    if (isActivitySummaryError(item)) {
      errorCount += item.errorItems?.length || 1;
    }
  }

  // Tool result failures stay attached to their tool card. Only transcript
  // errors, such as a failed assistant tool-call generation, contribute here.
  const hasError = errorCount > 0;

  // Single-tool group with no transcript error: surface the concrete
  // command/path/query once the group is closed (not actively running or able
  // to receive more tool calls). Expanding inline details while a live group
  // can still append a second tool makes the summary bar stretch horizontally
  // and then abruptly snap back to a short aggregate label.
  const groupOpen = Boolean(options?.isOpen || isRunning);
  if (!groupOpen && totalTools === 1 && errorCount === 0 && compactionCount === 0 && singleTool) {
    const toolName = (singleTool.toolName || "tool").trim();
    const normalizedToolName = toolName.toLowerCase();
    const fileTool = fileToolKind(normalizedToolName);
    const args = singleTool.args || {};
    const toolRunning = singleTool.status === "running";
    const generating = singleTool.toolPhase === "generating";

    if (fileTool === "bash") {
      const command = generating ? undefined : compactText(args.command);
      return {
        icon: "terminal",
        text: command
          ? (toolRunning ? tr("正在运行 {0}", command) : tr("运行 {0}", command))
          : (toolRunning ? tr("正在运行 1 条命令") : tr("运行 1 条命令")),
        isRunning,
        hasError,
        itemCount: items.length,
      };
    }

    if (fileTool === "read") {
      const path = generating ? undefined : inlineFilePath(singleTool);
      return {
        icon: "read",
        text: path
          ? (toolRunning ? tr("正在浏览 {0}", path) : tr("浏览 {0}", path))
          : tr("浏览 1 个文件"),
        isRunning,
        hasError,
        itemCount: items.length,
      };
    }

    if (fileTool === "write") {
      const path = generating ? undefined : inlineFilePath(singleTool);
      if (path) {
        const text = isConfirmedFileCreation(singleTool) ? tr("新建 {0}", path) : tr("写入 {0}", path);
        return { icon: "write", text, isRunning, hasError, itemCount: items.length };
      }
    }

    if (fileTool === "edit") {
      const path = generating ? undefined : inlineFilePath(singleTool);
      if (path) {
        const text = toolRunning ? tr("正在编辑 {0}", path) : tr("编辑 {0}", path);
        return { icon: "edit", text, isRunning, hasError, itemCount: items.length };
      }
    }

    if (WEB_TOOLS.has(normalizedToolName)) {
      const detail = generating ? undefined : webSearchDetail(args);
      return {
        icon: "web",
        text: detail
          ? (toolRunning ? tr("正在搜索 {0}", detail) : tr("搜索 {0}", detail))
          : tr("搜索网络"),
        isRunning,
        hasError,
        itemCount: items.length,
      };
    }

    if (otherToolCount === 1 && toolName && normalizedToolName !== "tool") {
      return {
        icon: "tool",
        text: toolRunning ? tr("正在调用 {0}", toolName) : tr("调用 {0}", toolName),
        isRunning,
        hasError,
        itemCount: items.length,
      };
    }
  }

  const segments: Array<{ icon: ActivitySummaryIcon; count: number; label: string }> = [];

  if (scriptCalls) {
    const count = scriptCalls === 1 ? tr("1 次子调用") : tr("{0} 次子调用", scriptCalls);
    const issues = scriptIssues ? " · " + tr("{0} 次失败或取消", scriptIssues) : "";
    segments.push({ icon: "tool", count: scriptCalls, label: `Code Mode · ${count}${issues}` });
  }
  if (listCount > 0) {
    segments.push({ icon: "folder", count: listCount, label: tr("列出文件") });
  }
  if (searchCount > 0) {
    segments.push({ icon: "search", count: searchCount, label: tr("搜索代码") });
  }
  if (readCount > 0) {
    const count = Math.max(1, readPaths.size + readWithoutPathCount);
    segments.push({
      icon: "read",
      count,
      label: count === 1 ? tr("浏览 1 个文件") : tr("浏览 {0} 个文件", count),
    });
  }
  const createdCount = createdPaths.size + createdWithoutPathCount;
  if (createdCount > 0) {
    segments.push({
      icon: "write",
      count: createdCount,
      label: createdCount === 1 ? tr("新建 1 个文件") : tr("新建 {0} 个文件", createdCount),
    });
  }
  if (writeCount > 0) {
    const count = Math.max(1, writePaths.size + writeWithoutPathCount);
    const label = writeRunning
      ? (count === 1 ? tr("正在写入 1 个文件") : tr("正在写入 {0} 个文件", count))
      : (count === 1 ? tr("写入 1 个文件") : tr("写入 {0} 个文件", count));
    segments.push({ icon: "write", count, label });
  }
  if (editCount > 0) {
    const count = Math.max(1, editPaths.size + editWithoutPathCount);
    segments.push({
      icon: "edit",
      count,
      label: count === 1 ? tr("修改 1 个文件") : tr("修改 {0} 个文件", count),
    });
  }
  if (bashCount > 0) {
    segments.push({
      icon: "terminal",
      count: bashCount,
      label: bashCount === 1
        ? (bashRunning ? tr("正在运行 1 条命令") : tr("运行 1 条命令"))
        : tr("运行 {0} 条命令", bashCount),
    });
  }
  if (webCount > 0) {
    segments.push({
      icon: "web",
      count: webCount,
      label: webCount === 1 ? tr("搜索网络") : tr("网络搜索 {0} 次", webCount),
    });
  }
  if (readGraphCount > 0) {
    segments.push({ icon: "graph", count: readGraphCount, label: tr("读取任务图") });
  }
  if (editGraphCount > 0) {
    segments.push({ icon: "graph", count: editGraphCount, label: tr("更新任务图") });
  }
  if (otherToolCount > 0) {
    segments.push({
      icon: "tool",
      count: otherToolCount,
      label: otherToolCount === 1 ? tr("调用 1 个工具") : tr("调用 {0} 个工具", otherToolCount),
    });
  }
  if (compactionCount > 0) {
    segments.push({
      icon: "compaction",
      count: compactionCount,
      label: compactionCount === 1 ? tr("压缩上下文") : tr("压缩上下文 {0} 次", compactionCount),
    });
  }
  const firstActivity = hasError ? items.find(item => item.type !== "thinking" && item.type !== "notice") : undefined;
  const leadingErrorPreview = firstActivity && isActivitySummaryError(firstActivity)
    ? compactText(firstActivity.errorItems?.[0]?.content ?? firstActivity.content)
    : undefined;
  if (hasError) {
    if (leadingErrorPreview) {
      // Keep the error icon, but give activity labels priority over the preview
      // when the single-line bar runs out of space.
      segments.push({
        icon: "error",
        count: errorCount,
        label: errorCount === 1 ? tr("错误：{0}", leadingErrorPreview) : tr("发生 {0} 个错误：{1}", errorCount, leadingErrorPreview),
      });
    } else {
      segments.push({
        icon: "error",
        count: errorCount,
        label: errorCount === 1 ? tr("发生 1 个错误") : tr("发生 {0} 个错误", errorCount),
      });
    }
  }

  if (segments.length === 0) {
    return {
      icon: "thinking",
      text: isRunning ? tr("正在思考…") : tr("思考"),
      isRunning,
      hasError,
      itemCount: items.length,
    };
  }

  // Keep label order as the tie-breaker. Only a leading error preview overrides activity.
  const primary = segments.reduce((best, segment) =>
    segment.icon !== "error" && segment.count > best.count ? segment : best,
  );
  return {
    icon: leadingErrorPreview ? "error" : primary.icon,
    text: segments.map(segment => segment.label).join(" · "),
    isRunning,
    hasError,
    itemCount: items.length,
  };
}
