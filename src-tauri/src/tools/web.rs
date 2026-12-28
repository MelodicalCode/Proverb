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

    // Strip scripts/styles/tags for readable text
    let mut content = html
        .replace('\r', "");
    for tag in ["script", "style", "noscript", "svg", "head"] {
        loop {
            let Some(start) = content.to_lowercase().find(&format!("<{tag}")) else { break };
            let Some(end) = content[start..].to_lowercase().find(&format!("</{tag}>")) else { break };
            content.drain(..end + tag.len() + 3);
            content.drain(..start);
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

    // Parse <item><title>…</title><link>…</link><description>…</description></item>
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

    Ok(results)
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

