//! Synthetic encrypted data for the disposable Windows release-upgrade test only.
use app_lib::{
    app_config::{AppConfig, UpdateSource},
    model::{AccountData, AccountSecret, Secrets},
    store,
    vault::{header::KdfParams, kdf, Vault},
};
use std::{collections::HashMap, path::Path};

fn main() {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    assert!(cfg!(windows));
    let root = Path::new("C:/gkm-update-qa/vault");
    let password = "Synthetic-Update-Acceptance-Only-2026!";
    if std::env::args().nth(1).as_deref() == Some("create") {
        assert!(!root.exists());
        let (vault, _) = Vault::init(
            root,
            password,
            KdfParams::new(kdf::MEM_FLOOR_KIB, kdf::ITERS_FLOOR, 1),
        )
        .unwrap();
        let accounts: AccountData = serde_json::from_value(serde_json::json!({
            "groups":[{"name":"Upgrade fixture","color":"blue","sortOrder":0}],
            "entries":[{"id":"upgrade-fixture","platform":"Synthetic upgrade","username":"fixture-user",
                "group":"Upgrade fixture","tags":[],"pinned":false,"sortOrder":0,
                "createdAt":"2026-12-01T00:00:00Z","updatedAt":"2026-12-01T00:00:00Z"}]
        })).unwrap();
        let mut secrets = Secrets::default();
        secrets.account_secrets.insert(
            "upgrade-fixture".into(),
            AccountSecret {
                password: "synthetic-fixture-secret".into(),
                extra_fields: HashMap::new(),
                history: Vec::new(),
            },
        );
        store::save_accounts(&vault, &accounts).unwrap();
        store::save_secrets(&vault, &secrets).unwrap();
        let config = AppConfig {
            workspace_path:Some(root.to_string_lossy().into_owned()),
            onboarding:app_lib::onboarding::Record::legacy(),
            auto_check_update:false,
            ui_locale:"en".into(),
            update_source:Some(UpdateSource { kind:"manifest".into(),repo:None,
                manifest_url:Some("https://github.com/ice-juice/git-keymaster-app/releases/download/v1.14.1/latest.json".into()),
                include_prerelease:true }),
            ..AppConfig::default()
        };
        config.save().unwrap();
        println!("Synthetic encrypted vault and preview source prepared");
    } else {
        let mut vault = Vault::load(root).unwrap();
        vault.unlock_with_password(password).unwrap();
        let accounts = store::load_accounts(&vault).unwrap();
        assert_eq!(accounts.entries.len(), 1);
        assert_eq!(accounts.entries[0].username, "fixture-user");
        assert_eq!(
            accounts.entries[0].group.as_deref(),
            Some("Upgrade fixture")
        );
        assert_eq!(
            store::load_secrets(&vault).unwrap().account_secrets["upgrade-fixture"].password,
            "synthetic-fixture-secret"
        );
        println!("Existing encrypted account, password and group verified after upgrade");
    }
}
