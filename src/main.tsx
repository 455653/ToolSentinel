import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import PetWindow from "./windows/Pet";
import PanelWindow from "./windows/Panel";
import DetailWindow from "./windows/Detail";
import SettingsWindow from "./windows/Settings";
import "./styles.css";

function resolveWindowComponent(label: string): React.ReactElement {
  switch (label) {
    case "pet":
      return <PetWindow />;
    case "panel":
      return <PanelWindow />;
    case "detail":
      return <DetailWindow />;
    case "settings":
      return <SettingsWindow />;
    default:
      return <PanelWindow />;
  }
}

let windowLabel = "pet";
try {
  windowLabel = getCurrentWindow().label;
} catch {
  // Fallback for non-Tauri browser preview
  const params = new URLSearchParams(window.location.search);
  windowLabel = params.get("window") ?? "pet";
}

if (windowLabel === "pet") {
  document.documentElement.classList.add("pet-transparent");
}

class WindowErrorBoundary extends React.Component<
  { windowLabel: string; children: React.ReactNode },
  { error: string | null }
> {
  constructor(props: { windowLabel: string; children: React.ReactNode }) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(err: unknown) {
    return { error: err instanceof Error ? err.message : String(err) };
  }

  render() {
    if (this.state.error) {
      return (
        <main className="surface-page">
          <h1>ToolSentinel ({this.props.windowLabel}) 渲染异常</h1>
          <div className="error-box">{this.state.error}</div>
        </main>
      );
    }
    return this.props.children;
  }
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <WindowErrorBoundary windowLabel={windowLabel}>
      {resolveWindowComponent(windowLabel)}
    </WindowErrorBoundary>
  </React.StrictMode>,
);
