import assert from "node:assert/strict";
import http from "node:http";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { loadExtensions } from "../pi/packages/coding-agent/src/core/extensions/loader.ts";

const dir = mkdtempSync(join(tmpdir(), "pi-n-rpc-ext-"));
const graphPath = join(dir, "graph.json");
writeFileSync(graphPath, JSON.stringify({ originalGoal: "RPC test", nodes: [], edges: [] }));

const calls: Array<{ url: string; auth: string | undefined; body: any }> = [];
let committedWithoutAck: { id: string; task: string } | undefined;
let returnEmptyGraph = false;
const server = http.createServer((req, res) => {
  const chunks: Buffer[] = [];
  req.on("data", chunk => chunks.push(chunk));
  req.on("end", () => {
    const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    calls.push({ url: req.url!, auth: req.headers.authorization, body });
    res.setHeader("Content-Type", "application/json");
    if (req.url === "/internal/planner/edit_graph" && body.nodes?.[0]?.id === "lost-ack") {
      committedWithoutAck = body.nodes[0];
      res.destroy();
      return;
    }
    if (req.url === "/internal/planner/edit_graph" && body.nodes?.[0]?.id === "bad") {
      res.end(JSON.stringify({
        ok: false,
        diagnostics: [{ code: "E203", message: "Empty task" }],
        existingNodeIds: [],
      }));
    } else if (req.url === "/internal/planner/edit_graph" && body.edges?.[0]?.to === "bad") {
      res.end(JSON.stringify({
        ok: false,
        diagnostics: [{ code: "E204", message: "Unknown endpoint" }],
        existingNodeIds: ["ok"],
      }));
    } else if (req.url === "/internal/planner/edit_graph") {
      res.end(JSON.stringify({
        ok: true,
        summary: 'Successfully created node "ok".',
        warnings: [],
        notes: ["Auto-removed 1 redundant direct dependency:"],
        rerunRisk: 2,
      }));
    } else if (req.url === "/internal/planner/read_graph") {
      res.end(JSON.stringify(returnEmptyGraph
        ? { ok: true, nodes: [], edges: [] }
        : {
          ok: true,
          nodes: [{ id: "ok", task: "Do work" }, ...(committedWithoutAck ? [committedWithoutAck] : [])],
          edges: [],
        }));
    } else {
      res.statusCode = 404;
      res.end(JSON.stringify({ ok: false, error: "not found" }));
    }
  });
});

await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address() as { port: number };

try {
  process.env.PI_N_GRAPH_PATH = graphPath;
  process.env.PI_N_COMPILER_PATH = join(dir, "must-never-be-spawned");
  process.env.PI_N_PLANNER_RUN_ID = "live-run-without-impact-file";
  process.env.PI_N_PLANNER_RPC_URL = `http://127.0.0.1:${port}/internal/planner`;
  process.env.PI_N_PLANNER_RPC_TOKEN = "secret-turn-token";
  process.env.PI_N_FEEDBACK_ENABLED = "true";

  const loaded = await loadExtensions([join(process.cwd(), "backend/resources/planner.ts")], dir);
  assert.deepEqual(loaded.errors, []);
  assert.equal(process.env.PI_N_PLANNER_RPC_TOKEN, undefined, "RPC token must be scrubbed from process.env");
  assert.equal(process.env.PI_N_PLANNER_RPC_URL, undefined, "RPC URL must be scrubbed from process.env");

  const ext = loaded.extensions[0];
  const editTool = ext.tools.get("edit_graph")!.definition;
  const readTool = ext.tools.get("read_graph")!.definition;

  const okRes = await editTool.execute("call-1", { nodes: [{ id: "ok", task: "Do work" }] } as any, undefined, undefined, {} as any);
  assert.equal((okRes as any).isError, undefined);
  assert.match(okRes.content[0].text, /Successfully created node/);
  assert.deepEqual((okRes.details as any).notes, ["Auto-removed 1 redundant direct dependency:"]);

  // Record an E203 node creation failure, then verify E204 links relatedFailures via existingNodeIds.
  for (const h of ext.handlers.get("tool_execution_start") ?? []) {
    await h({ toolName: "edit_graph", toolCallId: "fail-bad", args: { nodes: [{ id: "bad", task: "" }] } } as any, {} as any);
  }
  const badRes = await editTool.execute("fail-bad", { nodes: [{ id: "bad", task: "" }] } as any, undefined, undefined, {} as any);
  assert.equal((badRes as any).isError, true);
  for (const h of ext.handlers.get("tool_execution_end") ?? []) {
    await h({ toolName: "edit_graph", toolCallId: "fail-bad", isError: true } as any, {} as any);
  }

  const missingRes = await editTool.execute("call-e204", { edges: [{ from: "ok", to: "bad" }] } as any, undefined, undefined, {} as any);
  assert.equal((missingRes as any).isError, true);
  assert.deepEqual((missingRes.details as any).relatedFailures, [{ nodeId: "bad", toolCallId: "fail-bad" }]);

  const uncertain = await editTool.execute("lost", { nodes: [{ id: "lost-ack", task: "Saved" }] } as any, undefined, undefined, {} as any);
  assert.equal((uncertain as any).isError, true);
  assert.match(uncertain.content[0].text, /outcome unknown.*read_graph/i);
  assert.doesNotMatch(uncertain.content[0].text, /graph is unchanged/i);

  const readRes = await readTool.execute("call-read", {} as any, undefined, undefined, {} as any);
  assert.match(readRes.content[0].text, /"id": "ok"/);

  assert.match(readRes.content[0].text, /"id": "lost-ack"/);
  assert.equal(calls.length, 5);
  returnEmptyGraph = true;
  const emptyRead = await readTool.execute("empty-read", {} as any, undefined, undefined, {} as any);
  assert.equal(emptyRead.content[0].text, "The graph is currently empty.");
  assert.deepEqual(emptyRead.details, {});
  assert.equal(calls.length, 6);
  assert.ok(calls.every(call => call.auth === "Bearer secret-turn-token"));
  console.log("planner-rpc.test.ts passed");
} finally {
  server.close();
  rmSync(dir, { recursive: true, force: true });
}
