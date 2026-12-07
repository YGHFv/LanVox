//! Self-hosted account, persistent-room, and networking-assistance control plane.
//! Relay and SFU endpoints refer to separately operated data-plane services.

pub mod api;
mod auth;
mod error;
pub mod models;
pub mod state;

pub use api::router;
pub use state::{ServerConfig, ServerState};
