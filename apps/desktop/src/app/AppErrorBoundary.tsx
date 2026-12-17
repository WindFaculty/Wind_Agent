import { Component, type ErrorInfo, type ReactNode } from "react";
import { vi } from "../i18n/vi";

type State = { failed: boolean; loop: boolean; component?: string };

/** Keep a recovery action visible even when React unmounts the workspace. */
export class AppErrorBoundary extends Component<{ children: ReactNode }, State> {
  state: State = { failed: false, loop: false };

  static getDerivedStateFromError(error: unknown): State {
    return {
      failed: true,
      loop: error instanceof Error && error.message.includes("Maximum update depth exceeded"),
    };
  }

  componentDidCatch(_error: unknown, info: ErrorInfo) {
    if (import.meta.env.DEV) {
      const component = info.componentStack?.match(/\bat (\w+)/)?.[1];
      if (component) this.setState({ component });
    }
  }

  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <main className="start-screen" role="alert">
        <div className="start-card">
          <h1>{vi.app.title}</h1>
          <p className="error-text">{vi.app.renderFailed}</p>
          {this.state.loop ? <p>{vi.app.renderLoop}</p> : null}
          {this.state.component ? <p><code>{this.state.component}</code></p> : null}
          <button type="button" className="primary" onClick={() => window.location.reload()}>
            {vi.app.reload}
          </button>
        </div>
      </main>
    );
  }
}
