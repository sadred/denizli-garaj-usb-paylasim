pub mod bridge;
pub mod client;
pub mod control;
pub mod demo;
pub mod mock;
pub mod proto;
pub mod server;
pub mod tunnel;
#[cfg(windows)]
pub mod gate;
#[cfg(windows)]
pub mod service;

use std::sync::OnceLock;

static DLOG: OnceLock<Box<dyn Fn(String) + Send + Sync>> = OnceLock::new();

/// Servis/daemon bağlamında eprintln kaybolur; bu kanca satırları daemon günlüğüne (st.log) iletir.
pub fn set_dlog(f: Box<dyn Fn(String) + Send + Sync>) {
    let _ = DLOG.set(f);
}

pub fn dlog(msg: impl Into<String>) {
    if let Some(f) = DLOG.get() {
        f(msg.into());
    }
}
