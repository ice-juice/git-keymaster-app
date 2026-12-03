//! Apple biometric KEKs live only in a device-only Keychain item whose access
//! control is enforced by Security.framework. No file or unauthenticated fallback.
use super::BiometricAvailability;
use crate::error::{AppError, Result};
use objc2_local_authentication::{LABiometryType, LAContext, LAPolicy};
use std::ffi::c_void;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use zeroize::{Zeroize, Zeroizing};

static ACL_VERIFIED: AtomicBool = AtomicBool::new(false);
static LAST_FAILURE: Mutex<Option<&'static str>> = Mutex::new(None);

type Ref = *const c_void;
type MutableRef = *mut c_void;
const SERVICE: &str = "com.jeck.gitkeymaster.biometric.acl.v2";
const LEGACY_SERVICE: &str = "com.jeck.gitkeymaster.biometric";
pub const KEY_PREFIX: &str = "gam-vault-acl-v2-";
const UTF8: u32 = 0x0800_0100;
const BIOMETRY_CURRENT_SET: usize = 1 << 3;

#[repr(C)]
struct KeyCallbacks {
    version: isize,
    retain: Ref,
    release: Ref,
    description: Ref,
    equal: Ref,
    hash: Ref,
}
#[repr(C)]
struct ValueCallbacks {
    version: isize,
    retain: Ref,
    release: Ref,
    description: Ref,
    equal: Ref,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: KeyCallbacks;
    static kCFTypeDictionaryValueCallBacks: ValueCallbacks;
    static kCFBooleanTrue: Ref;
    static kCFAllocatorNull: Ref;
    fn CFRelease(value: Ref);
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> Ref;
    fn CFDataCreateWithBytesNoCopy(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        deallocator: Ref,
    ) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDictionaryCreateMutable(
        allocator: Ref,
        capacity: isize,
        keys: *const KeyCallbacks,
        values: *const ValueCallbacks,
    ) -> MutableRef;
    fn CFDictionarySetValue(dict: MutableRef, key: Ref, value: Ref);
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecClass: Ref;
    static kSecClassGenericPassword: Ref;
    static kSecAttrService: Ref;
    static kSecAttrAccount: Ref;
    static kSecAttrAccessControl: Ref;
    static kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly: Ref;
    static kSecValueData: Ref;
    static kSecReturnData: Ref;
    static kSecUseOperationPrompt: Ref;
    #[cfg(target_os = "macos")]
    static kSecUseDataProtectionKeychain: Ref;
    fn SecAccessControlCreateWithFlags(
        allocator: Ref,
        protection: Ref,
        flags: usize,
        error: *mut Ref,
    ) -> Ref;
    fn SecItemAdd(attributes: Ref, result: *mut Ref) -> i32;
    fn SecItemCopyMatching(query: Ref, result: *mut Ref) -> i32;
    fn SecItemDelete(query: Ref) -> i32;
}

struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}
impl Owned {
    fn checked(raw: Ref) -> Result<Self> {
        if raw.is_null() {
            Err(AppError::Crypto)
        } else {
            Ok(Self(raw))
        }
    }
    fn string(s: &str) -> Result<Self> {
        Self::checked(unsafe {
            CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0)
        })
    }
    fn set(&self, key: Ref, value: Ref) {
        unsafe { CFDictionarySetValue(self.0 as MutableRef, key, value) }
    }
}

fn query(service: &str, key_ref: &str, protected: bool) -> Result<Owned> {
    if !key_ref.starts_with("gam-vault-")
        || !key_ref
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(AppError::BiometricStale);
    }
    let dict = Owned::checked(unsafe {
        CFDictionaryCreateMutable(
            std::ptr::null(),
            0,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    } as Ref)?;
    let service = Owned::string(service)?;
    let account = Owned::string(key_ref)?;
    unsafe {
        dict.set(kSecClass, kSecClassGenericPassword);
        dict.set(kSecAttrService, service.0);
        dict.set(kSecAttrAccount, account.0);
        #[cfg(target_os = "macos")]
        if protected {
            dict.set(kSecUseDataProtectionKeychain, kCFBooleanTrue);
        }
    }
    let _ = protected;
    Ok(dict)
}

fn status_error(status: i32) -> AppError {
    *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(match status {
        -128 => "cancelled",
        -25300 => "itemMissing",
        -25293 => "authenticationOrAcl",
        -25308 => "interactionUnavailable",
        -34018 => "entitlement",
        _ => "keychainError",
    });
    match status {
        -128 => AppError::BiometricCancelled,
        -25300 => AppError::BiometricStale,
        -25293 => AppError::Other("系统身份认证或钥匙串 ACL 未通过。请用访问密码或恢复密钥解锁，核对应用签名与指纹登记后重新启用。".into()),
        -25308 => AppError::Other("系统钥匙串当前不允许交互。请解锁 macOS 会话后重试，或使用访问密码/恢复密钥。".into()),
        -34018 => AppError::Other("当前应用签名或 entitlement 不满足受保护钥匙串要求。请安装经过验证的签名包；可以使用访问密码或恢复密钥，不会降低存储保护。".into()),
        _ => AppError::Other(format!("系统钥匙串拒绝生物识别密钥操作（{status}）。请确认应用签名、设备密码与钥匙串权限；不会降级为文件存储。")),
    }
}

