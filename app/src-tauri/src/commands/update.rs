//! 自更新 IPC 命令层：薄封装，动态注入 endpoints。

use crate::app_config::UpdateSource;
use crate::commands::{recover_lock, AppState};
use crate::error::{AppError, Result};
use crate::platform;
use crate::update::{self, UpdateCheckResult};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use serde_json::json;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, State};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::Emitter;

#[tauri::command]
pub fn get_update_source(state: State<AppState>) -> Result<UpdateSource> {
    let cfg = recover_lock(&state.config);
    Ok(update::source::effective_source(&cfg))
}

#[tauri::command]
pub fn save_update_source(state: State<AppState>, source: Option<UpdateSource>) -> Result<()> {
    if let Some(ref src) = source {
        let effective = UpdateSource::effective(Some(src));
        let _ = update::source::resolve_endpoints(&effective)?;
    }
    let mut cfg = recover_lock(&state.config);
    cfg.update_source = source;
    cfg.save()
}

#[tauri::command]
pub fn get_auto_check_update(state: State<AppState>) -> Result<bool> {
    let cfg = recover_lock(&state.config);
    Ok(cfg.auto_check_update)
}

#[tauri::command]
pub fn set_auto_check_update(state: State<AppState>, enabled: bool) -> Result<()> {
    let mut cfg = recover_lock(&state.config);
    cfg.auto_check_update = enabled;
    cfg.save()
}

#[tauri::command]
pub async fn check_update(app: AppHandle, state: State<'_, AppState>) -> Result<UpdateCheckResult> {
    let (src, proxy) = {
        let cfg = recover_lock(&state.config);
        (
            update::source::effective_source(&cfg),
            crate::net::effective(&cfg),
        )
    };
    let result = update::run_check(&app, &src, proxy.as_ref()).await?;
    persist_last_check(&state);
    Ok(result)
}

#[tauri::command]
pub async fn download_and_install_update(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    #[cfg(target_os = "ios")]
    {
        let _ = (app, state);
        return Err(AppError::Unsupported("请到 App Store 更新"));
    }
    #[cfg(not(target_os = "ios"))]
    {
        if !platform::self_update_supported() && !platform::sideload_update_supported() {
            return Err(AppError::Invalid(
                "当前安装方式不支持应用内更新，请使用手动下载".into(),
            ));
        }
        if state.update_busy.swap(true, Ordering::SeqCst) {
            return Err(AppError::Other("正在下载更新，请稍候".into()));
        }
        let outcome = install_inner(&app, &state).await;
        state.update_busy.store(false, Ordering::SeqCst);
        outcome
    }
}

#[tauri::command]
pub fn skip_update_version(state: State<AppState>, version: String) -> Result<()> {
    let version = version.trim().to_string();
    if version.is_empty() {
        return Err(AppError::Invalid("版本号不能为空".into()));
    }
    let mut cfg = recover_lock(&state.config);
    cfg.skipped_update_version = Some(version);
    cfg.save()
}

#[tauri::command]
pub fn get_last_update_check(state: State<AppState>) -> Result<Option<String>> {
    let cfg = recover_lock(&state.config);
    Ok(cfg.last_update_check_at.clone())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn install_inner(app: &AppHandle, state: &AppState) -> Result<()> {
    let (src, proxy) = {
        let cfg = recover_lock(&state.config);
        (
            update::source::effective_source(&cfg),
            crate::net::effective(&cfg),
        )
    };
    let endpoints = update::checker::resolve_check_endpoints(&src, proxy.as_ref()).await?;
    let doc = update::manifest::fetch_manifest(&src, proxy.as_ref())
        .await?
        .ok_or_else(|| AppError::Invalid("远端尚未发布更新清单".into()))?;
    let wm = update::watermark::load();
    let trust = update::manifest::accept_manifest(&src, &doc, &wm)?;
    // Recheck the newly fetched, authenticated document at install time; a prior
    // check result in the WebView never authorizes this operation.
    update::compatibility::require_compatible(&update::compatibility::current(
        &doc, &platform::updater_platform_key(),
    ))?;
    if !update::checker::is_newer(&app.package_info().version.to_string(), &doc.version) {
        return Err(AppError::Invalid("不允许安装更低或相同版本".into()));
    }
    let updater = update::checker::build_updater(app, endpoints, proxy.as_ref())?;

    let Some(update) = updater
        .check()
        .await
        .map_err(update::checker::map_updater_err)?
    else {
        return Err(AppError::Invalid("当前已是最新版本".into()));
    };
    update::manifest::verify_selected_asset(
        &doc, &platform::updater_platform_key(), &update.version,
        &update.download_url, &update.signature,
    )?;
    if !update::manifest::versions_equal(&update.version, &doc.version) {
        return Err(AppError::Invalid(
            "更新插件读到的版本与已验证清单不一致，已拒绝".into(),
        ));
    }
    if !update::checker::is_newer(&update.current_version, &update.version) {
        return Err(AppError::Invalid("不允许安装更低或相同版本".into()));
    }
    update::watermark::reject_if_below_floor(&update.version, &wm)?;

    let _ = app.emit(
        "update-progress",
        json!({ "phase": "started", "downloaded": 0, "total": null }),
    );
    let mut downloaded = 0u64;
    update
        .download_and_install(
            |chunk, total| {
                downloaded += chunk as u64;
                let _ = app.emit(
                    "update-progress",
                    json!({
                        "phase": "downloading",
                        "downloaded": downloaded,
                        "total": total
                    }),
                );
            },
            || {
                let _ = app.emit("update-progress", json!({ "phase": "finished" }));
            },
        )
        .await
        .map_err(update::checker::map_updater_err)?;
    // Package signature is bound to the verified manifest before installation.
    let _ = update::manifest::record_verified_manifest(trust, &update.version, true);
    app.restart();
}

#[cfg(target_os = "android")]
async fn install_inner(app: &AppHandle, state: &AppState) -> Result<()> {
    let (src, proxy) = {
        let cfg = recover_lock(&state.config);
        (
            update::source::effective_source(&cfg),
            crate::net::effective(&cfg),
        )
    };
    crate::mobile::update::download_and_install(app, &src, proxy.as_ref()).await
}

fn persist_last_check(state: &AppState) {
    if let Ok(mut cfg) = state.config.lock() {
        cfg.last_update_check_at = Some(iso_now());
        let _ = cfg.save();
    }
}

fn iso_now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
