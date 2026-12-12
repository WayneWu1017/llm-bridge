//! The local model's view of the web: which pages it may read ([`sites`]) and the one
//! service it asks about them ([`exa`]). Nothing here contacts a URL the model names;
//! every request goes to `[web] base_url` (default `https://api.exa.ai`).

mod exa;
mod sites;

pub use exa::{ExaClient, Page, SearchHit};
pub use sites::{DEFAULT_SITES, SiteList};
