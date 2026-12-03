use super::{models::*, protocol::GitHubHttp, test_support::*};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test]
async fn only_confirmed_verified_identity_is_persisted_and_no_token_crosses_ipc() {
    let h = Harness::new();
    let server = Server::new(success);
    let http = GitHubHttp::for_test(&server.origin);
    let request = uuid::Uuid::new_v4().to_string();
    let attempt = h
        .manager
        .start(h.lease.clone(), http.clone(), request.clone(), None)
        .await
        .unwrap();
    let duplicate = h
        .manager
        .start(h.lease.clone(), http, request, None)
        .await
        .unwrap();
    assert_eq!(attempt.id, duplicate.id);
    let ready = h
        .wait_phase(&attempt.id, AttemptPhase::AwaitingConfirmation)
        .await;
    assert_eq!(ready.user.as_ref().unwrap().id, "42");
    assert!(h.repository.snapshot().unwrap().connections.is_empty());
    let serialized = serde_json::to_string(&ready).unwrap();
    assert!(!serialized.contains("canary"));
    assert!(!serialized.contains("deviceCode"));
    let connection = h
        .manager
        .confirm(&attempt.id, "42", h.lease.clone())
        .await
        .unwrap();
    assert!(connection.bound);
    assert_eq!(connection.user.login, "alice");
    assert_eq!(h.repository.snapshot().unwrap().connections.len(), 1);
    assert!(
        !std::fs::read_to_string(h.root.join("github-oauth/index.json"))
            .unwrap()
            .contains("canary")
    );
    let requests = server.requests.lock().unwrap();
    assert!(requests.iter().all(|r| !r.body.contains("client_secret")));
    assert!(requests
        .iter()
        .find(|r| r.path == "/login/device/code")
        .unwrap()
        .body
        .contains("offline_access"));
    assert!(requests
        .iter()
        .filter(|r| r.path.starts_with("/login/"))
        .all(|r| r.method == "POST" && !r.headers.to_ascii_lowercase().contains("authorization:")));
    assert!(requests
        .iter()
        .find(|r| r.path == "/user")
        .unwrap()
        .headers
        .to_ascii_lowercase()
        .contains("authorization: bearer new-access-canary"));
}

#[tokio::test]
async fn cancelling_new_attempt_preserves_existing_account_and_stops_polling() {
    let h = Harness::new();
    let old = h.seed(false);
    let server = Server::new(success);
    let attempt = h
        .manager
        .start(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            uuid::Uuid::new_v4().to_string(),
            Some(old.id.clone()),
        )
        .await
        .unwrap();
    h.wait_phase(&attempt.id, AttemptPhase::AwaitingUser).await;
    assert_eq!(
        h.manager.cancel(&attempt.id, &h.lease).unwrap().phase,
        AttemptPhase::Cancelled
    );
    tokio::time::sleep(Duration::from_millis(1050)).await;
    assert_eq!(server.count("/login/oauth/access_token"), 0);
    assert_eq!(
        h.repository.credential(&old).unwrap().access_token,
        "original-access-canary"
    );
}

