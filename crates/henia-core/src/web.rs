//! The agent's web tools: `web_fetch` reads a page as text, `web_search` asks a search
//! provider. Fetching never reaches this computer or its networks (localhost, private
//! ranges, link-local) unless the user allows it: every address of every redirect is
//! checked, and the connection goes to the address that was checked.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use henia_protocol::{ProviderKind, WebSearchProvider, WebSettings, WebStatus};
use henia_provider::ToolDef;
use reqwest::Url;
use serde_json::{json, Value};

use crate::app::Shared;
use crate::store::Store;

pub(crate) const FETCH: &str = "web_fetch";
pub(crate) const SEARCH: &str = "web_search";
const SETTINGS: &str = "web_settings";
pub(crate) const BRAVE_KEY: &str = "web:brave";
pub(crate) const TAVILY_KEY: &str = "web:tavily";
pub(crate) const BRAVE_URL: &str = "https://api.search.brave.com";
pub(crate) const TAVILY_URL: &str = "https://api.tavily.com";

/// The most a page may weigh.
const MAX_BYTES: usize = 3 * 1024 * 1024;
/// Characters of text the model gets unless it asks for fewer or more.
const DEFAULT_CHARS: usize = 40_000;
const MAX_CHARS: usize = 200_000;
const MAX_REDIRECTS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(30);
const PDF_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn settings(store: &Store) -> WebSettings {
    store
        .json_setting(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(crate) fn status(shared: &Shared) -> WebStatus {
    let settings = settings(&shared.store);
    let has = |key: &str| shared.secrets.get(key).is_some_and(|k| !k.is_empty());
    WebStatus {
        venice_provider_id: venice_provider(shared, &settings),
        has_brave_key: has(BRAVE_KEY),
        has_tavily_key: has(TAVILY_KEY),
        settings,
    }
}

pub(crate) fn save(
    shared: &Shared,
    settings: &WebSettings,
    brave_key: Option<String>,
    tavily_key: Option<String>,
) -> Result<(), String> {
    for (id, key) in [(BRAVE_KEY, brave_key), (TAVILY_KEY, tavily_key)] {
        if let Some(key) = key {
            let key = key.trim();
            shared.secrets.set(id, (!key.is_empty()).then_some(key))?;
        }
    }
    shared.store.set_json_setting(SETTINGS, settings)
}

/// The chosen Venice provider, else the first one of that kind with an API key.
fn venice_provider(shared: &Shared, settings: &WebSettings) -> Option<String> {
    let providers: Vec<_> = shared
        .store
        .providers()
        .ok()?
        .into_iter()
        .filter(|p| p.kind == ProviderKind::Venice)
        .filter(|p| shared.provider(&p.id).is_ok_and(|(_, has_key)| has_key))
        .collect();
    let venice = |id: &str| providers.iter().any(|p| p.id == id);
    settings
        .venice_provider_id
        .clone()
        .filter(|id| venice(id))
        .or_else(|| providers.first().map(|p| p.id.clone()))
}

/// Whether `web_search` can run with the settings as they are.
fn search_ready(shared: &Shared) -> bool {
    let status = status(shared);
    match status.settings.search_provider {
        Some(WebSearchProvider::Venice) => status.venice_provider_id.is_some(),
        Some(WebSearchProvider::Brave) => status.has_brave_key,
        Some(WebSearchProvider::Tavily) => status.has_tavily_key,
        None => false,
    }
}

pub(crate) fn defs(shared: &Shared) -> Vec<ToolDef> {
    let mut defs = vec![ToolDef {
        name: FETCH.into(),
        description: "Download a web page (or a text, JSON or PDF document) and read its main content as text, \
                      without menus and scripts. Each use needs the user's permission."
            .into(),
        parameters: json!({ "type": "object", "properties": {
            "url": { "type": "string", "description": "An http or https address." },
            "max_chars": { "type": "integer", "description": "Longest text to return, 40000 by default." }
        }, "required": ["url"] }),
    }];
    if search_ready(shared) {
        defs.push(ToolDef {
            name: SEARCH.into(),
            description: "Search the web. Returns titles, addresses and snippets; read a result with web_fetch."
                .into(),
            parameters: json!({ "type": "object", "properties": {
                "query": { "type": "string" },
                "count": { "type": "integer", "description": "How many results, 1 to 20, 8 by default." }
            }, "required": ["query"] }),
        });
    }
    defs
}

// ---------- Addresses ----------

/// An address on the internet rather than on this computer or a local network.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_public_v4(v4),
            None => is_public_v6(v6),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        // Shared address space (carrier-grade NAT).
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking.
        || (a == 198 && (b == 18 || b == 19))
        // Reserved.
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local fc00::/7 and link-local fe80::/10.
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        // Documentation 2001:db8::/32.
        || (first == 0x2001 && ip.segments()[1] == 0x0db8)
        // IPv4-compatible ::a.b.c.d and NAT64 64:ff9b::/96 carry an IPv4 address.
        || (ip.segments()[..6] == [0; 6])
        || (first == 0x64 && ip.segments()[1] == 0xff9b))
}

