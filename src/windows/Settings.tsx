import React, { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  getCatalogInfo,
  getUiSettings,
  getWindowIdentity,
  listRoots,
  pickRoot,
  recoverPetWindow,
  removeRoot,
  setDisplayMode,
  startScan,
  type AuthorizedRoot,
  type CatalogInfo,
  type DisplayMode,
  type WindowIdentity,
} from "../ipc/client";

export const SettingsWindow: React.FC = () => {
  const [identity, setIdentity] = useState<WindowIdentity | null>(null);
  const [catalogInfo, setCatalogInfo] = useState<CatalogInfo | null>(null);
  const [roots, setRoots] = useState<AuthorizedRoot[]>([]);
  const [displayMode, setMode] = useState<DisplayMode>("pet");
  const [status, setStatus] = useState<string>("");

  const refreshAll = () => {
    void getCatalogInfo().then(setCatalogInfo).catch((e) => setStatus(String(e)));
    void listRoots().then(setRoots).catch((e) => setStatus(String(e)));
    void getUiSettings()
      .then((s) => setMode(s.displayMode))
      .catch(() => {});
  };

  useEffect(() => {
    void getWindowIdentity().then(setIdentity).catch(() => {});
    refreshAll();
    const u1 = listen<{ displayMode: DisplayMode }>("ui_mode_changed", (ev) => {
      setMode(ev.payload.displayMode);
    });
    const u2 = listen("catalog_changed", () => refreshAll());
    return () => {
      void u1.then((f) => f());
      void u2.then((f) => f());
    };
  }, []);

  const handlePickProjectRoot = () => {
    void pickRoot("project")
      .then((root) => {
        if (root) {
          setStatus(`已授权只读项目目录：${root.displayPath} (ID=${root.id})`);
          refreshAll();
        } else {
          setStatus("已取消选择目录。");
        }
      })
      .catch((err) => setStatus(`授权失败：${JSON.stringify(err)}`));
  };

  const handlePickGlobalRoot = () => {
    void pickRoot("global")
      .then((root) => {
        if (root) {
          setStatus(`已授权只读宿主配置目录：${root.displayPath} (ID=${root.id})`);
          refreshAll();
        } else {
          setStatus("已取消选择目录。");
        }
      })
      .catch((err) => setStatus(`授权失败：${JSON.stringify(err)}`));
  };

  const handleRemoveRoot = (rootId: string) => {
    void removeRoot(rootId)
      .then((res) => {
        setStatus(`已撤销目录 ID=${res.removedRootId}，新修订号=${res.revision}`);
        refreshAll();
      })
      .catch((err) => setStatus(`撤销失败：${JSON.stringify(err)}`));
  };

  const handleScanAll = () => {
    if (roots.length === 0) {
      setStatus("请先通过原生选择器添加至少一个只读目录。");
      return;
    }
    setStatus("正在离线只读扫描已授权目录…");
    void startScan({
      rootIds: roots.map((r) => r.id),
      hostVersionHints: {
        codex: "codex-cli-0.169.1",
        claude_code: "claude-code-2.1.105",
      },
    })
      .then((res) => {
        setStatus(`扫描完成：job=${res.jobId} (reused=${res.reused})`);
        refreshAll();
      })
      .catch((err) => setStatus(`扫描失败：${JSON.stringify(err)}`));
  };

  const handleToggleMode = () => {
    const next: DisplayMode = displayMode === "pet" ? "ball" : "pet";
    void setDisplayMode(next)
      .then((saved) => {
        setMode(saved);
        setStatus(`已切换为：${saved === "pet" ? "动画桌宠" : "极简悬浮球"}`);
      })
      .catch((err) => setStatus(`切换失败：${String(err)}`));
  };

  return (
    <main className="surface-page">
      <h1>ToolSentinel 设置</h1>
      <p className="muted">
        当前窗口：<code>{identity?.label ?? "settings"}</code> · 当前形态：
        <strong>{displayMode === "pet" ? "动画桌宠" : "极简悬浮球"}</strong>
      </p>

      <section className="card">
        <h2>应用自有 SQLite 目录库</h2>
        {catalogInfo ? (
          <pre className="output">{JSON.stringify(catalogInfo, null, 2)}</pre>
        ) : (
          <p className="muted">加载中...</p>
        )}
      </section>

      <section className="card">
        <h2>已授权只读目录与扫描</h2>
        <div className="row" style={{ marginBottom: 10 }}>
          <button type="button" onClick={handlePickProjectRoot}>
            添加项目目录（原生选择器）
          </button>
          <button type="button" onClick={handlePickGlobalRoot}>
            添加宿主配置目录（全局/如 .dsh）
          </button>
          <button type="button" onClick={handleScanAll}>
            立即扫描已授权目录
          </button>
          <button type="button" onClick={refreshAll}>
            刷新
          </button>
        </div>
        <p className="muted" style={{ marginTop: 0, marginBottom: 10 }}>
          项目目录用于扫描 <code>.agents/skills</code>、<code>.claude/</code>、
          <code>.codex/</code>、<code>.dsh/</code>；宿主配置目录用于直接授权如{" "}
          <code>.dsh</code> 等全局配置根（全程只读，不读取凭据或会话文件）。
        </p>
        {roots.length === 0 ? (
          <p className="muted">尚未授权任何目录。</p>
        ) : (
          <ul className="plain-list">
            {roots.map((r) => (
              <li key={r.id} className="root-row">
                <span>
                  [{r.role}] #{r.id} · {r.displayPath}
                </span>
                <button type="button" onClick={() => handleRemoveRoot(r.id)}>
                  撤销授权
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card">
        <h2>桌宠与悬浮球</h2>
        <div className="row">
          <button type="button" onClick={handleToggleMode}>
            切换形态（当前：{displayMode === "pet" ? "桌宠" : "悬浮球"}）
          </button>
          <button
            type="button"
            onClick={() =>
              void recoverPetWindow()
                .then(() => setStatus("已将桌宠找回到主屏可见区域。"))
                .catch((e) => setStatus(String(e)))
            }
          >
            找回桌宠
          </button>
        </div>
        {status && <pre className="output">{status}</pre>}
      </section>
    </main>
  );
};

export default SettingsWindow;
