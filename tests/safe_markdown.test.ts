import { describe, expect, it } from "vitest";
import { sanitizeMarkdownLine } from "../src/components/SafeMarkdown";

describe("Phase 1F - SafeMarkdown sanitizer", () => {
  it("blocks remote images and custom/dangerous protocols", () => {
    expect(sanitizeMarkdownLine("![tracker](https://evil.invalid/pixel.png)")).toBe(
      "[已隐藏远程/外部图片：tracker]",
    );
    expect(sanitizeMarkdownLine("[click](javascript:alert(1))")).toBe(
      "click（已拦截危险协议链接）",
    );
    expect(sanitizeMarkdownLine("[local](file:///C:/Windows/win.ini)")).toBe(
      "local（已拦截危险协议链接）",
    );
    expect(sanitizeMarkdownLine("[docs](https://example.com/guide)")).toBe(
      "docs (https://example.com/guide)",
    );
  });
});