/// Which addresses may be fetched: `is_public` unless the user allows local ones.
type Allowed<'a> = &'a (dyn Fn(IpAddr) -> bool + Sync);

/// The addresses to connect to for `url`, refused when one of them is not allowed.
async fn addresses(url: &Url, allowed: Allowed<'_>) -> Result<Vec<SocketAddr>, String> {
    let host = url.host_str().ok_or("The address has no host.")?;
    let port = url
        .port_or_known_default()
        .ok_or("The address has no port.")?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = match bare.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((bare, port))
            .await
            .map_err(|e| format!("Could not find {host}: {e}"))?
            .collect(),
    };
    if addrs.is_empty() {
        return Err(format!("Could not find {host}."));
    }
    if let Some(local) = addrs.iter().find(|a| !allowed(a.ip())) {
        return Err(format!(
            "{host} is a local address ({}). Henia does not fetch addresses on this computer or its networks unless the user allows local addresses in Settings, Internet.",
            local.ip()
        ));
    }
    Ok(addrs)
}

// ---------- Fetching ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fetched {
    /// Where the last redirect led.
    pub url: String,
    pub content_type: String,
    pub title: Option<String>,
    pub text: String,
    /// The text was cut at `max_chars`, or the page was larger than the download limit.
    pub truncated: bool,
}

impl Fetched {
    /// What the model reads.
    pub(crate) fn for_model(&self) -> String {
        let mut out = String::new();
        if let Some(title) = &self.title {
            out.push_str(&format!("# {title}\n"));
        }
        out.push_str(&format!("{}\n\n{}", self.url, self.text));
        if self.truncated {
            out.push_str("\n\n[The text was cut off here. Ask with a larger max_chars for more.]");
        }
        out
    }
}

pub(crate) async fn fetch(
    url: &str,
    allow_local: bool,
    max_chars: Option<usize>,
) -> Result<Fetched, String> {
    fetch_with(url, &|ip| allow_local || is_public(ip), max_chars).await
}

