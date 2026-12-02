/**
 * T12: Dual-mode Pet / Floating Ball window (`pet` | `ball`).
 * Independent port of `xiangking/agent-pet@de49036` (`src/PetWindow.jsx`, MIT License)
 * with project-original SVG spritesheet, zero WebSocket/host monitoring, drag threshold,
 * reduced-motion & hidden-window animation pause, and tray/settings mode sync.
 */
import React, { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import spritesheetUrl from "../assets/sentinel-pet-spritesheet.svg";
import amberSpritesheetUrl from "../assets/sentinel-amber-spritesheet.svg";
import {
  getSkinSettings,
  getUiSettings,
  openPanel,
  setDisplayMode,
  type DisplayMode,
  type ReducedMotionMode,
  type SkinSettingsState,
} from "../ipc/client";

export function resolveSkinSpritesheet(skinId: string): {
  url: string;
  fellBack: boolean;
} {
  if (skinId === "sentinel-amber") {
    return { url: amberSpritesheetUrl, fellBack: false };
  }
  if (skinId === "sentinel-classic") {
    return { url: spritesheetUrl, fellBack: false };
  }
  // Any unknown or broken skin safely falls back to the built-in default spritesheet.
  return { url: spritesheetUrl, fellBack: true };
}

export type PetVisualState = "idle" | "active";

export const ATLAS_WIDTH = 512;
export const ATLAS_HEIGHT = 256;
export const CELL_SIZE = 128;
export const FRAMES_PER_ROW = 4;
export const DRAG_THRESHOLD_PX = 5;

const STATE_ROW: Record<PetVisualState, number> = {
  idle: 0,
  active: 1,
};

export function getBackgroundPosition(
  state: PetVisualState,
  frame: number,
  petScale: number,
): string {
  const safeFrame = ((frame % FRAMES_PER_ROW) + FRAMES_PER_ROW) % FRAMES_PER_ROW;
  const row = STATE_ROW[state];
  const x = -safeFrame * CELL_SIZE * petScale;
  const y = -row * CELL_SIZE * petScale;
  return `${x}px ${y}px`;
}

export function isDragGesture(
  startX: number,
  startY: number,
  currentX: number,
  currentY: number,
): boolean {
  const dx = currentX - startX;
  const dy = currentY - startY;
  return Math.hypot(dx, dy) >= DRAG_THRESHOLD_PX;
}

export interface PetSpriteViewProps {
  bubbleText: string;
  currentState: PetVisualState;
  currentFrame: number;
  displayMode?: DisplayMode;
  petScale?: number;
  spritesheet?: string | null;
  onSpriteClick?: () => void;
  onDragStart?: () => void;
}

export const PetSpriteView: React.FC<PetSpriteViewProps> = ({
  bubbleText,
  currentState,
  currentFrame,
  displayMode = "pet",
  petScale = 0.85,
  spritesheet = spritesheetUrl,
  onSpriteClick,
  onDragStart,
}) => {
  const displaySize = Math.round(CELL_SIZE * petScale);
  const pointerStart = useRef<{ x: number; y: number } | null>(null);
  const dragging = useRef(false);

  const handlePointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    pointerStart.current = { x: event.clientX, y: event.clientY };
    dragging.current = false;
  };

  const handlePointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!pointerStart.current || dragging.current) return;
    if (
      isDragGesture(
        pointerStart.current.x,
        pointerStart.current.y,
        event.clientX,
        event.clientY,
      )
    ) {
      dragging.current = true;
      pointerStart.current = null;
      onDragStart?.();
    }
  };

  const handlePointerUp = () => {
    const wasDragging = dragging.current;
    pointerStart.current = null;
    dragging.current = false;
    if (!wasDragging) {
      onSpriteClick?.();
    }
  };

  return (
    <div
      className="pet-container"
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
    >
      {bubbleText && displayMode === "pet" && (
        <div className="pet-bubble">{bubbleText}</div>
      )}
      {displayMode === "ball" ? (
        <div
          className={`floating-ball ${currentState === "active" ? "active" : ""}`}
          role="button"
          tabIndex={0}
          aria-label="ToolSentinel 悬浮球（点击打开面板，拖动移动）"
          title="ToolSentinel 悬浮球：点击搜索扩展，拖动移动"
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onSpriteClick?.();
            }
          }}
        >
          <span className="ball-title">TS</span>
          <span className="ball-sub">搜索</span>
        </div>
      ) : spritesheet ? (
        <div
          className="pet-sprite"
          role="button"
          tabIndex={0}
          aria-label="ToolSentinel 桌宠（拖动移动，点击打开面板）"
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onSpriteClick?.();
            }
          }}
          style={{
            backgroundImage: `url("${spritesheet.replace(/"/g, "%22")}")`,
            backgroundPosition: getBackgroundPosition(
              currentState,
              currentFrame,
              petScale,
            ),
            backgroundSize: `${ATLAS_WIDTH * petScale}px ${ATLAS_HEIGHT * petScale}px`,
            width: displaySize,
            height: displaySize,
          }}
        />
      ) : (
        <div className="pet-fallback" style={{ width: displaySize, height: displaySize }}>
          未加载精灵图
        </div>
      )}
    </div>
  );
};

