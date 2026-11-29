import React, { useRef, useEffect } from "react";
import { motion, useAnimationControls, useIsPresent } from "motion/react";

/** Replay a short entrance on the node itself whenever `token` changes.
 *
 * Opening a Conversation paints the topology chrome immediately, and reopening
 * a collapsed graph pane already fades the footer in as one unit. Only a later
 * token transition while mounted replays this local reveal, avoiding duplicate
 * entrances or remounting keyed children side by side.
 */
function useFooterReveal(token: string, disabled: boolean | null, keyframes: Record<string, number[]>, duration: number) {
  const controls = useAnimationControls();
  const previousTokenRef = useRef(token);
  useEffect(() => {
    if (previousTokenRef.current === token) return;
    previousTokenRef.current = token;
    if (disabled) return;
    // `keyframes` is a literal at every call site; only a token change replays it.
    void controls.start(keyframes, { duration, ease: [0.22, 1, 0.36, 1] });
  }, [token, disabled, controls]);
  return controls;
}

/** An exiting graph remains painted, but must no longer receive input or focus. */
export function GraphPanePresence({ children }: { children: React.ReactNode }) {
  const present = useIsPresent();
  return <div className="graph-pane-presence" inert={!present} aria-hidden={!present || undefined}>{children}</div>;
}

/** GPU-composited slide/fade layer for Changes over the Topology Graph so
 * toggling back and forth never unmounts/remounts React Flow. */
export function ChangesOverlayPresence({
  reduceMotion,
  onEntered,
  children,
}: {
  reduceMotion: boolean | null;
  onEntered: () => void;
  children: React.ReactNode;
}) {
  const present = useIsPresent();
  return (
    <motion.div
      className="changes-pane-overlay"
      inert={!present || undefined}
      aria-hidden={!present || undefined}
      initial={reduceMotion ? false : { opacity: 0, x: 20 }}
      animate={{ opacity: 1, x: 0 }}
      exit={reduceMotion ? { opacity: 0 } : { opacity: 0, x: 20 }}
      transition={{ duration: reduceMotion ? 0 : 0.24, ease: [0.22, 1, 0.36, 1] }}
      onAnimationComplete={() => {
        if (present) onEntered();
      }}
    >
      {children}
    </motion.div>
  );
}

export function FooterStatusLabel({ token, disabled, title, children }: {
  token: string; disabled: boolean | null; title?: string; children: React.ReactNode;
}) {
  const controls = useFooterReveal(token, disabled, { opacity: [0, 1], y: [4, 0] }, 0.24);
  return <motion.span initial={false} animate={controls} title={title}>{children}</motion.span>;
}

export function FooterControlsGroup({ token, disabled, children }: {
  token: string; disabled: boolean | null; children: React.ReactNode;
}) {
  const persistent = token === "execution";
  const controls = useFooterReveal(token, disabled || persistent, { opacity: [0, 1], x: [6, 0] }, 0.24);
  // Pause/Continue already enters with the pane and footer. A second reveal
  // makes this persistent control blink, especially when reopening a paused run.
  if (persistent) return <div>{children}</div>;
  return <motion.div initial={false} animate={controls}>{children}</motion.div>;
}

export function FooterProgressLabel({ token, disabled, children }: {
  token: string; disabled: boolean | null; children: React.ReactNode;
}) {
  const controls = useFooterReveal(token, disabled, { opacity: [0, 1] }, 0.32);
  return <motion.span initial={false} animate={controls}>{children}</motion.span>;
}
