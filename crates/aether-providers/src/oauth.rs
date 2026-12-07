//! Desktop OAuth2 PKCE (RFC 8252) with ephemeral loopback HTTP callback server
//! on `127.0.0.1:0/callback` (architecture §7.3).

use std::future::Future;
use std::pin::Pin;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{Duration as ChronoDuration, Utc};
use rand::{rngs::OsRng, RngCore};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{ProviderConfig, ProviderError};

/// Supported OAuth desktop provider flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthProviderKind {
    /// Google Drive (`drive.file` scope).
    GoogleDrive,
    /// Dropbox (`files.content.write files.content.read account_info.read`).
    Dropbox,
}

fn non_empty_trimmed(val: Option<&str>) -> Option<String> {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn env_or_compiled(runtime_key: &str, compiled: Option<&'static str>) -> Option<String> {
    if let Ok(v) = std::env::var(runtime_key) {
        if let Some(clean) = non_empty_trimmed(Some(&v)) {
            return Some(clean);
        }
    }
    non_empty_trimmed(compiled)
}

/// Resolve built-in OAuth app credentials (`client_id`, optional `client_secret`) from
/// runtime environment variables or compile-time release defaults (`option_env!`).
pub fn builtin_oauth_credentials(provider: OAuthProviderKind) -> Option<(String, Option<String>)> {
    match provider {
        OAuthProviderKind::GoogleDrive => {
            let client_id = env_or_compiled(
                "AETHER_GOOGLE_CLIENT_ID",
                option_env!("AETHER_GOOGLE_CLIENT_ID"),
            )?;
            let client_secret = env_or_compiled(
                "AETHER_GOOGLE_CLIENT_SECRET",
                option_env!("AETHER_GOOGLE_CLIENT_SECRET"),
            );
            Some((client_id, client_secret))
        }
        OAuthProviderKind::Dropbox => {
            let client_id = env_or_compiled(
                "AETHER_DROPBOX_CLIENT_ID",
                option_env!("AETHER_DROPBOX_CLIENT_ID"),
            )?;
            let client_secret = env_or_compiled(
                "AETHER_DROPBOX_CLIENT_SECRET",
                option_env!("AETHER_DROPBOX_CLIENT_SECRET"),
            );
            Some((client_id, client_secret))
        }
    }
}

/// Returns `true` when built-in or runtime-env OAuth app credentials exist for `provider`.
pub fn has_builtin_oauth_credentials(provider: OAuthProviderKind) -> bool {
    builtin_oauth_credentials(provider).is_some()
}

/// Resolve effective OAuth `(client_id, client_secret)` using an explicit user override first,
/// otherwise built-in/runtime defaults.
pub fn resolve_oauth_client_credentials(
    provider: OAuthProviderKind,
    override_client_id: Option<&str>,
    override_client_secret: Option<&str>,
) -> Result<(String, Option<String>), ProviderError> {
    if let Some(cid) = non_empty_trimmed(override_client_id) {
        return Ok((cid, non_empty_trimmed(override_client_secret)));
    }
    if let Some(builtin) = builtin_oauth_credentials(provider) {
        return Ok(builtin);
    }
    let (label, env_hint) = match provider {
        OAuthProviderKind::GoogleDrive => ("Google Drive", "AETHER_GOOGLE_CLIENT_ID"),
        OAuthProviderKind::Dropbox => ("Dropbox", "AETHER_DROPBOX_CLIENT_ID"),
    };
    Err(ProviderError::InvalidConfig(format!(
        "No built-in {label} OAuth app is configured in this build. Enter a custom Client ID or set {env_hint}."
    )))
}

/// Generated PKCE S256 verifier, challenge, and CSRF state.
#[derive(Debug, Clone)]
pub struct PkceChallenge {
    /// Random high-entropy verifier kept locally until token exchange.
    pub code_verifier: String,
    /// `BASE64URL(SHA256(code_verifier))`.
    pub code_challenge: String,
    /// Random CSRF state parameter.
    pub state: String,
}

impl PkceChallenge {
    /// Generate a fresh PKCE S256 pair and random CSRF state.
    pub fn generate() -> Self {
        let mut verifier_bytes = [0u8; 32];
        let mut state_bytes = [0u8; 16];
        OsRng.fill_bytes(&mut verifier_bytes);
        OsRng.fill_bytes(&mut state_bytes);
        let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let digest = Sha256::digest(code_verifier.as_bytes());
        let code_challenge = URL_SAFE_NO_PAD.encode(digest);
        let state = URL_SAFE_NO_PAD.encode(state_bytes);
        Self {
            code_verifier,
            code_challenge,
            state,
        }
    }
}

/// Handle returned by [`start_pkce_loopback`].
pub struct OAuthFlowHandle {
    /// URL the desktop shell should open in the user's system browser.
    pub authorize_url: String,
    /// Bound loopback redirect URI (`http://127.0.0.1:<port>/callback`).
    pub redirect_uri: String,
    /// PKCE secrets for the subsequent `/token` exchange.
    pub pkce: PkceChallenge,
    /// Future resolving to the authorization `code` once the browser hits the callback.
    pub wait_for_code: Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send>>,
}

/// Bind an ephemeral `127.0.0.1:0` loopback listener and build the PKCE authorization URL.
pub async fn start_pkce_loopback(
    provider: OAuthProviderKind,
    client_id: &str,
) -> Result<OAuthFlowHandle, ProviderError> {
    if client_id.is_empty() {
        return Err(ProviderError::InvalidConfig(
            "OAuth client_id must not be empty".into(),
        ));
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let pkce = PkceChallenge::generate();

    let authorize_url = match provider {
        OAuthProviderKind::GoogleDrive => format!(
            "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={}&code_challenge_method=S256&state={}",
            urlencoding::encode(client_id),
            urlencoding::encode(&redirect_uri),
            urlencoding::encode("https://www.googleapis.com/auth/drive.file"),
            urlencoding::encode(&pkce.code_challenge),
            urlencoding::encode(&pkce.state),
        ),
        OAuthProviderKind::Dropbox => format!(
            "https://www.dropbox.com/oauth2/authorize?client_id={}&redirect_uri={}&response_type=code&token_access_type=offline&code_challenge={}&code_challenge_method=S256&state={}",
            urlencoding::encode(client_id),
            urlencoding::encode(&redirect_uri),
            urlencoding::encode(&pkce.code_challenge),
            urlencoding::encode(&pkce.state),
        ),
    };

    let expected_state = pkce.state.clone();
    let wait_for_code = Box::pin(async move {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
        loop {
            let accept_res = tokio::time::timeout_at(deadline, listener.accept())
                .await
                .map_err(|_| ProviderError::Auth("OAuth callback timed out after 5 minutes".into()))?;
            let (mut socket, _) = accept_res?;
            let mut buf = vec![0u8; 8192];
            let n = match tokio::time::timeout(
                std::time::Duration::from_secs(5),
                socket.read(&mut buf),
            )
            .await
            {
                Ok(Ok(n)) if n > 0 => n,
                _ => continue,
            };
            let req_text = String::from_utf8_lossy(&buf[..n]);
            let mut lines = req_text.lines();
            let request_line = lines.next().unwrap_or_default();
            let mut req_parts = request_line.split_whitespace();
            let method = req_parts.next().unwrap_or_default();
            let target = req_parts.next().unwrap_or_default();
            let path_only = target.split('?').next().unwrap_or(target);

            // Validate Host header against loopback to prevent DNS rebinding.
            let host_valid = lines
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("host") {
                        Some(v.trim().to_ascii_lowercase())
                    } else {
                        None
                    }
                })
                .is_none_or(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));

            if !host_valid {
                let _ = socket
                    .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = socket.shutdown().await;
                continue;
            }

            if method != "GET" || path_only != "/callback" {
                let _ = socket
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = socket.shutdown().await;
                continue;
            }

            let query = target.split_once('?').map(|(_, q)| q).unwrap_or_default();

            let mut code = None;
            let mut state = None;
            let mut error = None;
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    let decoded = urlencoding::decode(v).map(|c| c.into_owned()).unwrap_or_default();
                    match k {
                        "code" => code = Some(decoded),
                        "state" => state = Some(decoded),
                        "error" => error = Some(decoded),
                        _ => {}
                    }
                }
            }

            let valid = state.as_deref() == Some(expected_state.as_str()) && code.is_some();
            let html = if valid {
                "<html><body><h2>Aether-OS authorization complete.</h2><p>You may close this tab.</p></body></html>"
            } else {
                "<html><body><h2>Aether-OS authorization failed.</h2></body></html>"
            };
            let http_resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            );
            let _ = socket.write_all(http_resp.as_bytes()).await;
            let _ = socket.shutdown().await;

            if let Some(err_msg) = error {
                return Err(ProviderError::Auth(format!("OAuth error: {err_msg}")));
            }
            if state.as_deref() != Some(expected_state.as_str()) {
                return Err(ProviderError::Auth("OAuth state mismatch".into()));
            }
            return code.ok_or_else(|| ProviderError::Auth("OAuth callback missing code".into()));
        }
    });

    Ok(OAuthFlowHandle {
        authorize_url,
        redirect_uri,
        pkce,
        wait_for_code,
    })
}

