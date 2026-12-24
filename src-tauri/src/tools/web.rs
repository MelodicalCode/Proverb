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

/// Search the web using DuckDuckGo's HTML endpoint (no API key needed).
#[tauri::command]
pub async fn web_search(query: String, max_results: Option<usize>) -> Result<Vec<WebPage>, String> {
    let max_results = max_results.unwrap_or(5);
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get("https://html.duckduckgo.com/html/")
        .query(&[("q", &query)])
        .send()
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    let html = resp.text().await.map_err(|e| format!("Read failed: {e}"))?;

    // Parse result links: <a rel="nofollow" class="result__a" href="...">title</a>
    let mut results = vec![];
    let mut search_from = 0;
    while results.len() < max_results {
        let Some(pos) = html[search_from..].find("result__a") else { break };
        let pos = search_from + pos;
        let Some(href_start) = html[pos..].find("href=\"") else { break };
        let href_start = pos + href_start + 6;
        let Some(href_end) = html[href_start..].find('"') else { break };
        let href = &html[href_start..href_end];
        // DuckDuckGo wraps URLs in a redirect; extract the actual uddg param
        let url = if let Some(qpos) = href.find("uddg=") {
            let encoded = &href[qpos + 5..];
            let encoded = encoded.split('&').next().unwrap_or(encoded);
            urldecode(encoded)
        } else {
            href.to_string()
        };

        // Extract title text between > and </a>
        let Some(title_start) = html[href_end..].find('>') else { break };
        let title_start = href_end + title_start + 1;
        let Some(title_end) = html[title_start..].find("</a>") else { break };
        let title = html[title_start..title_start + title_end]
            .replace("<b>", "")
            .replace("</b>", "");

        results.push(WebPage { url, title, content: String::new() });
        search_from = title_end;
    }

    Ok(results)
}

fn urldecode(s: &str) -> String {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
