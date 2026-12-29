//! Registry client used by `login`, `logout`, `search`, `owner`, `yank`,
//! `info`, and credential bridging for `publish`.
//! Tokens live in `~/.updraft/credentials.toml` (with fallback read from `~/.cargo/credentials.toml`).

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item};
use ureq::Agent;

use crate::config;

const CRATES_IO_API_HOST: &str = "https://crates.io";

fn home() -> PathBuf {
    env::var_os("UPDRAFT_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".updraft")
}

fn cargo_home() -> PathBuf {
    env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".cargo")
        })
}

pub fn credentials_path() -> PathBuf {
    home().join("credentials.toml")
}

fn cargo_credentials_path() -> PathBuf {
    cargo_home().join("credentials.toml")
}

/// Resolves the registry name and base API host (`https://crates.io` -> `.../api/v1`).
pub fn resolve_api(
    registry: Option<&str>,
    index: Option<&str>,
    start: &Path,
) -> Result<(String, String)> {
    if let Some(index_url) = index {
        let host = fetch_api_host_from_index(index_url)?;
        return Ok((index_url.to_owned(), api_v1(&host)));
    }

    let loaded = config::load(start).unwrap_or_default();
    let reg_name = registry
        .map(str::to_owned)
        .or(loaded.registry.default.clone())
        .unwrap_or_else(|| "crates-io".to_owned());

    if reg_name == "crates-io" {
        if let Some(idx) = loaded
            .registries
            .get("crates-io")
            .and_then(|r| r.index.as_deref())
        {
            let host = fetch_api_host_from_index(idx)?;
            return Ok((reg_name, api_v1(&host)));
        }
        return Ok((reg_name, api_v1(CRATES_IO_API_HOST)));
    }

    let index_url = loaded
        .registries
        .get(&reg_name)
        .and_then(|r| r.index.as_deref())
        .ok_or_else(|| {
            anyhow!(
                "no index URL configured for registry `{reg_name}`; set `registries.{reg_name}.index`"
            )
        })?;
    let host = fetch_api_host_from_index(index_url)?;
    Ok((reg_name, api_v1(&host)))
}

fn api_v1(host: &str) -> String {
    format!("{}/api/v1", host.trim_end_matches('/'))
}

pub fn login_url(registry: Option<&str>, index: Option<&str>, start: &Path) -> Option<String> {
    let (_, api_base) = resolve_api(registry, index, start).ok()?;
    let host = api_base.strip_suffix("/api/v1").unwrap_or(&api_base);
    Some(format!("{host}/me"))
}

fn fetch_api_host_from_index(index_url: &str) -> Result<String> {
    let url = index_url.trim_start_matches("sparse+");
    let config_url = format!("{}/config.json", url.trim_end_matches('/'));
    let text = agent()
        .get(&config_url)
        .call()
        .with_context(|| format!("fetching registry config from `{config_url}`"))?
        .into_string()?;
    let value: Value = serde_json::from_str(&text)?;
    value
        .get("api")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("registry `{index_url}` does not expose an `api` endpoint"))
}

pub fn token(registry: &str) -> Option<String> {
    token_with_override(registry, None)
}

pub fn token_with_override(registry: &str, token_override: Option<&str>) -> Option<String> {
    if let Some(tok) = token_override.filter(|t| !t.trim().is_empty()) {
        return Some(tok.to_owned());
    }
    let env_name = registry.to_ascii_uppercase().replace('-', "_");
    env::var("UPDRAFT_REGISTRY_TOKEN")
        .ok()
        .or_else(|| env::var("CARGO_REGISTRY_TOKEN").ok())
        .or_else(|| env::var(format!("UPDRAFT_REGISTRIES_{env_name}_TOKEN")).ok())
        .or_else(|| env::var(format!("CARGO_REGISTRIES_{env_name}_TOKEN")).ok())
        .or_else(|| read_token_from_file(&credentials_path(), registry))
        .or_else(|| read_token_from_file(&cargo_credentials_path(), registry))
}

fn read_token_from_file(path: &Path, registry: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let doc = text.parse::<DocumentMut>().ok()?;
    if let Some(tok) = doc
        .get("registries")
        .and_then(Item::as_table_like)
        .and_then(|regs| regs.get(registry))
        .and_then(Item::as_table_like)
        .and_then(|entry| entry.get("token"))
        .and_then(Item::as_str)
    {
        return Some(tok.to_owned());
    }
    if registry == "crates-io"
        && let Some(tok) = doc
            .get("registry")
            .and_then(Item::as_table_like)
            .and_then(|entry| entry.get("token"))
            .and_then(Item::as_str)
    {
        return Some(tok.to_owned());
    }
    None
}

