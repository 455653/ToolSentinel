/**
 * Safe Markdown subset renderer (Ch.22):
 * - Disables raw HTML tags (rendered strictly as escaped plain text via React text nodes).
 * - Blocks remote images (`![alt](http...)`) and custom/dangerous protocols (`javascript:`, `data:`, `file:`, `vbscript:`).
 */
import React from "react";

const REMOTE_IMAGE_RE = /!\[([^\]]*)\]\(([^()\s]*(?:\([^()]*\)[^()\s]*)*)\)/g;
const LINK_RE = /\[([^\]]+)\]\(([^()\s]*(?:\([^()]*\)[^()\s]*)*)\)/g;

export function sanitizeMarkdownLine(line: string): string {
  // Replace images with plain alt notice (never load remote or local images from untrusted docs).
  let out = line.replace(REMOTE_IMAGE_RE, (_m, alt: string) => {
    const label = alt.trim() || "图片";
    return `[已隐藏远程/外部图片：${label}]`;
  });

  // Neutralize markdown links so clicking/rendering never navigates or invokes custom protocols.
  out = out.replace(LINK_RE, (_m, text: string, url: string) => {
    const trimmed = url.trim().toLowerCase();
    if (
      trimmed.startsWith("javascript:") ||
      trimmed.startsWith("data:") ||
      trimmed.startsWith("file:") ||
      trimmed.startsWith("vbscript:")
    ) {
      return `${text}（已拦截危险协议链接）`;
    }
    return `${text} (${url.trim()})`;
  });

  return out;
}

export interface SafeMarkdownProps {
  content: string;
}

export const SafeMarkdown: React.FC<SafeMarkdownProps> = ({ content }) => {
  const lines = content.split(/\r?\n/);

  return (
    <div className="safe-markdown">
      {lines.map((rawLine, idx) => {
        const line = sanitizeMarkdownLine(rawLine);
        if (line.trim() === "") {
          return <div key={idx} style={{ height: 6 }} />;
        }
        if (line.startsWith("### ")) {
          return <h4 key={idx}>{line.slice(4)}</h4>;
        }
        if (line.startsWith("## ")) {
          return <h3 key={idx}>{line.slice(3)}</h3>;
        }
        if (line.startsWith("# ")) {
          return <h2 key={idx}>{line.slice(2)}</h2>;
        }
        if (line.startsWith("- ") || line.startsWith("* ")) {
          return (
            <div key={idx} className="md-li">
              • {line.slice(2)}
            </div>
          );
        }
        return (
          <p key={idx} className="md-p">
            {line}
          </p>
        );
      })}
    </div>
  );
};

export default SafeMarkdown;
