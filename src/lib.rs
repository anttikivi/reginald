pub mod config;
pub mod error;
pub mod host;
pub mod log_level;
pub mod plugin;
pub mod resolve;
pub mod schedule;
pub mod version;

#[cfg(windows)]
mod known_folder;

pub use config::Config;
pub use error::Error;

/// Plugin names, resource type components, and capabilities share this syntax.
fn is_valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
