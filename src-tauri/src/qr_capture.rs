//! 桌面端二维码图片采集：原生文件选择、系统剪贴板读图、一键扫屏与区域框选截图。
//! 所有采集图像均在内存中编码与传递，临时文件以私有权限创建并在读取后立即覆写清零删除。
#[cfg(desktop)]
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
#[cfg(desktop)]
use std::sync::Mutex;
use tauri::{AppHandle, State};
#[cfg(desktop)]
use tauri::Manager;
#[cfg(desktop)]
use zeroize::Zeroizing;

pub const CAPTURE_WINDOW: &str = "qr-capture";
#[cfg(any(desktop, test))]
const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
#[cfg(any(desktop, test))]
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
#[cfg(desktop)]
const MAX_PICKED_IMAGES: usize = 128;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopQrCapabilities {
    pub supported: bool,
    pub screen_scan: bool,
    pub region_capture: bool,
    pub clipboard_image: bool,
    pub native_file_picker: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedImage {
    pub name: String,
    pub mime: String,
    pub data_base64: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureRegionSnapshot {
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
}

#[cfg(target_os = "windows")]
struct PendingRegion {
    rgba: image::RgbaImage,
    preview_base64: String,
    sender: Option<tokio::sync::oneshot::Sender<Option<CapturedImage>>>,
}

#[derive(Default)]
pub struct Controller {
    #[cfg(desktop)]
    busy: Mutex<bool>,
    #[cfg(target_os = "windows")]
    region: Mutex<Option<PendingRegion>>,
}

#[cfg(desktop)]
struct BusyGuard<'a>(&'a Controller);

#[cfg(desktop)]
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.busy.lock() {
            *guard = false;
        }
    }
}

#[cfg(desktop)]
impl Controller {
    fn acquire(&self) -> Result<BusyGuard<'_>, String> {
        let mut guard = self.busy.lock().map_err(|_| "截图状态不可用")?;
        if *guard {
            return Err("正在进行截图识别，请先完成当前操作".into());
        }
        *guard = true;
        Ok(BusyGuard(self))
    }
}

