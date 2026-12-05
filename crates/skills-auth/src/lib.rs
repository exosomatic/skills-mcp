//! Who a browser or a token belongs to. [`oidc`] verifies JWT access tokens from an identity provider
//! and runs the browser sign-in with it. [`sessions`] keeps the signed-in browsers, and [`secrets`]
//! encrypts the provider tokens it stores. Nothing here knows about HTTP routes: the server maps
//! these onto its endpoints.

pub mod oidc;
pub mod resource;
pub mod secrets;
pub mod sessions;