/// `fetch` with the address rule given, checked on every redirect.
async fn fetch_with(
    url: &str,
    allowed: Allowed<'_>,
    max_chars: Option<usize>,
) -> Result<Fetched, String> {
    let max_chars = max_chars.unwrap_or(DEFAULT_CHARS).clamp(500, MAX_CHARS);
    let mut url = Url::parse(url.trim()).map_err(|e| format!("Not a valid address ({e})."))?;
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Only http and https addresses can be fetched.".into());
        }
        let addrs = addresses(&url, allowed).await?;
        let mut client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // A proxy from the environment would connect to addresses not checked here.
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(TIMEOUT)
            .user_agent("Mozilla/5.0 (compatible; Henia; +https://henia.site)");
        let host = url.host_str().unwrap_or_default().to_string();
        if host.parse::<IpAddr>().is_err() && !host.starts_with('[') {
            // The connection goes to the addresses checked above, not to a new lookup.
            client = client.resolve_to_addrs(&host, &addrs);
        }
        let client = client.build().map_err(|e| e.to_string())?;
        let mut response = client
            .get(url.clone())
            .header(
                "Accept",
                "text/html,application/xhtml+xml,text/plain,application/json,application/pdf;q=0.9,*/*;q=0.5",
            )
            .send()
            .await
            .map_err(|e| format!("Could not fetch {url}: {}", e.without_url()))?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("{url} redirects without saying where."))?;
            url = url
                .join(location)
                .map_err(|e| format!("Bad redirect from {url} ({e})."))?;
            continue;
        }
        if !status.is_success() {
            return Err(format!("{url} answered HTTP {}.", status.as_u16()));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut body = Vec::new();
        let mut too_large = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("The download of {url} broke off: {}", e.without_url()))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BYTES {
                body.truncate(MAX_BYTES);
                too_large = true;
                break;
            }
        }
        let (title, text) = read_body(&url, &content_type, body, too_large).await?;
        let (text, cut) = clip(&text, max_chars);
        return Ok(Fetched {
            url: url.to_string(),
            content_type,
            title,
            text,
            truncated: cut || too_large,
        });
    }
    Err(format!("{url} redirects more than {MAX_REDIRECTS} times."))
}

fn clip(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (text[..end].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// The title and text of a body by its type.
async fn read_body(
    url: &Url,
    content_type: &str,
    body: Vec<u8>,
    too_large: bool,
) -> Result<(Option<String>, String), String> {
    let pdf = content_type.starts_with("application/pdf")
        || (content_type.is_empty() && body.starts_with(b"%PDF"));
    if pdf {
        if too_large {
            return Err(format!(
                "The PDF at {url} is larger than {} MB.",
                MAX_BYTES / 1024 / 1024
            ));
        }
        // Off the async threads and with a deadline: a crafted PDF can take long to unpack.
        let reading = tokio::task::spawn_blocking(move || pdf_text(&body));
        return match tokio::time::timeout(PDF_TIMEOUT, reading).await {
            Ok(Ok(text)) => text.map(|text| (None, text)),
            Ok(Err(_)) => Err("The PDF could not be read.".into()),
            Err(_) => Err(format!("Reading the PDF at {url} took too long.")),
        };
    }
    let text = String::from_utf8_lossy(&body);
    let html = content_type.contains("html")
        || (content_type.is_empty() && text.trim_start().starts_with('<'));
    if html {
        return Ok(html_to_text(&text));
    }
    let textual = content_type.is_empty()
        || content_type.starts_with("text/")
        || ["json", "xml", "javascript", "yaml", "csv", "markdown"]
            .iter()
            .any(|t| content_type.contains(t));
    if textual {
        return Ok((None, text.into_owned()));
    }
    Err(format!(
        "{url} is not a text document ({content_type}). Henia reads web pages, text, JSON and PDF."
    ))
}

/// The text layer of a PDF. Scanned pages without one come out empty.
fn pdf_text(body: &[u8]) -> Result<String, String> {
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(body))
        .map_err(|_| "The PDF could not be read.".to_string())?
        .map_err(|e| format!("The PDF could not be read: {e}"))?;
    let text = collapse_blank_lines(&text);
    if text.trim().is_empty() {
        return Err("The PDF has no text layer (it may be scanned images).".into());
    }
    Ok(text)
}

// ---------- HTML ----------

/// Elements whose content is never text for the reader.
const SKIP: &[&str] = &[
    "script", "style", "noscript", "svg", "template", "head", "nav", "header", "footer", "aside",
    "form", "iframe", "button", "select", "canvas", "object", "dialog",
];
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "main",
    "br",
    "tr",
    "table",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "blockquote",
    "figure",
    "figcaption",
    "hr",
    "body",
];

