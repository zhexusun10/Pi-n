import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { cubicBezier, useReducedMotion } from "motion/react";
import { observeElementResize } from "../services/sharedResizeObserver";
import { quantizeTargetStep, scrollPixelStep } from "../services/pixelQuantization";
import { notifyTranscriptContentGrowth } from "../services/transcriptScroll";

const easeReveal = cubicBezier(0.25, 1, 0.5, 1);
const REVEAL_DURATION_MS = 340;

/** Grow a new card and advance the following viewport in the same frame.
 * A CSS-driven grid track can grow before the resize observer re-pins the
 * conversation, briefly pushing Working… below its resting position. */
export function CardReveal({ animate, children }: { animate: boolean; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [settled, setSettled] = useState(!animate);
  const reduceMotion = useReducedMotion();
  const entering = animate && !settled;

  useLayoutEffect(() => {
    const reveal = ref.current;
    if (!reveal || !entering) return;
    if (reduceMotion || reveal.closest(".conversation-preparing")) {
      setSettled(true);
      return;
    }
    const child = reveal.firstElementChild as HTMLElement | null;
    if (!child) return;

    let targetHeight = 0;
    const measure = () => {
      // scrollHeight excludes the borders, including while the grid track is squashed.
      targetHeight = Math.round(child.scrollHeight + child.offsetHeight - child.clientHeight);
    };
    measure();
    const unobserve = Array.from(child.children, part => observeElementResize(part, measure));

    const step = scrollPixelStep();
    let start: number | undefined;
    let previousHeight = 0;
    const frame = (now: number) => {
      start ??= now;
      const progress = Math.min(1, (now - start) / REVEAL_DURATION_MS);
      const height = quantizeTargetStep(targetHeight, easeReveal(progress), step);
      if (height !== previousHeight) {
        previousHeight = height;
        reveal.style.setProperty("--card-reveal-height", `${height}px`);
        notifyTranscriptContentGrowth(reveal, { syncOnly: true });
      }
      if (progress < 1) raf = requestAnimationFrame(frame);
      else setSettled(true);
    };
    let raf = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(raf);
      for (const stop of unobserve) stop();
      reveal.style.removeProperty("--card-reveal-height");
    };
  }, [entering, reduceMotion]);

  return <div ref={ref} className={`card-reveal${entering ? " entering" : ""}`}>{children}</div>;
}
