import { describe, expect, it } from "vitest";
import {
  ATLAS_HEIGHT,
  ATLAS_WIDTH,
  CELL_SIZE,
  DRAG_THRESHOLD_PX,
  getBackgroundPosition,
  isDragGesture,
  resolveSkinSpritesheet,
} from "../src/windows/Pet";

describe("Phase 0 Experiment 2 - Ported PetWindow atlas & drag logic", () => {
  it("computes sprite atlas background position for idle and active states", () => {
    expect(ATLAS_WIDTH).toBe(512);
    expect(ATLAS_HEIGHT).toBe(256);
    expect(CELL_SIZE).toBe(128);

    expect(getBackgroundPosition("idle", 0, 1)).toBe("0px 0px");
    expect(getBackgroundPosition("idle", 2, 1)).toBe("-256px 0px");
    expect(getBackgroundPosition("active", 1, 0.5)).toBe("-64px -64px");
    expect(getBackgroundPosition("active", 5, 1)).toBe("-128px -128px");
  });

  it("distinguishes click from drag using the movement threshold", () => {
    expect(DRAG_THRESHOLD_PX).toBe(5);
    expect(isDragGesture(10, 10, 12, 12)).toBe(false);
    expect(isDragGesture(10, 10, 10 + 5, 10)).toBe(true);
    expect(isDragGesture(10, 10, 13, 14)).toBe(true);
  });

  it("resolves built-in legal skins and falls back on broken or unknown skin ids", () => {
    const classic = resolveSkinSpritesheet("sentinel-classic");
    expect(classic.fellBack).toBe(false);
    expect(classic.url).toBeTruthy();

    const amber = resolveSkinSpritesheet("sentinel-amber");
    expect(amber.fellBack).toBe(false);
    expect(amber.url).toBeTruthy();
    expect(amber.url).not.toBe(classic.url);

    const broken = resolveSkinSpritesheet("broken-missing-frames");
    expect(broken.fellBack).toBe(true);
    expect(broken.url).toBe(classic.url);
  });
});
