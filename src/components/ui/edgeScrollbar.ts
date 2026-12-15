import type { PointerEvent as ReactPointerEvent } from "react";
import { isScrollbarPointer } from "../../services/transcriptScroll";

// Native thumb:hover misses the empty track; container:hover includes all the content.
function updateTrackHover({ currentTarget, target, nativeEvent }: ReactPointerEvent<HTMLElement>) {
  // Reveal before the pointer reaches the resize handle. Overlay scrollbars
  // can report the underlying card as the target even over the track itself.
  const nearTrack = currentTarget.dataset.edgeScrollbar === "sidebar"
    ? nativeEvent.clientX >= currentTarget.getBoundingClientRect().right - 24
    : target === currentTarget && isScrollbarPointer(currentTarget, nativeEvent);
  currentTarget.toggleAttribute("data-scrollbar-hover", nativeEvent.pointerType !== "touch" &&
    nearTrack && currentTarget.scrollHeight > currentTarget.clientHeight);
}

function clearTrackHover({ currentTarget }: ReactPointerEvent<HTMLElement>) {
  currentTarget.removeAttribute("data-scrollbar-hover");
}

export const edgeScrollbarProps = {
  "data-edge-scrollbar": "",
  onPointerMove: updateTrackHover,
  onPointerUp: updateTrackHover,
  onPointerLeave: clearTrackHover,
  onPointerCancel: clearTrackHover,
};

export const sidebarScrollbarProps = {
  ...edgeScrollbarProps,
  "data-edge-scrollbar": "sidebar",
  onPointerEnter: updateTrackHover,
};

// The title bar, split handle and floating composer can all cover the track.
// Observe the entire column in capture phase without intercepting clicks or drags.
export function observeWorkbenchScrollbar(scroller: HTMLElement) {
  const workbench = scroller.closest(".workbench") ?? scroller;
  const clear = () => scroller.removeAttribute("data-scrollbar-hover");
  const update = ({ clientX, clientY, pointerType }: PointerEvent) => {
    const { right } = scroller.getBoundingClientRect();
    if (pointerType === "touch" || clientX < right - 18 || clientX > right) return clear();
    const { top, bottom } = workbench.getBoundingClientRect();
    scroller.toggleAttribute("data-scrollbar-hover", clientY >= top && clientY <= bottom &&
      scroller.scrollHeight > scroller.clientHeight);
  };
  const controller = new AbortController();
  const { signal } = controller;
  window.addEventListener("pointerover", update, { capture: true, signal });
  window.addEventListener("pointermove", update, { capture: true, signal });
  window.addEventListener("pointerup", update, { capture: true, signal });
  window.addEventListener("pointercancel", clear, { capture: true, signal });
  document.documentElement.addEventListener("pointerleave", clear, { signal });
  window.addEventListener("blur", clear, { signal });
  return () => {
    controller.abort();
    clear();
  };
}
