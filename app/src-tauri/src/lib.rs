//! Tauri 应用入口：注册状态与命令。

pub mod agent;
pub mod app_config;
pub mod onboarding;
pub mod autolock;
pub mod config_migration;
pub mod identity;
pub mod autostart;
pub mod biometric;
mod clipboard;
pub mod camera_perm;
#[cfg(windows)]
mod desktop_media;
pub mod commands;
pub mod cloudflare;
mod content_file;
pub mod session;
pub mod security;
pub mod error;
pub mod git;
pub mod github_auth;
pub mod icons;
pub mod importer;
pub mod locker;
pub mod model;
pub mod qrscan;
pub mod screen_protect;
pub mod net;
pub mod platform;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod single_instance;
pub mod ssh;
pub mod store;
pub mod sync;
pub mod sys;
pub mod totp;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod tray;
pub mod mobile;
pub mod update;
pub mod util;
pub mod vault;
pub mod workspace_path;

use commands::AppState;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::atomic::Ordering;
use tauri::Manager;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::Emitter;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 这些迁移都在动本机 `~/.ssh` 与启动脚本，移动端没有对应物。
    // 注意：`migrate_app_data` 依赖本机配置根目录，移动端要等沙箱路径注入后
    // 才能跑，所以它挪到了 `setup()` 里。
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        // 从访达 / 开始菜单启动时 PATH 往往没有 Homebrew、Git for Windows。
        crate::sys::augment_search_path();
        crate::identity::migrate_app_data();
        crate::sys::migrate_legacy_ssh_names();
        crate::agent::unify::migrate_legacy_scripts();
    }

    #[cfg(windows)]
    {
        // 默认不要 --disable-gpu：白屏根因是主线程堵在 ssh-agent，强制软件渲染只掉帧。
        // 仅当 GAM_DISABLE_GPU=1 时附加，作为兼容性兜底。必须在创建 WebView 之前设置。
        apply_webview2_additional_args();
    }

    // 单实例检测：若已有同款程序在运行，弹窗询问是否通知旧实例锁定保险库后退出。
    // 桌面平台在创建窗口前完成，取消时直接退出、不会闪现界面。
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let single_instance::Decision::Exit = single_instance::check() {
        std::process::exit(0);
    }

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::default().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(camera_perm::init())
        .plugin(clipboard::init())
        .plugin(content_file::init())
        .plugin(screen_protect::init())
        .plugin(biometric::init())
        .plugin(mobile::update::init())
        .plugin(mobile::nav::init())
        .plugin(mobile::bgsync::init());

    // 官方 updater 只编进桌面三 OS。安卓侧载走 mobile::update，禁止把插件加进 APK。
    // 必须用 target_os，不能用 Tauri 的 `desktop`：交叉编译到 Android 时
    // 宿主编译器仍可能带上 desktop，但 tauri-plugin-updater 不会进依赖。
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }

    builder
        .invoke_handler(tauri::generate_handler![
            commands::onboarding::onboarding_get,
            commands::onboarding::onboarding_save_draft,
            commands::onboarding::onboarding_commit,
            commands::onboarding::onboarding_ack_ui,
            commands::onboarding::onboarding_skip,
            commands::onboarding::onboarding_reopen,
            commands::onboarding::onboarding_dismiss_biometrics,
            commands::vault::vault_status,
            commands::vault::default_workspace_path,
            commands::vault::check_workspace_path,
            commands::vault::vault_init,
            commands::vault::vault_unlock,
            commands::vault::vault_unlock_recovery,
            commands::vault::vault_unlock_biometric,
            commands::vault::vault_lock,
            commands::vault::change_password,
            commands::vault::verify_access_password,
            commands::vault::get_kdf_info,
            commands::vault::relax_kdf_for_mobile,
            commands::vault::rotate_recovery_key,
            commands::vault::commit_recovery_key,
            commands::vault::cancel_recovery_key,
            commands::vault::reset_access_password_with_recovery,
            commands::security_migration::security_migration_prepare,
            commands::security_migration::security_migration_activate,
            commands::security_migration::security_migration_cancel,
            commands::vault::vault_try_grace_unlock,
            commands::vault::set_launch_at_login,
            commands::vault::set_grace_days,
            commands::vault::report_activity,
            commands::vault::get_auto_lock_settings,
            commands::vault::set_auto_lock_minutes,
            commands::vault::set_lock_on_sleep,
            commands::vault::set_mobile_background_run,
            commands::vault::factory_reset,
            commands::biometric::biometric_status,
            commands::biometric::biometric_enable,
            commands::biometric::biometric_disable,
            commands::biometric::reveal_authorize_biometric,
            commands::biometric::set_biometric_reveal_enabled,
            commands::biometric::set_biometric_reveal_secret,
            commands::biometric::set_biometric_method,
            commands::security::security_checklist,
            commands::assets::read_ssh_config,
            commands::assets::open_ssh_config,
            commands::assets::scan_keys,
            commands::assets::detect_toolchain,
            commands::assets::list_keys,
            commands::assets::list_identities,
            commands::assets::workspace_nav_counts,
            commands::assets::import_key,
            commands::assets::import_key_from_path,
            commands::assets::test_connection,
            commands::assets::open_url,
            commands::write::generate_key,
            commands::write::generate_ssh_material,
            commands::write::save_generated_ssh_key,
            commands::write::set_key_purpose_intent,
            commands::write::preview_config,
            commands::write::apply_config,
            commands::write::create_identity,
            commands::write::stage_identity_draft,
            commands::write::abort_identity_draft,
            commands::write::update_identity,
            commands::write::delete_identity,
            commands::write::delete_key,
            commands::write::reveal_key_passphrase,
            commands::write::reveal_key_material,
            commands::write::openssh_rsa_to_pem,
            commands::write::export_vault_key_pem,
            commands::agent::agent_status,
            commands::agent::agent_ensure,
            commands::agent::agent_unify_env,
            commands::agent::agent_load,
            commands::agent::agent_load_identity,
            commands::agent::agent_load_all,
            commands::agent::agent_unload,
            commands::agent::agent_clear,
            commands::repo::resolve_url,
            commands::repo::probe_url_identity,
            commands::repo::scan_repos,
            commands::repo::scan_and_import_repos,
            commands::repo::list_managed_repos,
            commands::repo::remove_managed_repo,
            commands::repo::set_repo_remote,
            commands::repo::open_repo_dir,
            commands::repo::add_owner,
            commands::repo::switch_repo_identity,
            commands::repo::inspect_clone_target,
            commands::repo::clone_repo,
            commands::repo::github_pat_status,
            commands::repo::set_github_pat,
            commands::repo::clear_github_pat,
            commands::repo::test_github_pat,
            commands::repo::list_github_orgs,
            commands::repo::upload_public_key,
            commands::repo::git_pat_status,
            commands::repo::reveal_git_pat,
            commands::repo::set_git_pat,
            commands::repo::clear_git_pat,
            commands::repo::test_git_pat,
            commands::repo::list_git_orgs,
            commands::repo::upload_git_public_key,
            commands::gh_cli::gh_cli_status,
            autolock::security_gate_state,
            autolock::security_resume_ready,
            commands::gh_cli::gh_cli_login_state,
            config_migration::configuration_migration_inventory,
            config_migration::configuration_migration_preview,
            config_migration::configuration_migration_apply,
            config_migration::configuration_migration_resume,
            config_migration::configuration_migration_rollback,
            config_migration::configuration_relocate_workspace,
            config_migration::configuration_copy_workspace,
            config_migration::configuration_restore_backup,
            commands::github_auth::github_connections_list,
            commands::github_auth::github_device_start,
            commands::github_auth::github_device_status,
            commands::github_auth::github_device_cancel,
            commands::github_auth::github_connection_confirm,
            commands::github_auth::github_connection_verify,
            commands::github_auth::github_connection_bind,
            commands::github_auth::github_connection_disconnect,
            commands::github_auth::github_orgs_list,
            commands::github_auth::github_public_key_add,
            commands::github_auth::github_connections_cleanup,
            commands::github_auth::github_connections_recover,
            commands::gh_cli::gh_cli_login,
            commands::gh_cli::gh_cli_cancel,
            commands::sync::export_vault_backup,
            commands::sync::inspect_vault_backup,
            commands::sync::import_vault_backup,
            commands::sync::get_cloud_sync_config,
            commands::sync::save_cloud_sync_config,
            commands::sync::export_s3_config,
            commands::sync::import_s3_config,
            commands::sync::import_s3_config_text,
            commands::sync::test_cloud_sync_config,
            commands::sync::get_cloud_sync_status,
            commands::sync::get_cloud_sync_page,
            commands::sync::cloud_sync_push,
            commands::sync::cloud_sync_pull,
            commands::sync::get_auto_sync_settings,
            commands::sync::set_auto_sync_minutes,
            commands::sync::set_attachment_sync_guards,
            commands::sync::report_network_unmetered,
            commands::sync::list_cloud_snapshots,
            commands::sync::restore_cloud_snapshot,
            commands::sync::run_auto_sync_now,
            commands::sync::resolve_cloud_sync_conflicts,
            commands::sync::preview_cloud_restore,
            commands::sync::restore_from_cloud,
            commands::locale::get_ui_locale,
            commands::locale::set_ui_locale,
            commands::window::mobile_leave_app,
            commands::window::apply_close_choice,
            commands::window::get_close_preference,
            commands::window::clear_close_preference,
            commands::update::get_update_source,
            commands::update::save_update_source,
            commands::update::get_auto_check_update,
            commands::update::set_auto_check_update,
            commands::update::check_update,
            commands::update::download_and_install_update,
            commands::update::skip_update_version,
            commands::update::get_last_update_check,
            commands::proxy::get_network_proxy,
            commands::proxy::save_network_proxy,
            commands::proxy::test_network_proxy,
            commands::totp::totp_list,
            commands::totp::totp_add,
            commands::totp::totp_update,
            commands::totp::totp_delete,
            commands::totp::totp_save_groups,
            commands::totp::totp_generate_code,
            commands::totp::totp_parse_uri,
            commands::totp::totp_parse_import,
            commands::totp::totp_import_from_image,
            commands::totp::totp_scan_screen,
            commands::totp::totp_cancel_screen_scan,
            commands::totp::screen_recording_permission,
            commands::qr::render_qr_png,
            commands::qr::decode_qr_from_image,
            commands::qr::qr_history_list,
            commands::qr::qr_history_add,
            commands::qr::qr_history_delete,
            commands::qr::qr_history_clear,
            commands::qr::qr_history_import_legacy,
            camera_perm::request_camera_permission,
            camera_perm::cancel_camera_permission,
            camera_perm::get_camera_permission,
            camera_perm::open_app_permission_settings,
            commands::totp::totp_reveal_secret,
            commands::totp::totp_export_qr,
            commands::accounts::account_list,
            commands::accounts::account_add,
            commands::accounts::account_image_add,
            commands::accounts::account_update,
            commands::accounts::account_delete,
            commands::accounts::account_save_groups,
            commands::accounts::account_reveal_password,
            commands::accounts::account_touch,
            commands::accounts::account_history_list,
            commands::accounts::account_reveal_history,
            commands::accounts::account_rollback_history,
            commands::accounts::account_clear_history,
            commands::files::file_list,
            commands::files::file_add_from_path,
            commands::files::file_add_from_paths,
            commands::files::file_add_bytes,
            commands::files::file_add_bytes_many,
            commands::files::file_update,
            commands::files::file_delete,
            commands::files::file_export,
            commands::files::file_read_bytes,
            commands::files::read_path_bytes,
            commands::files::write_path_bytes,
            commands::files::reveal_path,
            commands::files::file_save_groups,
            commands::locker::locker_list,
            commands::locker::locker_connection_status,
            commands::locker::locker_storage_get,
            commands::locker::locker_storage_save,
            commands::locker::locker_storage_test,
            commands::cloudflare::cloudflare_setup_start,
            commands::cloudflare::cloudflare_setup_status,
            commands::cloudflare::cloudflare_setup_continue,
            commands::cloudflare::cloudflare_setup_cancel,
            commands::cloudflare::cloudflare_setup_result,
            commands::locker::locker_source_stat,
            commands::locker::locker_lookup,
            commands::locker::locker_receive,
            commands::locker::locker_operation_status,
            commands::locker::locker_operations_list,
            commands::locker::locker_operation_resume,
            commands::locker::locker_operation_retarget,
            commands::locker::locker_clear_history,
            commands::locker::locker_migrate_legacy,
            commands::locker::locker_put_from_path,
            commands::locker::locker_put_bytes,
            commands::locker::locker_put_from_vault,
            commands::locker::locker_reveal_code,
            commands::locker::locker_pull,
            commands::locker::locker_pull_by_id,
            commands::locker::locker_pull_bytes,
            commands::locker::locker_pull_bytes_by_id,
            commands::locker::locker_share,
            commands::locker::locker_revoke_share,
            commands::locker::locker_delete,
            commands::locker::locker_get_worker_config,
            commands::locker::locker_save_worker_config,
            commands::locker::locker_probe_worker,
            commands::locker::locker_deploy_status,
            commands::locker::locker_deploy_start,
            commands::locker::locker_deploy_select_account,
            commands::locker::locker_deploy_cancel,
            commands::locker::locker_clear_api_token,
            commands::notes::note_list,
            commands::notes::note_get_body,
            commands::notes::note_upsert,
            commands::notes::note_delete,
            commands::notes::note_asset_add,
            commands::notes::note_asset_get,
            commands::notes::note_save_groups,
            commands::notes::note_export,
            commands::notes::note_export_content,
            commands::notes::note_write_export_file,
            commands::secrets_ui::clipboard_write,
            commands::secrets_ui::clipboard_read,
            commands::secrets_ui::clipboard_clear,
            commands::secrets_ui::get_reveal_settings,
            commands::secrets_ui::confirm_edit_auth,
            commands::secrets_ui::set_reveal_grace_minutes,
            commands::secrets_ui::set_clipboard_clear_seconds,
            commands::secrets_ui::get_clipboard_watch,
            commands::secrets_ui::set_clipboard_watch,
            commands::secrets_ui::set_account_history_limit,
            commands::screen::get_screen_capture_settings,
            commands::screen::set_allow_screenshots,
            commands::secrets_ui::icon_list_builtin,
            commands::secrets_ui::icon_upload_custom,
            commands::secrets_ui::icon_get_custom,
        ])
        .setup(|app| {
            // 移动端的保险库目录只能问 Tauri 的 path API（Android 要走 Context）。
            // 必须在 `AppState::new()`（内部会 `AppConfig::load()`）之前注入，
            // 否则会退化到 `std::env::temp_dir()`，保险库可能被系统清空。
            #[cfg(mobile)]
            {
                let dir = app
                    .path()
                    .app_data_dir()
                    .expect("移动端必须能解析应用私有数据目录");
                std::fs::create_dir_all(&dir).ok();
                crate::identity::init_base_dir(dir);
                crate::identity::migrate_app_data();
                crate::identity::adopt_parent_app_config();
            }

            // 桌面端在 `run()` 开头已经迁移过，这里只负责注册状态。
            app.manage(AppState::new());
            crate::autolock::start(app.handle().clone());
            // 窗口已在，立刻按配置套防护，避免先能截再变黑。
            crate::screen_protect::apply_from_app(app.handle());
            #[cfg(target_os = "ios")]
            crate::mobile::ios_layout::install();
            #[cfg(windows)]
            crate::desktop_media::grant_camera(app.handle());

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                tray::install(app.handle())?;
                let handle = app.handle().clone();
                crate::single_instance::on_ready(move || {
                    let state = handle.state::<AppState>();
                    crate::commands::window::quit_app(&handle, &state);
                });
                commands::agent::bootstrap_git_agent(app.handle());
            }
            crate::update::scheduler::start(app.handle().clone());
            crate::sync::scheduler::start(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            // 移动端没有"关闭窗口"这回事，托盘/最小化也不存在。
            #[cfg(mobile)]
            {
                let _ = (window, event);
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                if window.label() != "main" {
                    return;
                }
                // Tauri creates configured windows before invoking setup. An
                // early focus event has no vault state yet; setup/Ready will
                // install and refresh protection once AppState is registered.
                let Some(state) = window.try_state::<AppState>() else {
                    return;
                };
                if matches!(event, tauri::WindowEvent::Focused(true)) {
                    crate::autolock::refresh_window_protection(window.app_handle());
                }
                let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                    return;
                };
                if state.allow_exit.load(Ordering::SeqCst) {
                    return;
                }
                let action = commands::recover_lock(&state.config).close_action.clone();
                match action.as_deref() {
                    Some("quit") => {}
                    Some("tray") => {
                        api.prevent_close();
                        crate::commands::window::hide_to_tray(window.app_handle());
                    }
                    _ => {
                        api.prevent_close();
                        let _ = window.emit("close-requested", ());
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            match event {
                tauri::RunEvent::Ready => {
                    // WebView / 子 HWND 就绪后再套一次，补上冷启动漏网的合成层。
                    crate::screen_protect::apply_from_app(app);
                    crate::autolock::refresh_window_protection(app);
                    #[cfg(target_os = "ios")]
                    crate::mobile::ios_layout::install();
                }
                tauri::RunEvent::Exit => {
                    crate::commands::gh_cli::shutdown_login();
                    crate::clipboard::clear_on_teardown();
                    #[cfg(not(any(target_os = "android", target_os = "ios")))]
                    crate::single_instance::release_lock();
                }
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { has_visible_windows, .. } => {
                    crate::autolock::refresh_window_protection(app);
                    if !has_visible_windows {
                        // Restoring a window does not invoke grace unlock or synchronization.
                        crate::commands::window::show_main(app);
                    }
                }
                _ => {}
            }
        });
}

/// 仅 `GAM_DISABLE_GPU=1` 时附加软件渲染参数；debug 保留远程调试端口。
#[cfg(any(windows, test))]
fn webview2_extra_browser_args(disable_gpu: bool, debug: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if disable_gpu {
        parts.push("--disable-gpu");
        parts.push("--disable-gpu-compositing");
    }
    if debug {
        parts.push("--remote-debugging-port=9222");
    }
    parts.join(" ")
}

#[cfg(windows)]
fn apply_webview2_additional_args() {
    let extra = webview2_extra_browser_args(
        matches!(std::env::var("GAM_DISABLE_GPU").ok().as_deref(), Some("1")),
        cfg!(debug_assertions),
    );
    if extra.is_empty() {
        return;
    }
    match std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS") {
        Ok(existing) if !existing.trim().is_empty() => {
            let mut merged = existing;
            for flag in extra.split_whitespace() {
                if !merged.split_whitespace().any(|e| e == flag) {
                    merged.push(' ');
                    merged.push_str(flag);
                }
            }
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged);
        }
        _ => std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", extra),
    }
}

#[cfg(test)]
mod tests {
    use super::webview2_extra_browser_args;

    #[test]
    fn webview2_args_default_has_no_disable_gpu() {
        assert_eq!(webview2_extra_browser_args(false, false), "");
        assert_eq!(
            webview2_extra_browser_args(false, true),
            "--remote-debugging-port=9222"
        );
        assert!(!webview2_extra_browser_args(false, true).contains("--disable-gpu"));
    }

    #[test]
    fn webview2_args_gpu_only_when_requested() {
        assert_eq!(
            webview2_extra_browser_args(true, false),
            "--disable-gpu --disable-gpu-compositing"
        );
        assert_eq!(
            webview2_extra_browser_args(true, true),
            "--disable-gpu --disable-gpu-compositing --remote-debugging-port=9222"
        );
    }
}