/// The title and the main content of a page as plain text with light markdown.
pub(crate) fn html_to_text(html: &str) -> (Option<String>, String) {
    let lower = html.to_ascii_lowercase();
    let title = between(html, &lower, "<title", "</title>")
        .map(|t| decode(collapse(&t).trim()))
        .filter(|t| !t.is_empty());
    // The main content when the page marks it.
    let body = ["main", "article"]
        .iter()
        .find_map(|tag| {
            let start = lower.find(&format!("<{tag}"))?;
            let end = lower.rfind(&format!("</{tag}>"))?;
            (end > start).then(|| &html[start..end])
        })
        .unwrap_or(html);
    (title, render(body))
}

fn between(html: &str, lower: &str, open: &str, close: &str) -> Option<String> {
    let start = lower.find(open)?;
    let start = start + lower[start..].find('>')? + 1;
    let end = start + lower[start..].find(close)?;
    Some(html[start..end].to_string())
}

fn render(html: &str) -> String {
    let mut out = String::new();
    let mut skip: Option<String> = None;
    let mut depth = 0usize;
    let mut pre = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if skip.is_none() {
                push_text(&mut out, rest, pre > 0);
            }
            break;
        };
        if skip.is_none() {
            push_text(&mut out, &rest[..lt], pre > 0);
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |end| &rest[end + 3..]);
            continue;
        }
        let Some(gt) = tag_end(rest) else { break };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let self_closing = tag.ends_with('/');
        if let Some(skipped) = &skip {
            if name == *skipped {
                if closing {
                    depth -= 1;
                    if depth == 0 {
                        skip = None;
                    }
                } else if !self_closing {
                    depth += 1;
                }
            }
            continue;
        }
        if SKIP.contains(&name.as_str()) && !closing && !self_closing {
            skip = Some(name);
            depth = 1;
            continue;
        }
        match name.as_str() {
            "pre" => {
                if closing {
                    pre = pre.saturating_sub(1);
                    out.push_str("\n```\n");
                } else {
                    pre += 1;
                    out.push_str("\n```\n");
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if closing {
                    out.push_str("\n\n");
                } else {
                    let level = name[1..].parse::<usize>().unwrap_or(1);
                    out.push_str(&format!("\n\n{} ", "#".repeat(level)));
                }
            }
            "li" if !closing => out.push_str("\n- "),
            "td" | "th" if !closing => out.push_str(" | "),
            "img" => {
                if let Some(alt) = attribute(tag, "alt").filter(|a| !a.trim().is_empty()) {
                    out.push_str(&format!("[image: {}]", decode(alt.trim())));
                }
            }
            name if BLOCKS.contains(&name) => out.push('\n'),
            _ => {}
        }
    }
    collapse_blank_lines(&out)
}

/// The `>` that ends the tag at the start of `text`, outside quoted values.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!("{name}="))? + name.len() + 1;
    let value = &tag[at..];
    let quote = value.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = value[1..].find(quote)?;
        Some(&value[1..1 + end])
    } else {
        Some(value.split_whitespace().next().unwrap_or(""))
    }
}

fn push_text(out: &mut String, text: &str, pre: bool) {
    if text.is_empty() {
        return;
    }
    let text = decode(text);
    if pre {
        out.push_str(&text);
        return;
    }
    let collapsed = collapse(&text);
    if collapsed.trim().is_empty() {
        if !out.ends_with(|c: char| c.is_whitespace()) && !out.is_empty() {
            out.push(' ');
        }
        return;
    }
    if out.ends_with('\n') || out.ends_with(' ') || out.is_empty() {
        out.push_str(collapsed.trim_start());
    } else {
        out.push_str(&collapsed);
    }
}

fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

