#[cfg(not(target_os = "macos"))]
mod assets;
pub mod handle;
pub mod idle;
mod metrics;
mod routing;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(not(target_os = "macos"))]
pub mod certs;

#[cfg(not(target_os = "macos"))]
pub mod linux;

pub use handle::ProxyHandle;

#[cfg(target_os = "macos")]
pub use macos::MacOsProxy;