/// 选区窗口意外关闭或销毁时唤醒等待中的截图任务，避免前端挂起。
#[cfg(desktop)]
pub fn cancel_on_close(app: &AppHandle) {
    #[cfg(target_os = "windows")]
    if let Some(control) = app.try_state::<Controller>() {
        if let Ok(mut slot) = control.region.lock() {
            if let Some(mut pending) = slot.take() {
                if let Some(sender) = pending.sender.take() {
                    let _ = sender.send(None);
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}

#[cfg(any(desktop, test))]
fn mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "gif" => Some("image/gif"),
        "heic" => Some("image/heic"),
        "heif" => Some("image/heif"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        "tif" | "tiff" => Some("image/tiff"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

#[cfg(any(desktop, test))]
fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let pixels = (width as u64).saturating_mul(height as u64);
    if width == 0 || height == 0 || pixels > MAX_IMAGE_PIXELS {
        return Err("截图分辨率无效或过大，请改用框选截图".into());
    }
    let expected = (pixels as usize)
        .checked_mul(4)
        .ok_or("截图分辨率无效或过大，请改用框选截图")?;
    if rgba.len() != expected {
        return Err("截图图像数据无效".into());
    }
    let buffer =
        image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, rgba.to_vec())
            .ok_or("截图图像数据无效")?;
    let mut output = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(buffer)
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(|_| "无法编码截图图像")?;
    let encoded = output.into_inner();
    if encoded.is_empty() || encoded.len() > MAX_IMAGE_BYTES {
        return Err("截图文件过大，请缩小截图范围后重试".into());
    }
    Ok(encoded)
}

#[cfg(any(target_os = "windows", test))]
fn crop_normalized_rgba(
    source: &image::RgbaImage,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<image::RgbaImage, String> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return Err("选区范围无效".into());
    }
    let x0 = x.clamp(0.0, 1.0);
    let y0 = y.clamp(0.0, 1.0);
    let x1 = (x + width).clamp(0.0, 1.0);
    let y1 = (y + height).clamp(0.0, 1.0);
    let img_w = source.width() as f64;
    let img_h = source.height() as f64;
    let left = (x0 * img_w).floor().clamp(0.0, img_w) as u32;
    let top = (y0 * img_h).floor().clamp(0.0, img_h) as u32;
    let right = (x1 * img_w).ceil().clamp(0.0, img_w) as u32;
    let bottom = (y1 * img_h).ceil().clamp(0.0, img_h) as u32;
    let crop_w = right.saturating_sub(left);
    let crop_h = bottom.saturating_sub(top);
    if crop_w < 8 || crop_h < 8 {
        return Err("截图区域过小，请重新框选二维码".into());
    }
    Ok(image::imageops::crop_imm(source, left, top, crop_w, crop_h).to_image())
}

/// 隐藏主窗口并在离开作用域时无条件恢复显示，防止截图遮挡网页二维码。
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct MainWindowGuard {
    app: AppHandle,
    was_visible: bool,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl MainWindowGuard {
    fn hide(app: &AppHandle) -> Self {
        let was_visible = app
            .get_webview_window("main")
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        if was_visible {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }
        }
        Self {
            app: app.clone(),
            was_visible,
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Drop for MainWindowGuard {
    fn drop(&mut self) {
        if self.was_visible {
            if let Some(window) = self.app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }
    }
}

/// 私有临时截图文件：退出作用域时自动覆写零并删除，避免二维码图像残留在磁盘。
#[cfg(target_os = "macos")]
struct SecureTempFile(std::path::PathBuf);

#[cfg(target_os = "macos")]
impl SecureTempFile {
    fn create() -> Result<Self, String> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = std::env::temp_dir().join(format!(
            "steamguard-qr-{}.png",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| "无法准备临时截图文件")?;
        Ok(Self(path))
    }

    fn read_if_nonempty(&self) -> Result<Option<Vec<u8>>, String> {
        let metadata = match std::fs::metadata(&self.0) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("无法读取截图结果".into()),
        };
        if metadata.len() == 0 {
            return Ok(None);
        }
        if metadata.len() > MAX_IMAGE_BYTES as u64 {
            return Err("截图文件过大，请缩小截图范围后重试".into());
        }
        let bytes = std::fs::read(&self.0).map_err(|_| "无法读取截图结果")?;
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}

#[cfg(target_os = "macos")]
impl Drop for SecureTempFile {
    fn drop(&mut self) {
        if let Ok(meta) = std::fs::metadata(&self.0) {
            let len = meta.len().min(MAX_IMAGE_BYTES as u64) as usize;
            if len > 0 {
                let _ = std::fs::write(&self.0, vec![0u8; len]);
            }
        }
        let _ = std::fs::remove_file(&self.0);
    }
}

#[tauri::command(async)]
pub fn qr_desktop_capabilities() -> DesktopQrCapabilities {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        DesktopQrCapabilities {
            supported: true,
            screen_scan: true,
            region_capture: true,
            clipboard_image: true,
            native_file_picker: true,
        }
    }
    #[cfg(all(desktop, not(any(target_os = "macos", target_os = "windows"))))]
    {
        DesktopQrCapabilities {
            supported: true,
            screen_scan: false,
            region_capture: false,
            clipboard_image: true,
            native_file_picker: true,
        }
    }
    #[cfg(mobile)]
    {
        DesktopQrCapabilities {
            supported: false,
            screen_scan: false,
            region_capture: false,
            clipboard_image: false,
            native_file_picker: false,
        }
    }
}

#[tauri::command]
pub async fn qr_pick_images(
    app: AppHandle,
    multiple: bool,
) -> Result<Vec<CapturedImage>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        tokio::task::spawn_blocking(move || {
            let builder = app.dialog().file().add_filter(
                "Images",
                &[
                    "png", "jpg", "jpeg", "webp", "bmp", "gif", "heic", "heif", "svg", "avif",
                    "tif", "tiff", "ico",
                ],
            );
            let picked = if multiple {
                builder.blocking_pick_files().unwrap_or_default()
            } else {
                builder.blocking_pick_file().into_iter().collect()
            };
            if picked.is_empty() {
                return Ok(vec![]);
            }
            if picked.len() > MAX_PICKED_IMAGES {
                return Err("一次最多选择 128 张图片".into());
            }
            let mut results = Vec::with_capacity(picked.len());
            for item in picked {
                let path = match item {
                    tauri_plugin_dialog::FilePath::Path(p) => p,
                    tauri_plugin_dialog::FilePath::Url(url) => url
                        .to_file_path()
                        .map_err(|_| "无法读取所选图片文件")?,
                };
                let metadata = std::fs::metadata(&path).map_err(|_| "无法读取所选图片文件")?;
                if metadata.len() == 0 || metadata.len() > MAX_IMAGE_BYTES as u64 {
                    return Err("请选择不超过 12 MB 的二维码图片".into());
                }
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let mime = mime_for_extension(ext)
                    .ok_or("请选择 PNG、JPEG、WebP 或相册照片")?;
                let bytes = Zeroizing::new(
                    std::fs::read(&path).map_err(|_| "无法读取所选图片文件")?,
                );
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("qr.png")
                    .to_owned();
                results.push(CapturedImage {
                    name,
                    mime: mime.into(),
                    data_base64: STANDARD.encode(bytes.as_slice()),
                });
            }
            Ok(results)
        })
        .await
        .map_err(|_| "无法打开图片选择器")?
    }
    #[cfg(mobile)]
    {
        let _ = (app, multiple);
        Err("此功能仅适用于桌面端".into())
    }
}

#[tauri::command]
pub async fn qr_read_clipboard_image(app: AppHandle) -> Result<Option<CapturedImage>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_clipboard_manager::ClipboardExt;
        tokio::task::spawn_blocking(move || {
            let image = match app.clipboard().read_image() {
                Ok(img) => img,
                Err(_) => return Ok(None),
            };
            let png = Zeroizing::new(encode_rgba_png(image.rgba(), image.width(), image.height())?);
            Ok(Some(CapturedImage {
                name: "clipboard.png".into(),
                mime: "image/png".into(),
                data_base64: STANDARD.encode(png.as_slice()),
            }))
        })
        .await
        .map_err(|_| "无法读取剪贴板图片")?
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err("此功能仅适用于桌面端".into())
    }
}

#[tauri::command]
pub async fn qr_capture_screens(
    app: AppHandle,
    control: State<'_, Controller>,
) -> Result<Vec<CapturedImage>, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let _guard = control.acquire()?;
        let _restore = MainWindowGuard::hide(&app);
        // 等待窗口隐藏动画完成，避免主窗口残影遮挡屏幕上的二维码。
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let app_clone = app.clone();
        let captures = tokio::task::spawn_blocking(move || capture_all_screens(&app_clone))
            .await
            .map_err(|_| "无法截取屏幕画面")??;
        Ok(captures)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, control);
        Err("当前系统暂不支持直接截屏，请使用选择图片或粘贴截图".into())
    }
}

