//! The icon of a remote MCP server added by hand: the favicon of that server's own
//! domain, fetched once and kept in Henia's data folder. Only that domain is asked (its
//! pages, icons and redirects), never a favicon service. Local and private addresses are
//! never asked: names that look local are refused, and every name the client looks up,
//! redirects included, must resolve to public addresses only, so DNS cannot point it inward.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;

const DIR: &str = "mcp-icons";
const MAX_ICON: usize = 200 * 1024;
const MAX_PAGE: usize = 512 * 1024;

/// A `data:` address of the server's icon, or `None` when it has none or may not be asked.
/// The answer, an empty one too, is kept, so a domain is asked only once.
pub async fn icon(data_dir: &Path, server_url: &str) -> Option<String> {
    let host = public_host(server_url)?;
    let dir = data_dir.join(DIR);
    let file = dir.join(format!("{host}.txt"));
    if let Ok(kept) = std::fs::read_to_string(&file) {
        return (!kept.is_empty()).then_some(kept);
    }
    let found = fetch(&host).await;
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, found.as_deref().unwrap_or(""));
    found
}

/// The host of an `https` or `http` address with a public name; `None` for an IP
/// address, `localhost` or a name without a dot.
pub fn public_host(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<IpAddr>().is_ok()
        || !host.contains('.')
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s))
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return None;
    }
    Some(host)
}

/// The registered domain: `example.com` for `mcp.example.com`, `example.co.uk` for
/// `mcp.example.co.uk` (a two-letter country code after `co`, `com`, `org` and the like).
fn domain(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let second = [
        "co", "com", "net", "org", "gov", "edu", "ac", "or", "ne", "go",
    ];
    let keep = if n >= 3 && labels[n - 1].len() == 2 && second.contains(&labels[n - 2]) {
        3
    } else {
        2
    };
    labels[n.saturating_sub(keep)..].join(".")
}

/// The host and its registered domain: both are the server's own.
fn own_hosts(host: &str) -> Vec<String> {
    let mut hosts = vec![host.to_string()];
    let domain = domain(host);
    if domain != host {
        hosts.push(domain);
    }
    hosts
}

/// The host is the domain or a name under it.
fn within(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// An address on the internet, not on this computer or a private network.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public_v4(v4),
            None => {
                let s = v6.segments();
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (s[0] & 0xfe00) == 0xfc00
                    || (s[0] & 0xffc0) == 0xfe80
                    || (s[0] == 0x2001 && s[1] == 0x0db8)
                    || (s[0] == 0x64 && s[1] == 0xff9b))
            }
        },
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

/// Looks names up as usual and keeps only public addresses, so the connection can only go
/// to an address that was checked, for the first request and every redirect alike.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| is_public(a.ip()))
                .collect();
            if found.is_empty() {
                return Err(format!("{host} has no public address").into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// A client that stays on the server's own domain, over https, on public addresses.
fn client(domain: String) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .dns_resolver(Arc::new(PublicOnly))
        .redirect(reqwest::redirect::Policy::custom(move |a| {
            let ok = a.url().scheme() == "https"
                && a.url().host_str().is_some_and(|h| within(h, &domain))
                && a.previous().len() < 5;
            if ok {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .user_agent("Henia")
        .build()
        .ok()
}

async fn fetch(host: &str) -> Option<String> {
    let own = domain(host);
    let client = client(own.clone())?;
    for h in own_hosts(host) {
        let page = Url::parse(&format!("https://{h}/")).ok()?;
        if let Some(html) = get(&client, page.as_str(), MAX_PAGE).await {
            let html = String::from_utf8_lossy(&html.1);
            for href in icon_links(&html) {
                let Ok(link) = page.join(&href) else { continue };
                let same =
                    link.scheme() == "https" && link.host_str().is_some_and(|x| within(x, &own));
                if !same {
                    continue;
                }
                if let Some(icon) = image(&client, link.as_str()).await {
                    return Some(icon);
                }
            }
        }
        if let Some(icon) = image(&client, &format!("https://{h}/favicon.ico")).await {
            return Some(icon);
        }
    }
    None
}

async fn get(client: &reqwest::Client, url: &str, max: usize) -> Option<(String, Vec<u8>)> {
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let kind = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        body.extend_from_slice(&chunk);
        if body.len() > max {
            return None;
        }
    }
    Some((kind, body))
}

async fn image(client: &reqwest::Client, url: &str) -> Option<String> {
    let (kind, body) = get(client, url, MAX_ICON).await?;
    let mime = sniff(&body, &kind)?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&body)
    ))
}

/// The image type by its first bytes; a page served as an icon is not one.
pub fn sniff(body: &[u8], kind: &str) -> Option<&'static str> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if body.starts_with(&[0, 0, 1, 0]) {
        Some("image/x-icon")
    } else if body.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if body.starts_with(b"GIF8") {
        Some("image/gif")
    } else if body.len() > 12 && &body[..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        let text = String::from_utf8_lossy(&body[..body.len().min(512)]).to_ascii_lowercase();
        (kind.contains("svg")
            || text.trim_start().starts_with("<svg")
            || (text.contains("<svg") && !text.contains("<html")))
        .then_some("image/svg+xml")
    }
}

