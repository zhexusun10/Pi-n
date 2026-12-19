import { t } from "../../../i18n";
import { useMemo } from "react";
import { motion } from "motion/react";
import { Snapshot, GraphNode } from "../../../types";
import { computeExecutionLayers } from "../../../hooks/useGraphElements";
import { PublicationCompletedDetails } from "../../PublicationCompletedDetails";
import { graphExecutionDurationMs } from "../../../services/transcriptDurations";
import { formatTimeTookDuration } from "../../ExecutionTimeTook";

export function ExecutionOverview({ state, completed, publicationWorking, hasCompletedPublication, repository, onSelectNode }: {
  state: Snapshot;
  completed: number;
  publicationWorking: boolean;
  hasCompletedPublication: boolean;
  repository?: string;
  onSelectNode: (node: string) => void;
}) {
  const summaryBatches = useMemo(() => {
    if (!state.graph.nodes.length) return [];
    const nodeMap = new Map(state.graph.nodes.map((node) => [node.id, node]));
    const layers = computeExecutionLayers(state.graph, state.plan);
    const seen = new Set<string>();
    const batches: GraphNode[][] = [];
    for (const layer of layers) {
      const batchNodes: GraphNode[] = [];
      for (const name of layer) {
        const node = nodeMap.get(name);
        if (node && !seen.has(name)) {
          seen.add(name);
          batchNodes.push(node);
        }
      }
      if (batchNodes.length > 0) batches.push(batchNodes);
    }
    const remaining = state.graph.nodes.filter((node) => !seen.has(node.id));
    if (remaining.length > 0) batches.push(remaining);
    return batches;
  }, [state.graph, state.plan]);

  const executionMs = graphExecutionDurationMs(state);
  const totalGraphNodes = state.graph.nodes.length;
  const summaryBatchCount = Math.max(summaryBatches.length, state.plan?.executionBatches.length ?? 0, totalGraphNodes > 0 ? 1 : 0);
  const dependencyDriven = state.graph.nodes.some(node => node.isolatedWorkspace !== undefined);
  const privateBatch = dependencyDriven ? [] : state.privateBatch ?? [];
  const privateBatchCompleted = privateBatch.filter(name => state.nodes[name]?.status === "completed").length;

  const renderSummaryNodeChip = (node: GraphNode) => {
    const rawStatus = state.nodes[node.id]?.status ?? "waiting";
    const status = rawStatus === "running" && (state.mergers ?? []).some(
      (merger) => merger.node === `merge:${node.id}` && merger.status === "running",
    ) ? "waiting" : rawStatus;
    return (
      <button
        type="button"
        key={node.id}
        className="node-chip"
        onClick={() => onSelectNode(node.id)}
      >
        <span className={`chip-dot ${status}`} aria-hidden="true" />
        <span className="chip-name">{node.id}</span>
      </button>
    );
  };

  return (
      <motion.div
        className="plan-summary-card"
        initial={false}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.38, delay: 0.05, ease: [0.22, 1, 0.36, 1] }}
      >
        <div className="plan-summary-header">
          <span>{t("执行拓扑概览")}</span>
          {totalGraphNodes > 0 && (
            <span className="plan-summary-stats">
              <span>{t("{0} 节点", totalGraphNodes)}</span>
              <span className="plan-summary-sep" aria-hidden="true">·</span>
              <span title={dependencyDriven
                ? t("按依赖关系分层展示。节点在所需输入和执行资源就绪后即可启动，不必等待同层其他节点。")
                : t("私有批次全部成功后统一回写，并发上限只限制同时运行数量；共享模式直接修改项目目录。")}>
                {dependencyDriven ? t("{0} 层", summaryBatchCount) : t("{0} 批次", summaryBatchCount)}
              </span>
              <span className="plan-summary-sep" aria-hidden="true">·</span>
              <span>{t("{0} 拓扑边", state.graph.edges.length)}</span>
              <span className="plan-summary-sep" aria-hidden="true">·</span>
              <span className="plan-summary-completed">{t("已完成 {0}/{1}", completed, totalGraphNodes)}</span>
              {executionMs != null && <>
                <span className="plan-summary-sep" aria-hidden="true">·</span>
                <span>{t("执行用时 {0}", formatTimeTookDuration(executionMs))}</span>
              </>}
            </span>
          )}
          {privateBatch.length > 0 && (
            <span className="plan-private-batch-status" role="status">
              {publicationWorking
                ? t("当前私有批次：已完成 {0}/{1}，正在统一回写。", privateBatchCompleted, privateBatch.length)
                : t("当前私有批次：已完成 {0}/{1}，全部成功后统一回写。", privateBatchCompleted, privateBatch.length)}
            </span>
          )}
        </div>

        {totalGraphNodes > 0 && (
          <div className="plan-nodes-list">
            {summaryBatches.length > 1 ? (
              <div className="plan-batches-list">
                {summaryBatches.map((batchNodes, index) => (
                  <div className="plan-batch-row" key={`batch-${index}`}>
                    <span className="plan-batch-label">{dependencyDriven ? t("第 {0} 层", index + 1) : t("批次 {0}", index + 1)}</span>
                    <div className="nodes-chips">
                      {batchNodes.map(renderSummaryNodeChip)}
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div className="nodes-chips">
                {(summaryBatches[0] ?? state.graph.nodes).map(renderSummaryNodeChip)}
              </div>
            )}
          </div>
        )}

        {hasCompletedPublication && (
          <PublicationCompletedDetails
            state={state}
            repository={repository}
          />
        )}
      </motion.div>
  );
}
