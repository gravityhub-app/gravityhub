use crate::models::AccountRecord;
use chrono::{Duration as ChronoDuration, Utc};
use reqwest::Client;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const OAUTH_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
const OAUTH_SCOPE: &str = "openid email profile https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs https://www.googleapis.com/auth/aicode https://www.googleapis.com/auth/flexible-api";
const CALLBACK_TIMEOUT_SECS: u64 = 180;

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut parts = pair.splitn(2, '=');
        let k = url_decode(parts.next().unwrap_or(""));
        let v = url_decode(parts.next().unwrap_or(""));
        if !k.is_empty() {
            map.insert(k, v);
        }
    }
    map
}

async fn write_html_response(
    socket: &mut tokio::net::TcpStream,
    status_line: &str,
    title: &str,
    message: &str,
) {
    let body = format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>{title}</title>\
        <style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;background:#0f172a;color:#e2e8f0;\
        display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;}}\
        .card{{background:#1e293b;border:1px solid #334155;border-radius:12px;padding:28px 36px;max-width:460px;text-align:center;}}\
        h1{{font-size:20px;margin:0 0 12px;color:#38bdf8;}}p{{font-size:14px;line-height:1.6;margin:0;color:#cbd5e1;}}</style>\
        </head><body><div class=\"card\"><h1>{title}</h1><p>{message}</p></div></body></html>"
    );
    let resp = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.as_bytes().len()
    );
    let _ = socket.write_all(resp.as_bytes()).await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
}

/// 唤起系统默认浏览器执行 Google OAuth2 登录，本地回环接收授权码并返回完整的账号记录。
pub async fn login_google_account_via_browser() -> Result<AccountRecord, String> {
    let (client_id, client_secret) = crate::google_api::resolve_oauth_client_credentials()?;

    let listener = match TcpListener::bind("127.0.0.1:51121").await {
        Ok(l) => l,
        Err(_) => TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("绑定本地 OAuth 回调端口失败: {e}"))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取本地 OAuth 回调端口失败: {e}"))?
        .port();

    let redirect_uri = format!("http://localhost:{port}/oauth-callback");

    let state = uuid::Uuid::new_v4().to_string();
    let auth_url = format!(
        "{OAUTH_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={}",
        url_encode(&client_id),
        url_encode(&redirect_uri),
        url_encode(OAUTH_SCOPE),
        url_encode(&state),
    );

    open::that(&auth_url).map_err(|e| format!("打开系统默认浏览器失败: {e}"))?;

    let expected_state = state.clone();
    let code = tokio::time::timeout(Duration::from_secs(CALLBACK_TIMEOUT_SECS), async {
        loop {
            let (mut socket, _) = listener
                .accept()
                .await
                .map_err(|e| format!("接收 OAuth 浏览器回调连接失败: {e}"))?;

            let mut reader = BufReader::new(&mut socket);
            let mut request_line = String::new();
            let read_len = reader
                .read_line(&mut request_line)
                .await
                .map_err(|e| format!("读取 OAuth HTTP 回调请求行失败: {e}"))?;

            if read_len == 0 {
                continue;
            }

            let target = request_line.split_whitespace().nth(1).unwrap_or("");
            if !target.starts_with("/oauth-callback") && !target.starts_with("/oauth2callback") {
                write_html_response(
                    &mut socket,
                    "HTTP/1.1 404 Not Found",
                    "无效路径",
                    "请通过 GravityHub 发起的授权页面完成登录。",
                )
                .await;
                continue;
            }

            let query = target.splitn(2, '?').nth(1).unwrap_or("");
            let params = parse_query_params(query);

            if let Some(err) = params.get("error") {
                let err_desc = params
                    .get("error_description")
                    .map(|s| s.as_str())
                    .unwrap_or(err.as_str());
                write_html_response(
                    &mut socket,
                    "HTTP/1.1 200 OK",
                    "授权未完成",
                    "Google 登录授权已取消或被拒绝，请返回 GravityHub 重试。",
                )
                .await;
                return Err(format!("Google OAuth 授权失败: {err_desc}"));
            }

            if params.get("state").map(|s| s.as_str()) != Some(expected_state.as_str()) {
                write_html_response(
                    &mut socket,
                    "HTTP/1.1 400 Bad Request",
                    "状态校验失败",
                    "OAuth state 参数校验不匹配，请关闭此标签页并在 GravityHub 中重试。",
                )
                .await;
                return Err("OAuth 回调 state 校验失败，可能存在过期或异常请求".to_string());
            }

            let Some(auth_code) = params.get("code").filter(|c| !c.trim().is_empty()) else {
                write_html_response(
                    &mut socket,
                    "HTTP/1.1 400 Bad Request",
                    "缺少授权码",
                    "未在回调地址中收到授权码，请关闭此页面后重试。",
                )
                .await;
                return Err("OAuth 回调缺少 code 参数".to_string());
            };

            write_html_response(
                &mut socket,
                "HTTP/1.1 200 OK",
                "Google 账号授权成功",
                "已成功获取授权信息，您可以关闭此浏览器标签页并返回 GravityHub。",
            )
            .await;

            return Ok(auth_code.clone());
        }
    })
    .await
    .map_err(|_| format!("等待浏览器 OAuth 登录回调超时（{CALLBACK_TIMEOUT_SECS} 秒）"))??;

    let http = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;

    let token_resp = http
        .post(OAUTH_TOKEN_URL)
        .form(&[
            ("code", code.as_str()),
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("请求换取 OAuth Token 失败: {e}"))?;

    let token_status = token_resp.status();
    let token_json: Value = token_resp
        .json()
        .await
        .map_err(|e| format!("解析 OAuth Token 响应失败: {e}"))?;

    if !token_status.is_success() {
        let msg = token_json
            .get("error_description")
            .or_else(|| token_json.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("未知错误");
        return Err(format!(
            "换取 Google Token 失败 ({}): {msg}",
            token_status.as_u16()
        ));
    }

    let access_token = token_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google Token 响应缺少 access_token".to_string())?
        .to_string();

    let refresh_token = token_json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Google 未返回 refresh_token，请在 Google 账号安全设置中移除旧授权后重新登录".to_string()
        })?
        .to_string();

    let id_token = token_json
        .get("id_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let has_aicode_scope = crate::google_api::parse_aicode_scope_from_token_json(&token_json);

    let expires_in = token_json
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3599);
    let expiry = (Utc::now() + ChronoDuration::seconds(expires_in.saturating_sub(30).max(60)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let user_resp = http
        .get(OAUTH_USERINFO_URL)
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| format!("查询 Google 用户信息失败: {e}"))?;

    let user_status = user_resp.status();
    let user_json: Value = user_resp
        .json()
        .await
        .map_err(|e| format!("解析 Google 用户信息失败: {e}"))?;

    if !user_status.is_success() {
        return Err(format!(
            "获取 Google 用户信息失败，状态码: {}",
            user_status.as_u16()
        ));
    }

    let email = user_json
        .get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s.contains('@'))
        .ok_or_else(|| "Google 用户信息响应缺少有效的 email 字段".to_string())?;

    let mut rec = AccountRecord {
        email,
        refresh_token,
        access_token: Some(access_token),
        id_token,
        expiry: Some(expiry),
        has_aicode_scope: None,
        project_id: None,
        label: None,
        source: "oauth".to_string(),
        disabled: false,
        tos_status: "unknown".to_string(),
        tos_reason: None,
        appeal_url: None,
        tos_checked_at: None,
        quota: None,
        totp_secret: None,
        backup_codes: None,
        proxy_url: None,
        added_at: Utc::now().timestamp(),
    };
    crate::google_api::apply_aicode_scope_status(&mut rec, has_aicode_scope);
    // Force fresh loadCodeAssist metadata check and preserve resolved ineligibleTiers / TOS status verbatim.
    let _ = crate::google_api::fetch_account_quota_with_options(&http, &mut rec, true).await;
    Ok(rec)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PreparedOAuthLink {
    pub auth_url: String,
    pub redirect_uri: String,
}

/// 生成可复制的 Google 授权登录链接（支持在任意独立浏览器/指纹浏览器/其他设备打开登录，
/// 登录后复制地址栏的 `http://localhost:51121/oauth-callback?code=...` 回调链接粘贴回 GravityHub 即可入库）。
pub(crate) fn build_copyable_oauth_link_with_client_id(client_id: &str) -> PreparedOAuthLink {
    let redirect_uri = "http://localhost:51121/oauth-callback".to_string();
    let auth_url = format!(
        "{OAUTH_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent",
        url_encode(client_id),
        url_encode(&redirect_uri),
        url_encode(OAUTH_SCOPE),
    );
    PreparedOAuthLink {
        auth_url,
        redirect_uri,
    }
}

pub fn build_copyable_oauth_link() -> Result<PreparedOAuthLink, String> {
    let (client_id, _) = crate::google_api::resolve_oauth_client_credentials()?;
    Ok(build_copyable_oauth_link_with_client_id(&client_id))
}

/// 通过用户粘贴的 localhost 回调链接（或原始授权 code）换取 Refresh Token 与邮箱。
pub async fn complete_oauth_from_callback_url(input: &str) -> Result<AccountRecord, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请粘贴浏览器跳转后的 localhost 回调链接".to_string());
    }
    let (code, redirect_uri) = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let base_part = trimmed
            .split('?')
            .next()
            .unwrap_or("http://localhost:51121/oauth-callback");
        let query = trimmed.split_once('?').map(|(_, q)| q).unwrap_or("");
        let params = parse_query_params(query);
        let c = params
            .get("code")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "回调链接中未包含 code 参数，请确认复制了完整地址栏链接".to_string())?;
        (c, base_part.to_string())
    } else {
        (
            url_decode(trimmed),
            "http://localhost:51121/oauth-callback".to_string(),
        )
    };

    let (client_id, client_secret) = crate::google_api::resolve_oauth_client_credentials()?;
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;

    let token_resp = client
        .post(OAUTH_TOKEN_URL)
        .form(&[
            ("code", code.as_str()),
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("换取 OAuth Token 网络失败: {e}"))?;

    let status = token_resp.status();
    let token_json: Value = token_resp
        .json()
        .await
        .map_err(|e| format!("解析 Token 响应失败: {e}"))?;
    if !status.is_success() {
        let detail = token_json
            .get("error_description")
            .or_else(|| token_json.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("未知错误");
        return Err(format!("换取 Token 失败 ({}): {detail}", status.as_u16()));
    }

    let access_token = token_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "响应缺少 access_token".to_string())?
        .to_string();
    let refresh_token = token_json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "响应缺少 refresh_token（请重新点击链接并允许授权）".to_string())?
        .to_string();
    let id_token = token_json
        .get("id_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let has_aicode_scope = crate::google_api::parse_aicode_scope_from_token_json(&token_json);
    let expires_in = token_json
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3599);
    let expiry = (Utc::now() + ChronoDuration::seconds(expires_in.saturating_sub(30).max(60)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let user_resp = client
        .get(OAUTH_USERINFO_URL)
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| format!("获取账号邮箱失败: {e}"))?;
    let user_json: Value = user_resp
        .json()
        .await
        .map_err(|e| format!("解析用户信息失败: {e}"))?;
    let email = user_json
        .get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
        .ok_or_else(|| "未能读取到账号邮箱".to_string())?;

    let mut rec = AccountRecord {
        email,
        refresh_token,
        access_token: Some(access_token),
        id_token,
        expiry: Some(expiry),
        has_aicode_scope: None,
        project_id: None,
        label: None,
        source: "oauth".to_string(),
        disabled: false,
        tos_status: "unknown".to_string(),
        tos_reason: None,
        appeal_url: None,
        tos_checked_at: None,
        quota: None,
        totp_secret: None,
        backup_codes: None,
        proxy_url: None,
        added_at: Utc::now().timestamp(),
    };
    crate::google_api::apply_aicode_scope_status(&mut rec, has_aicode_scope);
    // Force fresh loadCodeAssist metadata check and preserve resolved ineligibleTiers / TOS status verbatim.
    let _ = crate::google_api::fetch_account_quota_with_options(&client, &mut rec, true).await;
    Ok(rec)
}