pub fn availability() -> BiometricAvailability {
    let ctx = unsafe { LAContext::new() };
    let available =
        unsafe { ctx.canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics) }
            .is_ok();
    let kind = if unsafe { ctx.biometryType() } == LABiometryType::FaceID {
        "face-id"
    } else {
        "touch-id"
    };
    BiometricAvailability {
        available,
        kind,
        strong: available,
        fingerprint: available && kind == "touch-id",
        face: available && kind == "face-id",
    }
}

pub fn enroll(key_ref: &str, _challenge: &[u8]) -> Result<Vec<u8>> {
    if !key_ref.starts_with(KEY_PREFIX) || !availability().available {
        return Err(AppError::BiometricStale);
    }
    let mut raw = Zeroizing::new(vec![0u8; crate::vault::crypto::KEY_LEN]);
    crate::vault::crypto::fill_random(&mut raw);
    let attrs = query(SERVICE, key_ref, true)?;
    let mut error: Ref = std::ptr::null();
    let access_raw = unsafe {
        SecAccessControlCreateWithFlags(
            std::ptr::null(),
            kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly,
            BIOMETRY_CURRENT_SET,
            &mut error,
        )
    };
    let _error = Owned(error);
    let access = Owned::checked(access_raw)?;
    let data = Owned::checked(unsafe {
        // raw outlives both dictionary and CFData; CoreFoundation must not free it.
        CFDataCreateWithBytesNoCopy(
            std::ptr::null(),
            raw.as_ptr(),
            raw.len() as isize,
            kCFAllocatorNull,
        )
    })?;
    unsafe {
        attrs.set(kSecAttrAccessControl, access.0);
        attrs.set(kSecValueData, data.0);
    }
    // A unique reference is supplied by prepare_enrollment. Never delete an existing
    // protected item before a new ACL round-trip and envelope commit have succeeded.
    let status = unsafe { SecItemAdd(attrs.0, std::ptr::null_mut()) };
    if status != 0 {
        return Err(status_error(status));
    }
    // Round-trip through the actual ACL-protected item before publishing an envelope.
    let checked = Zeroizing::new(read_protected(key_ref, "启用面容 / 指纹解锁")?);
    if checked.as_slice() != raw.as_slice() {
        return Err(AppError::Crypto);
    }
    Ok(raw.to_vec())
}

fn read_protected(key_ref: &str, prompt: &str) -> Result<Vec<u8>> {
    if !key_ref.starts_with(KEY_PREFIX) {
        return Err(AppError::BiometricStale);
    }
    let query = query(SERVICE, key_ref, true)?;
    let prompt = Owned::string(prompt)?;
    unsafe {
        query.set(kSecReturnData, kCFBooleanTrue);
        query.set(kSecUseOperationPrompt, prompt.0);
    }
    let mut result: Ref = std::ptr::null();
    let status = unsafe { SecItemCopyMatching(query.0, &mut result) };
    let result = Owned(result);
    if status != 0 {
        return Err(status_error(status));
    }
    if result.0.is_null()
        || unsafe { CFGetTypeID(result.0) != CFDataGetTypeID() || CFDataGetLength(result.0) != 32 }
    {
        return Err(AppError::BiometricStale);
    }
    ACL_VERIFIED.store(true, Ordering::Release);
    *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(unsafe { std::slice::from_raw_parts(CFDataGetBytePtr(result.0), 32) }.to_vec())
}

pub fn derive(key_ref: &str, _challenge: &[u8]) -> Result<Vec<u8>> {
    read_protected(key_ref, "解锁工作空间")
}

pub fn verify_presence(prompt: &str) -> Result<()> {
    let file = super::store::load()?;
    let mut key = read_protected(&file.key_ref, prompt)?;
    key.zeroize();
    Ok(())
}

