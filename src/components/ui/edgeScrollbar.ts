import type { PointerEvent } from "react";
import { isScrollbarPointer } from "../../services/transcriptScroll";

// Native thumb:hover misses the empty track; container:hover includes all the content.
function updateTrackHover({ currentTarget, target, nativeEvent }: PointerEvent<HTMLElement>) {
  const overTrack = target === currentTarget && nativeEvent.pointerType !== "touch" &&
    isScrollbarPointer(currentTarget, nativeEvent) && currentTarget.scrollHeight > currentTarget.clientHeight;
  currentTarget.toggleAttribute("data-scrollbar-hover", overTrack);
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