/// HTML entities: the named ones that matter and all numeric ones.
fn decode(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let window = rest.floor_char_boundary(12);
        let end = rest[..window].find(';');
        let decoded = end.and_then(|end| {
            let entity = &rest[1..end];
            let c = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" | "#39" => '\'',
                "nbsp" => ' ',
                "mdash" | "ndash" => '-',
                "hellip" => '…',
                "copy" => '©',
                _ => {
                    let number = entity.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------- Search ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

pub(crate) fn format_hits(provider: &str, query: &str, hits: &[Hit]) -> String {
    if hits.is_empty() {
        return format!("No results for \"{query}\" ({provider}).");
    }
    let mut out = format!("Results for \"{query}\" ({provider}):\n");
    for (n, hit) in hits.iter().enumerate() {
        out.push_str(&format!("\n{}. {}\n   {}\n", n + 1, hit.title, hit.url));
        if !hit.snippet.is_empty() {
            out.push_str(&format!("   {}\n", hit.snippet));
        }
    }
    out.trim_end().to_string()
}

fn hits(list: Option<&Vec<Value>>, snippet: &str) -> Vec<Hit> {
    list.into_iter()
        .flatten()
        .filter_map(|item| {
            let url = item["url"].as_str()?.to_string();
            let text = |field: &str| {
                let (_, plain) = html_to_text(item[field].as_str().unwrap_or_default());
                plain.replace('\n', " ")
            };
            Some(Hit {
                title: text("title"),
                url,
                snippet: clip(&text(snippet), 400).0,
            })
        })
        .collect()
}

/// Venice's `/augment/search` answer.
pub(crate) fn venice_hits(answer: &Value) -> Vec<Hit> {
    hits(answer["results"].as_array(), "content")
}

fn search_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
}

async fn answer(
    response: Result<reqwest::Response, reqwest::Error>,
    who: &str,
) -> Result<Value, String> {
    let response = response.map_err(|e| format!("Could not reach {who}: {}", e.without_url()))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    match status {
        200..=299 => serde_json::from_str(&text)
            .map_err(|e| format!("{who} sent an answer that is not JSON ({e}).")),
        401 | 403 => Err(format!(
            "{who} rejected the API key ({status}). Check it in Settings, Internet."
        )),
        429 => Err(format!("{who}'s rate limit or quota is reached (429).")),
        _ => Err(format!(
            "{who} answered HTTP {status}: {}",
            clip(text.trim(), 300).0
        )),
    }
}

pub(crate) async fn search_brave(
    base: &str,
    key: &str,
    query: &str,
    count: u32,
) -> Result<Vec<Hit>, String> {
    let url = Url::parse_with_params(
        &format!("{}/res/v1/web/search", base.trim_end_matches('/')),
        &[("q", query), ("count", &count.clamp(1, 20).to_string())],
    )
    .map_err(|e| e.to_string())?;
    let response = search_client()
        .get(url)
        .header("Accept", "application/json")
        .header("X-Subscription-Token", key)
        .send()
        .await;
    let answer = answer(response, "Brave Search").await?;
    Ok(hits(answer["web"]["results"].as_array(), "description"))
}

pub(crate) async fn search_tavily(
    base: &str,
    key: &str,
    query: &str,
    count: u32,
) -> Result<Vec<Hit>, String> {
    let response = search_client()
        .post(format!("{}/search", base.trim_end_matches('/')))
        .bearer_auth(key)
        .json(&json!({ "query": query, "max_results": count.clamp(1, 20) }))
        .send()
        .await;
    let answer = answer(response, "Tavily").await?;
    Ok(hits(answer["results"].as_array(), "content"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};

    #[test]
    fn decode_keeps_an_ampersand_before_multibyte_text() {
        // The entity window is 12 bytes; it must not cut a character in two.
        assert_eq!(decode("Q&A: привет, мир"), "Q&A: привет, мир");
        assert_eq!(decode("&привет мир &amp; ещё"), "&привет мир & ещё");
        assert_eq!(decode("&日本語日本語日本語"), "&日本語日本語日本語");
    }

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        url
    }

    const PAGE: &str = r#"<!doctype html><html><head><title>A &amp; B</title><style>p{color:red}</style>
        <script>alert("x")</script></head><body><nav><a href="/">Home</a> | <a href="/x">Menu</a></nav>
        <header>Site header</header><main><h1>Main title</h1><p>First   paragraph with <b>bold</b> and a
        <a href="/l">link</a>.</p><ul><li>one</li><li>two &lt;3</li></ul><pre>code
  indented</pre><img src="a.png" alt="A cat"><!-- hidden --></main><footer>Copyright</footer>
        <script>more()</script></body></html>"#;

    #[test]
    fn main_content_without_menus_and_scripts() {
        let (title, text) = html_to_text(PAGE);
        assert_eq!(title.as_deref(), Some("A & B"));
        assert!(text.starts_with("# Main title"), "{text}");
        assert!(
            text.contains("First paragraph with bold and a link."),
            "{text}"
        );
        assert!(text.contains("- one\n- two <3"), "{text}");
        assert!(text.contains("```\ncode\n  indented\n```"), "{text}");
        assert!(text.contains("[image: A cat]"));
        for gone in [
            "Menu",
            "Site header",
            "Copyright",
            "alert",
            "color:red",
            "hidden",
        ] {
            assert!(!text.contains(gone), "{gone} in {text}");
        }
        // A page without <main> keeps its body, menus still dropped.
        let (_, text) = html_to_text("<body><nav>Menu</nav><div>Body &#233;t&#xE9;</div></body>");
        assert_eq!(text, "Body été");
    }

    #[test]
    fn local_addresses_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.0.1",
            "::127.0.0.1",
            "64:ff9b::a00:1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn local_addresses_are_refused_unless_allowed() {
        let url = serve(Router::new().route("/", get(|| async { "hello" }))).await;
        for blocked in [
            url.clone(),
            url.replace("127.0.0.1", "localhost"),
            "http://[::1]:9/".into(),
            "http://169.254.169.254/latest/meta-data".into(),
            "http://10.0.0.1/".into(),
        ] {
            let error = fetch(&blocked, false, None).await.unwrap_err();
            assert!(error.contains("local address"), "{blocked}: {error}");
        }
        assert_eq!(fetch(&url, true, None).await.unwrap().text, "hello");
        let error = fetch("file:///etc/passwd", true, None).await.unwrap_err();
        assert!(error.contains("http"), "{error}");
    }

    #[tokio::test]
    async fn redirects_are_followed_and_checked() {
        let app = Router::new()
            .route(
                "/a",
                get(|| async { (StatusCode::FOUND, [("location", "/b")]) }),
            )
            .route(
                "/b",
                get(|| async { ([("content-type", "text/html")], PAGE) }),
            )
            .route(
                "/loop",
                get(|| async { (StatusCode::FOUND, [("location", "/loop")]) }),
            )
            .route(
                "/metadata",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [("location", "http://169.254.169.254/latest/meta-data/")],
                    )
                }),
            )
            .route(
                "/out",
                get(|| async { (StatusCode::FOUND, [("location", "http://127.0.0.1:1/x")]) }),
            );
        let url = serve(app).await;
        let page = fetch(&format!("{url}/a"), true, None).await.unwrap();
        assert!(page.url.ends_with("/b"));
        assert_eq!(page.title.as_deref(), Some("A & B"));
        assert!(page.for_model().contains("# Main title"));
        let error = fetch(&format!("{url}/loop"), true, None).await.unwrap_err();
        assert!(error.contains("redirects more than"), "{error}");
        // A page that is allowed cannot redirect to one that is not: every hop is checked.
        // Here the stub on 127.0.0.1 stands for a public site, and its redirect to the cloud
        // metadata address is refused before any connection is made to it.
        let only_stub = |ip: IpAddr| ip == IpAddr::from([127, 0, 0, 1]);
        let error = fetch_with(&format!("{url}/metadata"), &only_stub, None)
            .await
            .unwrap_err();
        assert!(error.contains("169.254.169.254"), "{error}");
        assert!(error.contains("local address"), "{error}");
        let error = fetch_with(&format!("{url}/out"), &only_stub, None).await;
        assert!(error.is_err(), "nothing listens on port 1");
        assert!(fetch_with(&format!("{url}/a"), &only_stub, None)
            .await
            .is_ok());
    }

    /// A one-page PDF with a text layer, with a correct cross-reference table.
    fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", n + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[tokio::test]
    async fn pdf_text_is_read() {
        let pdf = tiny_pdf("Hello from a PDF");
        let app = Router::new()
            .route(
                "/doc.pdf",
                get(move || async move { ([("content-type", "application/pdf")], pdf) }),
            )
            .route(
                "/bad.pdf",
                get(|| async {
                    (
                        [("content-type", "application/pdf")],
                        b"%PDF-1.4 broken".to_vec(),
                    )
                }),
            );
        let url = serve(app).await;
        let page = fetch(&format!("{url}/doc.pdf"), true, None).await.unwrap();
        assert!(page.text.contains("Hello from a PDF"), "{:?}", page.text);
        let error = fetch(&format!("{url}/bad.pdf"), true, None)
            .await
            .unwrap_err();
        assert!(error.contains("PDF"), "{error}");
    }

    #[tokio::test]
    async fn size_limits_and_kinds_of_documents() {
        let big = "word ".repeat(30_000);
        let app = Router::new()
            .route("/big", get(move || async move { big }))
            .route("/json", get(|| async { Json(json!({ "a": 1 })) }))
            .route(
                "/zip",
                get(|| async { ([("content-type", "application/zip")], vec![0u8, 1, 2]) }),
            )
            .route("/missing", get(|| async { StatusCode::NOT_FOUND }));
        let url = serve(app).await;
        let page = fetch(&format!("{url}/big"), true, Some(1000))
            .await
            .unwrap();
        assert_eq!(page.text.chars().count(), 1000);
        assert!(page.truncated);
        assert!(page.for_model().contains("cut off"));
        assert_eq!(
            fetch(&format!("{url}/json"), true, None)
                .await
                .unwrap()
                .text,
            r#"{"a":1}"#
        );
        let error = fetch(&format!("{url}/zip"), true, None).await.unwrap_err();
        assert!(error.contains("not a text document"), "{error}");
        let error = fetch(&format!("{url}/missing"), true, None)
            .await
            .unwrap_err();
        assert!(error.contains("404"), "{error}");
    }

    #[tokio::test]
    async fn brave_and_tavily_results() {
        let app = Router::new()
            .route(
                "/res/v1/web/search",
                get(|headers: HeaderMap, query: axum::extract::Query<Vec<(String, String)>>| async move {
                    if headers.get("x-subscription-token").and_then(|v| v.to_str().ok()) != Some("bk") {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    let q = query.0.iter().find(|(k, _)| k == "q").map(|(_, v)| v.clone()).unwrap_or_default();
                    Json(json!({ "web": { "results": [
                        { "title": format!("<strong>{q}</strong> home"), "url": "https://a.example", "description": "About <strong>it</strong>." }
                    ] } }))
                    .into_response()
                }),
            )
            .route(
                "/search",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer tk") {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    Json(json!({ "query": body["query"], "results": [
                        { "title": "T1", "url": "https://t.example/1", "content": "One.", "score": 0.9 },
                        { "title": "T2", "url": "https://t.example/2", "content": "Two." }
                    ] }))
                    .into_response()
                }),
            );
        let url = serve(app).await;
        let brave = search_brave(&url, "bk", "henia", 5).await.unwrap();
        assert_eq!(
            brave,
            vec![Hit {
                title: "henia home".into(),
                url: "https://a.example".into(),
                snippet: "About it.".into()
            }]
        );
        let error = search_brave(&url, "wrong", "henia", 5).await.unwrap_err();
        assert!(error.contains("rejected the API key"), "{error}");
        let tavily = search_tavily(&url, "tk", "henia", 5).await.unwrap();
        assert_eq!(tavily.len(), 2);
        let text = format_hits("Tavily", "henia", &tavily);
        assert!(
            text.contains("1. T1\n   https://t.example/1\n   One."),
            "{text}"
        );
        assert_eq!(
            format_hits("Brave", "x", &[]),
            "No results for \"x\" (Brave)."
        );
        let venice = venice_hits(
            &json!({ "results": [{ "title": "V", "url": "https://v", "content": "c", "date": "" }] }),
        );
        assert_eq!(venice[0].snippet, "c");
    }
}