pub fn remove(key_ref: &str) -> Result<()> {
    let protected = key_ref.starts_with(KEY_PREFIX);
    // Validate the generated identifier before constructing even a legacy file path.
    let service = if protected { SERVICE } else { LEGACY_SERVICE };
    let item = query(service, key_ref, protected)?;
    // Old iOS versions never had a Keychain item: lack of an entitlement must not
    // prevent removing their plaintext file.
    if protected || cfg!(target_os = "macos") {
        let status = unsafe { SecItemDelete(item.0) };
        if status != 0 && status != -25300 {
            return Err(status_error(status));
        }
    }
    #[cfg(target_os = "ios")]
    if !protected {
        // Only remove the exact old application's generated files, never scan user paths.
        let dir = crate::app_config::config_dir().join("biometric-keys");
        for ext in ["kek", "domain", "kek.prev", "domain.prev"] {
            let path = dir.join(format!("{key_ref}.{ext}"));
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}

pub(crate) fn clear_cache() {
    ACL_VERIFIED.store(false, Ordering::Release);
} // No application-level Apple KEK cache exists.

pub fn protection_status(
    binding_present: bool,
    policy_available: bool,
) -> super::BiometricProtectionStatus {
    #[cfg(target_os = "macos")]
    let identity = signing::identity();
    #[cfg(target_os = "ios")]
    let identity = (None, None, "systemManaged".to_string(), Vec::new());
    super::BiometricProtectionStatus {
        storage: "deviceOnlyKeychainBiometryCurrentSet".into(),
        policy_available,
        acl_verified_this_session: ACL_VERIFIED.load(Ordering::Acquire),
        binding_present,
        signing_identifier: identity.0,
        signing_team: identity.1,
        signing_kind: identity.2,
        keychain_access_groups: identity.3,
        last_failure: LAST_FAILURE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(str::to_string),
    }
}

#[cfg(target_os = "macos")]
mod signing {
    use super::{Owned, Ref, UTF8};
    use std::sync::OnceLock;
    type Identity = (Option<String>, Option<String>, String, Vec<String>);
    static IDENTITY: OnceLock<Identity> = OnceLock::new();

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecTaskCreateFromSelf(allocator: Ref) -> Ref;
        fn SecTaskCopyValueForEntitlement(task: Ref, entitlement: Ref, error: *mut Ref) -> Ref;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFGetTypeID(value: Ref) -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFArrayGetCount(value: Ref) -> isize;
        fn CFArrayGetValueAtIndex(value: Ref, index: isize) -> Ref;
        fn CFStringGetTypeID() -> usize;
        fn CFStringGetCString(
            value: Ref,
            buffer: *mut std::ffi::c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
    }

    pub fn identity() -> Identity {
        IDENTITY
            .get_or_init(|| {
                let mut result: Identity = (None, None, "unknown".into(), Vec::new());
                if let Ok(executable) = std::env::current_exe() {
                    let bundle = executable
                        .parent()
                        .and_then(std::path::Path::parent)
                        .and_then(std::path::Path::parent)
                        .filter(|path| path.extension().is_some_and(|ext| ext == "app"));
                    let signature_target = bundle.unwrap_or(&executable);
                    if let Ok((out, err, code)) = crate::sys::run_timeout(
                        "/usr/bin/codesign",
                        &[
                            "--display",
                            "--verbose=4",
                            &signature_target.to_string_lossy(),
                        ],
                        std::time::Duration::from_secs(3),
                    ) {
                        if code == 0 {
                            result.2 = "signed".into();
                            for line in out.lines().chain(err.lines()) {
                                if let Some(value) = line.strip_prefix("Identifier=") {
                                    result.0 = Some(value.chars().take(256).collect());
                                }
                                if let Some(value) = line.strip_prefix("TeamIdentifier=") {
                                    if value != "not set" {
                                        result.1 = Some(value.chars().take(128).collect());
                                    }
                                }
                                if line == "Signature=adhoc" {
                                    result.2 = "adhoc".into();
                                }
                            }
                            let valid = crate::sys::run_timeout(
                                "/usr/bin/codesign",
                                &["--verify", "--strict", &signature_target.to_string_lossy()],
                                std::time::Duration::from_secs(5),
                            )
                            .map(|(_, _, code)| code == 0)
                            .unwrap_or(false);
                            if !valid {
                                result.2 = "invalidOrUnverified".into();
                            } else if bundle.is_none() {
                                result.2 = "unbundled".into();
                            }
                        } else {
                            result.2 = "unverified".into();
                        }
                    }
                }
                unsafe {
                    let task = Owned(SecTaskCreateFromSelf(std::ptr::null()));
                    if !task.0.is_null() {
                        if let Ok(name) = Owned::string("keychain-access-groups") {
                            let mut error = std::ptr::null();
                            let groups =
                                Owned(SecTaskCopyValueForEntitlement(task.0, name.0, &mut error));
                            let _error = Owned(error);
                            if !groups.0.is_null() && CFGetTypeID(groups.0) == CFArrayGetTypeID() {
                                for index in 0..CFArrayGetCount(groups.0).min(32) {
                                    let value = CFArrayGetValueAtIndex(groups.0, index);
                                    if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID()
                                    {
                                        continue;
                                    }
                                    let mut buffer = [0u8; 512];
                                    if CFStringGetCString(
                                        value,
                                        buffer.as_mut_ptr().cast(),
                                        buffer.len() as isize,
                                        UTF8,
                                    ) != 0
                                    {
                                        let len = buffer
                                            .iter()
                                            .position(|c| *c == 0)
                                            .unwrap_or(buffer.len());
                                        result.3.push(
                                            String::from_utf8_lossy(&buffer[..len]).into_owned(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                result
            })
            .clone()
    }
}
