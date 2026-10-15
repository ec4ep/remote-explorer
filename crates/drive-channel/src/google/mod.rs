//! Google Drive API v3 over [`crate::HttpTransport`] (D13, ADR-004).
mod auth;
mod client;
mod error;

pub use auth::{OAuthClient, RefreshToken, TOKEN_HOST, TokenSource};
pub use client::{API_HOST, GoogleDrive};
pub use error::classify as classify_error;
