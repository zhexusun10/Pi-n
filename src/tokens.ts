/**
 * Pi^n Semantic Design Tokens (TypeScript)
 * 用于 React Flow SVG 画布与 JS 计算的语义化设计令牌常量
 */

export const tokens = {
  /* xterm 和颜色计算需要与 tokens.css 一致的具体色值。 */
  textPrimary: "#181818",
  textSecondary: "#727272",
  /* 画布专用令牌 */
  graphGridDot: "#D4D4D4",
  graphEdgeDefault: "var(--graph-edge-default)",
  graphEdgeFeedback: "#8B5CF6",
} as const;
