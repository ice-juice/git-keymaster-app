//! Explicit native stores. No default store, no filesystem or sample fallback.
use keyring_core::{CredentialStore, Entry};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

use super::{AuthError, AuthResult};

const SERVICE: &str = "com.jeck.gitkeymaster.github-oauth.v1";

pub trait SecretStore: Send + Sync {
    fn write(&self, key: &str, bytes: &[u8]) -> AuthResult<()>;
    fn read(&self, key: &str) -> AuthResult<Zeroizing<Vec<u8>>>;
    fn delete(&self, key: &str) -> AuthResult<()>;
    fn list(&self) -> AuthResult<Vec<String>>;
}

pub struct NativeStore {
    namespace: String,
    backend: OnceLock<Arc<CredentialStore>>,
    // Underlying stores do not guarantee ordering for simultaneous calls.
    serial: Mutex<()>,
}

impl Default for NativeStore {
    fn default() -> Self {
        Self {
            namespace: SERVICE.into(),
            backend: OnceLock::new(),
            serial: Mutex::new(()),
        }
    }
}

impl NativeStore {
    #[cfg(test)]
    pub(crate) fn with_test_namespace(id: &str) -> Self {
        uuid::Uuid::parse_str(id).expect("native credential tests require a UUID namespace");
        Self {
            namespace: format!("{SERVICE}.test.{id}"),
            ..Self::default()
        }
    }

    fn backend(&self) -> AuthResult<Arc<CredentialStore>> {
        if let Some(backend) = self.backend.get() {
            return Ok(backend.clone());
        }
        let backend = (|| -> AuthResult<Arc<CredentialStore>> {
            #[cfg(windows)]
            {
                windows_native_keyring_store::Store::new_with_configuration(&HashMap::from([
                    ("prefix", "keymaster:"),
                    ("divider", "@"),
                    ("suffix", ""),
                    ("service_no_divider", "true"),
                ]))
                .map(|s| s as Arc<CredentialStore>)
                .map_err(classify)
            }
            #[cfg(target_os = "macos")]
            {
                apple_native_keyring_store::keychain::Store::new()
                    .map(|s| s as Arc<CredentialStore>)
                    .map_err(classify)
            }
            #[cfg(target_os = "linux")]
            {
                dbus_secret_service_keyring_store::Store::new()
                    .map(|s| s as Arc<CredentialStore>)
                    .map_err(classify)
            }
            #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
            {
                Err(AuthError::new(
                    "OAUTH_UNSUPPORTED_PLATFORM",
                    "此平台暂不支持原生 GitHub 连接",
                ))
            }
        })()?;
        // An unavailable/locked store must be retryable without restarting.
        let _ = self.backend.set(backend.clone());
        Ok(backend)
    }
    fn entry(&self, key: &str) -> AuthResult<Entry> {
        validate_key(key)?;
        let backend = self.backend()?;
        #[cfg(windows)]
        {
            Entry::new_in_store_with_modifiers(
                &backend,
                &self.namespace,
                key,
                &HashMap::from([("persistence", "Local")]),
            )
            .map_err(classify)
        }
        #[cfg(not(windows))]
        {
            Entry::new_in_store(&backend, &self.namespace, key).map_err(classify)
        }
    }
}

fn validate_key(key: &str) -> AuthResult<()> {
    if key.len() > 160
        || key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        Err(AuthError::invalid())
    } else {
        Ok(())
    }
}

fn classify(error: keyring_core::Error) -> AuthError {
    match error {
        keyring_core::Error::NoEntry => AuthError::new(
            "OAUTH_CREDENTIAL_MISSING",
            "本机凭据已不存在，请重新连接 GitHub",
        ),
        keyring_core::Error::TooLong(_, _) => AuthError::new(
            "OAUTH_CREDENTIAL_TOO_LARGE",
            "凭据超出系统存储限制，未保存连接",
        ),
        keyring_core::Error::Ambiguous(_) => AuthError::new(
            "OAUTH_CREDENTIAL_AMBIGUOUS",
            "系统中存在重复的御钥师凭据，请先处理重复条目",
        ),
        _ => AuthError::storage(),
    }
}

