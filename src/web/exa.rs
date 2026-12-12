//! The Exa client: `POST /search` for hits and `POST /contents` for cached page text.
//!
//! This is the only place the local model's web tools reach the network, and only ever at
//! `[web] base_url`. The key travels in the `x-api-key` header and is kept out of every
//! error message and out of `Debug`, because an error can end up in the report.

use std::fmt;
use std::time::Duration;

use serde::Deserialize;

/// Hits per search, as Exa's `numResults`.
const NUM_RESULTS: u32 = 5;
/// One snippet, in characters, after Exa's own limit.
const SNIPPET_CHARS: usize = 500;
/// One page's text, in characters, as Exa's `text.maxCharacters`.
const PAGE_CHARS: usize = 12000;

/// One search result. A hit without a title gets an empty one; a hit without a URL is
/// dropped, since the model could not read it anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// The cached text of one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub text: String,
    /// True when the text reached [`PAGE_CHARS`] characters and so may be incomplete.
    pub truncated: bool,
}

/// Talks to one Exa base URL. Cloning shares the connection pool.
#[derive(Clone)]
pub struct ExaClient {
    http: reqwest::Client,
    base_url: String,
    key: String,
}

impl fmt::Debug for ExaClient {
    /// Never prints the key: `Debug` output ends up in logs and the report.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = if self.key.is_empty() {
            "not set"
        } else {
            "set"
        };
        f.debug_struct("ExaClient")
            .field("base_url", &self.base_url)
            .field("key", &key)
            .finish()
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    results: Option<Vec<RawHit>>,
}

#[derive(Deserialize)]
struct RawHit {
    title: Option<String>,
    url: Option<String>,
    highlights: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ContentsResponse {
    results: Option<Vec<RawPage>>,
    statuses: Option<Vec<Status>>,
}

#[derive(Deserialize)]
struct RawPage {
    url: Option<String>,
    text: Option<String>,
}

/// One entry of Exa's `statuses`, the per-URL outcome of a `/contents` call.
#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    error: Option<StatusError>,
}

#[derive(Deserialize)]
struct StatusError {
    tag: Option<String>,
}

impl ExaClient {
    pub fn new(base_url: &str, key: &str) -> ExaClient {
        let http = reqwest::Client::builder()
            // Exa never needs to be followed elsewhere, and a redirect could take the key
            // to a host that is not Exa.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client");
        ExaClient {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            key: key.to_string(),
        }
    }

    /// Up to five hits for `query`, restricted to `sites` (Exa's `includeDomains`). An empty
    /// `sites` is refused before anything is sent: Exa would search every domain.
    pub async fn search(
        &self,
        query: &str,
        sites: &[String],
        timeout: Duration,
    ) -> Result<Vec<SearchHit>, String> {
        if sites.is_empty() {
            return Err("no trusted sites are configured, so nothing was searched; \
                        set [web] sites or use the repository"
                .to_string());
        }
        let body = serde_json::json!({
            "query": query,
            "type": "auto",
            "numResults": NUM_RESULTS,
            "includeDomains": sites,
            "moderation": true,
            "contents": {"highlights": {"maxCharacters": SNIPPET_CHARS}},
        });
        let answer: SearchResponse = self.json("/search", body, timeout).await?;
        let hits = answer
            .results
            .ok_or_else(|| no_results("/search"))?
            .into_iter()
            .filter_map(|hit| {
                Some(SearchHit {
                    title: hit.title.unwrap_or_default(),
                    url: hit.url?,
                    snippet: snippet(&hit.highlights.unwrap_or_default()),
                })
            })
            .collect();
        Ok(hits)
    }