export const PetWindow: React.FC = () => {
  const [displayMode, setMode] = useState<DisplayMode>("pet");
  const [activeSkinId, setActiveSkinId] = useState<string>("sentinel-classic");
  const [reducedMotion, setReducedMotion] = useState<ReducedMotionMode>("system");
  const [visualState, setVisualState] = useState<PetVisualState>("idle");
  const [frame, setFrame] = useState(0);
  const [bubble, setBubble] = useState("点击搜扩展 · 拖动移动");
  const [paused, setPaused] = useState(false);

  useEffect(() => {
    void getUiSettings()
      .then((s) => setMode(s.displayMode))
      .catch(() => {});
    void getSkinSettings()
      .then((s) => {
        setActiveSkinId(s.activeSkinId);
        setReducedMotion(s.reducedMotion);
      })
      .catch(() => {});

    const unlistenMode = listen<{ displayMode: DisplayMode }>(
      "ui_mode_changed",
      (ev) => {
        setMode(ev.payload.displayMode);
      },
    );
    const unlistenSkin = listen<SkinSettingsState>("ui_skin_changed", (ev) => {
      setActiveSkinId(ev.payload.activeSkinId);
      setReducedMotion(ev.payload.reducedMotion);
    });

    const onVisibility = () => setPaused(document.hidden);
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      void unlistenMode.then((u) => u());
      void unlistenSkin.then((u) => u());
    };
  }, []);

  useEffect(() => {
    const osReduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const shouldReduce =
      reducedMotion === "reduce" || (reducedMotion === "system" && osReduced);
    if (shouldReduce || paused || displayMode === "ball") {
      setFrame(0);
      return;
    }
    const timer = window.setInterval(() => {
      setFrame((prev) => (prev + 1) % FRAMES_PER_ROW);
    }, 340);
    return () => window.clearInterval(timer);
  }, [paused, displayMode, reducedMotion]);

  const handleDragStart = () => {
    setVisualState("active");
    setBubble("拖动中…可从托盘找回");
    void getCurrentWindow()
      .startDragging()
      .finally(() => {
        setVisualState("idle");
      });
  };

  const handleOpenPanel = () => {
    setVisualState("active");
    setBubble("正在打开面板…");
    void openPanel()
      .then(() => {
        setBubble("面板已展开");
      })
      .catch((err) => {
        setBubble(`打开失败: ${String(err)}`);
      })
      .finally(() => {
        window.setTimeout(() => setVisualState("idle"), 700);
      });
  };

  const handleToggleMode = (e: React.MouseEvent) => {
    e.stopPropagation();
    const next: DisplayMode = displayMode === "pet" ? "ball" : "pet";
    void setDisplayMode(next)
      .then(setMode)
      .catch(() => {});
  };

  const skinAsset = resolveSkinSpritesheet(activeSkinId);

  return (
    <div className="pet-root">
      <PetSpriteView
        bubbleText={bubble}
        currentState={visualState}
        currentFrame={frame}
        displayMode={displayMode}
        spritesheet={skinAsset.url}
        onSpriteClick={handleOpenPanel}
        onDragStart={handleDragStart}
      />
      <div className="pet-actions">
        <button
          type="button"
          className="pet-mini-btn"
          onPointerDown={(e) => e.stopPropagation()}
          onClick={handleToggleMode}
        >
          {displayMode === "pet" ? "切悬浮球" : "切桌宠"}
        </button>
      </div>
    </div>
  );
};

export default PetWindow;
