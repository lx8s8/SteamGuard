import { t as translate } from "./i18n";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Camera, ClipboardPaste, Crop, ImagePlus, Monitor, X } from "lucide-react";
import { api, errorText } from "./api";
import type { DesktopQrCapabilities } from "./types";

export function QrScanner({
  onScan,
  title = translate("扫描二维码"),
  buttonLabel = translate("扫码"),
}: {
  onScan: (value: string) => void;
  title?: string;
  buttonLabel?: string;
}) {
  const [nativeCamera, setNativeCamera] = useState(false);
  const [desktopCaps, setDesktopCaps] = useState<DesktopQrCapabilities | null>(null);
  const [active, setActive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const video = useRef<HTMLVideoElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const stream = useRef<MediaStream | null>(null);
  const cancel = useRef<(() => Promise<void>) | null>(null);
  const epoch = useRef(0);
  const busyRef = useRef(false);
  busyRef.current = busy;

  const stop = () => {
    epoch.current++;
    stream.current?.getTracks().forEach((track) => track.stop());
    stream.current = null;
    void cancel.current?.().catch(() => {});
    cancel.current = null;
    document.body.classList.remove("qr-camera-active");
    document.documentElement.classList.remove("qr-camera-active");
    setActive(false);
    setNativeCamera(false);
    setBusy(false);
  };

  useEffect(() => {
    let live = true;
    void api
      .qrDesktopCapabilities()
      .then((caps) => {
        if (live && caps && typeof caps.supported === "boolean") setDesktopCaps(caps);
      })
      .catch(() => {});
    const hidden = () => {
      if (document.hidden) stop();
    };
    document.addEventListener("visibilitychange", hidden);
    return () => {
      live = false;
      stop();
      document.removeEventListener("visibilitychange", hidden);
    };
  }, []);

  const acceptValues = (values: string[], emptyError: string) => {
    const valid = values.filter((v) => v && v.length <= 65536);
    if (!valid.length) throw new Error(emptyError);
    if (valid.length > 1) throw new Error(translate("请选择只包含一张有效二维码的图片"));
    onScan(valid[0]);
  };

  const decodeFile = async (file: File) => {
    const generation = epoch.current;
    setBusy(true);
    setError("");
    try {
      const { readAnyQrImage } = await import("./qr-reader");
      const values = await readAnyQrImage(file);
      if (generation !== epoch.current) return;
      acceptValues(values, translate("请选择只包含一张有效二维码的图片"));
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) setBusy(false);
    }
  };

  const pickImage = async () => {
    if (!desktopCaps?.nativeFilePicker) {
      picker.current?.click();
      return;
    }
    const generation = epoch.current;
    setBusy(true);
    setError("");
    try {
      const selected = await api.qrPickImages(false);
      if (generation !== epoch.current || !selected.length) return;
      const { readAnyQrBase64 } = await import("./qr-reader");
      const values = await readAnyQrBase64(selected[0].dataBase64, selected[0].mime);
      if (generation !== epoch.current) return;
      acceptValues(values, translate("请选择只包含一张有效二维码的图片"));
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) setBusy(false);
    }
  };

  const captureRegion = async () => {
    const generation = epoch.current;
    setBusy(true);
    setError("");
    try {
      const shot = await api.qrCaptureRegion();
      if (generation !== epoch.current || !shot) return;
      const { readAnyQrBase64 } = await import("./qr-reader");
      const values = await readAnyQrBase64(shot.dataBase64, shot.mime);
      if (generation !== epoch.current) return;
      acceptValues(values, translate("所选区域未找到有效二维码，请重新框选"));
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) setBusy(false);
    }
  };

  const scanScreens = async () => {
    const generation = epoch.current;
    setBusy(true);
    setError("");
    try {
      const shots = await api.qrCaptureScreens();
      if (generation !== epoch.current || !shots.length) return;
      const { readAnyQrBase64 } = await import("./qr-reader");
      const found: string[] = [];
      for (const shot of shots) {
        if (generation !== epoch.current) return;
        const values = await readAnyQrBase64(shot.dataBase64, shot.mime);
        found.push(...values);
      }
      if (generation !== epoch.current) return;
      const unique = [...new Set(found.filter((v) => v && v.length <= 65536))];
      // 屏幕扫描可能同时出现无关二维码，优先选取 Steam 登录码或合法单码。
      const preferred = unique.filter((v) => /^https:\/\/s\.team\/q\/[1-9]\d*\/\d+$/.test(v));
      if (preferred.length === 1) {
        onScan(preferred[0]);
      } else {
        acceptValues(unique, translate("当前屏幕未找到有效二维码，请改用框选截图"));
      }
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) setBusy(false);
    }
  };

  const pasteClipboard = async () => {
    const generation = epoch.current;
    setBusy(true);
    setError("");
    try {
      if (desktopCaps?.clipboardImage) {
        const shot = await api.qrReadClipboardImage();
        if (generation !== epoch.current) return;
        if (!shot) throw new Error(translate("剪贴板中没有图片，请先截图或复制二维码图片"));
        const { readAnyQrBase64 } = await import("./qr-reader");
        const values = await readAnyQrBase64(shot.dataBase64, shot.mime);
        if (generation !== epoch.current) return;
        acceptValues(values, translate("请选择只包含一张有效二维码的图片"));
        return;
      }
      throw new Error(translate("剪贴板中没有图片，请先截图或复制二维码图片"));
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) setBusy(false);
    }
  };

  useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      if (busyRef.current) return;
      const file = Array.from(event.clipboardData?.items ?? [])
        .find((item) => item.kind === "file" && item.type.startsWith("image/"))
        ?.getAsFile();
      if (file) {
        event.preventDefault();
        void decodeFile(file);
      }
    };
    document.addEventListener("paste", onPaste);
    return () => document.removeEventListener("paste", onPaste);
  }, []);

  const scan = async () => {
    stop();
    const generation = epoch.current;
    setBusy(true);
    setError("");
    setActive(true);
    try {
      if (await api.importCameraSupported()) {
        setNativeCamera(true);
        if (generation !== epoch.current) return;
        const scanner = await import("@tauri-apps/plugin-barcode-scanner");
        let permission = await scanner.checkPermissions();
        if (permission !== "granted") permission = await scanner.requestPermissions();
        if (generation !== epoch.current) return;
        if (permission !== "granted")
          throw new Error(translate("相机权限未开启，请允许相机访问或选择图片"));
        document.body.classList.add("qr-camera-active");
        document.documentElement.classList.add("qr-camera-active");
        cancel.current = scanner.cancel;
        const result = await scanner.scan({
          windowed: true,
          cameraDirection: "back",
          formats: [scanner.Format.QRCode],
        });
        if (generation === epoch.current) {
          if (!result.content || result.content.length > 65536)
            throw new Error(translate("二维码内容无效"));
          onScan(result.content);
        }
      } else {
        const camera = await navigator.mediaDevices.getUserMedia({
          video: { facingMode: "environment" },
          audio: false,
        });
        if (generation !== epoch.current) {
          camera.getTracks().forEach((track) => track.stop());
          return;
        }
        stream.current = camera;
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
        if (!video.current) {
          camera.getTracks().forEach((track) => track.stop());
          throw new Error(translate("相机预览不可用"));
        }
        video.current.srcObject = camera;
        await video.current.play();
        const { readQrPixels } = await import("./qr-reader");
        const canvas = document.createElement("canvas");
        const context = canvas.getContext("2d", { willReadFrequently: true });
        if (!context) throw new Error(translate("无法读取相机画面"));
        const started = Date.now();
        try {
          while (generation === epoch.current && Date.now() - started < 90000) {
            const v = video.current;
            if (!v) break;
            if (v.videoWidth && v.readyState >= 2) {
              const scale = Math.min(1, 1600 / Math.max(v.videoWidth, v.videoHeight));
              canvas.width = Math.round(v.videoWidth * scale);
              canvas.height = Math.round(v.videoHeight * scale);
              context.drawImage(v, 0, 0, canvas.width, canvas.height);
              const pixels = context.getImageData(0, 0, canvas.width, canvas.height);
              let values: string[];
              try {
                values = await readQrPixels(pixels, true);
              } finally {
                pixels.data.fill(0);
              }
              if (generation !== epoch.current) return;
              if (values.length > 1) throw new Error(translate("请一次扫描一张二维码"));
              if (values[0]) {
                if (values[0].length > 65536) throw new Error(translate("二维码内容过长"));
                onScan(values[0]);
                return;
              }
            }
            await new Promise((resolve) => setTimeout(resolve, 300));
          }
          if (generation === epoch.current) throw new Error(translate("扫描超时，请重试或选择图片"));
        } finally {
          context.clearRect(0, 0, canvas.width, canvas.height);
          canvas.width = canvas.height = 0;
        }
      }
    } catch (e) {
      if (generation === epoch.current) setError(errorText(e));
    } finally {
      if (generation === epoch.current) stop();
    }
  };

  return (
    <div className="generic-scanner">
      <div className="scanner-actions">
        {desktopCaps?.regionCapture && (
          <button
            className="button secondary"
            type="button"
            disabled={busy}
            onClick={() => void captureRegion()}
          >
            <Crop size={17} />
            {translate("框选截图")}
          </button>
        )}
        {desktopCaps?.screenScan && (
          <button
            className="button secondary"
            type="button"
            disabled={busy}
            onClick={() => void scanScreens()}
          >
            <Monitor size={17} />
            {translate("扫描屏幕")}
          </button>
        )}
        <button className="button secondary" type="button" disabled={busy} onClick={() => void scan()}>
          <Camera size={17} />
          {buttonLabel}
        </button>
        <button
          className="button secondary"
          type="button"
          disabled={busy}
          onClick={() => void pickImage()}
        >
          <ImagePlus size={17} />
          {translate("选择二维码图片")}
        </button>
        {desktopCaps?.clipboardImage && (
          <button
            className="button secondary"
            type="button"
            disabled={busy}
            onClick={() => void pasteClipboard()}
          >
            <ClipboardPaste size={17} />
            {translate("粘贴截图")}
          </button>
        )}
      </div>
      <input
        ref={picker}
        className="visually-hidden"
        type="file"
        accept="image/*,.svg,.heic,.heif,.avif,.tif,.tiff"
        aria-label={translate("读取二维码图片")}
        onChange={(event) => {
          const file = event.target.files?.[0];
          event.target.value = "";
          if (file) void decodeFile(file);
        }}
      />
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      {active &&
        createPortal(
          <div className="qr-camera-overlay" role="dialog" aria-label={title}>
            <div>
              <h2>{title}</h2>
            </div>
            {!nativeCamera && (
              <video ref={video} autoPlay playsInline muted aria-label={translate("相机预览")} />
            )}
            <button className="button secondary" type="button" onClick={stop}>
              <X size={19} />
              {translate("停止扫描")}
            </button>
          </div>,
          document.body,
        )}
    </div>
  );
}

export function SteamQrScanner({ onScan }: { onScan: (url: string) => void }) {
  return (
    <QrScanner
      title={translate("扫描 Steam 登录二维码")}
      onScan={(value) => {
        let url: URL;
        try {
          url = new URL(value);
        } catch {
          throw new Error(translate("请扫描 Steam 登录二维码"));
        }
        if (
          url.protocol !== "https:" ||
          url.hostname !== "s.team" ||
          url.port ||
          url.username ||
          url.password ||
          !/^\/q\/[1-9]\d*\/\d+$/.test(url.pathname) ||
          url.search ||
          url.hash
        )
          throw new Error(translate("请扫描有效的 Steam 登录二维码"));
        onScan(url.toString());
      }}
    />
  );
}