    /// The cached text of `url`. Only Exa's cache is read (`maxAgeHours: -1`); a page that is
    /// not cached is an error telling the model to pick another result.
    pub async fn contents(&self, url: &str, timeout: Duration) -> Result<Page, String> {
        let body = serde_json::json!({
            "urls": [url],
            "maxAgeHours": -1,
            "text": {"maxCharacters": PAGE_CHARS},
        });
        let answer: ContentsResponse = self.json("/contents", body, timeout).await?;
        if let Some(statuses) = &answer.statuses {
            for status in statuses {
                if status.error.as_ref().and_then(|e| e.tag.as_deref()) == Some(NOT_CACHED) {
                    return Err(format!(
                        "{url} is not in the cache; try another search result"
                    ));
                }
            }
        }
        let results = answer.results.ok_or_else(|| no_results("/contents"))?;
        let page = results
            .into_iter()
            .find(|page| page.text.is_some())
            .ok_or_else(|| format!("Exa returned no text for {url}; try another search result"))?;
        let text = page.text.unwrap_or_default();
        let chars = text.chars().count();
        Ok(Page {
            url: page.url.unwrap_or_else(|| url.to_string()),
            // Exa cuts at maxCharacters, so text exactly that long may be incomplete.
            truncated: chars >= PAGE_CHARS,
            text,
        })
    }

    /// One POST to `{base_url}{path}`, answered as `T`.
    async fn json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: serde_json::Value,
        timeout: Duration,
    ) -> Result<T, String> {
        self.post(path, body, timeout)
            .await
            .and_then(|text| serde_json::from_str(&text).map_err(|_| bad_json(path, &text)))
    }

    /// One POST to `{base_url}{path}`; the whole exchange, body included, is under `timeout`.
    /// Returns the response body, whatever the status.
    async fn post(
        &self,
        path: &str,
        body: serde_json::Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let url = format!("{}{path}", self.base_url);
        let http = self.http.clone();
        let key = self.key.clone();
        let (status, text) = tokio::time::timeout(timeout, async move {
            let resp = http
                .post(&url)
                .header("x-api-key", key)
                .json(&body)
                .send()
                .await?;
            let status = resp.status().as_u16();
            // Read the body inside the same timeout: a stalled body must not hang the call.
            let text = resp.text().await?;
            Ok::<_, reqwest::Error>((status, text))
        })
        .await
        .map_err(|_| Self::timed_out(path, timeout))?
        .map_err(|e| transport_error(&e, path))?;
        if !(200..300).contains(&status) {
            return Err(status_error(status, &text, &self.key, path));
        }
        Ok(text)
    }

    /// Short and actionable: the model reads this, so it should know what to change.
    fn timed_out(path: &str, timeout: Duration) -> String {
        let waited = if timeout.as_secs() == 0 {
            format!("{}ms", timeout.as_millis())
        } else {
            format!("{}s", timeout.as_secs())
        };
        format!("Exa timed out after {waited} at {path}; try a shorter query")
    }
}

/// Exa's tag for "this page was never cached".
const NOT_CACHED: &str = "CONTENT_NOT_CACHED";

/// A 2xx answer that is not JSON: an HTML error page, or a proxy in between.
fn bad_json(path: &str, text: &str) -> String {
    let kind = if text.trim_start().starts_with('<') {
        "HTML instead of JSON"
    } else {
        "something other than JSON"
    };
    format!("Exa answered at {path} with {kind}; try again")
}

fn no_results(path: &str) -> String {
    format!("Exa's answer at {path} has no results list; try again")
}

fn transport_error(e: &reqwest::Error, path: &str) -> String {
    if e.is_timeout() {
        return format!("Exa timed out at {path}; try again later");
    }
    format!("could not reach Exa at {path} ({e}); try again")
}

fn status_error(status: u16, body: &str, key: &str, path: &str) -> String {
    if body.contains(NOT_CACHED) {
        return format!(
            "Exa says the page is not in the cache at {path}; try another search result"
        );
    }
    let advice = match status {
        401 => "check the Exa key in the config",
        402 => "the Exa account has no credit left",
        429 => "wait, then try again",
        _ => "try again later",
    };
    let detail = redact(body, key);
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    };
    format!("Exa returned {status} at {path}{detail}; {advice}")
}