#[cfg(target_os = "macos")]
fn capture_all_screens(app: &AppHandle) -> Result<Vec<CapturedImage>, String> {
    let monitor_count = app
        .available_monitors()
        .map(|list| list.len().clamp(1, 8))
        .unwrap_or(1);
    let mut results = Vec::new();
    for display in 1..=monitor_count {
        let temp = SecureTempFile::create()?;
        let status = std::process::Command::new("/usr/sbin/screencapture")
            .args(["-x", "-t", "png", "-D", &display.to_string()])
            .arg(&temp.0)
            .status()
            .map_err(|_| "无法调用系统截屏工具")?;
        if !status.success() {
            continue;
        }
        if let Some(bytes) = temp.read_if_nonempty()? {
            let bytes = Zeroizing::new(bytes);
            results.push(CapturedImage {
                name: format!("screen-{display}.png"),
                mime: "image/png".into(),
                data_base64: STANDARD.encode(bytes.as_slice()),
            });
        }
    }
    if results.is_empty() {
        return Err(
            "未能截取屏幕画面，请在系统设置开启「屏幕录制」权限，或改用框选截图、粘贴截图"
                .into(),
        );
    }
    Ok(results)
}

#[cfg(target_os = "windows")]
fn capture_all_screens(_app: &AppHandle) -> Result<Vec<CapturedImage>, String> {
    let monitors = xcap::Monitor::all().map_err(|_| "无法读取显示器列表")?;
    let mut results = Vec::new();
    for (index, monitor) in monitors.into_iter().take(8).enumerate() {
        let Ok(rgba) = monitor.capture_image() else {
            continue;
        };
        let png = Zeroizing::new(encode_rgba_png(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
        )?);
        results.push(CapturedImage {
            name: format!("screen-{}.png", index + 1),
            mime: "image/png".into(),
            data_base64: STANDARD.encode(png.as_slice()),
        });
    }
    if results.is_empty() {
        return Err("未能截取屏幕画面，请改用粘贴截图或选择图片".into());
    }
    Ok(results)
}

