use super::workspace_path::*;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        // Explicit isolated directory on the WSL native filesystem, outside the
        // operating system temp root so authorize_new tests the intended rule.
        let base = std::env::var_os("GKM_PATH_FIXTURE_PARENT")
            .map(PathBuf::from)
            .expect("set GKM_PATH_FIXTURE_PARENT to an owned disposable test parent");
        assert!(base.is_absolute());
        let dir = base.join(format!("keymaster-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }
    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn inspect_path(path: &Path) -> PathCheck {
    inspect(path.to_str().unwrap())
}
fn authorize(path: &Path, risk: Option<&str>) -> super::error::Result<()> {
    authorize_new(path.to_str().unwrap(), risk)
}

#[test]
fn real_clouddocs_and_alias_share_confirmation_but_other_destination_does_not() {
    let f = Fixture::new();
    let cloud = f.dir("Library/Mobile Documents/com~apple~CloudDocs");
    let alias = f.path("documents-shortcut");
    symlink(&cloud, &alias).unwrap();
    let direct = cloud.join("vault-a");
    let linked = alias.join("vault-a");
    let a = inspect_path(&direct);
    let b = inspect_path(&linked);
    assert!(a.error.is_none());
    assert!(b.error.is_none());
    assert!(a.risk_id.is_some());
    assert_eq!(a.risk_id, b.risk_id);
    assert_eq!(a.normalized_path, b.normalized_path);
    assert!(authorize(&linked, None).is_err());
    assert!(authorize(&linked, a.risk_id.as_deref()).is_ok());
    assert!(authorize(&cloud.join("vault-b"), a.risk_id.as_deref()).is_err());
}

#[test]
fn alias_retargeting_invalidates_cloud_confirmation() {
    let f = Fixture::new();
    let cloud_a = f.dir("a/com~apple~CloudDocs");
    let cloud_b = f.dir("b/com~apple~CloudDocs");
    let alias = f.path("selected");
    symlink(&cloud_a, &alias).unwrap();
    let requested = alias.join("vault");
    let before = inspect_path(&requested);
    std::fs::remove_file(&alias).unwrap();
    symlink(&cloud_b, &alias).unwrap();
    let after = inspect_path(&requested);
    assert_ne!(before.risk_id, after.risk_id);
    assert!(authorize(&requested, before.risk_id.as_deref()).is_err());
}

#[test]
fn readonly_cloud_parent_cannot_be_bypassed_by_risk_confirmation() {
    let f = Fixture::new();
    let cloud = f.dir("com~apple~CloudDocs");
    std::fs::set_permissions(&cloud, std::fs::Permissions::from_mode(0o555)).unwrap();
    let path = cloud.join("vault");
    let check = inspect_path(&path);
    assert!(check.risk_id.is_some());
    assert!(authorize(&path, check.risk_id.as_deref()).is_err());
    std::fs::set_permissions(&cloud, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn symlink_loop_is_an_error_not_a_missing_local_directory() {
    let f = Fixture::new();
    symlink("b", f.path("a")).unwrap();
    symlink("a", f.path("b")).unwrap();
    let check = inspect_path(&f.path("a/vault"));
    assert!(check.error.is_some());
    assert!(check.normalized_path.is_none());
    assert!(authorize(&f.path("a/vault"), None).is_err());
}

#[test]
fn temporary_alias_is_rejected_for_new_but_inspect_stays_available_for_recovery() {
    let f = Fixture::new();
    let alias = f.path("temporary-alias");
    symlink(std::env::temp_dir(), &alias).unwrap();
    let path = alias.join("not-a-new-vault");
    assert!(inspect_path(&path).error.is_none());
    assert!(authorize(&path, None)
        .unwrap_err()
        .to_string()
        .contains("临时目录"));
}

#[test]
fn unix_legal_names_and_significant_trailing_spaces_survive_normalization() {
    let f = Fixture::new();
    let path = f.path("CON:a*b?end. ");
    let check = inspect_path(&path);
    assert!(check.error.is_none());
    assert!(check.normalized_path.unwrap().ends_with("CON:a*b?end. "));
    assert!(authorize(&path, None).is_ok());
    assert!(inspect("relative/vault").error.is_some());
}

#[test]
fn inaccessible_parent_is_reported_without_initialization_or_path_fallback() {
    if let Some(path) = std::env::var_os("GKM_PATH_DENIED_CHILD") {
        let path = PathBuf::from(path);
        let check = inspect_path(&path);
        assert!(check.error.is_some());
        assert!(check.normalized_path.is_none());
        assert!(authorize(&path, None).is_err());
        return;
    }
    let f = Fixture::new();
    let private = f.dir("private");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = private.join("vault");
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact","unix_filesystem_tests::inaccessible_parent_is_reported_without_initialization_or_path_fallback","--nocapture"])
        .env("GKM_PATH_DENIED_CHILD",&path).current_dir("/");
    if unsafe { libc::geteuid() } == 0 {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(65534) != 0
                    || libc::setuid(65534) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    } else {
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let result = cmd.output().unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        result.status.success(),
        "child output: {} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!path.exists());
}

#[test]
fn existing_regular_file_is_not_a_workspace_directory() {
    let f = Fixture::new();
    let path = f.path("regular-file");
    std::fs::write(&path, b"fixture").unwrap();
    assert!(inspect_path(&path).error.is_some());
    assert!(authorize(&path, None).is_err());
}

#[test]
fn dangling_symlink_is_not_mistaken_for_an_absent_new_directory() {
    let f = Fixture::new();
    let alias = f.path("dangling");
    symlink(f.path("missing-target"), &alias).unwrap();
    assert!(inspect_path(&alias).error.is_some());
    assert!(authorize(&alias, None).is_err());
}

#[test]
fn readonly_filesystem_is_rejected_even_when_unix_mode_has_owner_write() {
    let parent = std::env::var_os("GKM_PATH_READONLY_MOUNT").expect(
        "set GKM_PATH_READONLY_MOUNT to an existing read-only mount with writable owner mode bits",
    );
    let parent = PathBuf::from(parent);
    let name = std::ffi::CString::new(parent.as_os_str().as_encoded_bytes()).unwrap();
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    assert_eq!(
        unsafe { libc::statvfs(name.as_ptr(), info.as_mut_ptr()) },
        0
    );
    let info = unsafe { info.assume_init() };
    assert_ne!(
        info.f_flag & libc::ST_RDONLY,
        0,
        "fixture mount must really be read-only"
    );
    assert!(
        !std::fs::metadata(&parent).unwrap().permissions().readonly(),
        "fixture specifically covers writable mode on a read-only mount"
    );
    let path = parent.join(format!("keymaster-no-create-{}", uuid::Uuid::new_v4()));
    assert!(authorize(&path, None).is_err());
    assert!(!path.exists());
}
