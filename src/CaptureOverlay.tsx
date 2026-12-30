import { useEffect, useRef, useState } from "react";
import { api } from "./api";
import { t as translate } from "./i18n";
import type { CaptureRegionSnapshot } from "./types";

interface DragBox {
  startX: number;
  startY: number;
  currentX: number;
  currentY: number;
}

export default function CaptureOverlay() {
  const [snapshot, setSnapshot] = useState<CaptureRegionSnapshot | null>(null);
  const [drag, setDrag] = useState<DragBox | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const finished = useRef(false);

  const cancel = () => {
    if (finished.current) return;
    finished.current = true;
    void api.qrCaptureCancel().catch(() => {});
  };

  useEffect(() => {
    let alive = true;
    void api
      .qrCaptureSnapshot()
      .then((data) => {
        if (alive) setSnapshot(data);
      })
      .catch(() => {
        if (alive) cancel();
      });
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        cancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      alive = false;
      window.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  const rect = drag
    ? {
        left: Math.min(drag.startX, drag.currentX),
        top: Math.min(drag.startY, drag.currentY),
        width: Math.abs(drag.currentX - drag.startX),
        height: Math.abs(drag.currentY - drag.startY),
      }
    : null;

  const commit = async (box: { left: number; top: number; width: number; height: number }) => {
    const viewW = window.innerWidth || 1;
    const viewH = window.innerHeight || 1;
    if (box.width < 12 || box.height < 12) {
      setDrag(null);
      return;
    }
    finished.current = true;
    setSubmitting(true);
    try {
      await api.qrCaptureFinish(
        box.left / viewW,
        box.top / viewH,
        box.width / viewW,
        box.height / viewH,
      );
    } catch {
      finished.current = false;
      setSubmitting(false);
      setDrag(null);
    }
  };

  return (
    <div
      className="capture-overlay"
      role="application"
      aria-label={translate("框选屏幕二维码")}
      onContextMenu={(event) => {
        event.preventDefault();
        cancel();
      }}
      onPointerDown={(event) => {
        if (submitting || event.button !== 0) return;
        try {
          event.currentTarget.setPointerCapture(event.pointerId);
        } catch {
          /* 部分合成指针事件不支持捕获 */
        }
        setDrag({
          startX: event.clientX,
          startY: event.clientY,
          currentX: event.clientX,
          currentY: event.clientY,
        });
      }}
      onPointerMove={(event) => {
        if (!drag || submitting) return;
        setDrag({ ...drag, currentX: event.clientX, currentY: event.clientY });
      }}
      onPointerUp={(event) => {
        if (!drag || submitting) return;
        const box = {
          left: Math.min(drag.startX, event.clientX),
          top: Math.min(drag.startY, event.clientY),
          width: Math.abs(event.clientX - drag.startX),
          height: Math.abs(event.clientY - drag.startY),
        };
        void commit(box);
      }}
    >
      {snapshot && (
        <img
          className="capture-overlay-bg"
          src={`data:image/png;base64,${snapshot.dataBase64}`}
          alt=""
          draggable={false}
        />
      )}
      <div className="capture-overlay-scrim" />
      {rect && rect.width > 2 && rect.height > 2 && (
        <div
          className="capture-overlay-selection"
          style={{
            left: rect.left,
            top: rect.top,
            width: rect.width,
            height: rect.height,
          }}
        >
          <span className="capture-overlay-size">
            {Math.round(rect.width)} × {Math.round(rect.height)}
          </span>
        </div>
      )}
      <div className="capture-overlay-banner">
        <span>{translate("拖动框选屏幕上的二维码 · 按 Esc 取消")}</span>
      </div>
    </div>
  );
}