#[derive(Deserialize)]
struct OAuthCodeExchangeResp {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

/// Exchange an authorization `code` + PKCE `code_verifier` for OAuth tokens and
/// construct a [`ProviderConfig`] ready for encrypted persistence.
pub async fn exchange_oauth_code(
    provider: OAuthProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<ProviderConfig, ProviderError> {
    let token_url = match provider {
        OAuthProviderKind::GoogleDrive => "https://oauth2.googleapis.com/token",
        OAuthProviderKind::Dropbox => "https://api.dropboxapi.com/oauth2/token",
    };

    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", client_id),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
    ];
    if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }

    let resp = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| ProviderError::Network(e.to_string()))?
        .post(token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;

    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(ProviderError::Auth(format!(
            "OAuth token exchange failed: {body}"
        )));
    }

    let parsed: OAuthCodeExchangeResp = resp
        .json()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    let expiry = parsed
        .expires_in
        .map(|secs| (Utc::now() + ChronoDuration::seconds(secs)).to_rfc3339());
    let refresh_token = parsed.refresh_token.unwrap_or_default();

    Ok(match provider {
        OAuthProviderKind::GoogleDrive => ProviderConfig::GoogleDrive {
            client_id: client_id.to_owned(),
            client_secret: client_secret.map(ToOwned::to_owned),
            access_token: parsed.access_token,
            refresh_token,
            expiry,
        },
        OAuthProviderKind::Dropbox => ProviderConfig::Dropbox {
            client_id: client_id.to_owned(),
            client_secret: client_secret.map(ToOwned::to_owned),
            access_token: parsed.access_token,
            refresh_token,
            expiry,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_override_takes_precedence_and_trims() {
        let (cid, sec) = resolve_oauth_client_credentials(
            OAuthProviderKind::Dropbox,
            Some("  my-dropbox-app  "),
            Some("   "),
        )
        .unwrap();
        assert_eq!(cid, "my-dropbox-app");
        assert!(sec.is_none());

        let (cid2, sec2) = resolve_oauth_client_credentials(
            OAuthProviderKind::GoogleDrive,
            Some("my-google-app"),
            Some("  secret-val "),
        )
        .unwrap();
        assert_eq!(cid2, "my-google-app");
        assert_eq!(sec2.as_deref(), Some("secret-val"));
    }

    #[test]
    fn empty_override_without_builtin_reports_helpful_error() {
        // When neither env/compile-time creds nor overrides exist, return InvalidConfig.
        if !has_builtin_oauth_credentials(OAuthProviderKind::Dropbox) {
            let err = resolve_oauth_client_credentials(OAuthProviderKind::Dropbox, Some("  "), None)
                .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("AETHER_DROPBOX_CLIENT_ID"), "got: {msg}");
        }
    }
}
