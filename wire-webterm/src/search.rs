//! Resolve broker server names to web-gateway hosts (port 443).
//!
//! Directory lookups require a caller-supplied [`DirectoryConfig`] (or the
//! `WIRE_DIRECTORY_URL`, `WIRE_DIRECTORY_CODE`, and `WIRE_DIRECTORY_UA`
//! environment variables). No third-party directory URLs are hard-coded in
//! this crate.

use md5::{Digest, Md5};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

const DIRECTORY_SIGNING_KEY: [u8; 32] = [
    61, 123, 21, 22, 214, 234, 187, 52, 217, 214, 99, 227, 98, 62, 27, 215, 251, 220, 174, 244, 87,
    59, 223, 53, 127, 168, 207, 11, 190, 173, 146, 127,
];
const WEB_PORT: u16 = 443;

/// Configuration for querying a broker server directory service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryConfig {
    /// Directory endpoint URL.
    pub url: String,
    /// Protocol code parameter sent in the query form body.
    pub product_code: String,
    /// `User-Agent` header sent to the directory service.
    pub user_agent: String,
}

impl DirectoryConfig {
    /// Create a directory configuration with an explicit endpoint, code, and user-agent.
    pub fn new(
        url: impl Into<String>,
        product_code: impl Into<String>,
        user_agent: impl Into<String>,
    ) -> Self {
        Self {
            url: url.into(),
            product_code: product_code.into(),
            user_agent: user_agent.into(),
        }
    }

    /// Load directory configuration from `WIRE_DIRECTORY_URL`,
    /// `WIRE_DIRECTORY_CODE`, and `WIRE_DIRECTORY_UA`.
    ///
    /// Empty or whitespace-only values count as unset. `WIRE_DIRECTORY_UA`
    /// is optional and defaults to `broker-wire/0.1`.
    ///
    /// # Errors
    ///
    /// Returns a message if `WIRE_DIRECTORY_URL` or `WIRE_DIRECTORY_CODE` is
    /// unset or empty.
    pub fn from_env() -> Result<Self, String> {
        let url = std::env::var("WIRE_DIRECTORY_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| {
                "directory lookup requires DirectoryConfig or WIRE_DIRECTORY_URL".to_string()
            })?;
        let product_code = std::env::var("WIRE_DIRECTORY_CODE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| {
                "WIRE_DIRECTORY_CODE is required when WIRE_DIRECTORY_URL is set".to_string()
            })?;
        let user_agent = std::env::var("WIRE_DIRECTORY_UA")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "broker-wire/0.1".to_string());
        Ok(Self {
            url,
            product_code,
            user_agent,
        })
    }
}

/// One server entry returned by the directory service.
#[derive(Debug, Clone)]
pub struct ServerHit {
    /// Server name as the directory lists it.
    pub name: String,
    /// Published `host:port` endpoints (a bare host is also accepted), in the
    /// order the directory gave them.
    pub access: Vec<String>,
}

/// Chooses the web-gateway endpoint from a server's published access points.
///
/// Entries are `host:port` or a bare host. An entry on port 443 wins;
/// otherwise the first valid entry's host is used. The returned endpoint
/// always has the form `host:443`.
///
/// # Errors
///
/// Returns a message if `access` has no usable entry.
pub fn pick_web_terminal(access: &[String]) -> Result<String, String> {
    let mut parsed = Vec::new();
    for item in access {
        if let Some((host, port_s)) = item.rsplit_once(':') {
            if let Ok(port) = port_s.parse::<u16>()
                && !host.is_empty()
            {
                parsed.push((host.to_string(), port));
            }
        } else if !item.is_empty() {
            parsed.push((item.clone(), WEB_PORT));
        }
    }
    if let Some((host, _)) = parsed.iter().find(|(_, p)| *p == WEB_PORT) {
        return Ok(format!("{host}:{WEB_PORT}"));
    }
    if let Some((host, _)) = parsed.first() {
        return Ok(format!("{host}:{WEB_PORT}"));
    }
    Err("no access endpoints".into())
}

fn signature(body: &str) -> String {
    let mut h = Md5::new();
    h.update(body.as_bytes());
    let body_hash = h.finalize();
    let mut h2 = Md5::new();
    h2.update(body_hash);
    h2.update(DIRECTORY_SIGNING_KEY);
    format!("{:x}", h2.finalize())
}

fn cookie() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let val = (timestamp.saturating_sub(1_420_070_400)) | 0x4200_0000_0000_0000;
    format!(
        "_fz_uniq={val};uniq={val};age={};tid=0",
        timestamp.saturating_sub(86400)
    )
}

