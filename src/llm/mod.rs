//! OpenAI-compatible chat client for Strata (or any compatible server).
//!
//! Requests are streamed: Strata's proxy drops non-streaming requests after ~5 minutes,
//! and the stream lets the harness report live progress.

mod client;
mod stream;
#[cfg(test)]
mod tests;
mod types;

pub use client::{CONNECT_TIMEOUT, LlmClient};
pub use types::*;
