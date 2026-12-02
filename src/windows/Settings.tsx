import React, { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  clearUsageHistory,
  getCatalogInfo,
  getHotkeyState,
  getSkinSettings,
  getUiSettings,
  getUsageOverview,
  getWindowIdentity,
  listRoots,
  listWatchStatuses,
  pickRoot,
  recoverPetWindow,
  removeRoot,
  setDisplayMode,
  setHotkey,
  setReducedMotion,
  setRootWatch,
  setSkin,
  startScan,
  type AuthorizedRoot,
  type CatalogInfo,
  type DisplayMode,
  type HotkeyState,
  type ReducedMotionMode,
  type RootWatchStatus,
  type SkinSettingsState,
  type UsageOverview,
  type WindowIdentity,
} from "../ipc/client";
import { PetSpriteView, resolveSkinSpritesheet } from "./Pet";

const HOTKEY_PRESETS = ["Alt+Shift+Space", "Ctrl+Alt+K", "Ctrl+Shift+T", "Ctrl+Alt+F9"];

export const SettingsWindow: React.FC = () => {
  const [identity, setIdentity] = useState<WindowIdentity | null>(null);
  const [catalogInfo, setCatalogInfo] = useState<CatalogInfo | null>(null);
  const [roots, setRoots] = useState<AuthorizedRoot[]>([]);
  const [watchStatuses, setWatchStatuses] = useState<RootWatchStatus[]>([]);
  const [displayMode, setMode] = useState<DisplayMode>("pet");
  const [hotkeyState, setHotkeyState] = useState<HotkeyState | null>(null);
  const [hotkeyInput, setHotkeyInput] = useState("Alt+Shift+Space");
  const [skinState, setSkinState] = useState<SkinSettingsState | null>(null);
  const [usage, setUsage] = useState<UsageOverview | null>(null);
  const [status, setStatus] = useState<string>("");

  const refreshAll = () => {
    void getCatalogInfo().then(setCatalogInfo).catch((e) => setStatus(String(e)));
    void listRoots().then(setRoots).catch((e) => setStatus(String(e)));
    void listWatchStatuses().then(setWatchStatuses).catch(() => {});
    void getUiSettings()
      .then((s) => setMode(s.displayMode))
      .catch(() => {});
    void getHotkeyState()
      .then((h) => {
        setHotkeyState(h);
        setHotkeyInput(h.shortcut);
      })
      .catch(() => {});
    void getSkinSettings().then(setSkinState).catch(() => {});
    void getUsageOverview(10).then(setUsage).catch(() => {});
  };

  useEffect(() => {
    void getWindowIdentity().then(setIdentity).catch(() => {});
    refreshAll();
    const u1 = listen<{ displayMode: DisplayMode }>("ui_mode_changed", (ev) => {
      setMode(ev.payload.displayMode);
    });
    const u2 = listen("catalog_changed", () => refreshAll());
    const u3 = listen("usage_changed", () => {
      void getUsageOverview(10).then(setUsage).catch(() => {});
    });
    const u4 = listen<SkinSettingsState>("ui_skin_changed", (ev) => {
      setSkinState(ev.payload);
    });
    return () => {
      void u1.then((f) => f());
      void u2.then((f) => f());
      void u3.then((f) => f());
      void u4.then((f) => f());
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
        setStatus(
          `已先停监听并撤销目录 ID=${res.removedRootId}（收藏/个人标签/历史/索引已清理），新修订号=${res.revision}`,
        );
        refreshAll();
      })
      .catch((err) => setStatus(`撤销失败：${JSON.stringify(err)}`));
  };

  const handleToggleWatch = (rootId: string, nextEnabled: boolean) => {
    void setRootWatch(rootId, nextEnabled, 500)
      .then((w) => {
        setStatus(
          `目录 #${w.rootId} 文件监听已${w.enabled ? "开启（去抖 500ms）" : "关闭"}。`,
        );
        refreshAll();
      })
      .catch((err) => setStatus(`切换监听失败：${JSON.stringify(err)}`));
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

  const handleApplyHotkey = (enabled: boolean, shortcut: string) => {
    void setHotkey(enabled, shortcut)
      .then((h) => {
        setHotkeyState(h);
        setHotkeyInput(h.shortcut);
        if (h.status === "conflict" || h.status === "invalid") {
          setStatus(`热键未生效（${h.status}）：${h.conflictReason ?? ""} ${h.fallbackHint}`);
        } else if (h.status === "disabled") {
          setStatus("全局快捷键已关闭，可继续使用系统托盘或桌宠唤起面板。");
        } else {
          setStatus(`全局快捷键已生效：${h.shortcut}`);
        }
      })
      .catch((err) => setStatus(`设置热键失败：${String(err)}`));
  };

  const handleSelectSkin = (skinId: string) => {
    void setSkin(skinId)
      .then((s) => {
        setSkinState(s);
        if (s.fellBack) {
          setStatus(`皮肤资源异常已自动回退：${s.fallbackReason ?? s.activeSkinId}`);
        } else {
          setStatus(`已切换桌宠皮肤：${s.activeSkinId}`);
        }
      })
      .catch((err) => setStatus(`切换皮肤失败：${String(err)}`));
  };

  const handleReducedMotion = (mode: ReducedMotionMode) => {
    void setReducedMotion(mode)
      .then((s) => {
        setSkinState(s);
        setStatus(`动画偏好已更新为：${mode}`);
      })
      .catch((err) => setStatus(`更新动画偏好失败：${String(err)}`));
  };

  const handleClearHistory = () => {
    void clearUsageHistory()
      .then((rev) => {
        setStatus(`已立即清除所有应用内查看与复制历史（rev=${rev}）。`);
        refreshAll();
      })
      .catch((err) => setStatus(`清除历史失败：${String(err)}`));
  };

  const watchById = new Map(watchStatuses.map((w) => [w.rootId, w]));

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
        <h2>已授权只读目录、扫描与文件监听（500ms 去抖）</h2>
        <div className="row" style={{ marginBottom: 10, flexWrap: "wrap", gap: 8 }}>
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
          <code>.dsh</code> 等全局配置根（全程只读，不读取凭据或会话文件）。开启监听后将合并密集保存/重命名并走同一分区扫描；撤销目录前自动停止监听。
        </p>
        {roots.length === 0 ? (
          <p className="muted">尚未授权任何目录。</p>
        ) : (
          <ul className="plain-list">
            {roots.map((r) => {
              const w = watchById.get(r.id);
              const enabled = w?.enabled ?? false;
              return (
                <li key={r.id} className="root-row" style={{ flexWrap: "wrap", gap: 8 }}>
                  <div>
                    <div>
                      [{r.role}] #{r.id} · {r.displayPath}
                    </div>
                    <div className="muted">
                      监听：{enabled ? (w?.running ? "运行中 (500ms去抖)" : "已启用") : "已关闭"} ·
                      自动刷新 {w?.triggeredScans ?? 0} 次 · 溢出补扫 {w?.overflowCount ?? 0} 次
                      {w?.lastError ? ` · 异常：${w.lastError}` : ""}
                    </div>
                  </div>
                  <div className="row" style={{ gap: 6 }}>
                    <button
                      type="button"
                      className={enabled ? "btn-secondary" : ""}
                      onClick={() => handleToggleWatch(r.id, !enabled)}
                    >
                      {enabled ? "关闭监听" : "开启监听"}
                    </button>
                    <button type="button" onClick={() => handleRemoveRoot(r.id)}>
                      撤销授权
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>

      <section className="card">
        <h2>全局快捷键（唤起快捷面板）</h2>
        <div className="row" style={{ flexWrap: "wrap", gap: 8, marginBottom: 8 }}>
          <input
            type="text"
            value={hotkeyInput}
            onChange={(e) => setHotkeyInput(e.target.value)}
            placeholder="例如 Alt+Shift+Space"
            style={{ padding: "6px 10px", borderRadius: 6 }}
          />
          <button
            type="button"
            onClick={() => handleApplyHotkey(true, hotkeyInput)}
          >
            应用并启用热键
          </button>
          <button
            type="button"
            className="btn-secondary"
            onClick={() => handleApplyHotkey(false, hotkeyInput)}
          >
            关闭全局热键
          </button>
        </div>
        <div className="row" style={{ flexWrap: "wrap", gap: 6, marginBottom: 8 }}>
          <span className="muted">快速预设：</span>
          {HOTKEY_PRESETS.map((preset) => (
            <button
              key={preset}
              type="button"
              className="chip"
              onClick={() => handleApplyHotkey(true, preset)}
            >
              {preset}
            </button>
          ))}
        </div>
        {hotkeyState && (
          <div className={hotkeyState.status === "conflict" ? "error-box" : "muted"}>
            状态：<strong>{hotkeyState.status}</strong> · 当前键位：
            <code>{hotkeyState.shortcut}</code>
            {hotkeyState.conflictReason && <div>{hotkeyState.conflictReason}</div>}
            <div>{hotkeyState.fallbackHint}</div>
          </div>
        )}
      </section>

      <section className="card">
        <h2>桌宠形态、合法皮肤与减少动画</h2>
        <div className="row" style={{ marginBottom: 10, flexWrap: "wrap", gap: 8 }}>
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
          <span className="muted">减少动画：</span>
          {(["system", "reduce", "normal"] as ReducedMotionMode[]).map((m) => (
            <button
              key={m}
              type="button"
              className={`chip ${skinState?.reducedMotion === m ? "active" : ""}`}
              onClick={() => handleReducedMotion(m)}
            >
              {m === "system" ? "跟随系统" : m === "reduce" ? "强制减少动画" : "开启动画"}
            </button>
          ))}
        </div>

        {skinState?.fellBack && skinState.fallbackReason && (
          <div className="error-box" style={{ marginBottom: 10 }}>
            {skinState.fallbackReason}
          </div>
        )}

        <div className="row" style={{ flexWrap: "wrap", gap: 12 }}>
          {(skinState?.skins ?? []).map((skin) => {
            const previewAsset = resolveSkinSpritesheet(skin.id);
            const isActive = skinState?.activeSkinId === skin.id;
            return (
              <div
                key={skin.id}
                className="card"
                style={{ width: 220, margin: 0, padding: 10 }}
              >
                <div style={{ display: "flex", justifyContent: "center", marginBottom: 6 }}>
                  <PetSpriteView
                    bubbleText=""
                    currentState="idle"
                    currentFrame={0}
                    displayMode="pet"
                    petScale={0.6}
                    spritesheet={skin.valid ? previewAsset.url : null}
                  />
                </div>
                <div>
                  <strong>{skin.name}</strong>
                </div>
                <div className="muted">许可：{skin.license}</div>
                <div className="muted">
                  尺寸：{skin.atlasWidth}×{skin.atlasHeight} ({skin.framesPerRow}×{skin.rows})
                </div>
                <button
                  type="button"
                  style={{ marginTop: 8, width: "100%" }}
                  className={isActive ? "btn-secondary" : ""}
                  onClick={() => handleSelectSkin(skin.id)}
                >
                  {isActive ? "当前生效" : skin.valid ? "启用此皮肤" : "测试坏资源回退"}
                </button>
              </div>
            );
          })}
        </div>
      </section>

      <section className="card">
        <h2>应用内使用统计与历史</h2>
        {usage ? (
          <>
            <p className="muted" style={{ marginTop: 0 }}>
              {usage.metricScope}
            </p>
            <div className="row" style={{ justifyContent: "space-between", alignItems: "center" }}>
              <span>
                累计应用内查看：<strong>{usage.totalViews}</strong> 次 · 累计动作复制：
                <strong>{usage.totalCopies}</strong> 次
              </span>
              <button type="button" onClick={handleClearHistory}>
                清除历史
              </button>
            </div>
          </>
        ) : (
          <p className="muted">加载统计中…</p>
        )}
        {status && <pre className="output">{status}</pre>}
      </section>
    </main>
  );
};

export default SettingsWindow;
