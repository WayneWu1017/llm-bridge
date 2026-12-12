//! The local model's view of the web: which pages it may read ([`sites`]) and the one
//! service it asks about them ([`exa`]). Nothing here contacts a URL the model names;
//! every request goes to `[web] base_url` (default `https://api.exa.ai`).

use crate::config::{Limits, WebConfig};

mod exa;
mod sites;

pub use exa::{ExaClient, Page, SearchHit};
pub use sites::{DEFAULT_SITES, SiteList};

/// What one task needs to search and read; exists only when web is on for it.
#[derive(Debug, Clone)]
pub struct WebAccess {
    pub client: ExaClient,
    pub sites: SiteList,
}

/// The configured trusted sites, or the built-in ones.
fn site_list(web: &WebConfig) -> Result<SiteList, String> {
    let default = || DEFAULT_SITES.iter().map(|s| s.to_string()).collect();
    SiteList::parse(&web.sites.clone().unwrap_or_else(default))
}

/// Why no task on this computer gets the web tools; None = they are on.
pub fn off_reason(web: &WebConfig, limits: &Limits) -> Option<String> {
    if web.exa_api_key.is_empty() {
        return Some("no Exa key".into());
    }
    match site_list(web) {
        Err(why) => return Some(why),
        Ok(sites) if sites.entries().is_empty() => return Some("sites is empty".into()),
        Ok(_) => {}
    }
    (limits.max_web_searches == 0 && limits.max_web_fetches == 0)
        .then(|| "both limits are 0".into())
}

/// The web access of one task; `project_web` is the project's `web` setting.
pub fn access(web: &WebConfig, limits: &Limits, project_web: Option<bool>) -> Option<WebAccess> {
    if project_web == Some(false) || off_reason(web, limits).is_some() {
        return None;
    }
    Some(WebAccess {
        client: ExaClient::new(&web.base_url, &web.exa_api_key),
        sites: site_list(web).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_key() -> WebConfig {
        WebConfig {
            exa_api_key: "k".into(),
            ..WebConfig::default()
        }
    }

    #[test]
    fn access_needs_a_key_sites_a_limit_and_the_project() {
        let limits = Limits::default();
        let on = access(&with_key(), &limits, None).unwrap();
        assert_eq!(on.sites.entries().len(), DEFAULT_SITES.len());
        assert!(access(&with_key(), &limits, Some(true)).is_some());
        assert!(access(&with_key(), &limits, Some(false)).is_none());
        assert_eq!(off_reason(&with_key(), &limits), None);

        let none = Limits {
            max_web_searches: 0,
            max_web_fetches: 0,
            ..Limits::default()
        };
        let empty = WebConfig {
            sites: Some(Vec::new()),
            ..with_key()
        };
        let bad = WebConfig {
            sites: Some(vec!["https://docs.rs".into()]),
            ..with_key()
        };
        for (config, limits, why) in [
            (WebConfig::default(), &limits, "no Exa key"),
            (empty, &limits, "sites is empty"),
            (bad, &limits, "https://docs.rs"),
            (with_key(), &none, "both limits are 0"),
        ] {
            assert!(access(&config, limits, None).is_none(), "{why}");
            let reason = off_reason(&config, limits).unwrap();
            assert!(reason.contains(why), "{reason}");
        }
    }
}