pub fn set_token(registry: &str, token: &str) -> Result<()> {
    let path = credentials_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut doc: DocumentMut = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.parse::<DocumentMut>().ok())
        .unwrap_or_default();

    if doc
        .get("registries")
        .and_then(Item::as_table_like)
        .is_none()
    {
        doc["registries"] = Item::Table(toml_edit::Table::new());
    }
    let registries = doc["registries"]
        .as_table_mut()
        .ok_or_else(|| anyhow!("invalid credentials.toml format"))?;
    if registries
        .get(registry)
        .and_then(Item::as_table_like)
        .is_none()
    {
        registries[registry] = Item::Table(toml_edit::Table::new());
    }
    registries[registry]["token"] = toml_edit::value(token);
    fs::write(&path, doc.to_string()).with_context(|| format!("writing {}", path.display()))
}

pub fn remove_token(registry: &str) -> Result<()> {
    let path = credentials_path();
    if !path.exists() {
        return Ok(());
    }
    let mut doc: DocumentMut = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.parse::<DocumentMut>().ok())
        .unwrap_or_default();
    if let Some(registries) = doc.get_mut("registries").and_then(Item::as_table_mut) {
        registries.remove(registry);
    }
    if registry == "crates-io" {
        doc.remove("registry");
    }
    fs::write(&path, doc.to_string()).with_context(|| format!("writing {}", path.display()))
}

fn agent() -> Agent {
    crate::net::agent(Duration::from_secs(30))
}

fn authorized(
    request: ureq::Request,
    registry: &str,
    token_override: Option<&str>,
) -> ureq::Request {
    match token_with_override(registry, token_override) {
        Some(token) => request.set("Authorization", &token),
        None => request,
    }
}

#[derive(Debug, serde::Serialize)]
pub struct SearchResult {
    pub name: String,
    pub version: String,
    pub description: String,
    pub downloads: u64,
}

pub struct SearchOutput {
    pub results: Vec<SearchResult>,
    pub total: u64,
}

