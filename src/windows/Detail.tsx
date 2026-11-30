/**
 * T12: Independent Detail window displaying full EntryView + GuideView,
 * sanitized SafeMarkdown sections, verified `copy_action`, and immediate revocation invalidation.
 */
import React, { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  copyAction,
  getEntry,
  getGuide,
  type ActionView,
  type EntryView,
  type GuideView,
} from "../ipc/client";
import SafeMarkdown from "../components/SafeMarkdown";

export const DetailWindow: React.FC = () => {
  const [entryId, setEntryId] = useState<string | null>(null);
  const [entry, setEntry] = useState<EntryView | null>(null);
  const [guide, setGuide] = useState<GuideView | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copyMsg, setCopyMsg] = useState<string | null>(null);

  const loadEntry = useCallback(async (id: string) => {
    setErrorMsg(null);
    setCopyMsg(null);
    try {
      const [e, g] = await Promise.all([getEntry(id), getGuide(id)]);
      setEntry(e);
      setGuide(g);
    } catch (err) {
      setEntry(null);
      setGuide(null);
      const msg =
        typeof err === "object" && err !== null && "message" in err
          ? String((err as { message: string }).message)
          : String(err);
      setErrorMsg(`无法读取条目（可能所属目录已撤销授权）：${msg}`);
    }
  }, []);

  useEffect(() => {
    const u1 = listen<{ entryId: string }>("detail_select_entry", (ev) => {
      setEntryId(ev.payload.entryId);
      void loadEntry(ev.payload.entryId);
    });
    const u2 = listen("catalog_changed", () => {
      if (entryId) {
        void loadEntry(entryId);
      }
    });
    return () => {
      void u1.then((f) => f());
      void u2.then((f) => f());
    };
  }, [entryId, loadEntry]);

  const handleCopy = async (act: ActionView) => {
    if (!entry) return;
    setCopyMsg(null);
    try {
      const res = await copyAction(act.actionId, entry.revision);
      setCopyMsg(`已逐字复制到剪贴板：${res.text}`);
    } catch (err) {
      const msg =
        typeof err === "object" && err !== null && "message" in err
          ? String((err as { message: string }).message)
          : String(err);
      setCopyMsg(`复制失败：${msg}`);
    }
  };

  return (
    <main className="surface-page">
      <h1>ToolSentinel 独立详情与使用指南</h1>
      {errorMsg && <div className="error-box">{errorMsg}</div>}
      {copyMsg && <div className="toast">{copyMsg}</div>}

      {!entry || !guide ? (
        <p className="muted">请在快捷面板中选择一个条目以查看详细指南。</p>
      ) : (
        <>
          <section className="card">
            <div className="entry-top">
              <strong>{entry.name}</strong>
              <span className="badge">{entry.tool}</span>
              <span className="badge">{entry.kind}</span>
              <span className="badge">{entry.scope}</span>
              <span className="badge">状态: {entry.enabled}</span>
              <span className="badge">修订: {entry.revision}</span>
            </div>
            <p style={{ margin: "8px 0 4px" }}>{entry.summary}</p>
            <p className="muted">本地来源：{entry.locator}</p>
          </section>

          <section className="card">
            <h2>可复制动作（仅写入剪贴板，不代发终端）</h2>
            {entry.actions.length === 0 ? (
              <p className="muted">当前条目无可直接复制的调用动作。</p>
            ) : (
              entry.actions.map((act) => (
                <div key={act.actionId} className="action-row">
                  <div>
                    <div className="muted">
                      类型：{act.kind} · 目标界面：{act.surface} · 规则：{act.ruleRef}
                    </div>
                    <code className="action-preview">{act.text}</code>
                  </div>
                  {act.copyable ? (
                    <button type="button" onClick={() => void handleCopy(act)}>
                      {act.kind === "host_input" ? "复制调用文本" : "复制示例提示词"}
                    </button>
                  ) : (
                    <span className="muted">仅供阅读</span>
                  )}
                </div>
              ))
            )}
          </section>

          {guide.sections.map((sec) => (
            <section key={sec.position} className="card">
              <h2>{sec.title}</h2>
              <SafeMarkdown content={sec.body} />
              <p className="muted" style={{ marginTop: 6 }}>
                证据来源：{sec.origin} · {sec.reference}
              </p>
            </section>
          ))}

          <section className="card">
            <h2>证据与分类依据</h2>
            <ul className="plain-list">
              {entry.tags.map((t) => (
                <li key={`${t.tag}-${t.ruleId}`}>
                  标签 <strong>{t.tag}</strong>：{t.reason}（{t.ruleId}）
                </li>
              ))}
              {entry.evidence.map((ev) => (
                <li key={ev.id}>
                  证据 [{ev.origin}]：{ev.reference}
                </li>
              ))}
            </ul>
          </section>
        </>
      )}
    </main>
  );
};

export default DetailWindow;