/// `href`s of `<link rel="...icon...">`, the larger and sharper kinds first.
pub fn icon_links(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(u32, String)> = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<link") {
        let start = at + i;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        let tag = &html[start..end];
        at = end;
        let rel = attr(tag, "rel").unwrap_or_default().to_ascii_lowercase();
        let Some(href) = attr(tag, "href") else {
            continue;
        };
        if !rel
            .split_whitespace()
            .any(|r| r == "icon" || r == "apple-touch-icon")
            || href.is_empty()
            || href.starts_with("data:")
        {
            continue;
        }
        let size = attr(tag, "sizes")
            .and_then(|s| {
                s.split(['x', 'X'])
                    .next()
                    .and_then(|n| n.trim().parse::<u32>().ok())
            })
            .unwrap_or(0);
        let svg = href.to_ascii_lowercase().ends_with(".svg")
            || attr(tag, "type").is_some_and(|t| t.contains("svg"));
        let rank = if svg {
            1000
        } else if rel.contains("apple-touch-icon") {
            500 + size.min(400)
        } else {
            size.min(400)
        };
        found.push((rank, href));
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, h)| h).collect()
}

/// The value of one attribute of a tag, in double, single or no quotes.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before = lower[..at].chars().last();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let value = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
            _ => rest
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or(""),
        };
        return Some(html_unescape(value.trim()));
    }
    None
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_public_names() {
        assert_eq!(
            public_host("https://mcp.Notion.com/mcp").as_deref(),
            Some("mcp.notion.com")
        );
        for url in [
            "http://localhost:3000/mcp",
            "http://127.0.0.1:8080/mcp",
            "http://[::1]:9000/mcp",
            "http://10.0.0.5/mcp",
            "https://intranet/mcp",
            "https://box.local/mcp",
            "https://app.localhost/mcp",
            "file:///c:/x",
        ] {
            assert_eq!(public_host(url), None, "{url}");
        }
    }

    #[test]
    fn tries_the_host_then_its_domain_never_a_public_suffix() {
        assert_eq!(
            own_hosts("mcp.notion.com"),
            ["mcp.notion.com", "notion.com"]
        );
        assert_eq!(own_hosts("example.com"), ["example.com"]);
        assert_eq!(
            own_hosts("mcp.example.co.uk"),
            ["mcp.example.co.uk", "example.co.uk"]
        );
        assert_eq!(own_hosts("example.co.uk"), ["example.co.uk"]);
        assert_eq!(domain("mcp.static.example.com"), "example.com");
        assert!(within("static.example.co.uk", "example.co.uk"));
        assert!(!within("other.co.uk", "example.co.uk"));
        assert!(!within("notexample.com", "example.com"));
    }

    #[test]
    fn connects_only_to_public_addresses() {
        for ip in ["93.184.216.34", "2606:4700::1111", "1.1.1.1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn finds_icon_links_sharpest_first() {
        let html = r#"<head><link rel="stylesheet" href="/a.css"><LINK REL="icon" href="/favicon-16.png" sizes="16x16">
            <link rel='apple-touch-icon' href='/touch.png' sizes='180x180'/><link href="/logo.svg" rel="icon" type="image/svg+xml">
            <link rel="shortcut icon" href="/favicon.ico?v=1&amp;x=2"></head>"#;
        assert_eq!(
            icon_links(html),
            [
                "/logo.svg",
                "/touch.png",
                "/favicon-16.png",
                "/favicon.ico?v=1&x=2"
            ]
        );
    }

    #[test]
    fn tells_images_from_pages() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n....", ""), Some("image/png"));
        assert_eq!(sniff(&[0, 0, 1, 0, 1], "text/html"), Some("image/x-icon"));
        assert_eq!(
            sniff(b"<?xml version=\"1.0\"?><svg xmlns=\"\"/>", "image/svg+xml"),
            Some("image/svg+xml")
        );
        assert_eq!(
            sniff(b"<!doctype html><html><body>404</body></html>", "text/html"),
            None
        );
    }

    #[tokio::test]
    async fn keeps_the_answer_and_never_asks_a_local_server() {
        let dir = std::env::temp_dir().join(format!("henia-icon-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(DIR)).unwrap();
        assert_eq!(icon(&dir, "http://localhost:3000/mcp").await, None);
        assert!(!dir.join(DIR).join("localhost.txt").exists());
        std::fs::write(
            dir.join(DIR).join("mcp.example.com.txt"),
            "data:image/png;base64,AA==",
        )
        .unwrap();
        assert_eq!(
            icon(&dir, "https://mcp.example.com/mcp").await.as_deref(),
            Some("data:image/png;base64,AA==")
        );
        std::fs::write(dir.join(DIR).join("none.example.com.txt"), "").unwrap();
        assert_eq!(icon(&dir, "https://none.example.com/mcp").await, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Asks a real site: `cargo test -p henia-core mcp_icon -- --ignored`.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn fetches_a_real_favicon() {
        let found = fetch("mcp.notion.com").await.expect("an icon");
        assert!(found.starts_with("data:image/"), "{}", &found[..40]);
    }
}
