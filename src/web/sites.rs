//! Which pages the local model may read: a list of trusted hosts, optionally with a path
//! prefix. A URL is checked against the list before anything is sent to Exa, so the model
//! can never make us fetch a lookalike such as `github.com.evil.example`.

/// The sites trusted when `[web] sites` is not set.
pub const DEFAULT_SITES: [&str; 11] = [
    "doc.rust-lang.org",
    "docs.rs",
    "developer.mozilla.org",
    "docs.python.org",
    "nodejs.org",
    "typescriptlang.org",
    "react.dev",
    "go.dev",
    "learn.microsoft.com",
    "stackoverflow.com",
    "github.com",
];

const HTTPS_PORT: u16 = 443;

/// One trusted entry: a host, plus the path segments it is limited to (empty = the whole host).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    host: String,
    path: Vec<String>,
}

/// The normalized trusted sites, used both for checking a URL and as Exa's `includeDomains`.
#[derive(Debug, Clone, Default)]
pub struct SiteList {
    /// As Exa sees them: `host` or `host/path`.
    entries: Vec<String>,
    parsed: Vec<Entry>,
}

impl SiteList {
    /// Reads `host` or `host/path` entries. A scheme, port, user name, query, fragment or
    /// empty host is an error naming the entry; hosts are lowercased.
    pub fn parse(entries: &[String]) -> Result<SiteList, String> {
        let mut parsed = Vec::with_capacity(entries.len());
        let mut normalized = Vec::with_capacity(entries.len());
        for entry in entries {
            let site = parse_entry(entry)?;
            normalized.push(format_site(&site));
            parsed.push(site);
        }
        Ok(SiteList {
            entries: normalized,
            parsed,
        })
    }

    /// The sites as `includeDomains` for Exa. Never send this when it is empty: an empty
    /// list means no domain restriction at all.
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// The page `url` points at, with query and fragment removed, if the trusted sites allow
    /// it. A lookalike host, another scheme, a port, a user name, or a path that leaves the
    /// prefix is refused with a message naming the trusted sites.
    pub fn check(&self, url: &str) -> Result<reqwest::Url, String> {
        let parsed =
            reqwest::Url::parse(url).map_err(|_| self.refuse(url, "it is not an address"))?;
        if parsed.scheme() != "https" {
            return Err(self.refuse(url, "only https pages may be read"));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(self.refuse(url, "the address carries a user name or password"));
        }
        // An explicit port is allowed only when it is the one https uses.
        if parsed.port().is_some_and(|port| port != HTTPS_PORT) {
            return Err(self.refuse(url, "it names a port"));
        }
        let host = parsed.host_str().unwrap_or_default();
        let Some(segments) = plain_segments(parsed.path()) else {
            // A segment that decodes to `.` or `..` is not the path it looks like.
            return Err(self.refuse(url, "its path is not a plain path"));
        };
        let trusted = self
            .parsed
            .iter()
            .any(|entry| matches_host(host, &entry.host) && under_prefix(&segments, &entry.path));
        if !trusted {
            return Err(self.refuse(url, "it is not one of the trusted sites"));
        }
        let mut clean = parsed;
        clean.set_query(None);
        clean.set_fragment(None);
        Ok(clean)
    }

    /// `refused to read <url> (<why>); the trusted sites are: <sites>` — the sites are named
    /// because the model then knows what to search for instead.
    fn refuse(&self, url: &str, why: &str) -> String {
        format!(
            "refused to read {url} ({why}); the trusted sites are: {}",
            self.entries.join(", ")
        )
    }
}

fn parse_entry(entry: &str) -> Result<Entry, String> {
    let bad = |why: &str| format!("site '{entry}' is not host or host/path: {why}");
    if entry.contains("://") {
        return Err(bad("it has a scheme"));
    }
    if entry.contains('?') || entry.contains('#') {
        return Err(bad("it has a query or fragment"));
    }
    if entry.trim() != entry {
        return Err(bad("it has spaces around it"));
    }
    let (authority, path) = match entry.find('/') {
        Some(i) => (&entry[..i], Some(&entry[i + 1..])),
        None => (entry, None),
    };
    if authority.is_empty() {
        return Err(bad("the host is empty"));
    }
    if authority.contains('@') {
        return Err(bad("it has a user name or password"));
    }
    if authority.contains(':') {
        return Err(bad("it has a port"));
    }
    let host = authority.to_ascii_lowercase();
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return Err(bad("the host has an unexpected character"));
    }
    if host.starts_with('.') || host.ends_with('.') {
        return Err(bad("the host starts or ends with a dot"));
    }
    let path = match path {
        None => Vec::new(),
        Some(path) => {
            let segments: Vec<String> = path
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if segments.iter().any(|s| goes_up(s)) {
                return Err(bad("its path goes above itself"));
            }
            segments
        }
    };
    Ok(Entry { host, path })
}

