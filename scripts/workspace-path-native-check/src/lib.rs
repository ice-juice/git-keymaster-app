//! Real workspace_path source, with only the application's domain-error wrapper stubbed.
pub mod error {
    #[derive(Debug)]
    pub enum AppError {
        Invalid(String),
        Io(String),
    }
    impl std::fmt::Display for AppError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Invalid(s) | Self::Io(s) => f.write_str(s),
            }
        }
    }
    impl std::error::Error for AppError {}
    impl From<std::io::Error> for AppError {
        fn from(e: std::io::Error) -> Self {
            Self::Io(e.to_string())
        }
    }
    pub type Result<T> = std::result::Result<T, AppError>;
}

#[path = "../../../app/src-tauri/src/workspace_path.rs"]
pub mod workspace_path;

#[cfg(all(test, unix))]
mod unix_filesystem_tests;