#[derive(Debug, Clone)]
pub enum ParsedPasteCandidate {
    CallbackUrl(String),
    RefreshToken {
        refresh_token: String,
        hint_email: Option<String>,
        label: Option<String>,
        totp_secret: Option<String>,
    },
    UnsupportedLine {
        preview: String,
        reason: String,
    },
}

fn extract_from_json_value(val: &Value, out: &mut Vec<ParsedPasteCandidate>) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                extract_from_json_value(item, out);
            }
        }
        Value::Object(map) => {
            let rt = map
                .get("refresh_token")
                .or_else(|| map.get("refreshToken"))
                .or_else(|| map.get("token").and_then(|t| t.get("refresh_token")))
                .or_else(|| map.get("token").and_then(|t| t.get("refreshToken")))
                .or_else(|| map.get("auth").and_then(|t| t.get("refresh_token")))
                .or_else(|| map.get("auth").and_then(|t| t.get("refreshToken")))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            if let Some(refresh_token) = rt {
                let hint_email = map
                    .get("email")
                    .or_else(|| map.get("user"))
                    .or_else(|| map.get("id_token_email"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| s.contains('@'));
                let label = map
                    .get("label")
                    .or_else(|| map.get("note"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let totp_secret = map
                    .get("totp_secret")
                    .or_else(|| map.get("totpSecret"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                out.push(ParsedPasteCandidate::RefreshToken {
                    refresh_token,
                    hint_email,
                    label,
                    totp_secret,
                });
            } else if let Some(accounts) = map.get("accounts") {
                extract_from_json_value(accounts, out);
            }
        }
        _ => {}
    }
}

/// 智能解析用户粘贴的任意格式账号内容，支持：
/// 1. OAuth 回调链接（http://localhost:51121/oauth-callback?code=...）
/// 2. JSON 对象或 JSON 数组（含 refresh_token / refreshToken / token.refresh_token / accounts）
/// 3. 裸 Refresh Token（1//...，每行一个，自动向 Google 反查邮箱）
/// 4. 分隔符批量行（email----1//...、email|1//...、email,1//...、email:1//...、email 1//...）
pub fn parse_pasted_account_text(raw: &str) -> Vec<ParsedPasteCandidate> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Try whole-text JSON object / array first
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            let mut out = Vec::new();
            extract_from_json_value(&val, &mut out);
            if !out.is_empty() {
                return out;
            }
        }
    }

    let re_rt = regex::Regex::new(r"1//[A-Za-z0-9_\-\.]+").unwrap();
    let re_email = regex::Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").unwrap();
    let mut out = Vec::new();

    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }

        // Line-level JSON object
        if l.starts_with('{') && l.ends_with('}') {
            if let Ok(val) = serde_json::from_str::<Value>(l) {
                let before = out.len();
                extract_from_json_value(&val, &mut out);
                if out.len() > before {
                    continue;
                }
            }
        }

        // OAuth callback URL containing code=
        if (l.starts_with("http://") || l.starts_with("https://")) && l.contains("code=") {
            out.push(ParsedPasteCandidate::CallbackUrl(l.to_string()));
            continue;
        }

        // Refresh Token (bare `1//...` or delimited `email----1//...`, `email|1//...`, etc.)
        if let Some(m) = re_rt.find(l) {
            let rt = m.as_str().to_string();
            let hint_email = re_email.find(l).map(|e| e.as_str().to_lowercase());
            // Optional label if user wrote `email----1//xxx----备注`
            let mut label: Option<String> = None;
            let parts: Vec<&str> = if l.contains("----") {
                l.split("----").collect()
            } else if l.contains('|') {
                l.split('|').collect()
            } else if l.contains('\t') {
                l.split('\t').collect()
            } else if l.contains(',') {
                l.split(',').collect()
            } else {
                Vec::new()
            };
            for part in parts {
                let p = part.trim();
                if p.is_empty() || p.contains("1//") || p.contains('@') {
                    continue;
                }
                if label.is_none() && p.len() <= 40 {
                    label = Some(p.to_string());
                }
            }
            out.push(ParsedPasteCandidate::RefreshToken {
                refresh_token: rt,
                hint_email,
                label,
                totp_secret: None,
            });
            continue;
        }

        // Raw authorization code (starts with 4/0...)
        if l.starts_with("4/0") && l.len() > 25 && !l.contains(' ') {
            out.push(ParsedPasteCandidate::CallbackUrl(l.to_string()));
            continue;
        }

        // Detect email+password lines (no 1// token) and give crystal-clear guidance
        let preview: String = l.chars().take(48).collect();
        if re_email.is_match(l) {
            out.push(ParsedPasteCandidate::UnsupportedLine {
                preview,
                reason: "检测到账号密码文本（不含 1// Refresh Token）。请先点「复制登录链接」在浏览器中登录该账号，再将跳转后的 http://localhost:51121/oauth-callback?code=... 链接粘贴到这里即可入库".to_string(),
            });
        } else {
            out.push(ParsedPasteCandidate::UnsupportedLine {
                preview,
                reason: "未识别为有效格式（支持：localhost 回调链接、1// Refresh Token、email----1//token 或 JSON）".to_string(),
            });
        }
    }

    out
}

