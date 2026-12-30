use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebPage {
    pub url: String,
    pub title: String,
    pub content: String,
}

/// Fetch a URL and return readable text content (HTML tags stripped).
#[tauri::command]
pub async fn fetch_url(url: String) -> Result<WebPage, String> {
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client.get(&url).send().await.map_err(|e| format!("Fetch failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let html = resp.text().await.map_err(|e| format!("Read failed: {e}"))?;

    // Extract title
    let title = html
        .split('<')
        .find(|s| s.starts_with("title>") || s.starts_with("title "))
        .and_then(|s| s.split('>').nth(1))
        .map(|s| s.split('<').next().unwrap_or("").trim().to_string())
        .unwrap_or_else(|| url.clone());

    // Strip scripts/styles/tags for readable text.
    // Only remove a block when its closing tag actually appears *after* the
    // opening tag; otherwise the block is unterminated and must be kept.
    let mut content = html.replace('\r', "");
    for tag in ["script", "style", "noscript", "svg", "head"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        loop {
            let lower = content.to_lowercase();
            let Some(start) = lower.find(&open) else { break };
            // Search for the closing tag after the opening tag's '>'.
            let Some(rel_end) = lower[start..].find(&close) else { break };
            let end = start + rel_end + close.len();
            content.drain(start..end);
        }
    }
    // Remove remaining tags, collapse whitespace
    let mut out = String::with_capacity(content.len() / 2);
    let mut in_tag = false;
    for ch in content.chars() {
        if ch == '<' { in_tag = true; continue; }
        if ch == '>' { in_tag = false; out.push(' '); continue; }
        if !in_tag { out.push(ch); }
    }
    let content: String = out
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let content = if content.len() > 20000 { content[..20000].to_string() } else { content };

    Ok(WebPage { url, title, content })
}

/// Search the web using Bing's RSS endpoint (no API key needed). DuckDuckGo
/// and Mojeek both serve anomaly/captcha pages to server-side clients, so
/// Bing's `format=rss` is the reliable no-key option.
#[tauri::command]
pub async fn web_search(query: String, max_results: Option<usize>) -> Result<Vec<WebPage>, String> {
    let max_results = max_results.unwrap_or(5);
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get("https://www.bing.com/search")
        .query(&[("q", query.as_str()), ("format", "rss")])
        .send()
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    let xml = resp.text().await.map_err(|e| format!("Read failed: {e}"))?;

    Ok(parse_rss_items(&xml, max_results))
}

/// Parse `<item><title>…</title><link>…</link><description>…</description></item>`
/// entries from a Bing RSS feed, returning at most `max_results` pages.
fn parse_rss_items(xml: &str, max_results: usize) -> Vec<WebPage> {
    let mut results = vec![];
    let mut search_from = 0usize;
    while results.len() < max_results {
        let Some(rel) = xml[search_from..].find("<item>") else { break };
        let item_start = search_from + rel;
        let Some(rel) = xml[item_start..].find("</item>") else { break };
        let item_end = item_start + rel;
        let item = &xml[item_start..item_end];

        let title = extract_tag(item, "title").map(|s| unescape_html(&s)).unwrap_or_default();
        let link = extract_tag(item, "link").map(|s| unescape_html(&s)).unwrap_or_default();
        let description = extract_tag(item, "description")
            .map(|s| unescape_html(&s))
            .unwrap_or_default();

        if !link.is_empty() {
            results.push(WebPage {
                url: link,
                title,
                content: description,
            });
        }
        search_from = item_end + 7;
    }

    results
}

/// Extract the text between <tag>…</tag> (first occurrence).
fn extract_tag(s: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&close)? + start;
    Some(s[start..end].to_string())
}

/// Unescape the basic HTML entities that appear in RSS feeds.
fn unescape_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RSS: &str = r#"<?xml version="1.0" encoding="utf-8" ?><rss version="2.0"><channel><title>Bing: rust programming</title><item><title>Rust Programming Language</title><link>https://rust-lang.org/</link><description>A language empowering everyone to build reliable &amp; efficient software.</description><pubDate>Wed, 30 Dec 2026 15:18:00 GMT</pubDate></item><item><title>Rust (programming language) - Wikipedia</title><link>https://en.wikipedia.org/wiki/Rust_(programming_language)</link><description>Rust is a general-purpose programming language.</description></item></channel></rss>"#;

    #[test]
    fn parses_rss_items() {
        let results = parse_rss_items(SAMPLE_RSS, 5);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://rust-lang.org/");
        assert_eq!(results[0].title, "Rust Programming Language");
        assert_eq!(
            results[0].content,
            "A language empowering everyone to build reliable & efficient software."
        );
        assert_eq!(results[1].url, "https://en.wikipedia.org/wiki/Rust_(programming_language)");
    }

    #[test]
    fn respects_max_results() {
        let results = parse_rss_items(SAMPLE_RSS, 1);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://rust-lang.org/");
    }

    #[test]
    fn skips_items_without_link() {
        let xml = "<item><title>No link</title><description>orphan</description></item>\
                   <item><title>Has link</title><link>https://example.com/</link><description>ok</description></item>";
        let results = parse_rss_items(xml, 5);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://example.com/");
    }

    #[test]
    fn empty_feed_yields_no_results() {
        assert!(parse_rss_items("<rss><channel></channel></rss>", 5).is_empty());
    }

    #[test]
    fn unescapes_entities() {
        assert_eq!(
            unescape_html("a &amp; b &lt;c&gt; &quot;q&quot; &#39;s&#39; &apos;p&apos;"),
            "a & b <c> \"q\" 's' 'p'"
        );
    }

    #[test]
    fn extract_tag_finds_first_occurrence() {
        assert_eq!(extract_tag("<title>first</title><title>second</title>", "title").as_deref(), Some("first"));
        assert_eq!(extract_tag("<title>unclosed", "title"), None);
    }

    #[tokio::test]
    async fn fetches_real_url() {
        let page = fetch_url("https://example.com/".to_string()).await.unwrap();
        assert_eq!(page.url, "https://example.com/");
        assert_eq!(page.title, "Example Domain");
        assert!(page.content.contains("This domain is for use in"));
        // HTML tags must be stripped from the content.
        assert!(!page.content.contains('<'));
        assert!(!page.content.contains('<'));
    }

    #[tokio::test]
    async fn fetch_url_returns_error_on_http_error() {
        let err = fetch_url("https://example.com/this-page-does-not-exist-404".to_string())
            .await
            .unwrap_err();
        assert!(err.contains("404"), "expected HTTP 404 error, got: {err}");
    }

    #[tokio::test]
    async fn fetch_url_returns_error_on_unreachable_host() {
        let err = fetch_url("https://this-host-does-not-exist.invalid/".to_string())
            .await
            .unwrap_err();
        assert!(err.contains("Fetch failed"), "expected fetch failure, got: {err}");
    }
}