/// The body with the key replaced by `***`, cut to 200 characters on a char boundary.
/// Exa echoes part of a request in some errors, and the key must not reach the report.
fn redact(body: &str, key: &str) -> String {
    let mut text = body.to_string();
    if !key.is_empty() {
        text = text.replace(key, "***");
    }
    match text.char_indices().nth(200) {
        Some((end, _)) => text[..end].to_string(),
        None => text,
    }
}

/// The highlights joined into one snippet, cut to [`SNIPPET_CHARS`] characters on a char
/// boundary: Exa's own limit is not strict.
fn snippet(highlights: &[String]) -> String {
    let joined = highlights.join(" ");
    match joined.char_indices().nth(SNIPPET_CHARS) {
        Some((end, _)) => joined[..end].to_string(),
        None => joined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const KEY: &str = "k-secret-123";

    fn client(server: &MockServer) -> ExaClient {
        ExaClient::new(&server.uri(), KEY)
    }

    fn sites() -> Vec<String> {
        vec!["docs.rs".to_string(), "github.com/tokio-rs".to_string()]
    }

    fn wait() -> Duration {
        Duration::from_secs(5)
    }

    /// Three hits: one with a title and highlights, one without a title (an empty one is
    /// expected), and one without a URL (it must be dropped).
    fn search_answer() -> serde_json::Value {
        serde_json::json!({"results": [
            {"title": "Borrow checker", "url": "https://docs.rs/x/latest",
             "highlights": ["Borrow checking", "is done at compile time"]},
            {"url": "https://github.com/tokio-rs/tokio", "highlights": ["an async runtime"]},
            {"title": "no url", "highlights": ["dropped"]}
        ]})
    }

    #[tokio::test]
    async fn search_sends_the_documented_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/search"))
            .and(header("x-api-key", KEY))
            .and(body_json(serde_json::json!({
                "query": "rust E0502",
                "type": "auto",
                "numResults": 5,
                "includeDomains": ["docs.rs", "github.com/tokio-rs"],
                "moderation": true,
                "contents": {"highlights": {"maxCharacters": 500}}
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(search_answer()))
            .expect(1)
            .mount(&server)
            .await;
        let hits = client(&server)
            .search("rust E0502", &sites(), wait())
            .await
            .unwrap();
        assert_eq!(
            hits,
            vec![
                SearchHit {
                    title: "Borrow checker".into(),
                    url: "https://docs.rs/x/latest".into(),
                    snippet: "Borrow checking is done at compile time".into(),
                },
                SearchHit {
                    title: String::new(),
                    url: "https://github.com/tokio-rs/tokio".into(),
                    snippet: "an async runtime".into(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_null_highlights_list_is_an_empty_snippet() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{"title": "t", "url": "https://docs.rs/a", "highlights": null}]
            })))
            .mount(&server)
            .await;
        let hits = client(&server).search("q", &sites(), wait()).await.unwrap();
        assert_eq!(hits[0].snippet, "");
    }

    #[tokio::test]
    async fn contents_sends_the_documented_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/contents"))
            .and(header("x-api-key", KEY))
            .and(body_json(serde_json::json!({
                "urls": ["https://docs.rs/tokio/latest/tokio/"],
                "maxAgeHours": -1,
                "text": {"maxCharacters": 12000}
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{"url": "https://docs.rs/tokio/latest/tokio/",
                             "text": "# Tokio"}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let page = client(&server)
            .contents("https://docs.rs/tokio/latest/tokio/", wait())
            .await
            .unwrap();
        assert_eq!(page.url, "https://docs.rs/tokio/latest/tokio/");
        assert_eq!(page.text, "# Tokio");
        assert!(!page.truncated);
    }

    #[tokio::test]
    async fn highlights_are_joined_and_cut_to_500_characters() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{"title": "t", "url": "https://docs.rs/a",
                             "highlights": ["あ".repeat(300), "い".repeat(300)]}]
            })))
            .mount(&server)
            .await;
        let hits = client(&server).search("q", &sites(), wait()).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet.chars().count(), 500);
        // Multi-byte characters: cutting on a byte boundary instead would panic here.
        assert_eq!(
            hits[0].snippet,
            format!("{} {}", "あ".repeat(300), "い".repeat(199))
        );
    }

    #[tokio::test]
    async fn a_full_length_page_is_reported_as_truncated() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [{"url": "https://docs.rs/a", "text": "x".repeat(12000)}]
            })))
            .mount(&server)
            .await;
        let page = client(&server)
            .contents("https://docs.rs/a", wait())
            .await
            .unwrap();
        assert!(page.truncated);
        assert_eq!(page.text.chars().count(), 12000);
    }

    #[tokio::test]
    async fn an_uncached_page_says_it_is_not_in_the_cache() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [],
                "statuses": [{"id": "https://docs.rs/a",
                              "error": {"tag": "CONTENT_NOT_CACHED", "httpStatus": 404}}]
            })))
            .mount(&server)
            .await;
        let err = client(&server)
            .contents("https://docs.rs/a", wait())
            .await
            .unwrap_err();
        assert!(err.contains("not in the cache"), "{err}");
        assert!(err.contains("https://docs.rs/a"), "{err}");
    }

    #[tokio::test]
    async fn error_statuses_are_reported_with_their_code() {
        for (status, advice) in [
            (401, "Exa key"),
            (402, "credit"),
            (429, "wait"),
            (500, "500"),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_string("boom"))
                .mount(&server)
                .await;
            let err = client(&server)
                .search("q", &sites(), wait())
                .await
                .unwrap_err();
            assert!(err.contains(&status.to_string()), "{status}: {err}");
            assert!(err.contains(advice), "{status}: {err}");
            assert!(!err.contains(KEY), "{err}");
        }
    }

    #[tokio::test]
    async fn a_body_echoing_the_key_is_redacted() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_string(format!("invalid x-api-key: {KEY}, please check it")),
            )
            .mount(&server)
            .await;
        let err = client(&server)
            .search("q", &sites(), wait())
            .await
            .unwrap_err();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("***"), "{err}");
        assert!(!err.contains(KEY), "{err}");
    }

    #[tokio::test]
    async fn an_html_answer_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "<html><body>rate limited</body></html>".to_string(),
                "text/html",
            ))
            .mount(&server)
            .await;
        let err = client(&server)
            .search("q", &sites(), wait())
            .await
            .unwrap_err();
        assert!(err.contains("HTML"), "{err}");
        assert!(!err.contains(KEY), "{err}");
    }

    /// A JSON answer with no `results` is an error; only an empty `results` list is not.
    #[tokio::test]
    async fn an_answer_without_a_results_list_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_raw("{}".to_string(), "application/json"),
            )
            .mount(&server)
            .await;
        let err = client(&server)
            .search("q", &sites(), wait())
            .await
            .unwrap_err();
        assert!(err.contains("no results"), "{err}");
    }

    #[tokio::test]
    async fn no_results_is_an_empty_list() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"results": []})),
            )
            .mount(&server)
            .await;
        assert!(
            client(&server)
                .search("q", &sites(), wait())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_slow_answer_times_out() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(search_answer())
                    .set_delay(Duration::from_secs(5)),
            )
            .mount(&server)
            .await;
        let err = client(&server)
            .search("q", &sites(), Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        let other = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(search_answer()))
            .expect(0)
            .mount(&other)
            .await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", other.uri()))
            .expect(1)
            .mount(&server)
            .await;
        let err = client(&server)
            .search("q", &sites(), wait())
            .await
            .unwrap_err();
        assert!(err.contains("302"), "{err}");
        assert!(!err.contains(KEY), "{err}");
    }

    #[tokio::test]
    async fn no_trusted_sites_sends_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(search_answer()))
            .expect(0)
            .mount(&server)
            .await;
        let err = client(&server).search("q", &[], wait()).await.unwrap_err();
        assert!(err.contains("sites"), "{err}");
    }

    #[test]
    fn debug_output_never_shows_the_key() {
        let c = ExaClient::new("https://api.exa.ai", KEY);
        let shown = format!("{c:?}");
        assert!(!shown.contains(KEY), "{shown}");
        assert!(shown.contains("api.exa.ai"), "{shown}");
    }
}
