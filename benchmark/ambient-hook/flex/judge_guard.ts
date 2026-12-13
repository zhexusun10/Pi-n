// Install explicitly in an otherwise tool-free, disposable CLI session.
import { appendFileSync } from "node:fs";
import { createHash } from "node:crypto";

export default function guard(pi: any) {
  const log = (row: object) => appendFileSync(process.env.FLEX_AUDIT!, JSON.stringify(row) + "\n");
  const stop = () => { log({ rejected: true }); process.exit(78); };
  const valid = (ctx: any) => ctx.model?.provider === "openai" &&
    ctx.model?.id === "gpt-6-luna" && pi.getThinkingLevel() === "max" && !pi.getActiveTools().length;
  pi.on("session_start", (_: any, ctx: any) => {
    if (!valid(ctx)) stop();
    log({start:true});
  });
  pi.on("tool_call", stop);
  pi.on("before_provider_request", ({payload}: any, ctx: any) => {
    const update = Array.isArray(payload.input) && payload.input.findLast((v: any) => v.type === "configuration_update");
    const p = update || payload;
    if (!valid(ctx) || payload.model !== "gpt-6-luna" || p.reasoning?.effort !== "max" ||
        p.tools?.length || payload.tools?.length || payload.input?.some((v:any) => v.type === "additional_tools" && v.tools?.length)) stop();
    log({request:true});
  });
  pi.on("provider_stream_event", ({data, provider, model}: any) => {
    if (!["response.completed", "response.incomplete"].includes(data.type)) return;
    if (provider !== "openai" || model !== "gpt-6-luna" || data.response.reasoning?.effort !== "max") stop();
    log({response: createHash("sha256").update(data.response.id).digest("hex")});
  });
}
