#![allow(dead_code)]
// Verify public release bytes using the application's actual verifier and public key.
mod error {
    #[derive(Debug)]
    pub enum AppError { Invalid(String), Other(String) }
    pub type Result<T> = std::result::Result<T, AppError>;
}
#[path = "../../../app/src-tauri/src/update/minisign.rs"]
mod updater_signature;

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(args.len(), 3, "Expected payload and public signature file paths");
    let bytes = std::fs::read(&args[1]).expect("Read release payload");
    let signature = std::fs::read_to_string(&args[2]).expect("Read public signature");
    let key = updater_signature::bundled_updater_pubkey().expect("Application public key");
    updater_signature::verify_bytes(&bytes, &signature, &key).expect("Real application signature verification failed");
    println!("Verified with the application's bundled public key");
}
