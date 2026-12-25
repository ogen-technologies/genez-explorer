//! Pure browser rules and state, independent of the network, renderer, and UI.
//!
//! Outbound adapters must evaluate the security policy for every request and
//! every redirect. Analysis events contain bounded, redacted metadata only.

pub mod analysis;
pub mod interaction;
pub mod navigation;
pub mod network;
pub mod security;