/// 真实向 Google OAuth 验证一个 Refresh Token，自动反查真实邮箱并拉取实时档位与配额。
pub async fn verify_refresh_token_and_build_record(
    client: &Client,
    refresh_token: &str,
    hint_email: Option<String>,
    label: Option<String>,
    totp_secret: Option<String>,
) -> Result<AccountRecord, String> {
    let rt = refresh_token.trim().to_string();
    if rt.is_empty() {
        return Err("Refresh Token 不能为空".to_string());
    }
    let refreshed = crate::google_api::refresh_access_token(client, &rt).await?;
    let access_token = refreshed.access_token;

    let email = match crate::google_api::fetch_userinfo_email(client, &access_token).await {
        Ok(em) => em,
        Err(err) => match hint_email.filter(|s| s.contains('@')) {
            Some(fallback) => fallback,
            None => return Err(format!("验证通过但未能获取邮箱: {err}")),
        },
    };

    let mut rec = AccountRecord {
        email,
        refresh_token: rt,
        access_token: Some(access_token),
        id_token: refreshed.id_token,
        expiry: Some(refreshed.expiry),
        has_aicode_scope: None,
        project_id: None,
        label,
        source: "paste".to_string(),
        disabled: false,
        tos_status: "unknown".to_string(),
        tos_reason: None,
        appeal_url: None,
        tos_checked_at: None,
        quota: None,
        totp_secret,
        backup_codes: None,
        proxy_url: None,
        added_at: Utc::now().timestamp(),
    };
    crate::google_api::apply_aicode_scope_status(&mut rec, refreshed.has_aicode_scope);
    // Force fresh loadCodeAssist metadata check and preserve resolved ineligibleTiers / TOS status verbatim.
    let _ = crate::google_api::fetch_account_quota_with_options(client, &mut rec, true).await;
    Ok(rec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oauth_scope_includes_aicode_and_flexible_api() {
        assert!(OAUTH_SCOPE.contains("https://www.googleapis.com/auth/aicode"));
        assert!(OAUTH_SCOPE.contains("https://www.googleapis.com/auth/flexible-api"));
        let link = build_copyable_oauth_link_with_client_id(
            "123456789012-testclient000000000000000000000.apps.googleusercontent.com",
        );
        let decoded = url_decode(&link.auth_url);
        assert!(decoded.contains("https://www.googleapis.com/auth/aicode"));
        assert!(decoded.contains("https://www.googleapis.com/auth/flexible-api"));
        assert!(decoded.contains("https://www.googleapis.com/auth/cloud-platform"));
    }
}
