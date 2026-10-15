//! Google Drive API v3 over [`crate::HttpTransport`] (D13, ADR-004).
mod auth;
mod error;

pub use auth::{OAuthClient, RefreshToken, TOKEN_HOST, TokenSource};
pub use error::classify as classify_error;
