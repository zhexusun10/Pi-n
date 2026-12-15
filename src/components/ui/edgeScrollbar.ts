import type { PointerEvent } from "react";
import { isScrollbarPointer } from "../../services/transcriptScroll";

// Native thumb:hover misses the empty track; container:hover includes all the content.
function updateTrackHover({ currentTarget, target, nativeEvent }: PointerEvent<HTMLElement>) {
  // Reveal before the pointer reaches the resize handle. Overlay scrollbars
  // can report the underlying card as the target even over the track itself.
  const nearTrack = currentTarget.dataset.edgeScrollbar === "sidebar"
    ? nativeEvent.clientX >= currentTarget.getBoundingClientRect().right - 24
    : target === currentTarget && isScrollbarPointer(currentTarget, nativeEvent);
  currentTarget.toggleAttribute("data-scrollbar-hover", nativeEvent.pointerType !== "touch" &&
    nearTrack && currentTarget.scrollHeight > currentTarget.clientHeight);
}

function clearTrackHover({ currentTarget }: PointerEvent<HTMLElement>) {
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