#[tauri::command]
pub async fn qr_capture_region(
    app: AppHandle,
    control: State<'_, Controller>,
) -> Result<Option<CapturedImage>, String> {
    #[cfg(target_os = "macos")]
    {
        let _guard = control.acquire()?;
        let _restore = MainWindowGuard::hide(&app);
        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
        tokio::task::spawn_blocking(move || {
            let temp = SecureTempFile::create()?;
            let status = std::process::Command::new("/usr/sbin/screencapture")
                .args(["-i", "-s", "-x", "-t", "png"])
                .arg(&temp.0)
                .status()
                .map_err(|_| "无法启动系统框选截图")?;
            if !status.success() {
                return Ok(None);
            }
            let Some(bytes) = temp.read_if_nonempty()? else {
                return Ok(None);
            };
            let bytes = Zeroizing::new(bytes);
            Ok(Some(CapturedImage {
                name: "region.png".into(),
                mime: "image/png".into(),
                data_base64: STANDARD.encode(bytes.as_slice()),
            }))
        })
        .await
        .map_err(|_| "无法完成区域截图")?
    }
    #[cfg(target_os = "windows")]
    {
        let _guard = control.acquire()?;
        let target_point = app
            .get_webview_window("main")
            .and_then(|w| Some((w.outer_position().ok()?, w.outer_size().ok()?)))
            .map(|(pos, size)| (pos.x + size.width as i32 / 2, pos.y + size.height as i32 / 2));
        let _restore = MainWindowGuard::hide(&app);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let (rgba, mon_x, mon_y, mon_w, mon_h, scale) =
            tokio::task::spawn_blocking(move || {
                let monitor = target_point
                    .and_then(|(x, y)| xcap::Monitor::from_point(x, y).ok())
                    .or_else(|| {
                        xcap::Monitor::all()
                            .ok()
                            .and_then(|list| list.into_iter().next())
                    })
                    .ok_or("无法读取显示器画面")?;
                let x = monitor.x().unwrap_or(0);
                let y = monitor.y().unwrap_or(0);
                let scale = monitor.scale_factor().unwrap_or(1.0).max(0.5) as f64;
                let rgba = monitor.capture_image().map_err(|_| "无法截取屏幕画面")?;
                let w = rgba.width();
                let h = rgba.height();
                Ok::<_, String>((rgba, x, y, w, h, scale))
            })
            .await
            .map_err(|_| "无法截取屏幕画面")??;
        let preview_png =
            Zeroizing::new(encode_rgba_png(rgba.as_raw(), rgba.width(), rgba.height())?);
        let preview_base64 = STANDARD.encode(preview_png.as_slice());
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut slot = control.region.lock().map_err(|_| "截图状态不可用")?;
            *slot = Some(PendingRegion {
                rgba,
                preview_base64,
                sender: Some(tx),
            });
        }
        if let Some(existing) = app.get_webview_window(CAPTURE_WINDOW) {
            let _ = existing.destroy();
        }
        let logical_x = mon_x as f64 / scale;
        let logical_y = mon_y as f64 / scale;
        let logical_w = mon_w as f64 / scale;
        let logical_h = mon_h as f64 / scale;
        let created = tauri::WebviewWindowBuilder::new(
            &app,
            CAPTURE_WINDOW,
            tauri::WebviewUrl::App("index.html?view=capture".into()),
        )
        .title("SteamGuard")
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .position(logical_x, logical_y)
        .inner_size(logical_w, logical_h)
        .build();
        if created.is_err() {
            if let Ok(mut slot) = control.region.lock() {
                slot.take();
            }
            return Err("无法打开截图选区窗口".into());
        }
        if let Ok(window) = &created {
            let _ = window.set_focus();
        }
        let result = rx.await.ok().flatten();
        if let Some(window) = app.get_webview_window(CAPTURE_WINDOW) {
            let _ = window.destroy();
        }
        if let Ok(mut slot) = control.region.lock() {
            slot.take();
        }
        Ok(result)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, control);
        Err("当前系统暂不支持直接截屏，请使用选择图片或粘贴截图".into())
    }
}

