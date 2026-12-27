//! Wire formats and identity of the pinned client (`design/snapshot/BUILD`).

pub mod backoff;
pub mod etf;
pub mod frecency;
pub mod identity;
pub mod op;
#[cfg(any(windows, target_os = "linux"))]
mod pages;
pub mod pin;
pub mod qos;
pub mod replay;
pub mod scratch;
pub mod secrets;
pub mod settings;
#[cfg(windows)]
mod small;
pub mod voice_op;