/// Query a broker server directory using an explicit [`DirectoryConfig`].
///
/// Sends one signed form `POST` (12 second timeout) for `company` and returns
/// the entries of the reply's `result` array as raw JSON values. Any network,
/// HTTP-body or parse failure yields an empty vector rather than an error.
pub async fn search_directory(company: &str, config: &DirectoryConfig) -> Vec<Value> {
    let body = format!("company={company}&code={}", config.product_code);
    let full = format!("{body}&signature={}&ver=2", signature(&body));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build();
    let Ok(client) = client else { return vec![] };
    let Ok(resp) = client
        .post(&config.url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("User-Agent", &config.user_agent)
        .header("Cookie", cookie())
        .body(full)
        .send()
        .await
    else {
        return vec![];
    };
    let Ok(text) = resp.text().await else {
        return vec![];
    };
    let Some(idx) = text.find('{') else {
        return vec![];
    };
    let Ok(v) = serde_json::from_str::<Value>(&text[idx..]) else {
        return vec![];
    };
    v.get("result")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
}

fn hits_named(payload: &[Value], server_name: &str) -> Vec<ServerHit> {
    let target = server_name.to_lowercase();
    let mut out = Vec::new();
    for company in payload {
        let Some(results) = company.get("results").and_then(|x| x.as_array()) else {
            continue;
        };
        for result in results {
            let name = result.get("name").and_then(|x| x.as_str()).unwrap_or("");
            if name.to_lowercase() != target {
                continue;
            }
            let access = result
                .get("access")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            out.push(ServerHit {
                name: name.to_string(),
                access,
            });
        }
    }
    out
}

/// Resolve a server name via an explicit [`DirectoryConfig`].
///
/// Looks the name up case-insensitively, takes the first match and returns the
/// host and port chosen by [`pick_web_terminal`] (the port is normally 443).
///
/// # Errors
///
/// Returns a message if the directory has no server with that name (including
/// when the directory request fails) or the match has no usable endpoint.
pub async fn find_web_terminal_with(
    server_name: &str,
    config: &DirectoryConfig,
) -> Result<(String, u16), String> {
    let entries = search_directory(server_name, config).await;
    let hits = hits_named(&entries, server_name);
    let access = hits
        .first()
        .map(|h| h.access.clone())
        .ok_or_else(|| format!("server not found: {server_name}"))?;
    let endpoint = pick_web_terminal(&access)?;
    let (host, port_s) = endpoint.rsplit_once(':').ok_or("bad endpoint")?;
    Ok((host.to_string(), port_s.parse().unwrap_or(WEB_PORT)))
}

/// Resolve a server name using [`DirectoryConfig::from_env`].
///
/// # Errors
///
/// Returns a message if the environment is not configured (see
/// [`DirectoryConfig::from_env`]) or [`find_web_terminal_with`] fails.
pub async fn find_web_terminal(server_name: &str) -> Result<(String, u16), String> {
    let config = DirectoryConfig::from_env()?;
    find_web_terminal_with(server_name, &config).await
}

/// Every endpoint the broker publishes for this server, in the order given,
/// using an explicit [`DirectoryConfig`].
///
/// Every endpoint is rewritten to port 443 and duplicates are dropped.
///
/// # Errors
///
/// Returns a message if the directory has no server with that name (including
/// when the directory request fails).
pub async fn access_points_with(
    server_name: &str,
    config: &DirectoryConfig,
) -> Result<Vec<String>, String> {
    let entries = search_directory(server_name, config).await;
    let hits = hits_named(&entries, server_name);
    let access = hits
        .first()
        .map(|h| h.access.clone())
        .ok_or_else(|| format!("server not found: {server_name}"))?;
    let mut out = Vec::new();
    for item in access {
        let ep = match item.rsplit_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() && !host.is_empty() => {
                format!("{host}:{WEB_PORT}")
            }
            _ if !item.is_empty() => format!("{item}:{WEB_PORT}"),
            _ => continue,
        };
        if !out.contains(&ep) {
            out.push(ep);
        }
    }
    Ok(out)
}

/// Every endpoint the broker publishes for this server using [`DirectoryConfig::from_env`].
///
/// # Errors
///
/// Returns a message if the environment is not configured or
/// [`access_points_with`] fails.
pub async fn access_points(server_name: &str) -> Result<Vec<String>, String> {
    let config = DirectoryConfig::from_env()?;
    access_points_with(server_name, &config).await
}

/// Every server name the broker directory lists for a company using an explicit [`DirectoryConfig`].
///
/// Names are de-duplicated and sorted.
///
/// # Errors
///
/// Returns a message if the directory returns no server names for `company`
/// (including when the directory request fails).
pub async fn list_servers_with(
    company: &str,
    config: &DirectoryConfig,
) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let payload = search_directory(company, config).await;
    for entry in &payload {
        let Some(results) = entry.get("results").and_then(|x| x.as_array()) else {
            continue;
        };
        for result in results {
            if let Some(name) = result.get("name").and_then(|x| x.as_str())
                && !name.is_empty()
                && !names.iter().any(|n: &String| n == name)
            {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    if names.is_empty() {
        return Err(format!("no servers found for {company}"));
    }
    Ok(names)
}

/// Every server name the broker directory lists for a company using [`DirectoryConfig::from_env`].
///
/// # Errors
///
/// Returns a message if the environment is not configured or
/// [`list_servers_with`] fails.
pub async fn list_servers(company: &str) -> Result<Vec<String>, String> {
    let config = DirectoryConfig::from_env()?;
    list_servers_with(company, &config).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_443() {
        let access = vec!["acc.example:701".into(), "edge.example:443".into()];
        assert_eq!(pick_web_terminal(&access).unwrap(), "edge.example:443");
    }

    #[test]
    fn rewrites_desktop_port() {
        let access = vec!["acc.example:701".into(), "acc.example:702".into()];
        assert_eq!(pick_web_terminal(&access).unwrap(), "acc.example:443");
    }
}