#[tauri::command(async)]
pub fn qr_capture_snapshot(
    control: State<'_, Controller>,
) -> Result<CaptureRegionSnapshot, String> {
    #[cfg(target_os = "windows")]
    {
        let slot = control.region.lock().map_err(|_| "截图状态不可用")?;
        let pending = slot.as_ref().ok_or("截图选区已结束")?;
        Ok(CaptureRegionSnapshot {
            data_base64: pending.preview_base64.clone(),
            width: pending.rgba.width(),
            height: pending.rgba.height(),
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = control;
        Err("截图选区已结束".into())
    }
}

#[tauri::command(async)]
pub fn qr_capture_finish(
    app: AppHandle,
    control: State<'_, Controller>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let mut slot = control.region.lock().map_err(|_| "截图状态不可用")?;
        if let Some(pending) = slot.as_ref() {
            let cropped = crop_normalized_rgba(&pending.rgba, x, y, width, height)?;
            let png = Zeroizing::new(encode_rgba_png(
                cropped.as_raw(),
                cropped.width(),
                cropped.height(),
            )?);
            let captured = CapturedImage {
                name: "region.png".into(),
                mime: "image/png".into(),
                data_base64: STANDARD.encode(png.as_slice()),
            };
            if let Some(mut done) = slot.take() {
                if let Some(sender) = done.sender.take() {
                    let _ = sender.send(Some(captured));
                }
            }
        }
        drop(slot);
        if let Some(window) = app.get_webview_window(CAPTURE_WINDOW) {
            let _ = window.close();
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, control, x, y, width, height);
        Ok(())
    }
}

#[tauri::command(async)]
pub fn qr_capture_cancel(app: AppHandle, control: State<'_, Controller>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(mut slot) = control.region.lock() {
            if let Some(mut pending) = slot.take() {
                if let Some(sender) = pending.sender.take() {
                    let _ = sender.send(None);
                }
            }
        }
        if let Some(window) = app.get_webview_window(CAPTURE_WINDOW) {
            let _ = window.close();
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, control);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_mime_mapping_covers_standard_and_vector_image_formats() {
        assert_eq!(mime_for_extension("png"), Some("image/png"));
        assert_eq!(mime_for_extension("JPG"), Some("image/jpeg"));
        assert_eq!(mime_for_extension("svg"), Some("image/svg+xml"));
        assert_eq!(mime_for_extension("heic"), Some("image/heic"));
        assert_eq!(mime_for_extension("tiff"), Some("image/tiff"));
        assert_eq!(mime_for_extension("txt"), None);
    }

    #[test]
    fn rgba_encoding_and_normalized_crop_preserve_dimensions_and_reject_invalid_bounds() {
        let mut img = image::RgbaImage::new(200, 100);
        for pixel in img.pixels_mut() {
            *pixel = image::Rgba([255, 255, 255, 255]);
        }
        let encoded = encode_rgba_png(img.as_raw(), 200, 100).unwrap();
        assert!(encoded.starts_with(b"\x89PNG"));
        assert!(encode_rgba_png(&[], 0, 10).is_err());
        assert!(encode_rgba_png(&[0; 12], 2, 2).is_err());

        let cropped = crop_normalized_rgba(&img, 0.25, 0.2, 0.5, 0.5).unwrap();
        assert_eq!(cropped.width(), 100);
        assert_eq!(cropped.height(), 50);
        assert!(crop_normalized_rgba(&img, 0.0, 0.0, 0.01, 0.01).is_err());
        assert!(crop_normalized_rgba(&img, f64::NAN, 0.0, 0.5, 0.5).is_err());
    }
}
