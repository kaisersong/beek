pub mod core;
pub mod platform;
#[cfg(any(windows, target_os = "macos"))]
pub mod capture;
#[cfg(any(windows, target_os = "macos"))]
#[rustfmt::skip]
pub mod icons;
