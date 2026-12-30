import { t as translate } from "./i18n";
import { prepareZXingModule, readBarcodes } from "zxing-wasm/reader";
import wasmUrl from "zxing-wasm/reader/zxing_reader.wasm?url";

// 随应用打包本地解码器，扫码与读图不从外部 CDN 拉取代码。
prepareZXingModule({ overrides: { locateFile: () => wasmUrl } });

const ALLOWED_IMAGE_MIME = new Set([
  "image/png",
  "image/jpeg",
  "image/jpg",
  "image/webp",
  "image/bmp",
  "image/gif",
  "image/heic",
  "image/heif",
  "image/svg+xml",
  "image/avif",
  "image/tiff",
  "image/x-icon",
  "image/vnd.microsoft.icon",
]);

const ALLOWED_IMAGE_EXT = /\.(png|jpe?g|webp|bmp|gif|heic|heif|svg|avif|tiff?|ico)$/i;
const MAX_IMAGE_BYTES = 12 * 1024 * 1024;
const MAX_IMAGE_PIXELS = 40_000_000;

function normalizeQrPayload(raw: string, all: boolean): string | null {
  const text = raw.trim();
  if (!text) return null;
  if (all) return text;
  const lower = text.toLowerCase();
  if (lower.startsWith("otpauth://")) {
    return "otpauth://" + text.slice("otpauth://".length);
  }
  if (lower.startsWith("otpauth-migration://")) {
    return "otpauth-migration://" + text.slice("otpauth-migration://".length);
  }
  return null;
}

export async function readQrPixels(pixels: ImageData, all = false): Promise<string[]> {
  const results = await readBarcodes(pixels, {
    formats: ["QRCode"],
    tryHarder: true,
    tryRotate: true,
    tryInvert: true,
    tryDownscale: true,
    maxNumberOfSymbols: 128,
  });
  const found: string[] = [];
  for (const item of results) {
    const normalized = normalizeQrPayload(item.text, all);
    if (normalized) found.push(normalized);
  }
  return [...new Set(found)];
}

async function scanCanvas(
  canvas: HTMLCanvasElement,
  context: CanvasRenderingContext2D,
  all: boolean,
): Promise<string[]> {
  const pixels = context.getImageData(0, 0, canvas.width, canvas.height);
  try {
    return await readQrPixels(pixels, all);
  } finally {
    pixels.data.fill(0);
  }
}

function drawWithBackground(
  canvas: HTMLCanvasElement,
  context: CanvasRenderingContext2D,
  image: HTMLImageElement,
  width: number,
  height: number,
  background: string,
  padding = 0,
  sx = 0,
  sy = 0,
  sw = image.naturalWidth || width,
  sh = image.naturalHeight || height,
) {
  canvas.width = width + padding * 2;
  canvas.height = height + padding * 2;
  // 先铺不透明底色，避免透明背景 PNG 被忽略 Alpha 通道后退化为纯黑图像。
  context.fillStyle = background;
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.drawImage(image, sx, sy, sw, sh, padding, padding, width, height);
}

async function scanTiledLargeImage(
  canvas: HTMLCanvasElement,
  context: CanvasRenderingContext2D,
  image: HTMLImageElement,
  naturalWidth: number,
  naturalHeight: number,
  all: boolean,
): Promise<string[]> {
  // 对高分辨率截屏按重叠网格分块扫描，提升小尺寸网页二维码的识别率。
  const cols = naturalWidth / naturalHeight >= 1.5 ? 3 : 2;
  const rows = 2;
  const overlap = 0.18;
  const regions: Array<{ x: number; y: number; w: number; h: number }> = [
    // 优先扫描居中区域（网页弹窗二维码最常位于屏幕中央）。
    {
      x: Math.round(naturalWidth * 0.2),
      y: Math.round(naturalHeight * 0.15),
      w: Math.round(naturalWidth * 0.6),
      h: Math.round(naturalHeight * 0.7),
    },
  ];
  const cellW = naturalWidth / cols;
  const cellH = naturalHeight / rows;
  for (let r = 0; r < rows; r++) {
    for (let c = 0; c < cols; c++) {
      const x0 = Math.max(0, Math.floor((c - overlap) * cellW));
      const y0 = Math.max(0, Math.floor((r - overlap) * cellH));
      const x1 = Math.min(naturalWidth, Math.ceil((c + 1 + overlap) * cellW));
      const y1 = Math.min(naturalHeight, Math.ceil((r + 1 + overlap) * cellH));
      regions.push({ x: x0, y: y0, w: x1 - x0, h: y1 - y0 });
    }
  }
  const collected = new Set<string>();
  for (const region of regions) {
    if (region.w < 32 || region.h < 32) continue;
    const scale = Math.min(1, 2048 / Math.max(region.w, region.h));
    const dw = Math.max(1, Math.round(region.w * scale));
    const dh = Math.max(1, Math.round(region.h * scale));
    drawWithBackground(canvas, context, image, dw, dh, "#ffffff", 16, region.x, region.y, region.w, region.h);
    const hits = await scanCanvas(canvas, context, all);
    for (const code of hits) collected.add(code);
  }
  return [...collected];
}

