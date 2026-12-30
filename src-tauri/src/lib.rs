#[cfg(target_os = "android")]
mod android_proxy;
#[cfg(desktop)]
mod automation_otp;
mod avatar;
mod avatar_website;
mod backup;
mod backup_commands;
mod backup_external;
mod clipboard;
mod desktop;
mod import;
mod migration;
mod models;
mod network;
mod otp;
mod qr_capture;
mod quick_access;
mod steam;
mod sync;
mod system_entries;
mod token_commands;
mod updates;
mod vault;

use models::{Token, TokenView};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use tauri::{Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_quick_access::SecureAccessExt;
use zeroize::Zeroizing;

struct Preview {
    groups: Vec<String>,
    tokens: Vec<Token>,
    saved_icons: Vec<models::SavedIcon>,
    created: u64,
    expected_revision: Option<String>,
}
impl Drop for Preview {
    fn drop(&mut self) {
        self.tokens.iter_mut().for_each(Token::erase);
    }
}
struct AppState {
    vault: Mutex<vault::Vault>,
    previews: Mutex<HashMap<String, Preview>>,
    steam: steam::SteamService,
    epoch: AtomicU64,
    time_offset: std::sync::atomic::AtomicI64,
    sync: sync::Controller,
}
impl AppState {
    fn vault(&self) -> Result<std::sync::MutexGuard<'_, vault::Vault>, String> {
        let mut v = self.vault.lock().map_err(|_| "令牌库暂不可用")?;
        if v.data.is_some()
            && (v.background_expired() || models::now().saturating_sub(v.last_activity) > 900)
        {
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.sync.cancel();
            v.lock();
            self.previews.lock().map_err(|_| "导入缓存不可用")?.clear();
            self.steam.clear();
        }
        Ok(v)
    }
    fn token(&self, id: &str) -> Result<Token, String> {
        let mut v = self.vault()?;
        v.ensure()?
            .tokens
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| "令牌不存在".into())
    }
    fn unlocked(&self) -> Result<(), String> {
        self.vault()?.ensure()?;
        Ok(())
    }
    fn save_session(&self, id: &str, epoch: u64) -> Result<(), String> {
        if self.epoch.load(Ordering::SeqCst) != epoch {
            // Locking already canceled the old backend generation. Do not log
            // out a newer session established after the vault was unlocked.
            return Err("令牌库已锁定，登录已取消".into());
        }
        if id == "new-account" {
            return Ok(());
        }
        let mut v = self.vault()?;
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return Err("令牌库已锁定，登录已取消".into());
        }
        // Capture the current session under the same vault lock used by logout.
        // Otherwise a logout between the capture and this lock could be undone.
        let Some(session) = self.steam.export_session(id) else {
            return Ok(());
        };
        let result = v.update(|d| {
            let t = d
                .tokens
                .iter_mut()
                .find(|t| t.id == id)
                .ok_or("令牌已删除，登录已取消")?;
            steam::check_identity(&session.steam_id, t.steam_id.as_deref())?;
            if models::known_steam_id(t.steam_id.as_deref()).is_none()
                && !session.local_guard_verified
            {
                return Err(
                    "此令牌尚未关联 SteamID，请重新登录并使用“当前令牌验证”后再关联账号".into(),
                );
            }
            t.steam_id = Some(session.steam_id.clone());
            t.account_name = Some(session.account_name.clone());
            if !d.sessions.is_object() {
                d.sessions = serde_json::json!({});
            }
            d.sessions[id] = serde_json::to_value(&session).map_err(|_| "无法保存登录状态")?;
            Ok(())
        });
        if result.is_err() {
            self.steam.logout(id);
        }
        result
    }

    fn timestamp(&self) -> u64 {
        (models::now() as i64 + self.time_offset.load(Ordering::Relaxed)).max(0) as u64
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VaultStatus {
    initialized: bool,
    locked: bool,
    token_count: usize,
    preview_enabled: bool,
    biometric_enabled: bool,
    preview_active: bool,
}
#[tauri::command(async)]
fn ui_localize(app: tauri::AppHandle, reason: String, fallback: String) -> Result<(), String> {
    app.secure_access().localize(&reason, &fallback)
}
#[tauri::command]
async fn appearance_configure(app: tauri::AppHandle, theme: String) -> Result<(), String> {
    app.secure_access().appearance(&theme).await?;
    let theme = match theme.as_str() {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        "system" => None,
        _ => return Err("主题无效".into()),
    };
    #[cfg(desktop)]
    for window in app.webview_windows().values() {
        window.set_theme(theme).map_err(|_| "无法设置主题")?;
    }
    #[cfg(mobile)]
    let _ = theme;
    Ok(())
}
#[tauri::command(async)]
fn vault_background(
    s: State<AppState>,
    q: State<quick_access::QuickAccess>,
    hidden: bool,
) -> Result<(), String> {
    let expired = s
        .vault
        .lock()
        .map_err(|_| "令牌库暂不可用")?
        .background_expired();
    if expired {
        vault_lock(s.clone(), q.clone())?;
    }
    s.vault()?.set_background(hidden);
    if hidden {
        s.sync.cancel();
        q.clear();
    }
    Ok(())
}
#[tauri::command(async)]
fn vault_status(
    s: State<AppState>,
    q: State<quick_access::QuickAccess>,
) -> Result<VaultStatus, String> {
    let mut v = s.vault()?;
    let _ = v.ensure();
    let prefs = q.preferences()?;
    Ok(VaultStatus {
        initialized: v.path.exists(),
        locked: v.data.is_none(),
        token_count: v.data.as_ref().map_or(0, |d| d.tokens.len()),
        preview_enabled: prefs.preview_enabled,
        biometric_enabled: prefs.biometric_enabled,
        preview_active: q.active(),
    })
}
#[tauri::command]
async fn vault_create(s: State<'_, AppState>, password: String) -> Result<(), String> {
    let p = Zeroizing::new(password);
    s.vault()?.create(&p)
}
#[tauri::command]
async fn vault_unlock(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    q: State<'_, quick_access::QuickAccess>,
    password: String,
) -> Result<(), String> {
    let _operation = q.operation()?;
    let p = Zeroizing::new(password);
    {
        let mut v = s.vault()?;
        if v.data.is_some() {
            return Err("保险库已解锁".into());
        }
        if let Err(e) = v.unlock(&p) {
            v.lock();
            return Err(e);
        }
        restore_unlocked(&s, &mut v)?;
    }
    let cached_key = q.take_cached_key();
    q.clear();
    refresh_device_preview(&app, &s, &q, cached_key);
    Ok(())
}
fn restore_unlocked(s: &AppState, v: &mut vault::Vault) -> Result<(), String> {
    if let Some(d) = &v.data {
        if let Err(e) = s.steam.configure_network(d.network.clone()) {
            v.lock();
            return Err(e);
        }
        if let Some(sessions) = d.sessions.as_object() {
            for (id, value) in sessions {
                if let Ok(session) = serde_json::from_value(value.clone()) {
                    let Some(token) = d.tokens.iter().find(|t| &t.id == id) else {
                        continue;
                    };
                    let _ = s
                        .steam
                        .restore_session(id, session, token.steam_id.as_deref());
                }
            }
        }
    }
    Ok(())
}
fn refresh_device_preview(
    app: &tauri::AppHandle,
    s: &AppState,
    q: &quick_access::QuickAccess,
    cached_key: Option<Zeroizing<[u8; 32]>>,
) {
    if !q.preferences().is_ok_and(|p| p.preview_enabled) {
        return;
    }
    let epoch = s.epoch.load(Ordering::SeqCst);
    // 优先复用当前活跃预览会话已读取的密钥，避免解锁时再次读取系统钥匙串。
    let existing = cached_key.or_else(|| {
        app.secure_access()
            .read("preview")
            .ok()
            .map(Zeroizing::new)
            .and_then(|value| quick_access::read_key(&value).ok())
    });
    let key = existing.or_else(|| rebuild_device_preview_key(app, s, epoch));
    if let Some(key) = key {
        if let Ok(mut vault) = s.vault() {
            if epoch == s.epoch.load(Ordering::SeqCst) && vault.data.is_some() {
                let _ = vault.preview_key(Some(key));
            }
        }
    }
}
/// 在已完整解锁保险库的前提下，若原有预览密钥因应用更新（如 macOS ad-hoc 签名变更）
/// 而无法读取，静默清理旧钥匙串条目并重建属于当前版本的新预览密钥。
fn rebuild_device_preview_key(
    app: &tauri::AppHandle,
    s: &AppState,
    epoch: u64,
) -> Option<Zeroizing<[u8; 32]>> {
    use base64::Engine;
    if epoch != s.epoch.load(Ordering::SeqCst) {
        return None;
    }
    let key = quick_access::new_key();
    let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(key.as_ref()));
    app.secure_access().remove("preview").ok()?;
    if epoch != s.epoch.load(Ordering::SeqCst) {
        return None;
    }
    app.secure_access().write("preview", &encoded).ok()?;
    if epoch != s.epoch.load(Ordering::SeqCst) {
        let _ = app.secure_access().remove("preview");
        return None;
    }
    Some(key)
}
#[tauri::command]
async fn quick_capabilities(
    app: tauri::AppHandle,
) -> Result<tauri_plugin_quick_access::Availability, String> {
    app.secure_access().availability()
}
#[tauri::command]
async fn quick_configure(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    q: State<'_, quick_access::QuickAccess>,
    slot: String,
    enabled: bool,
    password: String,
) -> Result<(), String> {
    use base64::Engine;
    let _operation = q.operation()?;
    if !["preview", "biometric"].contains(&slot.as_str()) {
        return Err("未知的解锁选项".into());
    }
    let password = Zeroizing::new(password);
    let credential = {
        let v = s.vault()?;
        if v.data.is_none() {
            return Err("请先解锁保险库".into());
        }
        if enabled {
            Some(v.credential(&password)?)
        } else {
            None
        }
    };
    let epoch = s.epoch.load(Ordering::SeqCst);
    if enabled {
        let available = app.secure_access().availability()?;
        if !available.supported || slot == "biometric" && !available.biometric_available {
            return Err(available
                .unavailable_reason
                .unwrap_or_else(|| "请先在设备系统设置中启用生物认证或 Windows Hello".into()));
        }
    }
    q.set(&slot, false)?;
    if slot == "preview" {
        q.clear();
        s.vault()?.preview_key(None)?;
    }
    app.secure_access().remove(&slot)?;
    if !enabled {
        return Ok(());
    }
    let key = quick_access::new_key();
    let value = if slot == "biometric" {
        credential.ok_or("请确认主密码")?
    } else {
        Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(key.as_ref()))
    };
    let result = (|| {
        app.secure_access().write(&slot, &value)?;
        let mut v = s.vault()?;
        if epoch != s.epoch.load(Ordering::SeqCst) || v.data.is_none() {
            return Err("保险库已锁定，请重新启用".into());
        }
        if slot == "preview" {
            v.preview_key(Some(key))?;
        }
        q.set(&slot, true)
    })();
    if result.is_err() {
        let _ = app.secure_access().remove(&slot);
        if slot == "preview" {
            let _ = s.vault()?.preview_key(None);
        }
    }
    result
}
#[tauri::command]
async fn quick_biometric_unlock(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    q: State<'_, quick_access::QuickAccess>,
) -> Result<(), String> {
    let _operation = q.operation()?;
    if !q.preferences()?.biometric_enabled {
        return Err("尚未启用设备认证".into());
    }
    let epoch = s.epoch.load(Ordering::SeqCst);
    let credential = Zeroizing::new(app.secure_access().read("biometric")?);
    {
        let mut v = s.vault()?;
        if epoch != s.epoch.load(Ordering::SeqCst) {
            return Err("解锁已取消，请重试".into());
        }
        if v.data.is_some() {
            return Err("保险库已解锁".into());
        }
        v.unlock_credential(&credential)?;
        restore_unlocked(&s, &mut v)?;
    }
    let cached_key = q.take_cached_key();
    q.clear();
    refresh_device_preview(&app, &s, &q, cached_key);
    Ok(())
}
#[tauri::command]
async fn quick_preview_enter(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    q: State<'_, quick_access::QuickAccess>,
) -> Result<(), String> {
    let _operation = q.operation()?;
    if !q.preferences()?.preview_enabled {
        return Err("尚未启用免密码预览".into());
    }
    let epoch = s.epoch.load(Ordering::SeqCst);
    let value = Zeroizing::new(app.secure_access().read("preview")?);
    let key = quick_access::read_key(&value)?;
    let v = s.vault()?;
    if epoch != s.epoch.load(Ordering::SeqCst) || v.data.is_some() {
        return Err("访问状态已改变，请重试".into());
    }
    let snapshot = quick_access::load_preview(&v.path, &key)?;
    q.enter_with_key(snapshot, key)
}
#[tauri::command(async)]
fn quick_preview_tokens(
    s: State<AppState>,
    q: State<quick_access::QuickAccess>,
) -> Result<Vec<TokenView>, String> {
    let v = s.vault()?;
    if v.data.is_some() {
        return Err("保险库已解锁，请刷新页面".into());
    }
    q.tokens(&v.path, s.timestamp())
}
#[tauri::command(async)]
fn quick_preview_exit(s: State<AppState>, q: State<quick_access::QuickAccess>) {
    s.epoch.fetch_add(1, Ordering::SeqCst);
    q.clear();
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    #[test]
    fn stale_login_completion_does_not_cancel_newer_session() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let steam = steam::SteamService::new().unwrap();
        let access = format!(
            "a.{}.b",
            URL_SAFE_NO_PAD.encode(br#"{"sub":"123","aud":["mobile"]}"#)
        );
        steam
            .restore_session(
                "fixture",
                steam::SteamSession {
                    steam_id: "123".into(),
                    account_name: "synthetic-fixture".into(),
                    access_token: access,
                    refresh_token: "synthetic-refresh".into(),
                    session_id: "synthetic-session".into(),
                    local_guard_verified: true,
                },
                Some("123"),
            )
            .unwrap();
        let s = AppState {
            vault: Mutex::new(vault::Vault::new(
                std::env::temp_dir().join("unused-steamguard-fixture"),
            )),
            previews: Mutex::new(HashMap::new()),
            steam,
            epoch: AtomicU64::new(1),
            time_offset: std::sync::atomic::AtomicI64::new(0),
            sync: sync::Controller::default(),
        };
        assert!(s.save_session("fixture", 0).is_err());
        assert!(s.steam.is_logged_in("fixture"));
        s.steam.clear();
    }
    #[test]
    fn legacy_unknown_id_binds_only_after_local_proof_and_never_rebinds_another_account() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        for (expected, proof, succeeds) in [
            ("0", true, true),
            ("0", false, false),
            ("123", false, true),
            ("124", true, false),
        ] {
            let directory = std::env::temp_dir()
                .join(format!("steamguard-binding-test-{}", uuid::Uuid::new_v4()));
            let mut vault = vault::Vault::new(directory.join("vault.sgvault"));
            vault.create("synthetic-vault-password").unwrap();
            let mut token = Token::new("synthetic".into(), "steam".into(), vec![1; 20]);
            token.steam_id = Some(expected.into());
            let id = token.id.clone();
            vault
                .update(|data| {
                    data.tokens.push(token);
                    Ok(())
                })
                .unwrap();
            let steam = steam::SteamService::new().unwrap();
            steam
                .restore_session(
                    &id,
                    steam::SteamSession {
                        steam_id: "123".into(),
                        account_name: "synthetic".into(),
                        access_token: format!(
                            "a.{}.b",
                            URL_SAFE_NO_PAD.encode(br#"{"sub":"123","aud":["mobile"]}"#)
                        ),
                        refresh_token: "synthetic-refresh".into(),
                        session_id: "synthetic-session".into(),
                        local_guard_verified: proof,
                    },
                    None,
                )
                .unwrap();
            let state = AppState {
                vault: Mutex::new(vault),
                previews: Mutex::new(HashMap::new()),
                steam,
                epoch: AtomicU64::new(0),
                time_offset: std::sync::atomic::AtomicI64::new(0),
                sync: sync::Controller::default(),
            };
            assert_eq!(state.save_session(&id, 0).is_ok(), succeeds);
            let mut vault = state.vault.lock().unwrap();
            assert_eq!(
                vault.ensure().unwrap().tokens[0].steam_id.as_deref(),
                Some(if succeeds { "123" } else { expected })
            );
            vault.lock();
            vault.unlock("synthetic-vault-password").unwrap();
            assert_eq!(
                vault.ensure().unwrap().tokens[0].steam_id.as_deref(),
                Some(if succeeds { "123" } else { expected })
            );
            vault.lock();
            state.steam.clear();
            std::fs::remove_dir_all(directory).unwrap();
        }
    }
    #[test]
    #[ignore = "Set WATT_TEST_MPO to a private local backup; never logs account data"]
    fn private_mpo_encrypted_backup_and_legacy_export_roundtrip() {
        let path = std::env::var("WATT_TEST_MPO").expect("Set private fixture path");
        let bytes = Zeroizing::new(std::fs::read(path).expect("Read private fixture"));
        let tokens =
            import::parse_import(&bytes, None, "private.mpo").expect("Import private fixture");
        assert!(!tokens.is_empty());
        let expected = tokens
            .iter()
            .map(|t| otp::code(t, 1_700_000_000).unwrap())
            .collect::<Vec<_>>();
        let data = vault::VaultData {
            tokens,
            sessions: serde_json::Value::Null,
            ..Default::default()
        };
        let encrypted = vault::backup(&data, "disposable fixture password").unwrap();
        let restored = vault::decode(&encrypted, "disposable fixture password").unwrap();
        let legacy =
            import::export_mpo(&restored.tokens, Some("disposable export password")).unwrap();
        let final_tokens =
            import::parse_import(&legacy, Some("disposable export password"), "roundtrip.mpo")
                .unwrap();
        assert!(final_tokens.len() == data.tokens.len());
        for (i, t) in final_tokens.iter().enumerate() {
            assert!(otp::code(t, 1_700_000_000).unwrap() == expected[i]);
            assert!(t.secret == data.tokens[i].secret);
            assert!(t.identity_secret == data.tokens[i].identity_secret);
            assert!(t.device_id == data.tokens[i].device_id);
            assert!(t.steam_id == data.tokens[i].steam_id);
        }
    }
}
#[tauri::command]
async fn vault_change_password(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    q: State<'_, quick_access::QuickAccess>,
    current_password: String,
    new_password: String,
) -> Result<(), String> {
    let _operation = q.operation()?;
    let current = Zeroizing::new(current_password);
    let next = Zeroizing::new(new_password);
    let mut v = s.vault()?;
    v.credential(&current)?;
    if next.chars().count() < 8 {
        return Err("主密码至少需要 8 个字符".into());
    }
    q.set("preview", false)?;
    q.set("biometric", false)?;
    q.clear();
    v.preview_key(None)?;
    // Stale native credentials cannot open the newly salted vault. Disabled
    // preferences also prevent a failed system-store cleanup from being used.
    let _ = app.secure_access().remove("preview");
    let _ = app.secure_access().remove("biometric");
    v.change_password(&current, &next)
}
#[tauri::command(async)]
fn vault_lock(s: State<AppState>, q: State<quick_access::QuickAccess>) -> Result<(), String> {
    s.sync.cancel();
    s.epoch.fetch_add(1, Ordering::SeqCst);
    s.vault()?.lock();
    q.clear();
    s.previews.lock().map_err(|_| "导入缓存不可用")?.clear();
    s.steam.clear();
    Ok(())
}
#[tauri::command(async)]
fn vault_touch(s: State<AppState>) -> Result<(), String> {
    let mut v = s.vault()?;
    v.ensure()?;
    v.touch();
    Ok(())
}
#[tauri::command(async)]
fn list_tokens(s: State<AppState>) -> Result<Vec<TokenView>, String> {
    let mut v = s.vault()?;
    let now = s.timestamp();
    let d = v.ensure()?;
    d.tokens
        .iter()
        .map(|t| {
            Ok(TokenView {
                pinned: t.pinned,
                group: t.group.clone(),
                id: t.id.clone(),
                name: t.name.clone(),
                issuer: t.issuer.clone(),
                icon: t.icon.clone(),
                kind: t.kind.clone(),
                code: if !t.hotp_read_only {
                    otp::code(t, now)?
                } else {
                    String::new()
                },
                hotp_read_only: t.hotp_read_only,
                period: t.period,
                remaining: if t.kind == "hotp" {
                    0
                } else {
                    t.period - now % t.period
                },
                algorithm: t.algorithm.clone(),
                digits: t.digits,
                counter: t.counter,
                steam_id: t.steam_id.clone(),
                account_name: t.account_name.clone(),
                logged_in: s.steam.is_logged_in(&t.id),
                has_identity_secret: t.identity_secret.is_some(),
                enrollment_pending: t
                    .steam_data
                    .as_ref()
                    .is_some_and(|v| v["steamguard_pending"].as_bool() == Some(true)),
            })
        })
        .collect()
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportPreview {
    preview_id: String,
    tokens: Vec<serde_json::Value>,
    duplicates: usize,
    group_count: usize,
    can_commit: bool,
    replacement_sources: Vec<import::replace::Source>,
    replacement_targets: Vec<import::replace::Target>,
}
#[tauri::command]
async fn import_preview(
    s: State<'_, AppState>,
    data: Option<Vec<u8>>,
    filename: Option<String>,
    text: Option<String>,
    password: Option<String>,
) -> Result<ImportPreview, String> {
    s.unlocked()?;
    let epoch = s.epoch.load(Ordering::SeqCst);
    let p = Zeroizing::new(password.unwrap_or_default());
    let bytes = Zeroizing::new(data.unwrap_or_else(|| text.unwrap_or_default().into_bytes()));
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return Err("请选择不超过 10 MB 的令牌文件".into());
    }
    let filename = filename.unwrap_or_default();
    let mut imported_groups = vec![];
    let mut imported_icons = vec![];
    let tokens =
        if filename.ends_with(".sgvault") || bytes.windows(16).any(|w| w == b"SteamGuard Vault") {
            let decoded = vault::decode(&bytes, &p)?;
            imported_groups = decoded.group_names();
            imported_icons = decoded.saved_icons;
            decoded.tokens
        } else {
            import::parse_import(
                &bytes,
                if p.is_empty() { None } else { Some(&p) },
                &filename,
            )?
        };
    prepare_import_preview(&s, tokens, imported_groups, imported_icons, epoch)
}
fn prepare_import_preview(
    s: &AppState,
    tokens: Vec<Token>,
    imported_groups: Vec<String>,
    imported_icons: Vec<models::SavedIcon>,
    epoch: u64,
) -> Result<ImportPreview, String> {
    let mut staged = Preview {
        groups: imported_groups,
        tokens,
        saved_icons: imported_icons,
        created: models::now(),
        expected_revision: None,
    };
    if staged.tokens.len() > 1000 {
        return Err("一次最多导入 1000 个令牌".into());
    }
    for t in &staged.tokens {
        t.validate()?;
    }
    let mut v = s.vault()?;
    staged.expected_revision = Some(v.revision.clone());
    let existing = &v.ensure()?.tokens;
    if s.epoch.load(Ordering::SeqCst) != epoch {
        return Err("保险库状态已变化，请重新导入".into());
    }
    let count = staged.tokens.len();
    let mut seen = std::collections::HashSet::new();
    let visible = staged
        .tokens
        .iter()
        .filter(|t| {
            !existing
                .iter()
                .any(|e| e.kind == t.kind && e.secret == t.secret)
                && seen.insert((t.kind.as_str(), t.secret.as_slice()))
        })
        .collect::<Vec<_>>();
    let mut metadata_changes = false;
    let mut checked = vault::VaultData {
        tokens: existing.clone(),
        ..Default::default()
    };
    // Dry run validates both existing duplicates and conflicting duplicates in the file.
    checked.merge_import(staged.tokens.clone(), staged.groups.clone())?;
    for incoming in &staged.tokens {
        if let Some(old) = existing
            .iter()
            .find(|e| e.kind == incoming.kind && e.secret == incoming.secret)
        {
            let mut old = old.clone();
            metadata_changes |= vault::merge_metadata(&mut old, incoming)?;
            old.erase();
        }
    }
    checked.tokens.iter_mut().for_each(Token::erase);
    let (replacement_sources, replacement_targets) =
        import::replace::choices(&staged.tokens, existing);
    let new_groups = staged
        .groups
        .iter()
        .any(|g| !v.data.as_ref().is_some_and(|d| d.group_names().contains(g)));
    let result = ImportPreview {
        preview_id: uuid::Uuid::new_v4().to_string(),
        tokens: visible
            .iter()
            .map(|t| serde_json::json!({"name":t.name,"issuer":t.issuer,"kind":t.kind}))
            .collect(),
        duplicates: count - visible.len(),
        group_count: staged.groups.len(),
        can_commit: !visible.is_empty() || metadata_changes || new_groups,
        replacement_sources,
        replacement_targets,
    };
    drop(visible);
    drop(seen);
    let mut previews = s.previews.lock().map_err(|_| "导入缓存不可用")?;
    previews.clear();
    previews.insert(result.preview_id.clone(), staged);
    v.touch();
    Ok(result)
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QrImportPreview {
    #[serde(flatten)]
    progress: import::qr::Progress,
    preview: Option<ImportPreview>,
}
#[tauri::command(async)]
fn import_qr_preview(s: State<AppState>, payloads: Vec<String>) -> Result<QrImportPreview, String> {
    qr_import_preview(&s, payloads)
}
fn qr_import_preview(s: &AppState, payloads: Vec<String>) -> Result<QrImportPreview, String> {
    s.unlocked()?;
    let epoch = s.epoch.load(Ordering::SeqCst);
    let payloads = Zeroizing::new(payloads);
    let mut collection = import::qr::collect(&payloads)?;
    let preview = if collection.progress.complete {
        Some(prepare_import_preview(
            s,
            std::mem::take(&mut collection.tokens),
            vec![],
            vec![],
            epoch,
        )?)
    } else {
        let mut v = s.vault()?;
        v.ensure()?;
        if epoch != s.epoch.load(Ordering::SeqCst) {
            return Err("保险库状态已变化，请重新导入".into());
        }
        v.touch();
        None
    };
    // Progress has no secrets; token data stays in the expiring native preview.
    Ok(QrImportPreview {
        progress: import::qr::Progress {
            source: collection.progress.source,
            received: collection.progress.received,
            expected: collection.progress.expected,
            missing: std::mem::take(&mut collection.progress.missing),
            duplicate_codes: collection.progress.duplicate_codes,
            token_count: collection.progress.token_count,
            complete: collection.progress.complete,
        },
        preview,
    })
}
#[tauri::command(async)]
fn import_discard(s: State<AppState>, preview_id: String) -> Result<(), String> {
    s.previews
        .lock()
        .map_err(|_| "导入缓存不可用")?
        .remove(&preview_id);
    Ok(())
}
#[tauri::command(async)]
fn import_camera_supported() -> bool {
    cfg!(mobile)
}
#[tauri::command(async)]
fn import_commit(
    s: State<AppState>,
    preview_id: String,
    replacements: Option<Vec<import::replace::Replacement>>,
) -> Result<usize, String> {
    commit_import_preview(&s, &preview_id, replacements.as_deref().unwrap_or_default())
}
fn commit_import_preview(
    s: &AppState,
    preview_id: &str,
    replacements: &[import::replace::Replacement],
) -> Result<usize, String> {
    let mut v = s.vault()?;
    v.ensure()?;
    let mut p = s
        .previews
        .lock()
        .map_err(|_| "导入缓存不可用")?
        .remove(preview_id)
        .ok_or("预览已过期，请重新导入")?;
    if models::now().saturating_sub(p.created) > 300 {
        return Err("预览已过期，请重新导入".into());
    }
    if !replacements.is_empty() {
        if p.expected_revision.as_deref() != Some(v.revision.as_str()) {
            return Err("保险库状态已变化，请重试".into());
        }
        return v.update(|d| import::replace::apply(d, &p.tokens, replacements));
    }
    v.update(|d| {
        let count = d.merge_import(std::mem::take(&mut p.tokens), std::mem::take(&mut p.groups))?;
        d.merge_saved_icons(std::mem::take(&mut p.saved_icons));
        Ok(count)
    })
}
#[tauri::command(async)]
fn token_groups(s: State<AppState>) -> Result<Vec<String>, String> {
    Ok(s.vault()?.ensure()?.group_names())
}
#[tauri::command(async)]
fn token_group_manage(
    s: State<AppState>,
    action: String,
    name: String,
    next: Option<String>,
) -> Result<(), String> {
    s.vault()?
        .update(|d| d.manage_group(&action, &name, next.as_deref()))
}
#[derive(serde::Deserialize)]
struct IconUpdate {
    value: Option<String>,
}
#[tauri::command(async)]
fn token_update(
    s: State<AppState>,
    id: String,
    name: String,
    group: Option<String>,
    icon: Option<IconUpdate>,
    parameters: Option<token_commands::Parameters>,
) -> Result<(), String> {
    let icon = icon
        .map(|update| {
            update
                .value
                .map(|value| avatar::normalize(&value))
                .transpose()
        })
        .transpose()?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err("名称需为 1–120 个字符".into());
    }
    s.vault()?.update(|d| {
        if group.as_ref().is_some_and(|g| !d.group_names().contains(g)) {
            return Err("分组不存在，请先创建分组".into());
        }
        let token = d
            .tokens
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("令牌不存在")?;
        if let Some(parameters) = parameters {
            parameters.apply(token)?;
        }
        token.name = name.into();
        token.group = group;
        if let Some(value) = icon {
            if let Some(png) = value
                .as_deref()
                .filter(|v| v.starts_with("data:image/png;base64,"))
            {
                let label = if !token.issuer.trim().is_empty() {
                    token.issuer.trim().to_owned()
                } else {
                    token.name.clone()
                };
                let png = png.to_owned();
                token.icon = value;
                d.ensure_saved_icons_initialized();
                d.remember_icon_if_room(&label, &png);
            } else {
                token.icon = value;
            }
        }
        Ok(())
    })
}
#[tauri::command(async)]
fn saved_icons_list(s: State<AppState>) -> Result<Vec<models::SavedIcon>, String> {
    let mut v = s.vault()?;
    let needs_init = !v.ensure()?.saved_icons_initialized;
    if needs_init {
        v.update(|d| {
            d.ensure_saved_icons_initialized();
            Ok(())
        })?;
    }
    Ok(v.ensure()?.saved_icons.clone())
}
#[tauri::command(async)]
fn saved_icon_save(
    s: State<AppState>,
    label: String,
    data: String,
) -> Result<models::SavedIcon, String> {
    s.vault()?.update(|d| d.save_icon(&label, &data))
}
#[tauri::command(async)]
fn saved_icon_delete(s: State<AppState>, id: String) -> Result<Vec<models::SavedIcon>, String> {
    s.vault()?.update(|d| {
        d.delete_icon(&id)?;
        Ok(d.saved_icons.clone())
    })
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupStatus {
    enabled: bool,
    entries: Vec<backup::BackupEntry>,
    error: Option<String>,
    system_backup: String,
    directory: String,
    external_supported: bool,
}
#[tauri::command]
async fn backup_status(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
) -> Result<BackupStatus, String> {
    let (enabled, entries, error, path, directory) = {
        let v = s.vault()?;
        (
            v.data.as_ref().is_none_or(|d| d.auto_backup),
            backup::list(&v.path)?,
            v.backup_error.clone(),
            v.path.parent().ok_or("存储目录无效")?.to_owned(),
            backup::directory(&v.path)?.to_string_lossy().into_owned(),
        )
    };
    #[cfg(target_os = "ios")]
    let system_backup = match app
        .secure_access()
        .configure_backup(&path.to_string_lossy())
    {
        Ok(()) => "ios-system".into(),
        Err(_) => "ios-unavailable".into(),
    };
    #[cfg(not(target_os = "ios"))]
    let system_backup = {
        let _ = (&app, &path);
        "local".into()
    };
    Ok(BackupStatus {
        enabled,
        entries,
        error,
        system_backup,
        directory,
        external_supported: !cfg!(mobile),
    })
}
#[tauri::command(async)]
fn backup_directory_configure(s: State<AppState>, path: Option<String>) -> Result<(), String> {
    let mut v = s.vault()?;
    v.ensure()?;
    backup::configure_directory(&v.path, path.as_deref())
}
#[tauri::command]
async fn backup_directory_choose(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        let vault_path = {
            let mut v = s.vault()?;
            v.ensure()?;
            v.path.clone()
        };
        let Some(selected) = app.dialog().file().blocking_pick_folder() else {
            return Ok(None);
        };
        let folder = match selected {
            tauri_plugin_dialog::FilePath::Path(p) => p.to_string_lossy().to_string(),
            tauri_plugin_dialog::FilePath::Url(_) => return Err("备份目录无效".into()),
        };
        backup::configure_directory(&vault_path, Some(&folder))?;
        Ok(Some(folder))
    }
    #[cfg(mobile)]
    {
        let _ = (app, s);
        Err("此设置仅适用于桌面端".into())
    }
}
#[tauri::command(async)]
fn backup_configure(s: State<AppState>, enabled: bool) -> Result<(), String> {
    s.vault()?.update(|d| {
        d.auto_backup = enabled;
        Ok(())
    })
}
#[tauri::command(async)]
fn backup_now(s: State<AppState>) -> Result<(), String> {
    let mut v = s.vault()?;
    v.ensure()?;
    let bytes = v.portable_encrypted()?;
    backup::record(&v.path, None, &bytes, models::now())?;
    v.backup_error = None;
    Ok(())
}
#[tauri::command]
async fn backup_export(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    name: String,
) -> Result<Option<String>, String> {
    let bytes = {
        let v = s.vault()?;
        backup::read(&v.path, &name)?
    };
    save_file(&app, &format!("SteamGuard-{name}"), "sgvault", bytes).await
}
#[tauri::command(async)]
fn backup_restore(s: State<AppState>, name: String, password: String) -> Result<usize, String> {
    let password = Zeroizing::new(password);
    let mut v = s.vault()?;
    v.ensure()?;
    let bytes = Zeroizing::new(backup::read(&v.path, &name)?);
    let data = vault::decode(&bytes, &password)?;
    v.update(|d| d.merge_backup(data))
}
#[tauri::command(async)]
fn token_rename(s: State<AppState>, id: String, name: String) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err("名称需为 1–120 个字符".into());
    }
    s.vault()?.update(|d| {
        d.tokens
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("令牌不存在")?
            .name = name.into();
        Ok(())
    })
}
#[tauri::command(async)]
fn token_delete(s: State<AppState>, id: String) -> Result<(), String> {
    s.vault()?
        .update(|d| token_commands::delete(d, std::slice::from_ref(&id)))?;
    s.steam.logout(&id);
    Ok(())
}
#[tauri::command(async)]
fn token_advance(s: State<AppState>, id: String) -> Result<(), String> {
    let mut vault = s.vault()?;
    let device = vault.device_id.clone();
    vault.update(|d| {
        let candidate = d.tokens.iter().find(|t| t.id == id).ok_or("令牌不存在")?;
        if !sync::hotp_allowed(d, candidate, &device) {
            return Err("此 HOTP 由另一设备递增，请先在同步设置中切换主设备".into());
        }

        let t = d
            .tokens
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("令牌不存在")?;
        if t.kind != "hotp" {
            return Err("只有 HOTP 令牌可增加计数".into());
        }
        t.counter = t.counter.checked_add(1).ok_or("计数溢出")?;
        Ok(())
    })
}
#[tauri::command(async)]
fn token_reorder(s: State<AppState>, ids: Vec<String>) -> Result<(), String> {
    s.vault()?.update(|d| {
        let tokens = &mut d.tokens;
        if ids.len() != tokens.len()
            || ids.iter().collect::<std::collections::HashSet<_>>().len() != tokens.len()
        {
            return Err("排序数据无效".into());
        }
        let ordered = ids
            .iter()
            .map(|id| {
                tokens
                    .iter()
                    .find(|t| &t.id == id)
                    .cloned()
                    .ok_or("令牌不存在".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        for token in tokens.iter_mut() {
            token.erase();
        }
        *tokens = ordered;
        for (index, token) in tokens.iter_mut().enumerate() {
            token.sort_order = index as u64 * 1024;
        }
        Ok(())
    })
}
#[tauri::command]
async fn vault_export(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    password: String,
    format: Option<String>,
) -> Result<Option<String>, String> {
    let p = Zeroizing::new(password);
    if p.chars().count() < 8 {
        return Err("备份密码至少需要 8 个字符".into());
    }
    let mpo = format.as_deref() == Some("mpo");
    let bytes = {
        let mut v = s.vault()?;
        let bytes = if mpo {
            import::export_mpo(&v.ensure()?.tokens, Some(&p))?
        } else {
            vault::backup(v.ensure()?, &p)?
        };
        v.touch();
        bytes
    };
    save_file(
        &app,
        if mpo {
            "SteamGuard-backup.mpo"
        } else {
            "SteamGuard-backup.sgvault"
        },
        if mpo { "mpo" } else { "sgvault" },
        bytes,
    )
    .await
}
async fn save_file(
    app: &tauri::AppHandle,
    name: &str,
    ext: &str,
    bytes: Vec<u8>,
) -> Result<Option<String>, String> {
    let bytes = Zeroizing::new(bytes);
    let Some(path) = app
        .dialog()
        .file()
        .add_filter("令牌备份", &[ext])
        .set_file_name(name)
        .blocking_save_file()
    else {
        return Ok(None);
    };
    use std::io::Write;
    use tauri_plugin_fs::FsExt;
    let label = match &path {
        tauri_plugin_dialog::FilePath::Path(p) => p.to_string_lossy().to_string(),
        tauri_plugin_dialog::FilePath::Url(u) => u.to_string(),
    };
    let mut options = tauri_plugin_fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = app
        .fs()
        .open(path, options)
        .map_err(|_| "无法打开保存位置")?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| "无法保存文件")?;
    Ok(Some(label))
}
#[tauri::command(async)]
fn token_uri(s: State<AppState>, id: String) -> Result<String, String> {
    let mut vault = s.vault()?;
    let t = vault
        .ensure()?
        .tokens
        .iter()
        .find(|t| t.id == id)
        .ok_or("令牌不存在")?;
    make_token_uri(t)
}
fn make_token_uri(t: &Token) -> Result<String, String> {
    let kind = if t.kind == "hotp" { "hotp" } else { "totp" };
    let mut u = url::Url::parse(&format!("otpauth://{kind}/")).map_err(|_| "URI 格式错误")?;
    u.set_path(&format!("{}:{}", t.issuer, t.name));
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("secret", &data_encoding::BASE32_NOPAD.encode(&t.secret))
            .append_pair("issuer", &t.issuer)
            .append_pair("algorithm", &t.algorithm)
            .append_pair("digits", &t.digits.to_string());
        if t.kind == "hotp" {
            q.append_pair("counter", &t.counter.to_string());
        } else {
            q.append_pair("period", &t.period.to_string());
        }
        if t.kind == "steam" {
            q.append_pair("encoder", "steam");
        }
    }
    Ok(u.to_string())
}
#[tauri::command]
async fn token_export(
    app: tauri::AppHandle,
    s: State<'_, AppState>,
    id: String,
    format: String,
) -> Result<Option<String>, String> {
    let t = s.token(&id)?;
    if format == "otpauth" {
        let uri = token_uri(s, id)?;
        return save_file(&app, "authenticator.txt", "txt", uri.into_bytes()).await;
    }
    if format != "mafile" || t.kind != "steam" {
        return Err("请选择 Steam 令牌导出 maFile".into());
    }
    use base64::Engine;
    let mut data = t
        .steam_data
        .clone()
        .unwrap_or_else(|| serde_json::json!({}));
    data["shared_secret"] = base64::engine::general_purpose::STANDARD
        .encode(&t.secret)
        .into();
    if let Some(x) = t.identity_secret {
        data["identity_secret"] = x.into()
    };
    if let Some(x) = t.device_id {
        data["device_id"] = x.into()
    };
    if let Some(x) = t.account_name {
        data["account_name"] = x.into()
    };
    if let Some(x) = t.steam_id {
        data["steamid"] = x.into()
    };
    save_file(
        &app,
        "authenticator.maFile",
        "maFile",
        serde_json::to_vec_pretty(&data).map_err(|_| "导出失败")?,
    )
    .await
}
#[tauri::command]
async fn steam_login(
    s: State<'_, AppState>,
    id: String,
    username: String,
    password: String,
) -> Result<steam::LoginStatus, String> {
    s.unlocked()?;
    let t = if id == "new-account" {
        None
    } else {
        Some(s.token(&id)?)
    };
    let p = Zeroizing::new(password);
    let epoch = s.epoch.load(Ordering::SeqCst);
    let r = s
        .steam
        .begin_login(
            &id,
            &username,
            &p,
            t.as_ref().and_then(|t| t.steam_id.as_deref()),
            t.as_ref(),
        )
        .await?;
    if r.status == "authenticated" {
        s.save_session(&id, epoch)?;
    }
    Ok(r)
}
#[tauri::command]
async fn steam_begin_qr(s: State<'_, AppState>, id: String) -> Result<steam::LoginStatus, String> {
    s.unlocked()?;
    let t = if id == "new-account" {
        None
    } else {
        Some(s.token(&id)?)
    };
    let epoch = s.epoch.load(Ordering::SeqCst);
    let result = s
        .steam
        .begin_qr(&id, t.as_ref().and_then(|t| t.steam_id.as_deref()))
        .await?;
    if result.status == "authenticated" {
        s.save_session(&id, epoch)?;
    }
    Ok(result)
}
#[tauri::command]
async fn steam_submit_guard(
    s: State<'_, AppState>,
    id: String,
    code: String,
    code_type: u32,
) -> Result<steam::LoginStatus, String> {
    s.unlocked()?;
    let epoch = s.epoch.load(Ordering::SeqCst);
    let token = if id == "new-account" {
        None
    } else {
        Some(s.token(&id)?)
    };
    let r = s
        .steam
        .submit_guard(&id, &code, code_type, token.as_ref())
        .await?;
    if r.status == "authenticated" {
        s.save_session(&id, epoch)?;
    }
    Ok(r)
}
#[tauri::command]
async fn steam_submit_local_guard(
    s: State<'_, AppState>,
    id: String,
) -> Result<steam::LoginStatus, String> {
    let token = s.token(&id)?;
    let epoch = s.epoch.load(Ordering::SeqCst);
    let result = s.steam.submit_local_guard(&id, &token).await?;
    if result.status == "authenticated" {
        s.save_session(&id, epoch)?;
    }
    Ok(result)
}
#[tauri::command]
async fn steam_poll_login(
    s: State<'_, AppState>,
    id: String,
) -> Result<steam::LoginStatus, String> {
    s.unlocked()?;
    let epoch = s.epoch.load(Ordering::SeqCst);
    let r = s.steam.poll_login(&id).await?;
    if r.status == "authenticated" {
        s.save_session(&id, epoch)?;
    }
    Ok(r)
}
#[tauri::command(async)]
fn steam_logout(s: State<AppState>, id: String) -> Result<(), String> {
    s.unlocked()?;
    let mut v = s.vault()?;
    v.update(|d| {
        if let Some(m) = d.sessions.as_object_mut() {
            m.remove(&id);
        }
        Ok(())
    })?;
    s.steam.logout(&id);
    Ok(())
}
#[tauri::command]
async fn steam_confirmations(
    s: State<'_, AppState>,
    id: String,
) -> Result<Vec<steam::Confirmation>, String> {
    let t = s.token(&id)?;
    s.steam
        .confirmations(
            &id,
            t.identity_secret
                .as_deref()
                .ok_or("缺少 identity_secret，无法加载交易确认")?,
            t.device_id
                .as_deref()
                .ok_or("缺少设备标识，请重新导入完整 maFile")?,
            t.steam_id.as_deref(),
        )
        .await
}
#[tauri::command]
async fn steam_confirmation_action(
    s: State<'_, AppState>,
    id: String,
    confirmation_id: String,
    confirmation_key: String,
    approve: bool,
) -> Result<(), String> {
    let t = s.token(&id)?;
    s.steam
        .act_confirmation(
            &id,
            t.identity_secret.as_deref().ok_or("缺少确认密钥")?,
            t.device_id.as_deref().ok_or("缺少设备标识")?,
            t.steam_id.as_deref(),
            &confirmation_id,
            &confirmation_key,
            approve,
        )
        .await
}
#[tauri::command]
async fn steam_market(
    s: State<'_, AppState>,
    id: String,
    start: Option<u32>,
    count: Option<u32>,
) -> Result<serde_json::Value, String> {
    s.token(&id)?;
    s.steam
        .market_listings(&id, start.unwrap_or(0), count.unwrap_or(20).clamp(1, 100))
        .await
}
#[tauri::command]
async fn steam_market_search(
    s: State<'_, AppState>,
    query: String,
    start: Option<u32>,
) -> Result<serde_json::Value, String> {
    s.unlocked()?;
    s.steam.market_search(&query, start.unwrap_or(0), 20).await
}
#[tauri::command]
async fn steam_qr_info(
    s: State<'_, AppState>,
    id: String,
    url: String,
) -> Result<serde_json::Value, String> {
    let t = s.token(&id)?;
    s.steam
        .qr_login_info(&id, &url, t.steam_id.as_deref())
        .await
}
#[tauri::command]
async fn steam_qr_approve(
    s: State<'_, AppState>,
    id: String,
    url: String,
    approve: bool,
) -> Result<(), String> {
    let t = s.token(&id)?;
    s.steam
        .approve_qr_login(&id, &url, &t.secret, t.steam_id.as_deref(), approve)
        .await
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnrollmentView {
    id: String,
    phone_hint: String,
    revocation_code: String,
    needs_activation: bool,
}
struct EnrollmentContext {
    epoch: u64,
    lease: vault::RecoveryLease,
    session: steam::SteamSession,
}
fn enrollment_context(s: &AppState, id: &str) -> Result<EnrollmentContext, String> {
    let mut v = s.vault()?;
    v.ensure()?;
    v.touch();
    Ok(EnrollmentContext {
        epoch: s.epoch.load(Ordering::SeqCst),
        lease: v.lease()?,
        session: s.steam.export_session(id).ok_or("请先登录 Steam")?,
    })
}
fn persist_enrollment(
    s: &AppState,
    e: steam::EnrollmentSecret,
    name: Option<String>,
    pending: bool,
    context: EnrollmentContext,
) -> Result<EnrollmentView, String> {
    // Persist recovery material before reporting SMS activation or transfer success.
    use base64::{engine::general_purpose::STANDARD, Engine};
    let mut v = s.vault()?;
    let existing = v
        .data
        .as_ref()
        .and_then(|d| {
            d.tokens
                .iter()
                .find(|t| t.steam_id.as_deref() == Some(&e.steam_id))
        })
        .map(|t| t.id.clone());
    let mut t = Token::new(
        name.filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| e.account_name.clone()),
        "steam".into(),
        e.shared_secret,
    );
    if let Some(id) = existing {
        t.id = id;
    }
    t.steam_id = Some(e.steam_id.clone());
    t.account_name = Some(e.account_name.clone());
    t.identity_secret = Some(STANDARD.encode(&e.identity_secret));
    t.device_id = Some(e.device_id.clone());
    t.steam_data = Some(
        serde_json::json!({"steamid":e.steam_id,"account_name":e.account_name,"identity_secret":STANDARD.encode(e.identity_secret),"device_id":e.device_id,"serial_number":e.serial_number,"revocation_code":e.revocation_code,"token_gid":e.token_gid,"steamguard_pending":pending}),
    );
    let result = EnrollmentView {
        id: t.id.clone(),
        phone_hint: e.phone_number_hint,
        revocation_code: e.revocation_code,
        needs_activation: pending,
    };
    let mut sessions = serde_json::json!({});
    sessions[&result.id] = serde_json::to_value(&context.session).map_err(|_| "无法保存会话")?;
    let checkpoint = context.lease.checkpoint(&vault::VaultData {
        tokens: vec![t.clone()],
        sessions,
        network: s.steam.network_settings(),
        ..Default::default()
    })?;
    if s.epoch.load(Ordering::SeqCst) != context.epoch || v.data.is_none() {
        return Err(
            "新令牌已加密保存。请解锁保险库，应用会自动恢复，再继续激活或导出备份。".into(),
        );
    }
    let d = v.ensure()?;
    if let Some(old) = d.tokens.iter_mut().find(|x| x.id == t.id) {
        old.erase();
        *old = t
    } else {
        d.tokens.push(t)
    }
    if !d.sessions.is_object() {
        d.sessions = serde_json::json!({})
    };
    d.sessions[&result.id] = serde_json::to_value(&context.session).map_err(|_| "无法保存会话")?;
    s.steam
        .restore_session(&result.id, context.session, Some(&e.steam_id))?;
    s.time_offset.store(
        e.server_time as i64 - models::now() as i64,
        Ordering::Relaxed,
    );
    v.touch();
    v.save()?;
    let _ = std::fs::remove_file(checkpoint);
    Ok(result)
}
#[tauri::command]
async fn steam_enroll_begin(
    s: State<'_, AppState>,
    id: String,
    name: Option<String>,
) -> Result<EnrollmentView, String> {
    let context = enrollment_context(&s, &id)?;
    let e = s.steam.begin_enrollment(&id, None).await?;
    persist_enrollment(&s, e, name, true, context)
}
#[tauri::command]
async fn steam_enroll_finalize(
    s: State<'_, AppState>,
    id: String,
    sms_code: String,
) -> Result<(), String> {
    let t = s.token(&id)?;
    s.steam
        .finalize_enrollment(&id, &t.secret, &sms_code, t.steam_id.as_deref())
        .await?;
    let mut v = s.vault()?;
    if let Some(t) = v.ensure()?.tokens.iter_mut().find(|t| t.id == id) {
        if let Some(d) = &mut t.steam_data {
            d["steamguard_pending"] = false.into()
        }
    }
    v.touch();
    v.save()
}
#[tauri::command]
async fn steam_transfer_begin(s: State<'_, AppState>, id: String) -> Result<(), String> {
    s.unlocked()?;
    s.steam.begin_transfer(&id, None).await
}
#[tauri::command]
async fn steam_transfer_finish(
    s: State<'_, AppState>,
    id: String,
    sms_code: String,
    name: Option<String>,
) -> Result<EnrollmentView, String> {
    let context = enrollment_context(&s, &id)?;
    let e = s.steam.finish_transfer(&id, &sms_code, None).await?;
    persist_enrollment(&s, e, name, false, context)
}
#[tauri::command]
async fn steam_remove_authenticator(
    s: State<'_, AppState>,
    id: String,
    revocation_code: String,
) -> Result<(), String> {
    let t = s.token(&id)?;
    let r = Zeroizing::new(revocation_code);
    s.steam
        .remove_authenticator(&id, &r, t.steam_id.as_deref())
        .await?;
    let mut v = s.vault()?;
    if let Some(m) = v.ensure()?.sessions.as_object_mut() {
        m.remove(&id);
    };
    if let Some(t) = v.ensure()?.tokens.iter_mut().find(|t| t.id == id) {
        if let Some(data) = &mut t.steam_data {
            data["steamguard_removed"] = true.into()
        }
    }
    v.touch();
    v.save()
}
#[tauri::command(async)]
fn steam_network_settings(s: State<AppState>) -> Result<network::NetworkSettings, String> {
    s.unlocked()?;
    Ok(s.steam.network_settings())
}
#[tauri::command(async)]
fn steam_network_configure(
    s: State<AppState>,
    settings: network::NetworkSettings,
) -> Result<(), String> {
    let mut v = s.vault()?;
    let old = v.ensure()?.network.clone();
    s.steam.configure_network(settings.clone())?;
    v.ensure()?.network = settings;
    v.touch();
    if let Err(e) = v.save() {
        v.ensure()?.network = old.clone();
        let _ = s.steam.configure_network(old);
        return Err(e);
    }
    Ok(())
}
#[tauri::command]
async fn steam_network_diagnostics(s: State<'_, AppState>) -> Result<steam::NetworkReport, String> {
    s.unlocked()?;
    s.steam.network_diagnostics().await
}
#[tauri::command]
async fn sync_time(s: State<'_, AppState>) -> Result<i64, String> {
    s.unlocked()?;
    let start = models::now() as i64;
    let server = s.steam.server_time().await? as i64;
    let offset = server - (start + models::now() as i64) / 2;
    s.time_offset.store(offset, Ordering::Relaxed);
    Ok(offset)
}
#[tauri::command(async)]
fn open_external(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let u = url::Url::parse(&url).map_err(|_| "链接无效")?;
    if u.scheme() != "https"
        || ![
            "steamcommunity.com",
            "store.steampowered.com",
            "help.steampowered.com",
            "login.steampowered.com",
        ]
        .contains(&u.host_str().unwrap_or(""))
    {
        return Err("仅允许打开 Steam 官方 HTTPS 页面".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "无法打开浏览器".into())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_quick_access::init());
    let builder = builder
        .plugin(tauri_plugin_cloud_auth::init())
        .plugin(tauri_plugin_private_clipboard::init())
        .plugin(tauri_plugin_system_entry::init())
        .plugin(tauri_plugin_icloud_sync::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name("SteamGuard")
                .arg("--autostart")
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .setup(|app| {
            app.manage(updates::Controller::default());
            app.manage(qr_capture::Controller::default());
            sync::cloud::initialize(app.handle().clone());
            sync::icloud::initialize(app.handle().clone());
            app.manage(clipboard::Controller::new(
                app.path()
                    .app_local_data_dir()?
                    .join("device-only/clipboard.json"),
            ));
            backup_external::install(app.handle().clone());
            let path = app.path().app_data_dir()?.join("vault.sgvault");
            std::fs::create_dir_all(path.parent().ok_or("存储目录无效")?.join("device-only"))?;
            #[cfg(target_os = "ios")]
            {
                let handle = app.handle().clone();
                let directory = path.parent().ok_or("存储目录无效")?.to_owned();
                tauri::async_runtime::spawn(async move {
                    let _ = handle
                        .secure_access()
                        .configure_backup(&directory.to_string_lossy());
                });
            }
            app.manage(quick_access::QuickAccess::new(
                path.parent().ok_or("存储目录无效")?,
            ));
            let steam = steam::SteamService::new().map_err(std::io::Error::other)?;
            app.manage(AppState {
                vault: Mutex::new(vault::Vault::new(path)),
                previews: Mutex::new(HashMap::new()),
                steam,
                epoch: AtomicU64::new(0),
                time_offset: std::sync::atomic::AtomicI64::new(0),
                sync: sync::Controller::default(),
            });
            system_entries::initialize(app.handle())?;
            #[cfg(desktop)]
            {
                desktop::setup(app)?;
                automation_otp::initialize(app.handle().clone()).map_err(std::io::Error::other)?;
            }
            Ok(())
        })
        .on_window_event(|_window, _event| {
            #[cfg(desktop)]
            desktop::window_event(_window, _event);
        })
        .invoke_handler(|invoke| {
            if !desktop::allowed_invoke(
                invoke.message.webview_ref().label(),
                invoke.message.command(),
            ) {
                invoke.resolver.reject("快捷窗口不允许此操作");
                return true;
            }
            let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
                desktop::desktop_localize,
                desktop::desktop_settings,
                desktop::desktop_configure,
                desktop::desktop_snapshot,
                desktop::desktop_codes,
                desktop::desktop_copy,
                desktop::desktop_open_main,
                desktop::desktop_hide,
                updates::update_check,
                updates::update_cached,
                updates::update_install,
                updates::update_cancel,
                updates::update_open_download,
                qr_capture::qr_desktop_capabilities,
                qr_capture::qr_pick_images,
                qr_capture::qr_read_clipboard_image,
                qr_capture::qr_capture_screens,
                qr_capture::qr_capture_region,
                qr_capture::qr_capture_snapshot,
                qr_capture::qr_capture_finish,
                qr_capture::qr_capture_cancel,
                clipboard::clipboard_settings,
                clipboard::clipboard_configure,
                clipboard::clipboard_housekeeping,
                clipboard::token_copy,
                clipboard::token_id_copy,
                clipboard::token_recovery_copy,
                clipboard::token_uri_copy,
                token_commands::token_private_details,
                token_commands::token_private_details_update,
                token_commands::token_recovery_mark,
                sync::icloud::icloud_status,
                sync::icloud::icloud_watch,
                system_entries::system_entries_status,
                system_entries::system_entries_configure,
                system_entries::system_entry_take,
                system_entries::system_entries_refresh,
                sync::cloud::cloud_providers,
                sync::cloud::cloud_auth_start,
                sync::cloud::cloud_auth_poll,
                sync::cloud::cloud_auth_cancel,
                sync::commands::sync_status,
                sync::commands::sync_update_credentials,
                sync::commands::sync_set_alias,
                sync::commands::sync_connection_info,
                sync::commands::sync_connect,
                sync::commands::sync_discover,
                sync::commands::sync_switch,
                sync::commands::sync_run,
                sync::commands::sync_pause,
                sync::commands::sync_disconnect,
                sync::commands::sync_resolve,
                sync::commands::sync_claim_hotp,
                vault_status,
                appearance_configure,
                ui_localize,
                vault_background,
                quick_capabilities,
                quick_configure,
                quick_biometric_unlock,
                quick_preview_enter,
                quick_preview_tokens,
                quick_preview_exit,
                vault_create,
                vault_unlock,
                vault_lock,
                vault_change_password,
                vault_touch,
                list_tokens,
                import_preview,
                import_qr_preview,
                import_discard,
                import_camera_supported,
                import_commit,
                migration::token_export_qr_batch,
                token_commands::token_create,
                token_commands::token_codes,
                token_commands::token_current_code,
                token_commands::token_batch,
                token_commands::trash_list,
                token_commands::trash_restore,
                token_commands::trash_delete,
                token_groups,
                token_group_manage,
                token_update,
                saved_icons_list,
                saved_icon_save,
                saved_icon_delete,
                avatar_website::avatar_from_website,
                backup_commands::backup_preview,
                backup_commands::backup_restore_selected,
                backup_external::backup_external_status,
                backup_external::backup_external_choose,
                backup_external::backup_external_clear,
                backup_status,
                backup_directory_configure,
                backup_directory_choose,
                backup_configure,
                backup_now,
                backup_export,
                backup_restore,
                token_rename,
                token_delete,
                token_advance,
                token_reorder,
                vault_export,
                token_uri,
                token_export,
                steam_login,
                steam_begin_qr,
                steam_submit_guard,
                steam_submit_local_guard,
                steam_poll_login,
                steam_logout,
                steam_confirmations,
                steam_confirmation_action,
                steam_market,
                steam_market_search,
                steam_qr_info,
                steam_qr_approve,
                steam_enroll_begin,
                steam_enroll_finalize,
                steam_transfer_begin,
                steam_transfer_finish,
                steam_remove_authenticator,
                steam_network_settings,
                steam_network_configure,
                steam_network_diagnostics,
                sync_time,
                open_external
            ];
            handler(invoke)
        })
        .build(tauri::generate_context!())
        .expect("SteamGuard runtime failed")
        .run(|app, event| {
            #[cfg(desktop)]
            if let tauri::RunEvent::Exit = &event {
                if let Some(service) = app.try_state::<automation_otp::Controller>() {
                    service.stop();
                }
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } = event
            {
                let _ = desktop::open_main(app);
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod qr_import_tests {
    use super::*;
    fn state(path: std::path::PathBuf, password: &str) -> AppState {
        let mut vault = vault::Vault::new(path);
        vault.create(password).unwrap();
        AppState {
            vault: Mutex::new(vault),
            previews: Mutex::new(HashMap::new()),
            steam: steam::SteamService::new().unwrap(),
            epoch: AtomicU64::new(0),
            time_offset: std::sync::atomic::AtomicI64::new(0),
            sync: sync::Controller::default(),
        }
    }
    #[test]
    fn replacement_keeps_target_metadata_and_never_imports_unselected_entries() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let s = state(dir.join("vault.sgvault"), "synthetic-password");
        let mut old = Token::new("My label".into(), "totp".into(), vec![1; 32]);
        old.group = Some("Work".into());
        old.issuer = "My issuer".into();
        old.notes = "My notes".into();
        old.pinned = true;
        old.sort_order = 4;
        let new = Token::new("From export".into(), "totp".into(), vec![2; 32]);
        let steam = Token::new("Steam fixture".into(), "steam".into(), vec![3; 20]);
        let unrelated = Token::new("Unselected".into(), "totp".into(), vec![4; 32]);
        s.vault()
            .unwrap()
            .update(|d| {
                d.tokens = vec![old.clone(), new.clone(), steam.clone()];
                Ok(())
            })
            .unwrap();
        let replacement = import::replace::Replacement {
            source_index: 0,
            target_id: old.id.clone(),
        };
        let incoming = || vec![new.clone(), unrelated.clone()];
        let preview = prepare_import_preview(&s, incoming(), vec![], vec![], 0).unwrap();
        assert_eq!(preview.tokens.len(), 1);
        assert_eq!(preview.replacement_sources.len(), 2);
        assert_eq!(preview.replacement_targets.len(), 2);
        s.vault()
            .unwrap()
            .update(|d| {
                d.tokens[0].notes.push('!');
                Ok(())
            })
            .unwrap();
        assert!(
            commit_import_preview(&s, &preview.preview_id, std::slice::from_ref(&replacement))
                .is_err()
        );

        let preview = prepare_import_preview(&s, incoming(), vec![], vec![], 0).unwrap();
        assert_eq!(
            commit_import_preview(&s, &preview.preview_id, &[replacement]).unwrap(),
            1
        );
        let mut v = s.vault().unwrap();
        v.lock();
        v.unlock("synthetic-password").unwrap();
        let data = v.ensure().unwrap();
        assert_eq!(data.tokens.len(), 2);
        let result = data.tokens.iter().find(|t| t.id == old.id).unwrap();
        assert_eq!(result.secret, new.secret);
        assert_eq!(result.name, old.name);
        assert_eq!(result.group, old.group);
        assert_eq!(result.issuer, old.issuer);
        assert_eq!(result.notes, "My notes!");
        assert!(result.pinned);
        assert_eq!(result.sort_order, 4);
        assert!(data
            .tokens
            .iter()
            .any(|t| t.id == steam.id && t.secret == steam.secret));
        assert_eq!(data.trash.len(), 2);
        assert!(data
            .trash
            .iter()
            .any(|entry| entry.token.secret == old.secret && entry.token.id != old.id));
        v.lock();
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn steam_metadata_only_preview_can_commit_and_conflicting_preview_is_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "steamguard-enrich-preview-{}",
            uuid::Uuid::new_v4()
        ));
        let s = state(dir.join("vault.sgvault"), "synthetic-password");
        let old = Token::new("old fixture".into(), "steam".into(), vec![9; 20]);
        s.vault()
            .unwrap()
            .update(|d| {
                d.tokens.push(old.clone());
                Ok(())
            })
            .unwrap();
        let mut enriched = old;
        enriched.steam_id = Some("12345".into());
        enriched.identity_secret = Some("synthetic-identity".into());
        enriched.device_id = Some("android:fixture".into());
        let preview =
            prepare_import_preview(&s, vec![enriched.clone()], vec![], vec![], 0).unwrap();
        assert!(preview.can_commit);
        assert!(preview.tokens.is_empty());
        assert_eq!(preview.duplicates, 1);
        assert_eq!(
            commit_import_preview(&s, &preview.preview_id, &[]).unwrap(),
            0
        );
        assert_eq!(
            s.vault().unwrap().ensure().unwrap().tokens[0].steam_id,
            enriched.steam_id
        );
        enriched.steam_id = Some("different-steam-id".into());
        assert!(prepare_import_preview(&s, vec![enriched], vec![], vec![], 0).is_err());
        s.vault().unwrap().lock();
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn version_two_zero_id_pages_import_twenty_two_tokens_in_one_commit() {
        let dir =
            std::env::temp_dir().join(format!("steamguard-qr-v2-test-{}", uuid::Uuid::new_v4()));
        let s = state(dir.join("vault.sgvault"), "synthetic-password");
        let first = import::qr::tests::v2_uri(0, 10, 0);
        let middle = import::qr::tests::v2_uri(1, 10, 10);
        let last = import::qr::tests::v2_uri(2, 2, 20);
        let partial = qr_import_preview(&s, vec![middle.clone(), last.clone()]).unwrap();
        assert!(!partial.progress.complete && partial.preview.is_none());
        assert!(s.previews.lock().unwrap().is_empty());
        assert!(s.vault().unwrap().ensure().unwrap().tokens.is_empty());
        let all = qr_import_preview(&s, vec![middle, last, first]).unwrap();
        let preview = all.preview.unwrap();
        assert!(all.progress.complete && preview.can_commit);
        assert_eq!(preview.tokens.len(), 22);
        assert!(s.vault().unwrap().ensure().unwrap().tokens.is_empty());
        commit_import_preview(&s, &preview.preview_id, &[]).unwrap();
        assert!(commit_import_preview(&s, &preview.preview_id, &[]).is_err());
        let mut vault = s.vault().unwrap();
        vault.lock();
        vault.unlock("synthetic-password").unwrap();
        assert_eq!(vault.ensure().unwrap().tokens.len(), 22);
        vault.lock();
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[ignore = "private local QR payload validation; requires STEAMGUARD_GOOGLE_QR_FILE"]
    fn private_google_image_batch_probe() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let input =
            std::env::var("STEAMGUARD_GOOGLE_QR_FILE").expect("private input path required");
        let bytes = Zeroizing::new(std::fs::read(input).expect("cannot read private input"));
        let payloads: Zeroizing<Vec<String>> = Zeroizing::new(
            serde_json::from_slice(&bytes).expect("invalid private input container"),
        );
        let collection = import::qr::collect(&payloads).expect("private batch must decode");
        assert!(collection.progress.complete);
        let unique = collection
            .tokens
            .iter()
            .map(|t| (&t.kind, &t.secret))
            .collect::<std::collections::HashSet<_>>()
            .len();
        let dir = Cleanup(
            std::env::temp_dir().join(format!("steamguard-private-qr-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&dir.0).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let password = Zeroizing::new(uuid::Uuid::new_v4().to_string());
        let s = state(dir.0.join("vault.sgvault"), &password);
        if payloads.len() > 1 {
            let partial = qr_import_preview(&s, payloads[..payloads.len() - 1].to_vec()).unwrap();
            assert!(!partial.progress.complete && partial.preview.is_none());
            assert!(s.vault().unwrap().ensure().unwrap().tokens.is_empty());
        }
        let preview = qr_import_preview(&s, payloads.to_vec())
            .unwrap()
            .preview
            .expect("complete preview required");
        assert!(preview.tokens.len() == unique);
        commit_import_preview(&s, &preview.preview_id, &[]).unwrap();
        let mut vault = s.vault().unwrap();
        vault.lock();
        vault.unlock(&password).unwrap();
        let data = vault.ensure().unwrap();
        assert!(data.tokens.len() == unique);
        for expected in &collection.tokens {
            assert!(data.tokens.iter().any(|t| t.kind == expected.kind
                && t.secret == expected.secret
                && t.algorithm == expected.algorithm
                && t.digits == expected.digits
                && t.name == expected.name
                && t.issuer == expected.issuer));
        }
        vault.lock();
        println!("Private local Google batch: {} pages, {} entries; complete collection, encrypted import and unlock verified", payloads.len(), collection.tokens.len());
    }

    #[test]
    fn incomplete_batches_cannot_commit_and_completed_batch_is_atomic_and_deduplicated() {
        let dir = std::env::temp_dir().join(format!("steamguard-qr-test-{}", uuid::Uuid::new_v4()));
        let mut vault = vault::Vault::new(dir.join("vault.sgvault"));
        vault.create("synthetic-password").unwrap();
        let s = AppState {
            vault: Mutex::new(vault),
            previews: Mutex::new(HashMap::new()),
            steam: steam::SteamService::new().unwrap(),
            epoch: AtomicU64::new(0),
            time_offset: std::sync::atomic::AtomicI64::new(0),
            sync: sync::Controller::default(),
        };
        let first = import::qr::tests::uri(42, 2, 0, "Synthetic first");
        let second = import::qr::tests::uri(42, 2, 1, "Synthetic second");
        let progress = qr_import_preview(&s, vec![second.clone()]).unwrap();
        assert!(!progress.progress.complete && progress.preview.is_none());
        assert!(s.previews.lock().unwrap().is_empty());
        assert!(commit_import_preview(&s, "missing", &[]).is_err());
        assert!(s.vault().unwrap().ensure().unwrap().tokens.is_empty());
        let result = qr_import_preview(&s, vec![second.clone(), first.clone(), second]).unwrap();
        let preview = result.preview.unwrap();
        // Both pages carry the same synthetic secret: show one new token, count one duplicate.
        assert_eq!(preview.tokens.len(), 1);
        assert_eq!(preview.duplicates, 1);
        let serialized = serde_json::to_string(&preview).unwrap();
        assert!(!serialized.contains("1234567890") && !serialized.contains("otpauth-migration"));
        assert!(s.vault().unwrap().ensure().unwrap().tokens.is_empty());
        commit_import_preview(&s, &preview.preview_id, &[]).unwrap();
        assert_eq!(s.vault().unwrap().ensure().unwrap().tokens.len(), 1);
        assert!(s.previews.lock().unwrap().is_empty());
        assert!(qr_import_preview(&s, vec![first])
            .unwrap()
            .preview
            .is_none());
        s.epoch.fetch_add(1, Ordering::SeqCst);
        s.vault().unwrap().lock();
        assert!(qr_import_preview(
            &s,
            vec!["otpauth://totp/Example?secret=GEZDGNBVGY3TQOJQ".into()]
        )
        .is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