impl SecretStore for NativeStore {
    fn write(&self, key: &str, bytes: &[u8]) -> AuthResult<()> {
        let _guard = self.serial.lock().map_err(|_| AuthError::storage())?;
        let entry = self.entry(key)?;
        entry.set_secret(bytes).map_err(classify)?;
        let actual = Zeroizing::new(entry.get_secret().map_err(classify)?);
        if actual.as_slice() != bytes {
            return Err(AuthError::storage());
        }
        Ok(())
    }
    fn read(&self, key: &str) -> AuthResult<Zeroizing<Vec<u8>>> {
        let _guard = self.serial.lock().map_err(|_| AuthError::storage())?;
        self.entry(key)?
            .get_secret()
            .map(Zeroizing::new)
            .map_err(classify)
    }
    fn delete(&self, key: &str) -> AuthResult<()> {
        let _guard = self.serial.lock().map_err(|_| AuthError::storage())?;
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(classify(e)),
        }
    }
    fn list(&self) -> AuthResult<Vec<String>> {
        let _guard = self.serial.lock().map_err(|_| AuthError::storage())?;
        let backend = self.backend()?;
        #[cfg(windows)]
        let pattern = format!(
            "^keymaster:[a-zA-Z0-9.\\-]+@{}$",
            self.namespace.replace('.', "\\.")
        );
        #[cfg(windows)]
        let spec = HashMap::from([("pattern", pattern.as_str())]);
        #[cfg(not(windows))]
        let spec = HashMap::from([("service", self.namespace.as_str())]);
        let entries = Entry::search_in_store(&backend, &spec).map_err(classify)?;
        let mut keys = Vec::new();
        for entry in entries {
            // Fail closed if a backend cannot identify the search result. Never
            // broaden to another application's credential namespace.
            let (service, key) = entry.get_specifiers().ok_or_else(AuthError::storage)?;
            if service == self.namespace {
                validate_key(&key)?;
                keys.push(key);
            }
        }
        keys.sort();
        keys.dedup();
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_keys_cannot_escape_the_owned_namespace() {
        for value in ["", "../other", "gh:github.com", "x@y", "line\nbreak"] {
            assert!(validate_key(value).is_err());
        }
    }
    /// Only a UUID-isolated test service is touched; no real credential is read.
    #[test]
    #[ignore = "requires an interactive OS credential store; run explicitly on each target platform"]
    fn native_store_roundtrip_search_delete() {
        let store = NativeStore::with_test_namespace(&uuid::Uuid::new_v4().to_string());
        let key = uuid::Uuid::new_v4().to_string();
        struct Cleanup<'a>(&'a NativeStore, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete(self.1);
            }
        }
        let _cleanup = Cleanup(&store, &key);
        let payload = Zeroizing::new(b"synthetic-oauth-access-refresh-canary".to_vec());
        let result = (|| {
            store.write(&key, &payload)?;
            #[cfg(windows)]
            assert_eq!(
                store
                    .entry(&key)?
                    .get_attributes()
                    .map_err(classify)?
                    .get("persistence")
                    .map(String::as_str),
                Some("Local")
            );
            assert_eq!(store.read(&key)?.as_slice(), payload.as_slice());
            assert_eq!(store.list()?, vec![key.clone()]);
            store.write(&key, b"rotated-synthetic-canary")?;
            assert_eq!(store.read(&key)?.as_slice(), b"rotated-synthetic-canary");
            Ok::<(), AuthError>(())
        })();
        let cleanup = store.delete(&key);
        result.unwrap();
        cleanup.unwrap();
        assert!(store.list().unwrap().is_empty());
        assert_eq!(
            store.read(&key).unwrap_err().code,
            "OAUTH_CREDENTIAL_MISSING"
        );
    }
}
