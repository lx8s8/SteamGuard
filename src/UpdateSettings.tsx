import { useEffect, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { Download, RefreshCw } from "lucide-react";
import { api, call, errorText } from "./api";
import { t as translate } from "./i18n";
import type { UpdateInfo, UpdateProgress } from "./types";

const AUTO_CHECK_KEY = "steamguard.autoCheckUpdates";

export function readAutoCheckUpdates(): boolean {
  try {
    return localStorage.getItem(AUTO_CHECK_KEY) !== "0";
  } catch {
    return true;
  }
}

export function writeAutoCheckUpdates(enabled: boolean) {
  try {
    localStorage.setItem(AUTO_CHECK_KEY, enabled ? "1" : "0");
  } catch {
    /* 忽略隐私存储限制 */
  }
}

export function UpdateSettings({
  initialInfo = null,
  onInfoChange,
  autoCheck = true,
  onAutoCheckChange,
}: {
  initialInfo?: UpdateInfo | null;
  onInfoChange?: (info: UpdateInfo | null) => void;
  autoCheck?: boolean;
  onAutoCheckChange?: (enabled: boolean) => void;
}) {
  const [info, setInfo] = useState<UpdateInfo | null>(initialInfo);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [cancelling, setCancelling] = useState(false);

  const syncInfo = (next: UpdateInfo | null) => {
    setInfo(next);
    onInfoChange?.(next);
  };

  useEffect(() => {
    if (initialInfo && !busy) {
      setInfo(initialInfo);
    }
  }, [initialInfo, busy]);

  useEffect(() => {
    if (initialInfo) return;
    let alive = true;
    void api
      .updateCached()
      .then((cached) => {
        if (alive && cached && typeof cached.available === "boolean") {
          setInfo(cached);
          onInfoChange?.(cached);
        }
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  const run = async (job: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await job();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      setProgress(null);
      setCancelling(false);
    }
  };

  const install = async () => {
    const channel = new Channel<UpdateProgress>();
    channel.onmessage = setProgress;
    try {
      await call("update_install", { progress: channel });
    } catch (e) {
      syncInfo(null);
      throw e;
    } finally {
      channel.onmessage = () => {};
    }
  };

  const cancel = async () => {
    setCancelling(true);
    try {
      if (!(await call<boolean>("update_cancel"))) setCancelling(false);
    } catch (e) {
      setError(errorText(e));
      setCancelling(false);
    }
  };

  return (
    <section className="settings-panel">
      <div className="panel-title">
        <h2>{translate("应用更新")}</h2>
        <button
          type="button"
          className="button secondary"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              syncInfo(null);
              const next = await call<UpdateInfo>("update_check");
              syncInfo(next);
            })
          }
        >
          <RefreshCw size={16} />
          {translate("检查更新")}
        </button>
      </div>
      {onAutoCheckChange && (
        <div className="setting-row">
          <h3>{translate("启动时自动检查更新")}</h3>
          <button
            type="button"
            className="access-switch"
            role="switch"
            aria-label={translate("启动时自动检查更新")}
            aria-checked={autoCheck}
            disabled={busy}
            onClick={() => onAutoCheckChange(!autoCheck)}
          >
            <span />
          </button>
        </div>
      )}
      {info && (
        <>
          <p>
            {translate("当前版本 {{current}} · 最新版本 {{latest}}", {
              current: info.currentVersion,
              latest: info.latestVersion,
            })}
          </p>
          {info.available ? (
            <>
              {info.notes && (
                <details>
                  <summary>{translate("更新内容")}</summary>
                  <pre className="update-notes">{info.notes}</pre>
                </details>
              )}
              <div className="modal-actions">
                <button
                  type="button"
                  className="button primary"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      if (info.canInstall) await install();
                      else await call("update_open_download");
                    })
                  }
                >
                  <Download size={16} />
                  {info.canInstall
                    ? translate("下载并安装，完成后重启")
                    : translate("前往下载")}
                </button>
              </div>
            </>
          ) : (
            <p className="inline-success" role="status">
              {translate("已是最新版本")}
            </p>
          )}
        </>
      )}
      {progress && (
        <div className="update-progress">
          <p role="status">
            {progress.phase === "install"
              ? translate("正在安装更新")
              : translate("正在下载更新")}
          </p>
          <progress
            aria-label={translate("下载进度")}
            max={progress.total && progress.total > 0 ? progress.total : undefined}
            value={
              progress.total && progress.total > 0
                ? Math.min(progress.downloaded, progress.total)
                : undefined
            }
          />
          {progress.phase === "download" && (
            <button
              type="button"
              className="button secondary"
              disabled={cancelling}
              onClick={() => void cancel()}
            >
              {translate("取消下载")}
            </button>
          )}
        </div>
      )}
      {busy && !progress && <p role="status">{translate("正在处理…")}</p>}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