pub fn search(
    query: &str,
    limit: usize,
    registry: Option<&str>,
    index: Option<&str>,
    start: &Path,
) -> Result<SearchOutput> {
    let (_, api) = resolve_api(registry, index, start)?;
    let encoded: String = query
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_owned(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    let url = format!("{api}/crates?q={encoded}&per_page={limit}");
    let response = agent()
        .get(&url)
        .set("Accept", "application/json")
        .call()
        .with_context(|| format!("searching for `{query}`"))?;
    let value: Value = serde_json::from_str(&response.into_string()?)?;
    let mut out = Vec::new();
    if let Some(crates) = value.get("crates").and_then(Value::as_array) {
        for entry in crates {
            out.push(SearchResult {
                name: entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                version: entry
                    .get("max_version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                description: entry
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                downloads: entry.get("downloads").and_then(Value::as_u64).unwrap_or(0),
            });
        }
    }
    let total = value
        .get("meta")
        .and_then(|m| m.get("total"))
        .and_then(Value::as_u64)
        .unwrap_or(out.len() as u64);
    Ok(SearchOutput {
        results: out,
        total,
    })
}

pub fn crate_info(
    crate_name: &str,
    registry: Option<&str>,
    index: Option<&str>,
    start: &Path,
) -> Result<Value> {
    let (_, api) = resolve_api(registry, index, start)?;
    let text = agent()
        .get(&format!("{api}/crates/{crate_name}"))
        .set("Accept", "application/json")
        .call()
        .with_context(|| format!("fetching info for `{crate_name}`"))?
        .into_string()?;
    Ok(serde_json::from_str(&text)?)
}

#[derive(Debug, Clone)]
pub struct OwnerInfo {
    pub login: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

pub fn list_owners(
    crate_name: &str,
    registry: Option<&str>,
    index: Option<&str>,
    token_override: Option<&str>,
    start: &Path,
) -> Result<Vec<OwnerInfo>> {
    let (reg_name, api) = resolve_api(registry, index, start)?;
    let request = authorized(
        agent().get(&format!("{api}/crates/{crate_name}/owners")),
        &reg_name,
        token_override,
    );
    let text = request
        .call()
        .with_context(|| format!("fetching owners of `{crate_name}`"))?
        .into_string()?;
    let value: Value = serde_json::from_str(&text)?;
    Ok(value
        .get("users")
        .and_then(Value::as_array)
        .map(|users| {
            users
                .iter()
                .filter_map(|user| {
                    let login = user.get("login").and_then(Value::as_str)?.to_owned();
                    let name = user.get("name").and_then(Value::as_str).map(str::to_owned);
                    let email = user.get("email").and_then(Value::as_str).map(str::to_owned);
                    Some(OwnerInfo { login, name, email })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn change_owners(
    crate_name: &str,
    owners: &[String],
    add: bool,
    registry: Option<&str>,
    index: Option<&str>,
    token_override: Option<&str>,
    start: &Path,
) -> Result<Option<String>> {
    let (reg_name, api) = resolve_api(registry, index, start)?;
    let url = format!("{api}/crates/{crate_name}/owners");
    let body = json!({ "owners": owners }).to_string();
    let request = authorized(
        if add {
            agent().put(&url)
        } else {
            agent().delete(&url)
        },
        &reg_name,
        token_override,
    )
    .set("Content-Type", "application/json");
    let response = request.send_string(&body);
    match response {
        Ok(resp) => {
            let text = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("msg").and_then(Value::as_str).map(str::to_owned));
            Ok(msg)
        }
        Err(ureq::Error::Status(_, response)) => {
            let message = response.into_string().unwrap_or_default();
            Err(anyhow!("registry rejected owner change: {message}"))
        }
        Err(error) => Err(error.into()),
    }
}

pub fn yank(
    crate_name: &str,
    version: &str,
    undo: bool,
    registry: Option<&str>,
    index: Option<&str>,
    token_override: Option<&str>,
    start: &Path,
) -> Result<()> {
    let (reg_name, api) = resolve_api(registry, index, start)?;
    let url = if undo {
        format!("{api}/crates/{crate_name}/{version}/unyank")
    } else {
        format!("{api}/crates/{crate_name}/{version}/yank")
    };
    let request = authorized(
        if undo {
            agent().put(&url)
        } else {
            agent().delete(&url)
        },
        &reg_name,
        token_override,
    );
    let response = request.call();
    match response {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(_, response)) => {
            let message = response.into_string().unwrap_or_default();
            Err(anyhow!("registry rejected yank: {message}"))
        }
        Err(error) => Err(error.into()),
    }
}

/// Human description of a registry, as shown in publish messages.
pub fn describe(registry_name: &str) -> String {
    if registry_name == "crates-io" {
        "crates.io index".to_owned()
    } else {
        format!("registry `{registry_name}`")
    }
}

/// `true` when `name@version` is already published in the registry.
pub fn crate_has_version(
    name: &str,
    version: &str,
    registry: Option<&str>,
    index: Option<&str>,
    start: &Path,
) -> Result<bool> {
    let (_, api) = resolve_api(registry, index, start)?;
    match agent()
        .get(&format!("{api}/crates/{name}"))
        .set("Accept", "application/json")
        .call()
    {
        Ok(response) => {
            let value: Value = serde_json::from_str(&response.into_string()?)?;
            Ok(value
                .get("versions")
                .and_then(Value::as_array)
                .is_some_and(|versions| {
                    versions
                        .iter()
                        .any(|entry| entry.get("num").and_then(Value::as_str) == Some(version))
                }))
        }
        Err(ureq::Error::Status(404, _)) => Ok(false),
        Err(error) => {
            Err(anyhow!(error)).with_context(|| format!("checking `{name}` in the registry"))
        }
    }
}

#[derive(Debug, Default)]
pub struct PublishWarnings {
    pub invalid_categories: Vec<String>,
    pub invalid_badges: Vec<String>,
    pub other: Vec<String>,
}

/// Registry name and API base used for a publish, plus the token to use.
pub fn publish_target(
    registry: Option<&str>,
    index: Option<&str>,
    token_override: Option<&str>,
    start: &Path,
) -> Result<(String, String, Option<String>)> {
    let (reg_name, api) = resolve_api(registry, index, start)?;
    let token = token_with_override(&reg_name, token_override);
    Ok((reg_name, api, token))
}

/// Uploads a crate: `<le u32 json len><json><le u32 tarball len><tarball>`.
pub fn publish_crate(
    api: &str,
    token: &str,
    metadata_json: &str,
    tarball: &[u8],
) -> Result<PublishWarnings> {
    let mut body = Vec::with_capacity(metadata_json.len() + tarball.len() + 8);
    body.extend_from_slice(&(metadata_json.len() as u32).to_le_bytes());
    body.extend_from_slice(metadata_json.as_bytes());
    body.extend_from_slice(&(tarball.len() as u32).to_le_bytes());
    body.extend_from_slice(tarball);

    let response = crate::net::agent(Duration::from_secs(300))
        .put(&format!("{api}/crates/new"))
        .set("Content-Type", "application/octet-stream")
        .set("Accept", "application/json")
        .set("Authorization", token)
        .send_bytes(&body);
    let text = match response {
        Ok(response) => response.into_string().unwrap_or_default(),
        Err(ureq::Error::Status(code, response)) => {
            let status = response.status_text().to_owned();
            let text = response.into_string().unwrap_or_default();
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value.get("errors").and_then(Value::as_array).map(|errors| {
                        errors
                            .iter()
                            .filter_map(|e| e.get("detail").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                })
                .filter(|detail| !detail.is_empty())
                .unwrap_or(text);
            return Err(anyhow!(
                "the remote server responded with an error (status {code} {status}): {detail}"
            ));
        }
        Err(error) => return Err(anyhow!(error)).context("failed to send the upload request"),
    };

    let value: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&text).context("invalid response from the registry")?
    };
    let list = |key: &str| -> Vec<String> {
        value
            .get("warnings")
            .and_then(|warnings| warnings.get(key))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(PublishWarnings {
        invalid_categories: list("invalid_categories"),
        invalid_badges: list("invalid_badges"),
        other: list("other"),
    })
}
