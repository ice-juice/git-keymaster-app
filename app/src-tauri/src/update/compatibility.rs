//! OS compatibility is checked only after manifest authentication, at check and install.
use super::manifest::LatestManifest;
use crate::error::{AppError, Result};
use serde::Serialize;

pub const MINIMUM_MACOS: &str = "14.0";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemCompatibility {
    pub compatible: bool,
    pub minimum_version: Option<String>,
    pub current_version: Option<String>,
    pub message: Option<String>,
}

fn os_version(raw: &str) -> Option<[u32; 3]> {
    let parts: Vec<_> = raw.trim().split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut version = [0; 3];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        version[i] = part.parse().ok()?;
    }
    Some(version)
}

pub fn evaluate(
    doc: &LatestManifest,
    platform: &str,
    current: Option<&str>,
) -> SystemCompatibility {
    if !platform.starts_with("darwin-") {
        return SystemCompatibility {
            compatible: true,
            minimum_version: None,
            current_version: None,
            message: None,
        };
    }
    let declared = doc.minimum_system_versions.get("darwin");
    let minimum = declared.and_then(|v| os_version(v));
    let current_parsed = current.and_then(os_version);
    let policy_floor = os_version(MINIMUM_MACOS).expect("constant OS version");
    let effective = minimum.map(|v| v.max(policy_floor));
    let compatible = matches!((current_parsed, effective), (Some(c), Some(m)) if c >= m);
    let minimum_version = effective.map(|v| format!("{}.{}.{}", v[0], v[1], v[2]));
    let message = if declared.is_none() {
        Some("更新清单缺少已签名的 macOS 最低版本，已阻止安装。请联系发布者提供兼容更新。".into())
    } else if minimum.is_none() {
        Some("更新清单的 macOS 最低版本无效，已阻止安装。".into())
    } else if current_parsed.is_none() {
        Some("暂时无法确定 macOS 版本，已阻止安装。请重新检查或按下载说明核对系统要求。".into())
    } else if !compatible {
        Some(format!("此更新需要 macOS {} 或更高版本，当前系统为 {}。请先备份数据并升级系统，当前保险库保留。", minimum_version.as_deref().unwrap_or(MINIMUM_MACOS), current.unwrap_or("未知")))
    } else {
        None
    };
    SystemCompatibility {
        compatible,
        minimum_version,
        current_version: current.map(str::to_string),
        message,
    }
}

pub fn current(doc: &LatestManifest, platform: &str) -> SystemCompatibility {
    #[cfg(target_os = "macos")]
    let version = crate::sys::run_timeout(
        "/usr/bin/sw_vers",
        &["-productVersion"],
        std::time::Duration::from_secs(3),
    )
    .ok()
    .filter(|(_, _, code)| *code == 0)
    .map(|(out, _, _)| out.trim().to_string());
    #[cfg(not(target_os = "macos"))]
    let version: Option<String> = None;
    evaluate(doc, platform, version.as_deref())
}

pub fn require_compatible(status: &SystemCompatibility) -> Result<()> {
    if status.compatible {
        Ok(())
    } else {
        Err(AppError::Invalid(
            status
                .message
                .clone()
                .unwrap_or_else(|| "当前系统不兼容此更新".into()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest(minimum: Option<&str>) -> LatestManifest {
        let mut json = serde_json::json!({"version":"1.14.0","platforms":{}});
        if let Some(min) = minimum {
            json["minimumSystemVersions"] = serde_json::json!({"darwin":min});
        }
        serde_json::from_value(json).unwrap()
    }
    #[test]
    fn minimum_applies_to_both_native_architectures_and_universal() {
        for target in ["darwin-x86_64", "darwin-aarch64", "darwin-universal"] {
            assert!(!evaluate(&manifest(Some("14.0")), target, Some("13.7.1")).compatible);
            assert!(evaluate(&manifest(Some("14.0")), target, Some("14.0")).compatible);
            assert!(evaluate(&manifest(Some("14.1")), target, Some("15.4.1")).compatible);
        }
    }
    #[test]
    fn missing_invalid_and_unknown_versions_fail_closed() {
        for value in [
            None,
            Some(""),
            Some("14.beta"),
            Some("14.0\nversion:1"),
            Some("14.0.0.0"),
        ] {
            assert!(!evaluate(&manifest(value), "darwin-aarch64", Some("26.0")).compatible);
        }
        for current in [None, Some(""), Some("unknown")] {
            assert!(require_compatible(&evaluate(
                &manifest(Some("14.0")),
                "darwin-aarch64",
                current
            ))
            .is_err());
        }
    }
    #[test]
    fn product_floor_and_newer_package_requirements_both_apply() {
        assert!(!evaluate(&manifest(Some("12.0")), "darwin-x86_64", Some("13.9")).compatible);
        assert!(!evaluate(&manifest(Some("15.0")), "darwin-x86_64", Some("14.9")).compatible);
        assert!(evaluate(&manifest(None), "windows-x86_64", None).compatible);
        assert!(evaluate(&manifest(None), "linux-x86_64", None).compatible);
    }
}
