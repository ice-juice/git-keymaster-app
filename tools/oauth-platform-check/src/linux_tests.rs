//! Explicit phases run in separate test processes around a private D-Bus
//! service restart. The shell harness owns the disposable Linux user/keyring.
use crate::secure_store::{NativeStore, SecretStore};

const PAYLOAD: &[u8] = b"synthetic-persistent-access-refresh-pair";

#[test]
#[ignore = "requires the disposable Linux keyring harness and explicit phase variables"]
fn native_store_persistence_phase() {
    let namespace = std::env::var("GKM_OAUTH_TEST_NAMESPACE").expect("missing test namespace");
    let key = std::env::var("GKM_OAUTH_TEST_KEY").expect("missing test key");
    uuid::Uuid::parse_str(&key).expect("test key must be a UUID");
    let store = NativeStore::with_test_namespace(&namespace);
    match std::env::var("GKM_OAUTH_TEST_PHASE").as_deref() {
        Ok("write") => {
            assert!(store.list().unwrap().is_empty());
            store.write(&key, PAYLOAD).unwrap();
        }
        Ok("read-delete") => {
            assert_eq!(store.read(&key).unwrap().as_slice(), PAYLOAD);
            assert_eq!(store.list().unwrap(), vec![key.clone()]);
            store.delete(&key).unwrap();
            assert!(store.list().unwrap().is_empty());
        }
        Ok("locked") | Ok("unavailable") => {
            assert_eq!(
                store.write(&key, PAYLOAD).unwrap_err().code,
                "OAUTH_STORAGE_UNAVAILABLE"
            );
            assert_eq!(
                store.read(&key).unwrap_err().code,
                "OAUTH_STORAGE_UNAVAILABLE"
            );
            if std::env::var("GKM_OAUTH_TEST_PHASE").as_deref() == Ok("unavailable") {
                assert_eq!(store.list().unwrap_err().code, "OAUTH_STORAGE_UNAVAILABLE");
            }
        }
        _ => panic!("unknown or missing test phase"),
    }
}
