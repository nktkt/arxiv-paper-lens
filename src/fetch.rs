use anyhow::{Context, Result, anyhow};
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use reqwest::Client;
use std::time::Duration;

use crate::model::Paper;

pub const DEFAULT_CATEGORIES: &[&str] = &["cs.CL", "cs.LG", "cs.AI", "stat.ML"];
pub const API_ENDPOINT: &str = "http://export.arxiv.org/api/query";
pub const MAX_RESULTS: usize = 200;

pub fn build_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent("arxiv-paper-lens/0.1 (+https://github.com/nktkt/arxiv-paper-lens)")
        .timeout(Duration::from_secs(45))
        .connect_timeout(Duration::from_secs(15))
        .build()?)
}

/// Build a `search_query` string from a slice of arXiv category terms,
/// e.g. `["cs.CL", "cs.LG"]` → `cat:cs.CL+OR+cat:cs.LG`.
pub fn build_search_query(categories: &[String]) -> String {
    categories
        .iter()
        .map(|c| format!("cat:{}", c))
        .collect::<Vec<_>>()
        .join("+OR+")
}

/// Fetch today's (or a given day's) arXiv papers for the requested categories.
///
/// arXiv has no native "papers for date X" endpoint, so we query the most
/// recent submissions, sorted by `submittedDate` descending, and then filter
/// by the `<published>` field. If no entries match the requested date (e.g.
/// weekend, no submissions), we fall back to the most recent submission day
/// present in the response.
pub async fn fetch_papers(
    client: &Client,
    categories: &[String],
    date: Option<&str>,
) -> Result<(Vec<Paper>, String)> {
    let search_query = build_search_query(categories);
    let url = format!(
        "{endpoint}?search_query={q}&sortBy=submittedDate&sortOrder=descending&start=0&max_results={max}",
        endpoint = API_ENDPOINT,
        q = search_query,
        max = MAX_RESULTS
    );
    let xml = fetch_with_retry(client, &url, 4).await?;
    let entries = parse_atom_feed(&xml)?;
    if entries.is_empty() {
        return Err(anyhow!(
            "arXiv API returned no entries for query {search_query}"
        ));
    }

    // Determine the target date:
    // - if the caller asked for a specific date, use it (we may end up with 0 papers)
    // - otherwise, use today (UTC), then fall back to the most recent published day
    //   in the response if today is empty.
    let want_date = match date {
        Some(d) => d.to_string(),
        None => {
            let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
            // try today; if no papers match, pick the most recent day in the response.
            let today_count = entries
                .iter()
                .filter(|e| e.published.starts_with(&today))
                .count();
            if today_count > 0 {
                today
            } else {
                // fall back to the newest entry's published date.
                entries
                    .iter()
                    .map(|e| e.published.get(..10).unwrap_or("").to_string())
                    .filter(|d| !d.is_empty())
                    .next()
                    .unwrap_or(today)
            }
        }
    };

    let filtered: Vec<Paper> = entries
        .into_iter()
        .filter(|e| e.published.starts_with(&want_date))
        .map(entry_to_paper)
        .collect();
    Ok((filtered, want_date))
}

#[derive(Debug, Default)]
struct AtomEntry {
    id_url: String,
    title: String,
    summary: String,
    published: String,
    updated: String,
    authors: Vec<String>,
    categories: Vec<String>,
    primary_category: String,
    abs_url: String,
    pdf_url: String,
}

fn entry_to_paper(e: AtomEntry) -> Paper {
    let id = extract_id(&e.id_url);
    // Normalise to version-less canonical URLs — these always resolve to the
    // latest version and match the hf-paper-lens URL shape.
    let abs_url = format!("https://arxiv.org/abs/{}", id);
    let pdf_url = format!("https://arxiv.org/pdf/{}", id);
    Paper {
        id: id.clone(),
        title: clean_text(&e.title),
        primary_category: e.primary_category,
        categories: e.categories,
        arxiv_abs_url: abs_url,
        arxiv_pdf_url: pdf_url,
        authors: e.authors,
        abstract_text: clean_text(&e.summary),
        upvotes: Some(0),
        submitted_date: e.published,
    }
}

/// Extract the canonical arXiv id (without version) from an `<id>` URL like
/// `http://arxiv.org/abs/2509.25843v1`.
fn extract_id(id_url: &str) -> String {
    let last = id_url.rsplit('/').next().unwrap_or(id_url);
    // strip "vN" suffix if present
    if let Some(pos) = last.rfind('v') {
        let (base, ver) = last.split_at(pos);
        let ver_rest = &ver[1..];
        if !ver_rest.is_empty() && ver_rest.chars().all(|c| c.is_ascii_digit()) {
            return base.to_string();
        }
    }
    last.to_string()
}

fn clean_text(s: &str) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim().to_string()
}