#[tokio::test]
async fn wrong_browser_account_never_replaces_original_connection() {
    let h = Harness::new();
    let old = h.seed(false);
    let server = Server::new(|r| {
        if r.path == "/user" {
            Reply::json(serde_json::json!({"id":99,"login":"bob"}))
        } else {
            success(r)
        }
    });
    let attempt = h
        .manager
        .start(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            uuid::Uuid::new_v4().to_string(),
            Some(old.id.clone()),
        )
        .await
        .unwrap();
    let failed = h.wait_phase(&attempt.id, AttemptPhase::Failed).await;
    assert_eq!(failed.error.unwrap().code, "OAUTH_ACCOUNT_MISMATCH");
    assert_eq!(
        h.repository.snapshot().unwrap().connections[0].user.id,
        "42"
    );
    assert_eq!(h.store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn vault_lock_during_native_save_does_not_activate_late_connection() {
    let h = Harness::new();
    let server = Server::new(success);
    let attempt = h
        .manager
        .start(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            uuid::Uuid::new_v4().to_string(),
            None,
        )
        .await
        .unwrap();
    h.wait_phase(&attempt.id, AttemptPhase::AwaitingConfirmation)
        .await;
    h.store.write_delay_ms.store(150, Ordering::SeqCst);
    let manager = h.manager.clone();
    let lease = h.lease.clone();
    let id = attempt.id.clone();
    let commit = tokio::spawn(async move { manager.confirm(&id, "42", lease).await });
    while h.store.writes.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.invalidate();
    assert!(commit.await.unwrap().is_err());
    assert!(h.repository.snapshot().unwrap().connections.is_empty());
    assert!(h.store.values.lock().unwrap().is_empty());
}

#[tokio::test]
async fn simultaneous_api_calls_share_one_refresh_rotation() {
    let h = Harness::new();
    let connection = h.seed(true);
    let server = Server::new(success);
    let http = GitHubHttp::for_test(&server.origin);
    let (a, b) = tokio::join!(
        h.manager
            .verify(h.lease.clone(), http.clone(), &connection.id),
        h.manager.verify(h.lease.clone(), http, &connection.id)
    );
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(server.count("grant_type=refresh_token"), 1);
    assert_eq!(h.repository.snapshot().unwrap().connections[0].revision, 2);
}

#[tokio::test]
async fn lost_refresh_response_requires_reconnect_without_reusing_consumed_token() {
    let h = Harness::new();
    let connection = h.seed(true);
    let server = Server::new(|r| {
        if r.body.contains("grant_type=refresh_token") {
            Reply::close()
        } else {
            success(r)
        }
    });
    let http = GitHubHttp::for_test(&server.origin);
    assert!(h
        .manager
        .verify(h.lease.clone(), http.clone(), &connection.id)
        .await
        .is_err());
    assert!(h
        .manager
        .verify(h.lease.clone(), http, &connection.id)
        .await
        .is_err());
    assert_eq!(server.count("grant_type=refresh_token"), 1);
    assert!(h.repository.snapshot().unwrap().connections[0].refresh_pending);
}

#[tokio::test]
async fn retrying_native_save_keeps_the_issued_pair_without_rotating_again() {
    let h = Harness::new();
    let connection = h.seed(true);
    let server = Server::new(success);
    let http = GitHubHttp::for_test(&server.origin);
    h.store.fail_write.store(true, Ordering::SeqCst);
    let error = h
        .manager
        .verify(h.lease.clone(), http.clone(), &connection.id)
        .await
        .unwrap_err();
    assert_eq!(error.code, "OAUTH_SAVE_RETRY_REQUIRED");
    assert_eq!(h.manager.pending_refresh_count(), 1);
    assert_eq!(
        h.manager.list(h.lease.clone()).await.unwrap().connections[0].state,
        ConnectionState::SavePending
    );
    assert_eq!(h.repository.snapshot().unwrap().connections[0].revision, 1);
    h.store.fail_write.store(false, Ordering::SeqCst);
    h.manager
        .verify(h.lease.clone(), http, &connection.id)
        .await
        .unwrap();
    assert_eq!(server.count("grant_type=refresh_token"), 1);
    assert_eq!(h.manager.pending_refresh_count(), 0);
    let saved = h.repository.snapshot().unwrap().connections[0].clone();
    assert_eq!(saved.revision, 2);
    assert_eq!(
        h.repository.credential(&saved).unwrap().access_token,
        "new-access-canary"
    );
    assert_eq!(h.store.values.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn locking_discards_unsaved_rotated_tokens_and_restart_does_not_refresh_again() {
    let h = Harness::new();
    let connection = h.seed(true);
    let server = Server::new(success);
    let http = GitHubHttp::for_test(&server.origin);
    h.store.fail_write.store(true, Ordering::SeqCst);
    assert_eq!(
        h.manager
            .verify(h.lease.clone(), http.clone(), &connection.id)
            .await
            .unwrap_err()
            .code,
        "OAUTH_SAVE_RETRY_REQUIRED"
    );
    h.invalidate();
    assert_eq!(h.manager.pending_refresh_count(), 0);
    h.store.fail_write.store(false, Ordering::SeqCst);
    let restarted = super::manager::AuthManager::for_test(h.root.clone(), h.repository.clone());
    let lease = super::manager::SessionLease::new(
        h.lease.workspace_id.clone(),
        2,
        h.root.clone(),
        std::sync::Arc::new(|action| action()),
        restarted.cancellation_signal(),
    );
    assert!(restarted.verify(lease, http, &connection.id).await.is_err());
    assert_eq!(server.count("grant_type=refresh_token"), 1);
}

#[tokio::test]
async fn lock_interrupts_inflight_api_read_instead_of_delivering_into_new_session() {
    let h = Harness::new();
    let connection = h.seed(false);
    let server = Server::new(|r| {
        let mut reply = success(r);
        if r.path.starts_with("/user/orgs") {
            reply.delay = Duration::from_millis(200);
        }
        reply
    });
    let manager = h.manager.clone();
    let lease = h.lease.clone();
    let http = GitHubHttp::for_test(&server.origin);
    let read =
        tokio::spawn(async move { manager.organizations(lease, http, &connection.id, 1).await });
    while server.count("/user/orgs") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.invalidate();
    assert_eq!(read.await.unwrap().unwrap_err().code, "OAUTH_STALE_SESSION");
}

#[tokio::test]
async fn failed_native_delete_persists_a_disabled_connection_until_retry() {
    let h = Harness::new();
    let connection = h.seed(false);
    h.store.fail_delete.store(true, Ordering::SeqCst);
    assert!(h
        .manager
        .disconnect(h.lease.clone(), &connection.id, true)
        .await
        .is_err());
    assert_eq!(
        h.repository.snapshot().unwrap().connections[0].state,
        ConnectionState::DisconnectPending
    );
    h.store.fail_delete.store(false, Ordering::SeqCst);
    h.manager
        .disconnect(h.lease.clone(), &connection.id, true)
        .await
        .unwrap();
    assert!(h.repository.snapshot().unwrap().connections.is_empty());
}

#[tokio::test]
async fn lost_upload_result_cannot_be_reposted_by_changing_operation_id() {
    use std::sync::{atomic::AtomicUsize, Arc};
    let h = Harness::new();
    let connection = h.seed(false);
    let key = ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519)
        .unwrap()
        .public_key()
        .to_openssh()
        .unwrap();
    let posts = Arc::new(AtomicUsize::new(0));
    let seen = posts.clone();
    let server = Server::new(move |r| {
        if r.method == "POST" && r.path == "/user/keys" {
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                return Reply::close();
            }
            let mut reply = Reply::json(serde_json::json!({"id":1}));
            reply.status = 201;
            return reply;
        }
        success(r)
    });
    let http = GitHubHttp::for_test(&server.origin);
    let first_id = uuid::Uuid::new_v4().to_string();
    let first = h
        .manager
        .upload_key(
            h.lease.clone(),
            http.clone(),
            &connection.id,
            "42",
            &super::protocol::public_fingerprint(&key).unwrap(),
            key.clone(),
            "QA".into(),
            first_id.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.outcome, "unknown");
    let repeated = h
        .manager
        .upload_key(
            h.lease.clone(),
            http.clone(),
            &connection.id,
            "42",
            &super::protocol::public_fingerprint(&key).unwrap(),
            key.clone(),
            "QA".into(),
            uuid::Uuid::new_v4().to_string(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(repeated.operation_id, first_id);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    let retried = h
        .manager
        .upload_key(
            h.lease.clone(),
            http,
            &connection.id,
            "42",
            &super::protocol::public_fingerprint(&key).unwrap(),
            key,
            "QA".into(),
            uuid::Uuid::new_v4().to_string(),
            Some(first_id),
        )
        .await
        .unwrap();
    assert_eq!(retried.outcome, "created");
    assert_eq!(posts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn upload_timeout_is_reconciled_against_the_selected_accounts_key() {
    let h = Harness::new();
    let connection = h.seed(false);
    let key = ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519)
        .unwrap()
        .public_key()
        .to_openssh()
        .unwrap();
    let remote_key = key.clone();
    let server = Server::new(move |r| {
        if r.method == "POST" && r.path == "/user/keys" {
            return Reply::close();
        }
        if r.path.starts_with("/user/keys?") {
            return Reply::json(serde_json::json!([{ "key":remote_key }]));
        }
        success(r)
    });
    let result = h
        .manager
        .upload_key(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            &connection.id,
            "42",
            &super::protocol::public_fingerprint(&key).unwrap(),
            key,
            "QA".into(),
            uuid::Uuid::new_v4().to_string(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.outcome, "alreadyPresent");
    assert_eq!(result.account.id, "42");
}

#[tokio::test]
async fn factory_cleanup_retires_handles_so_late_stages_cannot_recreate_credentials() {
    let h = Harness::new();
    let connection = h.seed(false);
    h.repository.purge_owned_credentials().unwrap();
    assert!(h.store.values.lock().unwrap().is_empty());
    assert!(h.repository.snapshot().unwrap().connections.is_empty());
    let mut fake = super::models::Credential {
        schema_version: 1,
        connection_id: connection.id,
        revision: 2,
        client_id: "test-client".into(),
        host: super::HOST.into(),
        user_id: "42".into(),
        access_token: "late-canary".into(),
        refresh_token: Some("late-refresh-canary".into()),
        scopes: vec![],
        issued_at: super::unix_now(),
        expires_at: None,
        refresh_expires_at: None,
    };
    assert!(h.repository.stage(&fake, false).is_err());
    fake.access_token.clear();
    assert!(h.store.values.lock().unwrap().is_empty());
}

#[tokio::test]
async fn recovery_rebuilds_missing_index_without_implicitly_binding_workspace() {
    let h = Harness::new();
    let old = h.seed(false);
    h.repository
        .transaction(|catalog| {
            catalog.connections.clear();
            Ok(())
        })
        .unwrap();
    let server = Server::new(success);
    let result = h
        .manager
        .recover_connections(h.lease.clone(), GitHubHttp::for_test(&server.origin))
        .await
        .unwrap();
    assert_eq!(result.recovered, 1);
    assert_eq!(result.unavailable, 0);
    let restored = h.repository.snapshot().unwrap().connections[0].clone();
    assert_eq!(restored.id, old.id);
    assert_eq!(restored.user.id, "42");
    assert!(restored.workspace_ids.is_empty());
    assert_eq!(
        h.manager
            .organizations(
                h.lease.clone(),
                GitHubHttp::for_test(&server.origin),
                &old.id,
                1
            )
            .await
            .unwrap_err()
            .code,
        "OAUTH_NOT_BOUND"
    );
}

#[tokio::test]
async fn cleanup_failed_stages_never_removes_the_active_connection() {
    let h = Harness::new();
    let old = h.seed(false);
    let mut staged = h.repository.credential(&old).unwrap();
    staged.revision = 2;
    h.repository.stage(&staged, false).unwrap();
    assert_eq!(h.manager.cleanup(h.lease.clone(), false).await.unwrap(), 1);
    assert_eq!(h.repository.snapshot().unwrap().connections[0].revision, 1);
    assert_eq!(
        h.repository.credential(&old).unwrap().access_token,
        "original-access-canary"
    );
    assert_eq!(h.store.values.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn oauth_redirects_are_not_followed_with_credentials() {
    let trap = Server::new(success);
    let target = trap.origin.clone();
    let server = Server::new(move |_| {
        let mut response = Reply::json(serde_json::json!({}));
        response.status = 302;
        response
            .headers
            .push(("Location".into(), format!("{target}/captured")));
        response
    });
    assert!(GitHubHttp::for_test(&server.origin)
        .whoami("synthetic-bearer-canary")
        .await
        .is_err());
    assert_eq!(trap.requests.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn device_deadline_rejects_a_late_token_response() {
    let h = Harness::new();
    let server = Server::new(|request| {
        if request.path == "/login/device/code" {
            return Reply::json(serde_json::json!({
                "device_code": "synthetic-device-code-canary", "user_code": "ABCD-1234",
                "verification_uri": super::DEVICE_URL, "expires_in": 2, "interval": 1,
            }));
        }
        let mut reply = success(request);
        if request.path == "/login/oauth/access_token" {
            reply.delay = Duration::from_millis(1500);
        }
        reply
    });
    let attempt = h
        .manager
        .start(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            uuid::Uuid::new_v4().to_string(),
            None,
        )
        .await
        .unwrap();
    h.wait_phase(&attempt.id, AttemptPhase::Expired).await;
    assert!(h.repository.snapshot().unwrap().connections.is_empty());
    assert_eq!(server.count("/user"), 0);
}

#[tokio::test]
async fn recovering_duplicate_subjects_keeps_one_unbound_connection() {
    let h = Harness::new();
    let old = h.seed(false);
    let mut duplicate = h.repository.credential(&old).unwrap();
    duplicate.connection_id = uuid::Uuid::new_v4().to_string();
    duplicate.issued_at += 1;
    h.repository.stage(&duplicate, false).unwrap();
    h.repository
        .transaction(|catalog| {
            catalog.connections.clear();
            catalog.pending.clear();
            Ok(())
        })
        .unwrap();
    let server = Server::new(success);
    let recovered = h
        .manager
        .recover_connections(h.lease.clone(), GitHubHttp::for_test(&server.origin))
        .await
        .unwrap();
    assert_eq!(recovered.recovered, 1);
    let connections = h.repository.snapshot().unwrap().connections;
    assert_eq!(connections.len(), 1);
    assert_eq!(connections[0].id, duplicate.connection_id);
    assert!(connections[0].workspace_ids.is_empty());
    assert_eq!(h.repository.orphan_keys().unwrap().len(), 1);
}

#[tokio::test]
async fn changed_public_key_is_rejected_before_any_github_request_or_operation_record() {
    let h = Harness::new();
    let connection = h.seed(false);
    let original =
        ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519).unwrap();
    let changed =
        ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519).unwrap();
    let expected = original
        .public_key()
        .fingerprint(ssh_key::HashAlg::Sha256)
        .to_string();
    let server = Server::new(success);
    let result = h
        .manager
        .upload_key(
            h.lease.clone(),
            GitHubHttp::for_test(&server.origin),
            &connection.id,
            "42",
            &expected,
            changed.public_key().to_openssh().unwrap(),
            "QA".into(),
            uuid::Uuid::new_v4().to_string(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(result.code, "OAUTH_PUBLIC_KEY_CHANGED");
    assert!(server.requests.lock().unwrap().is_empty());
    assert!(h.repository.snapshot().unwrap().key_operations.is_empty());
}
