//! Signing in to MCP servers with OAuth: finding the authorization server, registering
//! Henia as a client, PKCE, the user's sign-in in the system browser with the answer
//! coming back to a local address, and renewing the access token.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Query;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use crate::{lock, new_id};

/// A sign-in, kept in the secret store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_endpoint: String,
    pub client_id: String,
    pub resource: String,
}

const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// `application/x-www-form-urlencoded` text of the pairs.
fn form(pairs: &[(&str, &str)]) -> String {
    reqwest::Url::parse_with_params("http://form/", pairs)
        .ok()
        .and_then(|url| url.query().map(str::to_string))
        .unwrap_or_default()
}

async fn get_json(client: &reqwest::Client, url: &str) -> Option<Value> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

async fn post_form(
    client: &reqwest::Client,
    url: &str,
    pairs: &[(&str, &str)],
) -> Result<Value, String> {
    let response = client
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form(pairs))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("Cannot reach the sign-in server: {}", e.without_url()))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() || body["access_token"].as_str().is_none() {
        let reason = body["error_description"]
            .as_str()
            .or(body["error"].as_str())
            .unwrap_or("no token");
        return Err(format!("The sign-in server refused: {reason}"));
    }
    Ok(body)
}

/// Sign-in addresses must be https, or http on this machine.
fn checked(url: &str) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("Bad sign-in address: {e}"))?;
    let local = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match parsed.scheme() {
        "https" => Ok(url.to_string()),
        "http" if local => Ok(url.to_string()),
        _ => Err(format!("Henia signs in only over https, not at {url}.")),
    }
}

struct Endpoints {
    /// Who answers the sign-in, as its metadata names itself. `None` without metadata.
    issuer: Option<String>,
    /// The metadata promises that every answer names the issuer (RFC 9207).
    names_issuer: bool,
    authorize: String,
    token: String,
    register: Option<String>,
    scopes: Option<String>,
}