/// Parse an arXiv Atom feed into entries. We walk the event stream manually
/// because quick-xml gives us precise namespace-aware attribute access.
fn parse_atom_feed(xml: &str) -> Result<Vec<AtomEntry>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut entries: Vec<AtomEntry> = Vec::new();
    let mut current: Option<AtomEntry> = None;
    // Path stack of local names inside the current <entry>.
    let mut path: Vec<String> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();

    loop {
        match reader
            .read_event_into(&mut buf)
            .with_context(|| "reading arXiv Atom feed")?
        {
            Event::Start(ref e) => {
                let name_bytes = e.name();
                let local = local_name(name_bytes.as_ref());
                if local == "entry" && current.is_none() {
                    current = Some(AtomEntry::default());
                    path.clear();
                    path.push("entry".to_string());
                    buf.clear();
                    continue;
                }
                if let Some(entry) = current.as_mut() {
                    // Handle <link> / <category> / <arxiv:primary_category> as
                    // Start events only when they have children; they are
                    // usually empty/self-closed and are handled in Event::Empty.
                    handle_maybe_link_or_category(entry, name_bytes.as_ref(), e.attributes());
                    path.push(local.to_string());
                }
            }
            Event::Empty(ref e) => {
                if let Some(entry) = current.as_mut() {
                    handle_maybe_link_or_category(entry, e.name().as_ref(), e.attributes());
                }
            }
            Event::Text(ref e) => {
                if let Some(entry) = current.as_mut() {
                    let txt = e
                        .unescape()
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::new());
                    let current_tag = path.last().map(|s| s.as_str()).unwrap_or("");
                    let parent_tag = if path.len() >= 2 {
                        path[path.len() - 2].as_str()
                    } else {
                        ""
                    };
                    match current_tag {
                        "title" if parent_tag == "entry" => entry.title.push_str(&txt),
                        "summary" => entry.summary.push_str(&txt),
                        "published" => entry.published.push_str(&txt),
                        "updated" if parent_tag == "entry" => entry.updated.push_str(&txt),
                        "id" if parent_tag == "entry" => entry.id_url.push_str(&txt),
                        "name" if parent_tag == "author" => {
                            let name = clean_text(&txt);
                            if !name.is_empty() {
                                entry.authors.push(name);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::CData(ref e) => {
                if let Some(entry) = current.as_mut() {
                    let txt = String::from_utf8_lossy(e.as_ref()).into_owned();
                    let current_tag = path.last().map(|s| s.as_str()).unwrap_or("");
                    match current_tag {
                        "title" => entry.title.push_str(&txt),
                        "summary" => entry.summary.push_str(&txt),
                        _ => {}
                    }
                }
            }
            Event::End(ref e) => {
                let name_bytes = e.name();
                let local = local_name(name_bytes.as_ref()).to_string();
                if current.is_some() {
                    if !path.is_empty() && path.last().map(|s| s.as_str()) == Some(local.as_str()) {
                        path.pop();
                    }
                    if local == "entry" {
                        let done = current.take().unwrap();
                        entries.push(done);
                        path.clear();
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    Ok(entries)
}

fn handle_maybe_link_or_category(
    entry: &mut AtomEntry,
    raw_name: &[u8],
    attrs: quick_xml::events::attributes::Attributes,
) {
    let local = local_name(raw_name);
    match local {
        "link" => {
            let mut href: Option<String> = None;
            let mut rel: Option<String> = None;
            let mut title: Option<String> = None;
            let mut ty: Option<String> = None;
            for a in attrs.flatten() {
                let key = local_name(a.key.as_ref()).to_string();
                let val = a
                    .unescape_value()
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| String::new());
                match key.as_str() {
                    "href" => href = Some(val),
                    "rel" => rel = Some(val),
                    "title" => title = Some(val),
                    "type" => ty = Some(val),
                    _ => {}
                }
            }
            if let Some(h) = href {
                let is_pdf = ty.as_deref() == Some("application/pdf")
                    || title.as_deref() == Some("pdf")
                    || h.contains("/pdf/");
                let is_alt = rel.as_deref() == Some("alternate")
                    || (rel.is_none() && h.contains("/abs/"));
                if is_pdf && entry.pdf_url.is_empty() {
                    entry.pdf_url = h;
                } else if is_alt && entry.abs_url.is_empty() {
                    entry.abs_url = h;
                }
            }
        }
        "category" => {
            for a in attrs.flatten() {
                if local_name(a.key.as_ref()) == "term" {
                    let val = a
                        .unescape_value()
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::new());
                    if !val.is_empty() && !entry.categories.contains(&val) {
                        entry.categories.push(val);
                    }
                }
            }
        }
        "primary_category" => {
            for a in attrs.flatten() {
                if local_name(a.key.as_ref()) == "term" {
                    let val = a
                        .unescape_value()
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::new());
                    if !val.is_empty() {
                        entry.primary_category = val;
                    }
                }
            }
        }
        _ => {}
    }
}

fn local_name(raw: &[u8]) -> &str {
    let s = std::str::from_utf8(raw).unwrap_or("");
    match s.rfind(':') {
        Some(i) => &s[i + 1..],
        None => s,
    }
}

async fn fetch_with_retry(client: &Client, url: &str, attempts: u32) -> Result<String> {
    let mut delay = std::time::Duration::from_millis(500);
    let mut last: Option<anyhow::Error> = None;
    for attempt in 0..attempts {
        let res = client.get(url).send().await;
        match res {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return resp
                        .text()
                        .await
                        .with_context(|| format!("read body: {url}"));
                }
                let retriable = status.is_server_error()
                    || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    || status == reqwest::StatusCode::REQUEST_TIMEOUT;
                last = Some(anyhow!("{url} returned {status}"));
                if !retriable {
                    break;
                }
            }
            Err(e) => {
                last = Some(anyhow!(e).context(format!("fetch: {url}")));
            }
        }
        if attempt + 1 < attempts {
            tokio::time::sleep(delay).await;
            delay = delay.saturating_mul(2);
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("fetch failed: {url}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_id_without_version() {
        assert_eq!(extract_id("http://arxiv.org/abs/2509.25843v1"), "2509.25843");
        assert_eq!(extract_id("http://arxiv.org/abs/2509.25843"), "2509.25843");
        assert_eq!(extract_id("2401.12345v3"), "2401.12345");
    }

    #[test]
    fn builds_search_query() {
        let cats: Vec<String> = ["cs.CL", "cs.LG"].iter().map(|s| s.to_string()).collect();
        assert_eq!(build_search_query(&cats), "cat:cs.CL+OR+cat:cs.LG");
    }
}