export function isSupportedQrImageFile(file: Pick<File, "name" | "type">): boolean {
  const mime = (file.type || "").toLowerCase();
  if (mime) return ALLOWED_IMAGE_MIME.has(mime);
  return !file.name || ALLOWED_IMAGE_EXT.test(file.name);
}

export async function readQrImage(file: File | Blob, all = false): Promise<string[]> {
  if (file.size === 0 || file.size > MAX_IMAGE_BYTES)
    throw new Error(translate("请选择不超过 12 MB 的二维码图片"));
  const name = "name" in file && typeof file.name === "string" ? file.name : "";
  const mime = (file.type || "").toLowerCase();
  if (mime ? !ALLOWED_IMAGE_MIME.has(mime) : name && !ALLOWED_IMAGE_EXT.test(name))
    throw new Error(translate("请选择 PNG、JPEG、WebP 或相册照片"));

  const image = new Image();
  const url = URL.createObjectURL(file);
  try {
    await new Promise<void>((resolve, reject) => {
      image.onload = () => resolve();
      image.onerror = () =>
        reject(new Error(translate("无法打开图片，请使用 PNG、JPEG 或 WebP 图片")));
      image.src = url;
    });
    const isSvg = mime === "image/svg+xml" || /\.svg$/i.test(name);
    const naturalWidth = image.naturalWidth || (isSvg ? 1024 : 0);
    const naturalHeight = image.naturalHeight || (isSvg ? 1024 : 0);
    if (
      !naturalWidth ||
      !naturalHeight ||
      naturalWidth * naturalHeight > MAX_IMAGE_PIXELS
    )
      throw new Error(translate("图片分辨率过大，请裁剪到二维码区域后重试"));

    const scale = Math.min(
      1,
      4096 / Math.max(naturalWidth, naturalHeight),
      Math.sqrt(12_000_000 / (naturalWidth * naturalHeight)),
    );
    const targetW = Math.max(1, Math.round(naturalWidth * scale));
    const targetH = Math.max(1, Math.round(naturalHeight * scale));
    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d", { willReadFrequently: true });
    if (!context) throw new Error(translate("当前设备无法读取图片"));

    try {
      // 第 1 轮：白底标准识别（同步修复黑前景 + 透明底 PNG）。
      drawWithBackground(canvas, context, image, targetW, targetH, "#ffffff", 0, 0, 0, naturalWidth, naturalHeight);
      let found = await scanCanvas(canvas, context, all);
      if (found.length) return found;

      // 第 2 轮：补充白色静默留白边，兼容裁剪过紧无边距的二维码。
      const pad = Math.min(64, Math.max(24, Math.round(Math.min(targetW, targetH) * 0.08)));
      drawWithBackground(canvas, context, image, targetW, targetH, "#ffffff", pad, 0, 0, naturalWidth, naturalHeight);
      found = await scanCanvas(canvas, context, all);
      if (found.length) return found;

      // 第 3 轮：黑底铺底，兼容暗色主题保存的白前景 + 透明底二维码。
      drawWithBackground(canvas, context, image, targetW, targetH, "#000000", pad, 0, 0, naturalWidth, naturalHeight);
      found = await scanCanvas(canvas, context, all);
      if (found.length) return found;

      // 第 4 轮：大图或整屏截图分块扫描，覆盖角落的小尺寸二维码。
      if (Math.max(naturalWidth, naturalHeight) >= 900) {
        found = await scanTiledLargeImage(canvas, context, image, naturalWidth, naturalHeight, all);
        if (found.length) return found;
      }
      return [];
    } finally {
      context.clearRect(0, 0, canvas.width, canvas.height);
      canvas.width = canvas.height = 0;
    }
  } finally {
    image.src = "";
    URL.revokeObjectURL(url);
  }
}

export function base64ToBlob(dataBase64: string, mime = "image/png"): Blob {
  const binary = atob(dataBase64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  const blob = new Blob([bytes], { type: mime || "image/png" });
  bytes.fill(0);
  return blob;
}

export async function readQrBase64(dataBase64: string, mime = "image/png", all = false): Promise<string[]> {
  return readQrImage(base64ToBlob(dataBase64, mime), all);
}

export const readAnyQrImage = (file: File | Blob) => readQrImage(file, true);
export const readAnyQrBase64 = (dataBase64: string, mime = "image/png") => readQrBase64(dataBase64, mime, true);