fn format_site(entry: &Entry) -> String {
    if entry.path.is_empty() {
        entry.host.clone()
    } else {
        format!("{}{}", entry.host, join_path(&entry.path))
    }
}

fn join_path(segments: &[String]) -> String {
    let mut path = String::new();
    for segment in segments {
        path.push('/');
        path.push_str(segment);
    }
    path
}

/// The host is an entry's host, or a subdomain of it. A trailing dot (`github.com.`) is a
/// different host and matches nothing, which is the safe reading.
fn matches_host(host: &str, trusted: &str) -> bool {
    host == trusted
        || (host.len() > trusted.len()
            && host.ends_with(trusted)
            && host.as_bytes()[host.len() - trusted.len() - 1] == b'.')
}

/// The path segments of a URL, or None when one of them is percent-encoded into `.` or
/// `..`: such a path is not the path it looks like, so it is never allowed.
fn plain_segments(path: &str) -> Option<Vec<String>> {
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    (!segments.iter().any(|s| goes_up(s))).then_some(segments)
}

/// The segment with `%XX` bytes decoded, or None when that is not valid UTF-8.
fn decoded(segment: &str) -> Option<String> {
    if !segment.contains('%') {
        return Some(segment.to_string());
    }
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// True when the segment is, once decoded, `.` or `..`.
fn goes_up(segment: &str) -> bool {
    matches!(decoded(segment).as_deref(), Some("." | ".."))
}

/// `segments` starts with every segment of `prefix`.
fn under_prefix(segments: &[String], prefix: &[String]) -> bool {
    if prefix.is_empty() {
        return true;
    }
    // An encoded slash is one segment here but may be two to the server, and `..` with it.
    let hides_separator = |s: &String| decoded(s).is_some_and(|d| d.contains(['/', '\\']));
    segments.len() >= prefix.len()
        && segments[..prefix.len()] == *prefix
        && !segments.iter().any(hides_separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(e: &[&str]) -> SiteList {
        SiteList::parse(&e.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn trusted_hosts_and_subdomains_pass_without_query() {
        let l = list(&["github.com", "go.dev"]);
        assert_eq!(
            l.check("https://GitHub.com/a/b?token=x#L1")
                .unwrap()
                .as_str(),
            "https://github.com/a/b"
        );
        assert!(l.check("https://pkg.go.dev/fmt").is_ok());
    }

    #[test]
    fn lookalikes_are_refused() {
        let l = list(&["github.com"]);
        for u in [
            "http://github.com/a",
            "https://notgithub.com/a",
            "https://github.com.evil.example/a",
            "https://github.com@evil.example/a",
            "https://evil.example\\@github.com/a",
            "https://user:pw@github.com/a",
            "https://github.com:8443/a",
            "https://127.0.0.1/a",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(l.check(u).is_err(), "{u}");
        }
    }

    #[test]
    fn a_path_entry_matches_whole_segments_only() {
        let l = list(&["github.com/tokio-rs"]);
        assert!(l.check("https://github.com/tokio-rs/tokio").is_ok());
        for u in [
            "https://github.com/tokio-rsevil/x",
            "https://github.com/other",
            "https://github.com/tokio-rs/../other",
            "https://github.com/tokio-rs/%2e%2e/other",
        ] {
            assert!(l.check(u).is_err(), "{u}");
        }
    }

    /// A server that decodes `%2F` would turn these into another path.
    #[test]
    fn an_encoded_slash_cannot_leave_a_path_entry() {
        let l = list(&["github.com/tokio-rs", "docs.rs"]);
        for u in [
            "https://github.com/tokio-rs/..%2Fother",
            "https://github.com/tokio-rs/..%5cother",
        ] {
            assert!(l.check(u).is_err(), "{u}");
        }
        // Without a path there is nothing to leave.
        assert!(l.check("https://docs.rs/a%2Fb").is_ok());
    }

    #[test]
    fn bad_entries_are_named() {
        for e in [
            "https://github.com",
            "github.com:443",
            "",
            "a@b.com",
            ".github.com",
            "github.com.",
        ] {
            let err = SiteList::parse(&[e.to_string()]).unwrap_err();
            assert!(err.contains(e), "{err}");
        }
    }
}
