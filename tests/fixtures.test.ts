import { describe, expect, it } from "vitest";
import fs from "node:fs";
import path from "node:path";

const EXPECTED_CELLS = [
  "codex/skill",
  "codex/mcp",
  "codex/plugin",
  "codex/agent",
  "codex/command",
  "claude_code/skill",
  "claude_code/mcp",
  "claude_code/plugin",
  "claude_code/agent",
  "claude_code/command",
  "deepseek_harness/skill",
  "deepseek_harness/mcp",
  "deepseek_harness/plugin",
  "deepseek_harness/agent",
  "deepseek_harness/command",
];

describe("Phase 0 - 15-cell synthetic fixture contract", () => {
  it("contains valid expected.json covering all 3 tools x 5 kinds", () => {
    const fixturesRoot = path.resolve(process.cwd(), "fixtures");
    const discoveredCells: string[] = [];

    for (const toolDir of fs.readdirSync(fixturesRoot)) {
      const toolPath = path.join(fixturesRoot, toolDir);
      if (!fs.statSync(toolPath).isDirectory()) continue;
      for (const caseDir of fs.readdirSync(toolPath)) {
        const expectedPath = path.join(toolPath, caseDir, "expected.json");
        if (!fs.existsSync(expectedPath)) continue;
        const parsed = JSON.parse(fs.readFileSync(expectedPath, "utf8")) as {
          cell: string;
          fixtureType: string;
          expectedRecords: unknown[];
        };
        expect(parsed.fixtureType).toBe("synthetic");
        expect(Array.isArray(parsed.expectedRecords)).toBe(true);
        expect(parsed.expectedRecords.length).toBeGreaterThan(0);
        discoveredCells.push(parsed.cell);
      }
    }

    expect(discoveredCells.sort()).toEqual([...EXPECTED_CELLS].sort());
  });
});
