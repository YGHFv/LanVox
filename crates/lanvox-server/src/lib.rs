//! Self-hosted account, persistent-room, and networking-assistance control plane.
//! Optional bounded UDP media forwarding is separate from HTTP authentication.

mod admin_ui;
pub mod api;
mod auth;
mod error;
pub mod models;
pub mod relay;
pub mod sfu;
pub mod state;

pub use api::router;
pub use state::{ServerConfig, ServerState};
