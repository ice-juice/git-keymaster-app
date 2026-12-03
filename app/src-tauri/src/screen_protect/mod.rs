//! 新配置允许截图；用户确认引导后应用防护。旧配置保持原来的捕获策略。
//!
//! 各平台能力不同，设置页必须如实展示，不能假装 Linux / iOS 已经涂黑。

use serde::Serialize;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// 当前系统实际做得到的防护。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenCaptureCapability {
    /// Android FLAG_SECURE / Windows WDA。
    Exclude,
    /// macOS sharingType is advisory; modern capture clients can ignore it.
    BestEffort,
    /// iOS：只能在切到后台时藏内容，系统仍可能允许截屏。
    Overlay,
    /// Linux（Wayland / X11）没有可靠的应用级拦截。
    Unsupported,
}

pub fn capability() -> ScreenCaptureCapability {
    #[cfg(any(windows, target_os = "android"))]
    {
        ScreenCaptureCapability::Exclude
    }
    #[cfg(target_os = "macos")]
    {
        ScreenCaptureCapability::BestEffort
    }
    #[cfg(target_os = "ios")]
    {
        ScreenCaptureCapability::Overlay
    }
    #[cfg(target_os = "linux")]
    {
        ScreenCaptureCapability::Unsupported
    }
    #[cfg(not(any(
        windows,
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "linux"
    )))]
    {
        ScreenCaptureCapability::Unsupported
    }
}

pub fn limitation(capability: ScreenCaptureCapability) -> Option<&'static str> {
    match capability {
        ScreenCaptureCapability::BestEffort => Some("尽力减少部分工具捕获；系统截图和现代录屏仍可能包含本应用内容。不要将此作为防泄露保证。"),
        ScreenCaptureCapability::Overlay => Some("后台预览可以遮蔽；系统截屏仍可能拍到当前界面。"),
        ScreenCaptureCapability::Unsupported => Some("当前系统没有可靠的应用级截图拦截接口。"),
        ScreenCaptureCapability::Exclude => None,
    }
}

static LAST_APPLY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// None means the native call has not been checked in this process.
pub fn applied() -> Option<bool> {
    match LAST_APPLY.load(std::sync::atomic::Ordering::Acquire) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// 注册 Android 原生插件；iOS 在 setup 里挂后台遮罩观察者。其它平台为空插件。
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("app-screen-protect")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            {
                let handle =
                    api.register_android_plugin("com.jeck.gitkeymaster", "ScreenProtectPlugin")?;
                app.manage(android::ScreenProtectHandle(handle));
            }
            #[cfg(target_os = "ios")]
            {
                let _ = api;
                ios::install(app);
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                let _ = (app, api);
            }
            Ok(())
        })
        .build()
}

/// 按配置立刻套上或放开防护。`allow_screenshots = false` 表示要防截屏。
pub fn apply(app: &AppHandle, allow_screenshots: bool) {
    let protect = !allow_screenshots;

    #[cfg(target_os = "android")]
    android::set_secure(app, protect);

    #[cfg(target_os = "ios")]
    ios::set_enabled(protect);

    #[cfg(windows)]
    windows::set_excluded(app, protect);

    #[cfg(target_os = "macos")]
    macos::set_sharing_none(app, protect);

    #[cfg(target_os = "linux")]
    linux::apply(app, protect);
}

/// Onboarding must not equate saving a preference with a successful native API call.
/// macOS remains best-effort; iOS provides an overlay, never screenshot exclusion.
pub fn apply_checked(app: &AppHandle, allow_screenshots: bool) -> Result<(), String> {
    let result = apply_native_checked(app, allow_screenshots);
    LAST_APPLY.store(
        if result.is_ok() { 1 } else { 2 },
        std::sync::atomic::Ordering::Release,
    );
    result
}

fn apply_native_checked(app: &AppHandle, allow_screenshots: bool) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        android::set_secure_checked(app, !allow_screenshots)
    }
    #[cfg(not(target_os = "android"))]
    {
        #[cfg(target_os = "macos")]
        return macos::set_sharing_none_checked(app, !allow_screenshots);
        #[cfg(not(target_os = "macos"))]
        {
            #[cfg(windows)]
            windows::check_root(app, !allow_screenshots)?;
            #[cfg(target_os = "linux")]
            if !allow_screenshots {
                return Err("Screen capture exclusion is not supported on this platform".into());
            }
            apply(app, allow_screenshots);
            Ok(())
        }
    }
}

/// 未识别配置前保守防护；加载后以新配置或已有用户的真实设置为准。
pub fn apply_from_app(app: &AppHandle) {
    let allow = app
        .try_state::<crate::commands::AppState>()
        .map(|state| crate::commands::recover_lock(&state.config).allow_screenshots)
        .unwrap_or(false);
    if let Err(error) = apply_checked(app, allow) {
        log::warn!("屏幕保护设置未应用：{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matches_os() {
        #[cfg(any(windows, target_os = "android"))]
        assert_eq!(capability(), ScreenCaptureCapability::Exclude);
        #[cfg(target_os = "macos")]
        assert_eq!(capability(), ScreenCaptureCapability::BestEffort);
        #[cfg(target_os = "ios")]
        assert_eq!(capability(), ScreenCaptureCapability::Overlay);
        #[cfg(target_os = "linux")]
        assert_eq!(capability(), ScreenCaptureCapability::Unsupported);
    }

    #[test]
    fn best_effort_always_has_a_capture_limitation() {
        let text = limitation(ScreenCaptureCapability::BestEffort).unwrap();
        assert!(text.contains("系统截图"));
        assert!(text.contains("现代录屏"));
    }

    #[test]
    fn fresh_config_allows_screenshots_before_consent() {
        let cfg = crate::app_config::AppConfig::default();
        assert!(cfg.allow_screenshots);
    }
}
