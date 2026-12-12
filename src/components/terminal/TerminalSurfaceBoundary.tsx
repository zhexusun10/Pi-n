import { Component, lazy, Suspense, type ComponentProps } from "react";
import { t } from "../../i18n";
import type { XtermSurface } from "./XtermSurface";

type Props = ComponentProps<typeof XtermSurface> & { onFailure: () => void };

/** Each PTY instance gets its own error boundary and a fresh import on restart. */
export class TerminalSurfaceBoundary extends Component<Props> {
  state = { failed: false };
  private readonly Surface = lazy(() => import("./XtermSurface"));

  static getDerivedStateFromError() { return { failed: true }; }

  componentDidCatch(error: Error) {
    console.error("Could not open terminal surface", error);
    this.props.onFailure();
  }

  render() {
    if (this.state.failed) return null;
    const { onFailure, ...props } = this.props;
    return (
      <Suspense fallback={<div className="workspace-terminal-loading">{t("正在启动终端…")}</div>}>
        <this.Surface {...props} />
      </Suspense>
    );
  }
}
