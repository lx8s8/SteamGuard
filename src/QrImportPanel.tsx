import { t as translate } from "./i18n";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Camera,
  ClipboardPaste,
  Crop,
  ImagePlus,
  LoaderCircle,
  Monitor,
  RotateCcw,
  ScanLine,
  X,
} from "lucide-react";
import { api, errorText } from "./api";
import type {
  CapturedImage,
  DesktopQrCapabilities,
  ImportPreview,
  QrImportProgress,
} from "./types";

let activeCameraOwner: symbol | null = null;

async function readBrowserClipboardImages(): Promise<File[]> {
  if (!navigator.clipboard?.read) return [];
  const items = await navigator.clipboard.read();
  const files: File[] = [];
  for (const item of items) {
    const imageType = item.types.find((type) => type.startsWith("image/"));
    if (!imageType) continue;
    const blob = await item.getType(imageType);
    files.push(new File([blob], "clipboard.png", { type: imageType }));
  }
  return files;
}

export function QrImportPanel({
  onPreview,
  onDirectCommit,
  initialFiles,
}: {
  onPreview: (preview: ImportPreview) => void;
  onDirectCommit?: (previewId: string) => Promise<void>;
  initialFiles?: File[];
}) {
  const [payloads, setPayloads] = useState<string[]>([]);
  const [progress, setProgress] = useState<QrImportProgress | null>(null);
  const [error, setError] = useState("");
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [busyLabel, setBusyLabel] = useState("");
  const [dragOver, setDragOver] = useState(false);
  const [camera, setCamera] = useState<"native" | "desktop" | null>(null);
  const [nativeCamera, setNativeCamera] = useState<boolean | null>(null);
  const [desktopCaps, setDesktopCaps] = useState<DesktopQrCapabilities | null>(null);
  const picker = useRef<HTMLInputElement>(null);
  const progressRef = useRef<HTMLDivElement>(null);
  const video = useRef<HTMLVideoElement>(null);
  const stream = useRef<MediaStream | null>(null);
  const abort = useRef<AbortController | null>(null);
  const generation = useRef(0);
  const previewId = useRef<string | null>(null);
  const scanningNative = useRef(false);
  const cancelNative = useRef<(() => Promise<void>) | null>(null);
  const cameraOwner = useRef(Symbol());
  const payloadsRef = useRef<string[]>([]);
  const busyRef = useRef(false);
  const initialHandled = useRef(false);
  payloadsRef.current = payloads;
  busyRef.current = busy;

  const stop = () => {
    abort.current?.abort();
    stream.current?.getTracks().forEach((track) => track.stop());
    stream.current = null;
    if (scanningNative.current) {
      scanningNative.current = false;
      void cancelNative.current?.().catch(() => {});
    }
    if (activeCameraOwner === cameraOwner.current) {
      activeCameraOwner = null;
      document.documentElement.classList.remove("qr-camera-active");
      document.body.classList.remove("qr-camera-active");
    }
  };

  useEffect(() => {
    let live = true;
    void api
      .importCameraSupported()
      .then((value) => {
        if (live) setNativeCamera(value);
      })
      .catch(() => {
        if (live) setNativeCamera(false);
      });
    void api
      .qrDesktopCapabilities()
      .then((caps) => {
        if (live && caps && typeof caps.supported === "boolean") setDesktopCaps(caps);
      })
      .catch(() => {});
    const hidden = () => {
      if (document.visibilityState === "hidden") stop();
    };
    document.addEventListener("visibilitychange", hidden);
    return () => {
      live = false;
      generation.current++;
      stop();
      if (previewId.current)
        void api.discardPreview(previewId.current).catch(() => {});
      document.removeEventListener("visibilitychange", hidden);
    };
  }, []);

  const add = async (codes: string[], epoch: number) => {
    const current = payloadsRef.current;
    const next = [...new Set([...current, ...codes])];
    if (!codes.length)
      throw new Error(translate("未找到验证器二维码，请靠近二维码或裁剪图片后重试"));
    if (next.length === current.length) {
      setMessage(translate("这张二维码已经收集，请切换到下一张。"));
      return;
    }
    const result = await api.qrPreview(next);
    if (epoch !== generation.current) {
      if (result.preview)
        void api.discardPreview(result.preview.previewId).catch(() => {});
      return;
    }
    if (previewId.current && previewId.current !== result.preview?.previewId)
      void api.discardPreview(previewId.current).catch(() => {});
    previewId.current = result.preview?.previewId ?? null;
    payloadsRef.current = next;
    setPayloads(next);
    setProgress(result);
    setMessage(
      result.duplicateCodes ? translate("已忽略重复的二维码。") : translate("二维码已在本机识别。"),
    );
    requestAnimationFrame(() => {
      progressRef.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
    });
  };

  const decodeCaptured = async (
    items: CapturedImage[],
    epoch: number,
    allowEmptyItems: boolean,
    emptyMessage: string,
  ) => {
    const { readQrBase64 } = await import("./qr-reader");
    const codes: string[] = [];
    for (const item of items) {
      if (epoch !== generation.current) return;
      const found = await readQrBase64(item.dataBase64, item.mime);
      if (!found.length && !allowEmptyItems) {
        throw new Error(emptyMessage);
      }
      codes.push(...found);
    }
    if (epoch !== generation.current) return;
    if (!codes.length) throw new Error(emptyMessage);
    await add(codes, epoch);
  };

  const images = async (files: File[]) => {
    if (!files.length) return;
    if (files.length > 128) {
      setError(translate("一次最多选择 128 张图片"));
      return;
    }
    const epoch = generation.current;
    setBusy(true);
    setBusyLabel(translate("正在识别二维码…"));
    setError("");
    setMessage("");
    try {
      const { readQrImage } = await import("./qr-reader");
      const codes: string[] = [];
      for (const file of files) {
        if (epoch !== generation.current) return;
        const found = await readQrImage(file);
        if (!found.length)
          throw new Error(
            translate("有图片未找到验证器二维码，请重新选择清晰的二维码图片"),
          );
        codes.push(...found);
      }
      await add(codes, epoch);
    } catch (e) {
      if (epoch === generation.current) setError(errorText(e));
    } finally {
      if (epoch === generation.current) {
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  const pickImages = async () => {
    if (!desktopCaps?.nativeFilePicker) {
      picker.current?.click();
      return;
    }
    const epoch = generation.current;
    setBusy(true);
    setBusyLabel(translate("正在识别二维码…"));
    setError("");
    setMessage("");
    try {
      const selected = await api.qrPickImages(true);
      if (epoch !== generation.current || !selected.length) return;
      await decodeCaptured(
        selected,
        epoch,
        false,
        translate("有图片未找到验证器二维码，请重新选择清晰的二维码图片"),
      );
    } catch (e) {
      if (epoch === generation.current) setError(errorText(e));
    } finally {
      if (epoch === generation.current) {
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  const captureRegion = async () => {
    const epoch = generation.current;
    setBusy(true);
    setBusyLabel(translate("请框选屏幕上的二维码…"));
    setError("");
    setMessage("");
    try {
      const shot = await api.qrCaptureRegion();
      if (epoch !== generation.current || !shot) return;
      setBusyLabel(translate("正在识别二维码…"));
      await decodeCaptured(
        [shot],
        epoch,
        false,
        translate("所选区域未找到验证器二维码，请重新框选清晰的二维码"),
      );
    } catch (e) {
      if (epoch === generation.current) setError(errorText(e));
    } finally {
      if (epoch === generation.current) {
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  const scanScreens = async () => {
    const epoch = generation.current;
    setBusy(true);
    setBusyLabel(translate("正在扫描屏幕二维码…"));
    setError("");
    setMessage("");
    try {
      const shots = await api.qrCaptureScreens();
      if (epoch !== generation.current || !shots.length) return;
      setBusyLabel(translate("正在识别二维码…"));
      await decodeCaptured(
        shots,
        epoch,
        true,
        translate("当前屏幕未找到验证器二维码，请确保二维码清晰可见或改用框选截图"),
      );
    } catch (e) {
      if (epoch === generation.current) setError(errorText(e));
    } finally {
      if (epoch === generation.current) {
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  const pasteClipboardImage = async () => {
    const epoch = generation.current;
    setBusy(true);
    setBusyLabel(translate("正在识别剪贴板图片…"));
    setError("");
    setMessage("");
    try {
      if (desktopCaps?.clipboardImage) {
        const shot = await api.qrReadClipboardImage();
        if (epoch !== generation.current) return;
        if (!shot) {
          throw new Error(translate("剪贴板中没有图片，请先截图或复制二维码图片"));
        }
        await decodeCaptured(
          [shot],
          epoch,
          false,
          translate("剪贴板图片未找到验证器二维码，请重新截图后重试"),
        );
        return;
      }
      const files = await readBrowserClipboardImages();
      if (epoch !== generation.current) return;
      if (!files.length) {
        throw new Error(translate("剪贴板中没有图片，请先截图或复制二维码图片"));
      }
      const { readQrImage } = await import("./qr-reader");
      const codes: string[] = [];
      for (const file of files) {
        const found = await readQrImage(file);
        codes.push(...found);
      }
      if (!codes.length) {
        throw new Error(translate("剪贴板图片未找到验证器二维码，请重新截图后重试"));
      }
      await add(codes, epoch);
    } catch (e) {
      if (epoch === generation.current) setError(errorText(e));
    } finally {
      if (epoch === generation.current) {
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  // 从主界面粘贴或拖入二维码图片拉起弹窗时自动识别。
  useEffect(() => {
    if (!initialFiles?.length || initialHandled.current) return;
    initialHandled.current = true;
    void images(initialFiles);
  }, [initialFiles]);

  // 弹窗打开期间支持直接按 Cmd+V / Ctrl+V 粘贴二维码截图或 OTP 链接。
  useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      if (busyRef.current) return;
      const imageFiles = Array.from(event.clipboardData?.items ?? [])
        .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
        .map((item) => item.getAsFile())
        .filter((file): file is File => file !== null);
      if (imageFiles.length) {
        event.preventDefault();
        void images(imageFiles);
        return;
      }
      const text = event.clipboardData?.getData("text/plain")?.trim() ?? "";
      if (/^otpauth(?:-migration)?:\/\//i.test(text)) {
        event.preventDefault();
        const epoch = generation.current;
        setBusy(true);
        setError("");
        setMessage("");
        void add([text], epoch)
          .catch((e) => {
            if (epoch === generation.current) setError(errorText(e));
          })
          .finally(() => {
            if (epoch === generation.current) setBusy(false);
          });
      }
    };
    document.addEventListener("paste", onPaste);
    return () => document.removeEventListener("paste", onPaste);
  }, []);

  const scan = async () => {
    const epoch = generation.current;
    const controller = new AbortController();
    abort.current = controller;
    activeCameraOwner = cameraOwner.current;
    setBusy(true);
    setBusyLabel("");
    setError("");
    setMessage("");
    let timedOut = false;
    let importing = false;
    let permissionDenied = false;
    const timeout = window.setTimeout(() => {
      timedOut = true;
      stop();
    }, 90_000);
    try {
      let codes: string[];
      const cancelled = new Promise<never>((_, reject) =>
        controller.signal.addEventListener(
          "abort",
          () => reject(new Error(translate("扫描已停止"))),
          { once: true },
        ),
      );
      void cancelled.catch(() => {});
      if (nativeCamera) {
        const scanner = await import("@tauri-apps/plugin-barcode-scanner");
        let permission = await scanner.checkPermissions();
        if (permission !== "granted")
          permission = await scanner.requestPermissions();
        if (permission !== "granted") {
          permissionDenied = true;
          throw new Error(
            translate("相机权限未开启，请在系统设置中允许相机访问，或选择二维码图片"),
          );
        }
        if (controller.signal.aborted) return;
        cancelNative.current = scanner.cancel;
        scanningNative.current = true;
        setCamera("native");
        document.documentElement.classList.add("qr-camera-active");
        document.body.classList.add("qr-camera-active");
        const result = await Promise.race([
          scanner.scan({
            windowed: true,
            cameraDirection: "back",
            formats: [scanner.Format.QRCode],
          }),
          cancelled,
        ]);
        codes = [result.content];
      } else {
        if (!navigator.mediaDevices?.getUserMedia)
          throw new Error(translate("当前环境无法打开相机，请选择二维码图片导入"));
        setCamera("desktop");
        const pendingMedia = navigator.mediaDevices.getUserMedia({
          audio: false,
          video: {
            facingMode: "environment",
            width: { ideal: 1280 },
            height: { ideal: 720 },
          },
        });
        // 权限授权框可能在用户关闭扫描器后才返回。
        void pendingMedia
          .then((late) => {
            if (controller.signal.aborted)
              late.getTracks().forEach((t) => t.stop());
          })
          .catch(() => {});
        const media = await Promise.race([pendingMedia, cancelled]);
        if (controller.signal.aborted) return;
        stream.current = media;
        // 等待 React 挂载 video 元素后再启动画面播放。
        await new Promise<void>((resolve) =>
          requestAnimationFrame(() => resolve()),
        );
        if (!video.current) return;
        video.current.srcObject = media;
        await Promise.race([video.current.play(), cancelled]);
        const { readQrPixels } = await import("./qr-reader");
        const canvas = document.createElement("canvas");
        const context = canvas.getContext("2d", { willReadFrequently: true });
        if (!context)
          throw new Error(translate("当前环境无法读取相机画面，请使用图片导入"));
        codes = [];
        while (!controller.signal.aborted && !codes.length) {
          const frame = video.current;
          if (!frame) break;
          canvas.width = frame.videoWidth;
          canvas.height = frame.videoHeight;
          if (canvas.width && canvas.height) {
            context.drawImage(frame, 0, 0);
            const pixels = context.getImageData(
              0,
              0,
              canvas.width,
              canvas.height,
            );
            try {
              codes = await readQrPixels(pixels);
            } finally {
              pixels.data.fill(0);
            }
          }
          if (!codes.length)
            await Promise.race([
              new Promise<void>((resolve) => setTimeout(resolve, 250)),
              cancelled,
            ]);
        }
        context.clearRect(0, 0, canvas.width, canvas.height);
        canvas.width = canvas.height = 0;
      }
      if (!controller.signal.aborted && epoch === generation.current) {
        importing = true;
        await add(codes, epoch);
      }
    } catch (e) {
      if (epoch === generation.current) {
        const name = e instanceof DOMException ? e.name : "";
        if (!controller.signal.aborted)
          setError(
            importing || permissionDenied
              ? errorText(e)
              : name === "NotAllowedError"
                ? translate("相机权限被拒绝，请在系统设置中允许相机访问，或选择二维码图片")
                : name === "NotFoundError" || name === "NotReadableError"
                  ? translate("相机不可用或正被占用，请关闭其他相机应用，或选择二维码图片")
                  : nativeCamera
                    ? translate("相机未能完成扫描，请检查相机权限后重试，或选择二维码图片")
                    : errorText(e),
          );
        else
          setMessage(
            timedOut
              ? translate("扫描超时，已关闭相机。可以重试或选择二维码图片。")
              : translate("相机已关闭，已收集的二维码仍保留。"),
          );
      }
    } finally {
      clearTimeout(timeout);
      stop();
      if (epoch === generation.current) {
        setCamera(null);
        setBusy(false);
        setBusyLabel("");
      }
    }
  };

  const canDirectCommit = !!(
    onDirectCommit &&
    progress?.complete &&
    progress.preview &&
    (progress.preview.canCommit ?? progress.preview.tokens.length > 0)
  );
  const showDesktopCapture = !!(desktopCaps?.supported && !nativeCamera);

  return (
    <section
      className={`qr-import${dragOver ? " drag-over" : ""}`}
      aria-label={translate("扫码导入令牌")}
      onDragEnter={(e) => {
        if (busy) return;
        if (e.dataTransfer.types.includes("Files")) {
          e.preventDefault();
          setDragOver(true);
        }
      }}
      onDragOver={(e) => {
        if (busy) return;
        if (e.dataTransfer.types.includes("Files")) {
          e.preventDefault();
          if (!dragOver) setDragOver(true);
        }
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null))
          setDragOver(false);
      }}
      onDrop={(e) => {
        if (busy) return;
        e.preventDefault();
        setDragOver(false);
        const files = Array.from(e.dataTransfer.files ?? []);
        if (files.length) void images(files);
      }}
    >
      <p className="dialog-intro">
        {translate("支持标准 OTP 二维码与 Google Authenticator 导出码。多张 Google 导出码按顺序或乱序收齐后统一导入。")}
      </p>
      <input
        ref={picker}
        type="file"
        accept="image/*,.svg,.heic,.heif,.avif,.tif,.tiff"
        multiple
        className="visually-hidden"
        aria-label={translate("选择二维码图片")}
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          void images(files);
        }}
      />
      <div className="qr-import-actions">
        {showDesktopCapture && desktopCaps.regionCapture && (
          <button
            type="button"
            className="button primary"
            disabled={busy}
            onClick={() => void captureRegion()}
          >
            <Crop size={18} />
            {translate("框选截图")}
          </button>
        )}
        {showDesktopCapture && desktopCaps.screenScan && (
          <button
            type="button"
            className="button secondary"
            disabled={busy}
            onClick={() => void scanScreens()}
          >
            <Monitor size={18} />
            {translate("扫描屏幕")}
          </button>
        )}
        <button
          type="button"
          className={`button ${showDesktopCapture && desktopCaps.regionCapture ? "secondary" : "primary"}`}
          disabled={busy || nativeCamera === null}
          onClick={() => void scan()}
        >
          <Camera size={18} />
          {payloads.length ? translate("继续扫码") : translate("打开相机扫码")}
        </button>
        <button
          type="button"
          className="button secondary"
          disabled={busy}
          onClick={() => void pickImages()}
        >
          <ImagePlus size={18} />
          {translate("选择二维码图片")}
        </button>
        {(showDesktopCapture || typeof navigator !== "undefined" && !!navigator.clipboard?.read) && (
          <button
            type="button"
            className="button secondary"
            disabled={busy}
            onClick={() => void pasteClipboardImage()}
          >
            <ClipboardPaste size={18} />
            {translate("粘贴截图")}
          </button>
        )}
      </div>
      <p className="form-hint">
        {translate("支持拖放或直接粘贴截图（Ctrl/Cmd+V），也可一次选择多张图片或读取单图中的多个码。")}
      </p>
      {busy && busyLabel && (
        <p className="qr-busy-status" role="status">
          <LoaderCircle size={15} className="spin" />
          <span>{busyLabel}</span>
        </p>
      )}
      {camera === "desktop" && (
        <div className="qr-camera-preview">
          <video ref={video} autoPlay playsInline muted aria-label={translate("相机预览")} />
          <button type="button" className="button secondary" onClick={stop}>
            {translate("停止扫描")}
          </button>
        </div>
      )}
      {camera === "native" &&
        createPortal(
          <div
            className="qr-camera-overlay"
            role="dialog"
            aria-label={translate("相机扫码")}
          >
            <div>
              <h2>{translate("扫描验证器二维码")}</h2>
              <p>
                {progress?.source === "google"
                  ? translate("已收集 {{received}}/{{expected}} 张，请切换到下一张", {
                      received: progress.received,
                      expected: progress.expected,
                    })
                  : translate("将二维码放入取景框")}
              </p>
            </div>
            <div className="qr-camera-frame">
              <ScanLine size={36} />
            </div>
            <button type="button" className="button secondary" onClick={stop}>
              <X size={20} />
              {translate("停止扫描")}
            </button>
          </div>,
          document.body,
        )}
      {progress && (
        <div ref={progressRef} className="qr-import-progress" role="status">
          <strong>
            {progress.source === "google"
              ? translate("Google 导出：已收集 {{received}}/{{expected}} 张", {
                  received: progress.received,
                  expected: progress.expected,
                })
              : translate("已收集 {{received}} 张 OTP 二维码", { received: progress.received })}
          </strong>
          <p>
            {translate("识别到 {{tokenCount}} 个令牌{{value2}}", {
              tokenCount: progress.tokenCount,
              value2: progress.complete
                ? translate("，可以预览并确认导入。")
                : translate("，还缺第 {{value1}} 张，请继续扫描。", {
                    value1: progress.missing.join("、"),
                  }),
            })}
          </p>
          {progress.source === "google" && (
            <progress
              value={progress.received}
              max={progress.expected}
              aria-label={translate("Google 二维码收集进度")}
            />
          )}
        </div>
      )}
      {message && (
        <p className="backup-message" role="status">
          {message}
        </p>
      )}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="modal-actions">
        <button
          type="button"
          className="button secondary"
          disabled={busy || !payloads.length}
          onClick={() => {
            generation.current++;
            stop();
            if (previewId.current)
              void api.discardPreview(previewId.current).catch(() => {});
            previewId.current = null;
            payloadsRef.current = [];
            setPayloads([]);
            setProgress(null);
            setError("");
            setMessage("");
          }}
        >
          <RotateCcw size={16} />
          {translate("清空本次收集")}
        </button>
        <button
          type="button"
          className={`button ${canDirectCommit ? "secondary" : "primary"}`}
          disabled={busy || !progress?.complete || !progress.preview}
          onClick={() => {
            if (progress?.preview) {
              previewId.current = null;
              onPreview(progress.preview);
            }
          }}
        >
          {translate("预览令牌")}
        </button>
        {canDirectCommit && (
          <button
            type="button"
            className="button primary"
            disabled={busy}
            onClick={async () => {
              const id = progress?.preview?.previewId;
              if (!id) return;
              setBusy(true);
              setError("");
              try {
                previewId.current = null;
                await onDirectCommit(id);
              } catch (e) {
                setError(errorText(e));
              } finally {
                setBusy(false);
              }
            }}
          >
            {translate("直接导入")}
          </button>
        )}
      </div>
    </section>
  );
}
