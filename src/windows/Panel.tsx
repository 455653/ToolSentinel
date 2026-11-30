/**
 * T12: Quick Panel connected to 1E SQLite index & 1F verified `copy_action`.
 * Supports IME-safe keyboard navigation (ArrowUp/Down, Enter -> detail, Tab -> copy, Esc -> hide),
 * tool/kind filters, stale/error indicators, and mode-switch state preservation.
 */
import React, { useCallback, useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import {
  copyAction,
  openDetail,
  searchEntries,
  type SearchEntryItem,
} from "../ipc/client";

const TOOL_OPTIONS = [
  { id: "codex", label: "Codex" },
  { id: "claude_code", label: "Claude Code" },
  { id: "deepseek_harness", label: "DSH" },
];

const KIND_OPTIONS = [
  { id: "skill", label: "Skills" },
  { id: "mcp", label: "MCP" },
  { id: "plugin", label: "Plugins" },
  { id: "agent", label: "Agents" },
  { id: "command", label: "Commands" },
];

export const PanelWindow: React.FC = () => {
  const [query, setQuery] = useState("");
  const [tools, setTools] = useState<string[]>([]);
  const [kinds, setKinds] = useState<string[]>([]);
  const [items, setItems] = useState<SearchEntryItem[]>([]);
  const [revision, setRevision] = useState("0");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [loading, setLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copyToast, setCopyToast] = useState<string | null>(null);
  const isComposingRef = useRef(false);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const runSearch = useCallback(
    async (q: string, tFilter: string[], kFilter: string[]) => {
      setLoading(true);
      setErrorMsg(null);
      try {
        const res = await searchEntries({
          query: q,
          tools: tFilter,
          kinds: kFilter,
          scopeIds: [],
          tags: [],
          cursor: null,
          pageSize: 30,
        });
        setItems(res.items);
        setRevision(res.revision);
        setSelectedIndex((prev) =>
          res.items.length === 0 ? 0 : Math.min(prev, res.items.length - 1),
        );
      } catch (err) {
        setErrorMsg(`检索失败：${typeof err === "string" ? err : JSON.stringify(err)}`);
      } finally {
        setLoading(false);
      }
    },
    [],
  );

  useEffect(() => {
    void runSearch(query, tools, kinds);
  }, [query, tools, kinds, runSearch]);

  useEffect(() => {
    const u1 = listen("panel_focus_search", () => {
      window.setTimeout(() => {
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }, 30);
    });
    const u2 = listen("catalog_changed", () => {
      void runSearch(query, tools, kinds);
    });
    return () => {
      void u1.then((f) => f());
      void u2.then((f) => f());
    };
  }, [query, tools, kinds, runSearch]);

  const toggleFilter = (
    val: string,
    setter: React.Dispatch<React.SetStateAction<string[]>>,
  ) => {
    setter((prev) =>
      prev.includes(val) ? prev.filter((x) => x !== val) : [...prev, val],
    );
  };

  const handleCopy = async (item: SearchEntryItem) => {
    if (!item.primaryAction) return;
    setCopyToast(null);
    try {
      const res = await copyAction(item.primaryAction.actionId, revision);
      setCopyToast(`已复制到剪贴板：${res.text}`);
      window.setTimeout(() => setCopyToast(null), 2600);
    } catch (err) {
      const msg =
        typeof err === "object" && err !== null && "message" in err
          ? String((err as { message: string }).message)
          : String(err);
      setCopyToast(`复制被拒或失败：${msg}`);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // IME composition guard: never hijack Enter while selecting Chinese candidates!
    if (isComposingRef.current || e.nativeEvent.isComposing) {
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      void getCurrentWindow().hide();
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIndex((prev) =>
        items.length === 0 ? 0 : (prev + 1) % items.length,
      );
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIndex((prev) =>
        items.length === 0 ? 0 : (prev - 1 + items.length) % items.length,
      );
      return;
    }
    if (e.key === "Enter" && items[selectedIndex]) {
      e.preventDefault();
      void openDetail(items[selectedIndex].entryId);
    }
  };

  const selected = items[selectedIndex] ?? null;

  return (
    <main className="surface-page panel-layout" onKeyDown={handleKeyDown}>
      <header className="panel-header">
        <input
          ref={searchInputRef}
          type="text"
          className="search-input"
          value={query}
          placeholder="搜索本地扩展（如：取证、前端、ctf-）…"
          aria-label="搜索本地扩展"
          onCompositionStart={() => {
            isComposingRef.current = true;
          }}
          onCompositionEnd={() => {
            isComposingRef.current = false;
          }}
          onChange={(e) => setQuery(e.target.value)}
        />
        <span className="rev-badge">rev {revision}</span>
      </header>

      <div className="filter-bar">
        {TOOL_OPTIONS.map((t) => (
          <button
            key={t.id}
            type="button"
            className={`chip ${tools.includes(t.id) ? "active" : ""}`}
            onClick={() => toggleFilter(t.id, setTools)}
          >
            {t.label}
          </button>
        ))}
        <span className="divider" />
        {KIND_OPTIONS.map((k) => (
          <button
            key={k.id}
            type="button"
            className={`chip ${kinds.includes(k.id) ? "active" : ""}`}
            onClick={() => toggleFilter(k.id, setKinds)}
          >
            {k.label}
          </button>
        ))}
      </div>

      {copyToast && <div className="toast">{copyToast}</div>}
      {errorMsg && <div className="error-box">{errorMsg}</div>}

      <section className="result-list" aria-label="检索结果">
        {loading && items.length === 0 ? (
          <p className="muted">检索中…</p>
        ) : items.length === 0 ? (
          <div className="empty-state">
            <p>未找到匹配的已授权扩展。</p>
            {(tools.length > 0 || kinds.length > 0 || query.trim() !== "") && (
              <button
                type="button"
                onClick={() => {
                  setQuery("");
                  setTools([]);
                  setKinds([]);
                }}
              >
                清空搜索与筛选
              </button>
            )}
          </div>
        ) : (
          items.map((item, idx) => {
            const isSelected = idx === selectedIndex;
            return (
              <article
                key={item.entryId}
                className={`entry-card ${isSelected ? "selected" : ""}`}
                onClick={() => setSelectedIndex(idx)}
              >
                <div className="entry-top">
                  <strong>{item.name}</strong>
                  <span className="badge">{item.tool}</span>
                  <span className="badge">{item.kind}</span>
                  <span className="badge">{item.scope}</span>
                  {item.freshness !== "fresh" && (
                    <span className="badge stale">已过期 ({item.freshness})</span>
                  )}
                </div>
                <p className="entry-summary">{item.summary}</p>
                <div className="entry-meta">
                  <span>命中：{item.matchReason}</span>
                  <span>来源：{item.locator}</span>
                </div>
                <div className="entry-actions">
                  <button
                    type="button"
                    className="btn-secondary"
                    onClick={(e) => {
                      e.stopPropagation();
                      void openDetail(item.entryId);
                    }}
                  >
                    详细指南 (Enter)
                  </button>
                  {item.primaryAction && item.primaryAction.copyable ? (
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleCopy(item);
                      }}
                    >
                      {item.primaryAction.kind === "host_input"
                        ? `复制调用 (${item.primaryAction.surface}): ${item.primaryAction.text}`
                        : "复制示例提示词"}
                    </button>
                  ) : (
                    <span className="muted">需在宿主内确认用法</span>
                  )}
                </div>
              </article>
            );
          })
        )}
      </section>

      {selected && (
        <footer className="panel-footer muted">
          ↑↓ 选择 · Enter 打开独立详情 · Tab 聚焦复制 · Esc 关闭面板
        </footer>
      )}
    </main>
  );
};

export default PanelWindow;
