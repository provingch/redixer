//! Shared domain types and utilities for redixer.

pub mod config;
pub mod error;
pub mod events;
pub mod migrations;
pub mod models;
pub mod short_code;
pub mod validation;

pub use config::Config;
pub use error::{ConfigError, ValidationError};
pub use events::ClickEvent;
pub use models::{Link, LinkStatus};
