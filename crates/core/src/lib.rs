//! Shared domain types and utilities for redixer.

pub mod config;
pub mod error;
pub mod models;
pub mod short_code;
pub mod validation;

pub use config::Config;
pub use error::{ConfigError, ValidationError};
pub use models::Link;