/// Where to sign in, from the server's protected resource metadata and its authorization
/// server's metadata, with the usual paths as a last resort.
async fn discover(
    client: &reqwest::Client,
    server_url: &str,
    resource_metadata: Option<String>,
) -> Result<Endpoints, String> {
    let url = reqwest::Url::parse(server_url).map_err(|e| format!("Bad server address: {e}"))?;
    let origin = url.origin().ascii_serialization();
    let candidates = [
        resource_metadata,
        Some(format!(
            "{origin}/.well-known/oauth-protected-resource{}",
            url.path().trim_end_matches('/')
        )),
        Some(format!("{origin}/.well-known/oauth-protected-resource")),
    ];
    let mut issuer = origin.clone();
    let mut named = false;
    let mut scopes = None;
    for candidate in candidates.into_iter().flatten() {
        if let Some(meta) = get_json(client, &candidate).await {
            if let Some(server) = meta["authorization_servers"][0].as_str() {
                issuer = server.trim_end_matches('/').to_string();
                named = true;
            }
            scopes = meta["scopes_supported"].as_array().map(|s| {
                s.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            break;
        }
    }
    let issuer_url =
        reqwest::Url::parse(&issuer).map_err(|e| format!("Bad sign-in server: {e}"))?;
    let issuer_origin = issuer_url.origin().ascii_serialization();
    let path = issuer_url.path().trim_end_matches('/');
    let meta_urls = [
        format!("{issuer_origin}/.well-known/oauth-authorization-server{path}"),
        format!("{issuer_origin}/.well-known/openid-configuration{path}"),
        format!("{issuer}/.well-known/openid-configuration"),
    ];
    let mut foreign = None;
    for meta_url in meta_urls {
        if let Some(meta) = get_json(client, &meta_url).await {
            // Metadata of someone else is not used (RFC 8414, section 3.3). Older servers name
            // no authorization server, and the one behind their own address may be another.
            let own = meta["issuer"].as_str();
            if let Some(own) = own.filter(|own| named && own.trim_end_matches('/') != issuer) {
                foreign = Some(own.to_string());
                continue;
            }
            if let (Some(authorize), Some(token)) = (
                meta["authorization_endpoint"].as_str(),
                meta["token_endpoint"].as_str(),
            ) {
                return Ok(Endpoints {
                    issuer: own.map(str::to_string),
                    names_issuer: meta["authorization_response_iss_parameter_supported"] == true,
                    authorize: checked(authorize)?,
                    token: checked(token)?,
                    register: meta["registration_endpoint"]
                        .as_str()
                        .map(checked)
                        .transpose()?,
                    scopes,
                });
            }
        }
    }
    if let Some(foreign) = foreign {
        return Err(format!(
            "The sign-in server {issuer} calls itself {foreign}, so Henia does not sign in there."
        ));
    }
    Ok(Endpoints {
        issuer: None,
        names_issuer: false,
        authorize: checked(&format!("{issuer}/authorize"))?,
        token: checked(&format!("{issuer}/token"))?,
        register: Some(checked(&format!("{issuer}/register"))?),
        scopes,
    })
}

/// Whether the answer of a sign-in comes from the server that was asked (RFC 9207). Else a
/// server could pass on the answer of another one and get its code.
fn from_issuer(endpoints: &Endpoints, answered: Option<&String>) -> bool {
    match (answered, &endpoints.issuer) {
        // Compared as they are, without tidying up either address.
        (Some(answered), Some(issuer)) => answered == issuer,
        (Some(_), None) => true,
        (None, _) => !endpoints.names_issuer,
    }
}

/// A started sign-in: the address to open, and the tokens once the user is done.
pub struct SignIn {
    pub url: String,
    pub done: oneshot::Receiver<Result<Tokens, String>>,
}

pub async fn start(server_url: &str, resource_metadata: Option<String>) -> Result<SignIn, String> {
    let client = reqwest::Client::new();
    let endpoints = discover(&client, server_url, resource_metadata).await?;

    // The browser comes back to a local address with the code.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Cannot listen for the sign-in answer: {e}"))?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr().map_err(|e| e.to_string())?.port()
    );
    let register = endpoints
        .register
        .clone()
        .ok_or("This server has no client registration. Henia cannot sign in to it.")?;
    let registered = client
        .post(&register)
        .json(&json!({
            "client_name": "Henia",
            // The browser comes back to this computer, which a web client may not ask for.
            "application_type": "native",
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none"
        }))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| {
            format!(
                "Cannot register with the sign-in server: {}",
                e.without_url()
            )
        })?;
    let registered: Value = registered.json().await.unwrap_or(Value::Null);
    let client_id = registered["client_id"]
        .as_str()
        .ok_or("The sign-in server did not register Henia.")?
        .to_string();

    let verifier = new_id() + &new_id();
    let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
    let state = new_id();
    let mut url = reqwest::Url::parse(&endpoints.authorize)
        .map_err(|e| format!("Bad sign-in address: {e}"))?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", server_url);
        if let Some(scopes) = endpoints.scopes.as_deref().filter(|s| !s.is_empty()) {
            query.append_pair("scope", scopes);
        }
    }

    let (code_tx, code_rx) = oneshot::channel::<HashMap<String, String>>();
    let code_tx = Arc::new(Mutex::new(Some(code_tx)));
    let router = Router::new().route(
        "/callback",
        get(move |Query(query): Query<HashMap<String, String>>| {
            let code_tx = code_tx.clone();
            async move {
                if let Some(tx) = lock(&code_tx).take() {
                    let _ = tx.send(query);
                }
                Html("<p>Henia: signed in. You can close this tab.</p>")
            }
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let (done_tx, done) = oneshot::channel();
    let resource = server_url.to_string();
    tokio::spawn(async move {
        let result = async {
            let query = tokio::time::timeout(SIGN_IN_TIMEOUT, code_rx)
                .await
                .map_err(|_| "The sign-in was not finished in ten minutes.".to_string())?
                .map_err(|_| "The sign-in was abandoned.".to_string())?;
            if query.get("state") != Some(&state) {
                return Err("The sign-in answer did not match the request.".into());
            }
            if !from_issuer(&endpoints, query.get("iss")) {
                return Err("The sign-in answer came from another server.".into());
            }
            let code = query.get("code").ok_or_else(|| {
                format!(
                    "The sign-in failed: {}",
                    query.get("error").cloned().unwrap_or_default()
                )
            })?;
            let body = post_form(
                &client,
                &endpoints.token,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", &redirect),
                    ("client_id", &client_id),
                    ("code_verifier", &verifier),
                    ("resource", &resource),
                ],
            )
            .await?;
            Ok(Tokens {
                access_token: body["access_token"].as_str().unwrap_or_default().into(),
                refresh_token: body["refresh_token"].as_str().map(str::to_string),
                token_endpoint: endpoints.token.clone(),
                client_id: client_id.clone(),
                resource: resource.clone(),
            })
        }
        .await;
        server.abort();
        let _ = done_tx.send(result);
    });
    Ok(SignIn {
        url: url.to_string(),
        done,
    })
}

/// A new access token from the refresh token.
pub async fn refresh(tokens: &Tokens) -> Result<Tokens, String> {
    let refresh_token = tokens.refresh_token.as_deref().ok_or("No refresh token.")?;
    let body = post_form(
        &reqwest::Client::new(),
        &tokens.token_endpoint,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &tokens.client_id),
            ("resource", &tokens.resource),
        ],
    )
    .await?;
    Ok(Tokens {
        access_token: body["access_token"].as_str().unwrap_or_default().into(),
        refresh_token: body["refresh_token"]
            .as_str()
            .map(str::to_string)
            .or(tokens.refresh_token.clone()),
        ..tokens.clone()
    })
}

/// Opens the address in the user's browser. `HENIA_NO_BROWSER` turns this off (tests).
pub fn open_browser(url: &str) {
    if std::env::var_os("HENIA_NO_BROWSER").is_some() {
        return;
    }
    // Only web addresses go to the system's opener, never files or other schemes.
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    crate::process::hide_window_std(&mut command);
    // The user's browser must stay open when Henia closes.
    let _ = crate::process::spawn_detached(&mut command, 0x0800_0000);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_base64url_of_sha256() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            base64url(&Sha256::digest(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
    }

    #[test]
    fn only_web_sign_in_addresses() {
        assert!(checked("https://auth.example.com/authorize").is_ok());
        assert!(checked("http://127.0.0.1:5000/token").is_ok());
        assert!(checked("http://auth.example.com/token").is_err());
        assert!(checked("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(checked("javascript:alert(1)").is_err());
    }

    #[test]
    fn answers_of_another_issuer_are_refused() {
        let endpoints = |issuer: Option<&str>, names_issuer| Endpoints {
            issuer: issuer.map(str::to_string),
            names_issuer,
            authorize: String::new(),
            token: String::new(),
            register: None,
            scopes: None,
        };
        let honest = "https://auth.example.com".to_string();
        let slash = "https://auth.example.com/".to_string();
        for (promised, answered, taken) in [
            (true, Some(&honest), true),
            (true, None, false),
            (false, Some(&honest), true),
            (false, Some(&slash), false),
            (false, None, true),
        ] {
            assert_eq!(
                from_issuer(&endpoints(Some(&honest), promised), answered),
                taken
            );
        }
    }

    #[test]
    fn form_encoding() {
        assert_eq!(form(&[("a", "b c"), ("d", "e&f")]), "a=b+c&d=e%26f");
    }
}
