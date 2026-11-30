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

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{resolveWindowComponent(windowLabel)}</React.StrictMode>,
);
