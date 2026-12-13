// Loaded explicitly by each disposable tool-free judge. Do not log prompts or IDs.
import { createHash } from "node:crypto";
import { appendFileSync } from "node:fs";

export default function guard(pi: any) {
  const model = "gpt-6.3-astra";
  const level = "low";
  const log = (entry: object) => appendFileSync(process.env.ASTRA_AUDIT!, JSON.stringify(entry) + "\n");
  const reject = () => { log({ rejected: true }); process.exit(78); };
  const ready = (ctx: any) => ctx.model?.provider === "openai" && ctx.model?.id === model &&
    pi.getThinkingLevel() === level && !pi.getActiveTools().length;

  pi.on("session_start", (_: any, ctx: any) => {
    if (!ready(ctx)) reject();
    log({ start: true });
  });
  pi.on("tool_call", reject);
  pi.on("before_provider_request", ({ payload }: any, ctx: any) => {
    const input = Array.isArray(payload.input) ? payload.input : [];
    const update = input.findLast((x: any) => x.type === "configuration_update");
    if (!ready(ctx) || payload.model !== model || (update || payload).reasoning?.effort !== level ||
        update?.tools?.length || payload.tools?.length || input.some((x: any) => x.type === "additional_tools" && x.tools?.length)) {
      reject();
    }
    log({ request: true });
  });
  pi.on("provider_stream_event", (event: any) => {
    const { data } = event;
    if (!["response.completed", "response.incomplete"].includes(data.type)) return;
    if (event.provider !== "openai" || event.model !== model || data.response.reasoning?.effort !== level) reject();
    log({ response: createHash("sha256").update(data.response.id).digest("hex") });
  });
}
