#[cfg(target_os = "macos")]
#[path = "windows/input.rs"]
pub(crate) mod capture_input;
#[cfg(target_os = "macos")]
#[path = "windows/text_model.rs"]
mod text_model;
#[cfg(windows)]
pub mod windows;
