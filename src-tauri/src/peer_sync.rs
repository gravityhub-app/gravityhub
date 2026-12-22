use crate::daemon::SharedState;
use crate::models::{AccountRecord, LocalSyncInfo};
use crate::usage_tracker::{self, UsageSyncBundle};
use crate::vault;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use once_cell::sync::Lazy;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::UdpSocket;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tower_http::cors::CorsLayer;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CloudRelayStateFile {
    #[serde(default)]
    seen_peers: HashMap<String, i64>,
    #[serde(default)]
    last_upload_sig: HashMap<String, String>,
    #[serde(default)]
    last_upload_at: HashMap<String, i64>,
    #[serde(default)]
    idle_watermark: HashMap<String, (i64, String)>,
}

fn cloud_relay_state_path() -> std::path::PathBuf {
    crate::paths::gravityhub_dir().join("cloud_relay_state.json")
}

fn load_cloud_relay_state() -> CloudRelayStateFile {
    let p = cloud_relay_state_path();
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn persist_cloud_relay_state() {
    let state = CloudRelayStateFile {
        seen_peers: CLOUD_SEEN_PEERS.lock().map(|g| g.clone()).unwrap_or_default(),
        last_upload_sig: CLOUD_LAST_UPLOAD_SIG
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default(),
        last_upload_at: CLOUD_LAST_UPLOAD_AT
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default(),
        idle_watermark: CLOUD_IDLE_WATERMARK
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default(),
    };
    if let Ok(body) = serde_json::to_string_pretty(&state) {
        let p = cloud_relay_state_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, body).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

static CLOUD_SEEN_PEERS: Lazy<Mutex<HashMap<String, i64>>> =
    Lazy::new(|| Mutex::new(load_cloud_relay_state().seen_peers));
static CLOUD_LAST_UPLOAD_SIG: Lazy<Mutex<HashMap<String, String>>> =
    Lazy::new(|| Mutex::new(load_cloud_relay_state().last_upload_sig));
static CLOUD_IDLE_WATERMARK: Lazy<Mutex<HashMap<String, (i64, String)>>> =
    Lazy::new(|| Mutex::new(load_cloud_relay_state().idle_watermark));
static CLOUD_LAST_UPLOAD_AT: Lazy<Mutex<HashMap<String, i64>>> =
    Lazy::new(|| Mutex::new(load_cloud_relay_state().last_upload_at));
static CLOUD_SYNC_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

const CLOUD_IDLE_POLL_INTERVAL_SECS: i64 = 21600; // 6h background safety net
const CLOUD_MIN_AUTO_UPLOAD_INTERVAL_SECS: i64 = 1800; // 30m minimum auto-upload spacing

fn should_skip_cloud_upload(
    force_full_usage: bool,
    has_self_slot: bool,
    prev_sig: Option<&str>,
    local_sig: &str,
    last_upload_at: Option<i64>,
    now: i64,
) -> Option<&'static str> {
    if force_full_usage || !has_self_slot {
        return None;
    }
    if prev_sig == Some(local_sig) {
        return Some("本机无新变化（跳过重复上传）");
    }
    if let Some(last_ts) = last_upload_at {
        if last_ts > 0 && now.saturating_sub(last_ts) < CLOUD_MIN_AUTO_UPLOAD_INTERVAL_SECS {
            return Some("距上次云端上传未满 15 分钟（保护 KV 免费写入额度，稍后自动汇总上传）");
        }
    }
    None
}

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

pub fn generate_sync_code() -> String {
    let mut rng = rand::thread_rng();
    let mut chunk = || -> String {
        (0..4)
            .map(|_| CODE_ALPHABET[rng.gen_range(0..CODE_ALPHABET.len())] as char)
            .collect()
    };
    format!("GHUB-{}-{}-{}", chunk(), chunk(), chunk())
}

fn canonical_code(code: &str) -> String {
    code.trim()
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn derive_sync_key(code: &str) -> Result<[u8; 32], String> {
    let norm = canonical_code(code);
    if norm.len() < 8 {
        return Err("同步码无效（长度不足 8 位）".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(b"gravityhub-peer-sync-v1:");
    hasher.update(norm.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest[..32]);
    Ok(key)
}

fn encrypt_and_compress<T: Serialize>(code: &str, payload: &T) -> Result<Vec<u8>, String> {
    let key = derive_sync_key(code)?;
    let raw_json = serde_json::to_vec(payload).map_err(|e| format!("序列化同步包失败: {e}"))?;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&raw_json)
        .map_err(|e| format!("压缩同步包失败: {e}"))?;
    let gz = encoder
        .finish()
        .map_err(|e| format!("完成压缩同步包失败: {e}"))?;

    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化加密失败: {e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill(&mut nonce_bytes);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), gz.as_slice())
        .map_err(|e| format!("加密同步包失败: {e}"))?;

    let mut out = Vec::with_capacity(4 + 12 + ciphertext.len());
    out.extend_from_slice(b"GHS1");
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_and_decompress<T: for<'de> Deserialize<'de>>(code: &str, data: &[u8]) -> Result<T, String> {
    if data.len() < 20 || &data[0..4] != b"GHS1" {
        return Err("同步数据包格式无效".to_string());
    }
    let key = derive_sync_key(code)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化解密失败: {e}"))?;
    let gz = cipher
        .decrypt(Nonce::from_slice(&data[4..16]), &data[16..])
        .map_err(|_| "同步码不匹配或数据包校验失败（401）".to_string())?;

    let mut decoder = GzDecoder::new(gz.as_slice());
    let mut raw_json = Vec::new();
    decoder
        .read_to_end(&mut raw_json)
        .map_err(|e| format!("解压同步包失败: {e}"))?;

    serde_json::from_slice(&raw_json).map_err(|e| format!("反序列化同步包失败: {e}"))
}

fn is_healthy_account(acc: &AccountRecord) -> bool {
    acc.is_schedulable()
        && !acc.email.trim().is_empty()
        && !acc.refresh_token.trim().is_empty()
}

fn ip_priority(ip: &str) -> u8 {
    // Prefer Tailscale CGNAT (100.64.0.0/10) and standard private LAN ranges
    if ip.starts_with("100.") {
        0
    } else if ip.starts_with("192.168.") {
        1
    } else if ip.starts_with("10.") {
        2
    } else if ip.starts_with("172.") {
        3
    } else {
        4
    }
}

fn is_usable_lan_ip(ip: &str) -> bool {
    !ip.is_empty()
        && ip.split('.').count() == 4
        && !ip.starts_with("127.")
        && !ip.starts_with("169.254.")
        && !ip.starts_with("198.18.")
        && !ip.starts_with("198.19.")
        && ip != "0.0.0.0"
}

pub fn discover_local_ipv4_addresses() -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();

    // Quick outbound-route probe
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let s = addr.ip().to_string();
                if is_usable_lan_ip(&s) {
                    set.insert(s);
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue | Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } | Select-Object -ExpandProperty IPAddress",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let ip = line.trim();
                if is_usable_lan_ip(ip) {
                    set.insert(ip.to_string());
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(out) = Command::new("ifconfig").output() {
            let re = regex::Regex::new(r"inet\s+(\d+\.\d+\.\d+\.\d+)").unwrap();
            for cap in re.captures_iter(&String::from_utf8_lossy(&out.stdout)) {
                if let Some(m) = cap.get(1) {
                    let ip = m.as_str();
                    if is_usable_lan_ip(ip) {
                        set.insert(ip.to_string());
                    }
                }
            }
        }
    }

    let mut list: Vec<String> = set.into_iter().collect();
    list.sort_by(|a, b| ip_priority(a).cmp(&ip_priority(b)).then_with(|| a.cmp(b)));
    list
}

pub async fn get_local_sync_info(state: &Arc<SharedState>) -> LocalSyncInfo {
    let (code, port, accept) = {
        let mut settings = state.settings.lock().await;
        if settings.peer_sync.local_sync_code.trim().is_empty() {
            settings.peer_sync.local_sync_code = generate_sync_code();
            let _ = vault::save_settings(&settings);
        }
        (
            settings.peer_sync.local_sync_code.clone(),
            if settings.peer_sync.listen_port == 0 {
                3429
            } else {
                settings.peer_sync.listen_port
            },
            settings.peer_sync.accept_incoming,
        )
    };
    let addresses = tokio::task::spawn_blocking(discover_local_ipv4_addresses)
        .await
        .unwrap_or_default();
    let best_ip = addresses
        .first()
        .cloned()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let pairing_uri = format!("gravityhub://pair?addr={best_ip}:{port}&code={code}");
    LocalSyncInfo {
        sync_code: code,
        listen_port: port,
        accept_incoming: accept,
        addresses,
        pairing_uri,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncExchangePayload {
    pub sync_accounts: bool,
    pub sync_usage: bool,
    pub since_ts: i64,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
    #[serde(default)]
    pub deleted_emails: HashMap<String, i64>,
    #[serde(default)]
    pub usage: UsageSyncBundle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncExchangeResponse {
    pub accounts: Vec<AccountRecord>,
    #[serde(default)]
    pub deleted_emails: HashMap<String, i64>,
    pub usage: UsageSyncBundle,
    pub peer_total_accounts: usize,
    pub peer_total_events: usize,
}

async fn api_sync_ping(State(state): State<Arc<SharedState>>) -> (StatusCode, Json<Value>) {
    let accept = state.settings.lock().await.peer_sync.accept_incoming;
    if !accept {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "本机未开启多设备同步接收" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "app": "GravityHub", "protocol": "GHS1" })),
    )
}

async fn api_sync_exchange(
    State(state): State<Arc<SharedState>>,
    body: Bytes,
) -> Result<Vec<u8>, (StatusCode, String)> {
    let (accept, local_code) = {
        let s = state.settings.lock().await;
        (s.peer_sync.accept_incoming, s.peer_sync.local_sync_code.clone())
    };
    if !accept {
        return Err((
            StatusCode::FORBIDDEN,
            "对端未开启「允许其他设备同步连接」开关".to_string(),
        ));
    }
    if local_code.trim().is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            "对端尚未生成同步码".to_string(),
        ));
    }

    let req_payload: SyncExchangePayload = decrypt_and_decompress(&local_code, &body)
        .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;

    // 1. Snapshot local data after applying remote tombstones & healthy accounts
    let mut resp_accounts = Vec::new();
    let mut resp_deleted: HashMap<String, i64> = HashMap::new();
    let peer_total_accounts: usize;
    if req_payload.sync_accounts {
        let mut guard = state.vault.lock().await;
        let _ = vault::merge_deleted_tombstones(&mut guard, &req_payload.deleted_emails);
        for rec in req_payload.accounts {
            if is_healthy_account(&rec) && !vault::is_tombstoned(&guard, &rec.email, rec.added_at) {
                vault::upsert_account(&mut guard, rec);
            }
        }
        let _ = vault::save_vault(&guard);
        resp_accounts = guard
            .accounts
            .iter()
            .filter(|a| is_healthy_account(a))
            .cloned()
            .collect();
        resp_deleted = guard.deleted_emails.clone();
        peer_total_accounts = resp_accounts.len();
    } else {
        let guard = state.vault.lock().await;
        peer_total_accounts = guard.accounts.iter().filter(|a| is_healthy_account(a)).count();
    }

    // 2. Merge & export usage events + session attributions
    let mut resp_usage = UsageSyncBundle::default();
    let mut peer_total_events = 0usize;
    if req_payload.sync_usage {
        let incoming_usage = req_payload.usage;
        let since_ts = req_payload.since_ts;
        let (exported, total_after) = tokio::task::spawn_blocking(move || {
            let local_out = usage_tracker::export_usage_sync_bundle(since_ts)?;
            let (_, total) = usage_tracker::merge_usage_sync_bundle(&incoming_usage)?;
            Ok::<(UsageSyncBundle, usize), String>((local_out, total))
        })
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("合并用量任务失败: {e}")))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        resp_usage = exported;
        peer_total_events = total_after;
    }

    // Record last sync event timestamp on receiver side as well
    {
        let mut settings = state.settings.lock().await;
        settings.peer_sync.last_sync_at = Some(Utc::now().timestamp());
        settings.peer_sync.last_sync_summary = Some(format!(
            "收到对端双向同步（本机可用账号 {} 个，总请求记录 {} 条）",
            peer_total_accounts, peer_total_events
        ));
        let _ = vault::save_settings(&settings);
    }

    let resp = SyncExchangeResponse {
        accounts: resp_accounts,
        deleted_emails: resp_deleted,
        usage: resp_usage,
        peer_total_accounts,
        peer_total_events,
    };

    encrypt_and_compress(&local_code, &resp)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

/// Spawn isolated P2P sync HTTP listener on `0.0.0.0:{listen_port}` serving ONLY `/api/sync/*`.
/// Local sensitive endpoints on `127.0.0.1:3428` remain 100% unreachable from LAN.
pub fn spawn_peer_sync_server(state: Arc<SharedState>, port: u16) {
    let bind_port = if port == 0 { 3429 } else { port };
    crate::runtime::spawn(async move {
        let app = Router::new()
            .route("/api/sync/ping", get(api_sync_ping))
            .route("/api/sync/exchange", post(api_sync_exchange))
            .with_state(state)
            .merge(crate::family_server::build_embedded_family_router(false))
            .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
            .layer(CorsLayer::permissive());

        let addr = format!("0.0.0.0:{bind_port}");
        let mut bound = None;
        for _ in 0..30 {
            match tokio::net::TcpListener::bind(&addr).await {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        if let Some(listener) = bound {
            let _ = axum::serve(listener, app).await;
        }
    });
}

/// Normalize peer address (supports `100.x.x.x:3429`, `http://100.x.x.x:3429`, or `100.x.x.x` defaulting to `:3429`).
fn normalize_peer_url(addr: &str) -> Result<String, String> {
    let trimmed = addr.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("请先填写对端设备地址（如 192.168.1.8:3429 或粘贴配对链接）".to_string());
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains(':') {
        format!("http://{trimmed}")
    } else {
        format!("http://{trimmed}:3429")
    };
    Ok(format!("{with_scheme}/api/sync/exchange"))
}

pub fn generate_device_id() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("dev-{}", &id[..12])
}

fn derive_cloud_bucket_id(code: &str) -> Result<String, String> {
    let norm = canonical_code(code);
    if norm.len() < 8 {
        return Err("云端同步码无效（长度不足 8 位）".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(b"gravityhub-cloud-slot:");
    hasher.update(norm.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{:02x}", b));
    }
    Ok(hex)
}

fn is_private_or_local_url(url: &str) -> bool {
    let without_scheme = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host_port = without_scheme.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("").to_lowercase();
    host == "localhost"
        || host.starts_with("127.")
        || host.starts_with("100.")
        || host.starts_with("192.168.")
        || host.starts_with("10.")
        || host.starts_with("172.16.")
        || host.starts_with("172.17.")
        || host.starts_with("172.18.")
        || host.starts_with("172.19.")
        || host.starts_with("172.2")
        || host.starts_with("172.30.")
        || host.starts_with("172.31.")
        || host.ends_with(".local")
}

fn format_reqwest_err(e: &reqwest::Error) -> String {
    use std::error::Error;
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(src) = cur {
        parts.push(src.to_string());
        cur = src.source();
    }
    parts.join(" -> ")
}

#[cfg(target_os = "macos")]
pub(crate) fn detect_macos_remote_dns_proxy() -> Option<String> {
    // Prefer HTTP/HTTPS proxy (HTTP CONNECT sends hostname) or socks5h:// (remote DNS)
    // to avoid local DNS poisoning when macOS scutil has both HTTP and SOCKS enabled.
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                if let Some(rest) = trimmed.strip_prefix("socks5://") {
                    return Some(format!("socks5h://{rest}"));
                }
                return Some(trimmed.to_string());
            }
        }
    }
    let out = Command::new("scutil").arg("--proxy").output().ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let mut kv: HashMap<String, String> = HashMap::new();
    for line in txt.lines() {
        if let Some((k, v)) = line.split_once(':') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    if kv.get("HTTPSEnable").map(|s| s.as_str()) == Some("1") {
        if let (Some(h), Some(p)) = (kv.get("HTTPSProxy"), kv.get("HTTPSPort")) {
            if !h.is_empty() && !p.is_empty() {
                return Some(format!("http://{h}:{p}"));
            }
        }
    }
    if kv.get("HTTPEnable").map(|s| s.as_str()) == Some("1") {
        if let (Some(h), Some(p)) = (kv.get("HTTPProxy"), kv.get("HTTPPort")) {
            if !h.is_empty() && !p.is_empty() {
                return Some(format!("http://{h}:{p}"));
            }
        }
    }
    if kv.get("SOCKSEnable").map(|s| s.as_str()) == Some("1") {
        if let (Some(h), Some(p)) = (kv.get("SOCKSProxy"), kv.get("SOCKSPort")) {
            if !h.is_empty() && !p.is_empty() {
                return Some(format!("socks5h://{h}:{p}"));
            }
        }
    }
    None
}

fn build_sync_http_client(target_url: &str) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent("GravityHub/0.1")
        .timeout(std::time::Duration::from_secs(120));
    if is_private_or_local_url(target_url) {
        builder = builder.no_proxy();
    } else {
        #[cfg(target_os = "macos")]
        if let Some(proxy_url) = detect_macos_remote_dns_proxy() {
            if let Ok(p) = reqwest::Proxy::all(&proxy_url) {
                builder = builder.no_proxy().proxy(p);
            }
        }
    }
    builder
        .build()
        .map_err(|e| format!("创建同步客户端失败: {}", format_reqwest_err(&e)))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudDeviceSnapshot {
    pub device_id: String,
    pub updated_at: i64,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
    #[serde(default)]
    pub deleted_emails: HashMap<String, i64>,
    #[serde(default)]
    pub usage: UsageSyncBundle,
}

#[derive(Debug, Clone, Deserialize)]
struct CloudListResp {
    #[serde(default)]
    pub devices: Vec<CloudDeviceMeta>,
}

#[derive(Debug, Clone, Deserialize)]
struct CloudDeviceMeta {
    pub device_id: String,
    #[serde(default)]
    pub updated_at: i64,
}

fn compute_accounts_sig(accounts: &[AccountRecord], deleted: &HashMap<String, i64>) -> String {
    let mut sig_hasher = Sha256::new();
    for a in accounts {
        sig_hasher.update(a.email.as_bytes());
        sig_hasher.update(b":");
        sig_hasher.update(a.refresh_token.as_bytes());
        sig_hasher.update(b":");
        sig_hasher.update(a.totp_secret.as_deref().unwrap_or("").as_bytes());
        sig_hasher.update(b";");
    }
    let mut del_keys: Vec<(&String, &i64)> = deleted.iter().collect();
    del_keys.sort_by(|a, b| a.0.cmp(b.0));
    for (em, ts) in del_keys {
        sig_hasher.update(b"DEL:");
        sig_hasher.update(em.as_bytes());
        sig_hasher.update(b"=");
        sig_hasher.update(ts.to_string().as_bytes());
        sig_hasher.update(b";");
    }
    format!("{:x}", sig_hasher.finalize())
}

pub async fn should_poll_cloud_relay_auto(state: &Arc<SharedState>, now: i64) -> bool {
    let cfg = state.settings.lock().await.peer_sync.clone();
    let sync_code = cfg.cloud_sync_code.trim().to_string();
    let device_id = cfg.device_id.trim().to_string();
    if sync_code.is_empty() || device_id.is_empty() {
        return true;
    }
    let Ok(bucket_id) = derive_cloud_bucket_id(&sync_code) else {
        return true;
    };
    let key = format!("{bucket_id}:{device_id}");
    let prev = CLOUD_IDLE_WATERMARK
        .lock()
        .ok()
        .and_then(|m| m.get(&key).cloned());
    let Some((last_ts, prev_sig)) = prev else {
        return true;
    };
    if now.saturating_sub(last_ts) >= CLOUD_IDLE_POLL_INTERVAL_SECS {
        return true;
    }
    let acc_sig = if cfg.sync_accounts {
        let guard = state.vault.lock().await;
        let healthy: Vec<AccountRecord> = guard
            .accounts
            .iter()
            .filter(|a| is_healthy_account(a))
            .cloned()
            .collect();
        compute_accounts_sig(&healthy, &guard.deleted_emails)
    } else {
        String::new()
    };
    let (cnt, max_ts) = if cfg.sync_usage {
        tokio::task::spawn_blocking(usage_tracker::quick_usage_watermark)
            .await
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let cur_sig = format!("{acc_sig}|{cnt}|{max_ts}");
    cur_sig != prev_sig
}

/// Zero-knowledge Cloudflare Worker + KV encrypted relay sync (works over any internet connection,
/// even when peer devices are offline at different times; relay server only stores opaque AES-256-GCM blobs).
pub async fn run_cloud_relay_sync(
    state: &Arc<SharedState>,
    force_full_usage: bool,
) -> Result<String, String> {
    let Ok(_sync_guard) = CLOUD_SYNC_LOCK.try_lock() else {
        return Ok("云端同步已在执行中，已合并跳过重复请求".to_string());
    };
    let (cfg, device_id) = {
        let mut settings = state.settings.lock().await;
        let mut dirty = false;
        if settings.peer_sync.device_id.trim().is_empty() {
            settings.peer_sync.device_id = generate_device_id();
            dirty = true;
        }
        if settings.peer_sync.cloud_sync_code.trim().is_empty() {
            settings.peer_sync.cloud_sync_code = if !settings.peer_sync.local_sync_code.trim().is_empty() {
                settings.peer_sync.local_sync_code.clone()
            } else {
                generate_sync_code()
            };
            dirty = true;
        }
        if dirty {
            let _ = vault::save_settings(&settings);
        }
        (settings.peer_sync.clone(), settings.peer_sync.device_id.clone())
    };

    let relay_base = cfg.cloud_relay_url.trim().trim_end_matches('/').to_string();
    if relay_base.is_empty() {
        return Err("请先填写 Cloudflare 云端中继地址（例如 https://gravityhub-relay.<你的域名>.workers.dev）".to_string());
    }
    let sync_code = cfg.cloud_sync_code.trim().to_string();
    let bucket_id = derive_cloud_bucket_id(&sync_code)?;
    let client = build_sync_http_client(&relay_base)?;

    // 1. List other devices' encrypted slots under this anonymous bucket
    let list_url = format!("{relay_base}/v1/relay/{bucket_id}");
    let list_resp = client
        .get(&list_url)
        .send()
        .await
        .map_err(|e| format!("连接云端中继失败: {}", format_reqwest_err(&e)))?;
    if !list_resp.status().is_success() {
        let status = list_resp.status();
        let txt = list_resp.text().await.unwrap_or_default();
        return Err(format!("读取云端槽位失败 ({}): {}", status.as_u16(), txt));
    }
    let listed: CloudListResp = list_resp
        .json()
        .await
        .map_err(|e| format!("解析云端槽位列表失败: {e}"))?;

    let has_self_slot = listed.devices.iter().any(|d| d.device_id == device_id);
    let other_devices: Vec<CloudDeviceMeta> = listed
        .devices
        .into_iter()
        .filter(|d| d.device_id != device_id)
        .collect();

    let mut pulled_accounts = 0usize;
    let mut merged_events = 0usize;
    let mut synced_peers = 0usize;
    let mut skipped_unchanged_peers = 0usize;

    // 2. Pull & decrypt every peer device's snapshot and merge idempotently (skip unchanged updated_at)
    for dev in &other_devices {
        let peer_cache_key = format!("{bucket_id}:{}", dev.device_id);
        if !force_full_usage && dev.updated_at > 0 {
            if let Ok(seen) = CLOUD_SEEN_PEERS.lock() {
                if seen.get(&peer_cache_key).copied() == Some(dev.updated_at) {
                    synced_peers += 1;
                    skipped_unchanged_peers += 1;
                    continue;
                }
            }
        }
        let dev_url = format!("{relay_base}/v1/relay/{bucket_id}/{}", dev.device_id);
        let Ok(resp) = client.get(&dev_url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(blob) = resp.bytes().await else {
            continue;
        };
        let Ok(snap) = decrypt_and_decompress::<CloudDeviceSnapshot>(&sync_code, &blob) else {
            continue;
        };
        synced_peers += 1;

        if cfg.sync_accounts && (!snap.accounts.is_empty() || !snap.deleted_emails.is_empty()) {
            let mut guard = state.vault.lock().await;
            let _ = vault::merge_deleted_tombstones(&mut guard, &snap.deleted_emails);
            let existing: HashSet<String> = guard
                .accounts
                .iter()
                .map(|a| a.email.trim().to_lowercase())
                .collect();
            for rec in snap.accounts {
                if !is_healthy_account(&rec) {
                    continue;
                }
                if vault::is_tombstoned(&guard, &rec.email, rec.added_at) {
                    continue;
                }
                if !existing.contains(&rec.email.trim().to_lowercase()) {
                    pulled_accounts += 1;
                }
                vault::upsert_account(&mut guard, rec);
            }
            let _ = vault::save_vault(&guard);
        }

        let mut usage_merge_ok = true;
        if cfg.sync_usage && !snap.usage.events.is_empty() {
            let remote_usage = snap.usage;
            match tokio::task::spawn_blocking(move || usage_tracker::merge_usage_sync_bundle(&remote_usage))
                .await
            {
                Ok(Ok((chg, _))) => {
                    merged_events += chg;
                }
                _ => {
                    usage_merge_ok = false;
                }
            }
        }

        if usage_merge_ok && dev.updated_at > 0 {
            if let Ok(mut seen) = CLOUD_SEEN_PEERS.lock() {
                seen.insert(peer_cache_key, dev.updated_at);
            }
        }
    }

    // 3. Encrypt and upload local device snapshot only if local state changed (or no cloud slot yet)
    let (local_accounts, local_deleted): (Vec<AccountRecord>, HashMap<String, i64>) =
        if cfg.sync_accounts {
            let guard = state.vault.lock().await;
            (
                guard
                    .accounts
                    .iter()
                    .filter(|a| is_healthy_account(a))
                    .cloned()
                    .collect(),
                guard.deleted_emails.clone(),
            )
        } else {
            (Vec::new(), HashMap::new())
        };
    let local_usage = if cfg.sync_usage {
        crate::daemon::collect_usage_incremental_now(state, 10).await;
        tokio::task::spawn_blocking(|| usage_tracker::export_usage_sync_bundle(0))
            .await
            .map_err(|e| format!("导出本地用量失败: {e}"))??
    } else {
        UsageSyncBundle::default()
    };

    let total_local_events = local_usage.events.len();
    let total_local_accounts = local_accounts.len();
    let max_ev_ts = local_usage.events.iter().map(|e| e.1).max().unwrap_or(0);
    // Keep account signature identical to `should_poll_cloud_relay_auto` when account sync is disabled.
    let acc_sig = if cfg.sync_accounts {
        compute_accounts_sig(&local_accounts, &local_deleted)
    } else {
        String::new()
    };
    let local_sig = format!("{acc_sig}|{total_local_accounts}|{total_local_events}|{max_ev_ts}");
    let self_sig_key = format!("{bucket_id}:{device_id}");

    let now = Utc::now().timestamp();
    let prev_sig = CLOUD_LAST_UPLOAD_SIG
        .lock()
        .ok()
        .and_then(|m| m.get(&self_sig_key).cloned());
    let last_upload_at = CLOUD_LAST_UPLOAD_AT
        .lock()
        .ok()
        .and_then(|m| m.get(&self_sig_key).copied());

    let skip_reason = should_skip_cloud_upload(
        force_full_usage,
        has_self_slot,
        prev_sig.as_deref(),
        &local_sig,
        last_upload_at,
        now,
    );

    let upload_note = if let Some(reason) = skip_reason {
        reason.to_string()
    } else {
        let out_snap = CloudDeviceSnapshot {
            device_id: device_id.clone(),
            updated_at: now,
            accounts: local_accounts,
            deleted_emails: local_deleted,
            usage: local_usage,
        };
        let encrypted = encrypt_and_compress(&sync_code, &out_snap)?;
        let upload_kb = (encrypted.len() as f64) / 1024.0;

        let put_url = format!("{relay_base}/v1/relay/{bucket_id}/{device_id}");
        let put_resp = client
            .put(&put_url)
            .header("Content-Type", "application/octet-stream")
            .body(encrypted)
            .send()
            .await
            .map_err(|e| format!("上传加密快照到云端失败: {}", format_reqwest_err(&e)))?;
        if !put_resp.status().is_success() {
            let status = put_resp.status();
            let txt = put_resp.text().await.unwrap_or_default();
            return Err(format!("云端保存失败 ({}): {}", status.as_u16(), txt));
        }
        if let Ok(mut map) = CLOUD_LAST_UPLOAD_SIG.lock() {
            map.insert(self_sig_key.clone(), local_sig);
        }
        if let Ok(mut ts_map) = CLOUD_LAST_UPLOAD_AT.lock() {
            ts_map.insert(self_sig_key.clone(), now);
        }
        format!("已上传加密快照 ({upload_kb:.1} KB)")
    };
    let quick_wm = if cfg.sync_usage {
        tokio::task::spawn_blocking(usage_tracker::quick_usage_watermark)
            .await
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    if let Ok(mut wm_map) = CLOUD_IDLE_WATERMARK.lock() {
        wm_map.insert(
            self_sig_key,
            (now, format!("{acc_sig}|{}|{}", quick_wm.0, quick_wm.1)),
        );
    }
    persist_cloud_relay_state();

    let peer_note = if skipped_unchanged_peers > 0 {
        format!("发现 {synced_peers} 台关联设备（{skipped_unchanged_peers} 台无更新跳过下载）")
    } else {
        format!("发现 {synced_peers} 台关联设备")
    };
    let summary = format!(
        "云端加密同步完成：{}，新增账号 {} 个（本机可用 {} 个），合并请求 {} 条（本机共 {} 条），{}",
        peer_note, pulled_accounts, total_local_accounts, merged_events, total_local_events, upload_note
    );

    {
        let mut settings = state.settings.lock().await;
        settings.peer_sync.last_usage_sync_ts = now;
        settings.peer_sync.last_sync_at = Some(now);
        settings.peer_sync.last_sync_summary = Some(summary.clone());
        let _ = vault::save_settings(&settings);
    }

    *state.last_sync_event.lock().await = Some(format!(
        "{} 已完成云端加密同步",
        chrono::Local::now().format("%H:%M:%S")
    ));

    Ok(summary)
}

/// Execute one end-to-end encrypted bidirectional sync (dispatches to Cloud Relay or Direct P2P).
pub async fn run_peer_bidirectional_sync(
    state: &Arc<SharedState>,
    force_full_usage: bool,
) -> Result<String, String> {
    let cfg = state.settings.lock().await.peer_sync.clone();
    if cfg.sync_mode == "cloud" {
        return run_cloud_relay_sync(state, force_full_usage).await;
    }
    let url = normalize_peer_url(&cfg.peer_addr)?;
    let code = cfg.peer_sync_code.trim().to_string();
    if code.is_empty() {
        return Err("请先填写对端同步码（可从对端「设置 → 多设备同步」复制配对链接）".to_string());
    }

    let since_ts = if force_full_usage || cfg.last_usage_sync_ts <= 0 {
        0
    } else {
        (cfg.last_usage_sync_ts - 3600).max(0)
    };

    let (local_healthy_accounts, local_deleted_emails): (Vec<AccountRecord>, HashMap<String, i64>) =
        if cfg.sync_accounts {
            let guard = state.vault.lock().await;
            (
                guard
                    .accounts
                    .iter()
                    .filter(|a| is_healthy_account(a))
                    .cloned()
                    .collect(),
                guard.deleted_emails.clone(),
            )
        } else {
            (Vec::new(), HashMap::new())
        };

    let local_usage = if cfg.sync_usage {
        crate::daemon::collect_usage_incremental_now(state, 10).await;
        tokio::task::spawn_blocking(move || usage_tracker::export_usage_sync_bundle(since_ts))
            .await
            .map_err(|e| format!("导出本地用量失败: {e}"))??
    } else {
        UsageSyncBundle::default()
    };

    let sent_events = local_usage.events.len();
    let payload = SyncExchangePayload {
        sync_accounts: cfg.sync_accounts,
        sync_usage: cfg.sync_usage,
        since_ts,
        accounts: local_healthy_accounts,
        deleted_emails: local_deleted_emails,
        usage: local_usage,
    };

    let encrypted_req = encrypt_and_compress(&code, &payload)?;

    let client = build_sync_http_client(&url)?;

    let resp = client
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .body(encrypted_req)
        .send()
        .await
        .map_err(|e| format!("连接对端设备失败（请确认对端在线且已开启接收开关）: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let err_txt = resp.text().await.unwrap_or_default();
        return Err(format!("对端拒绝同步 ({}): {}", status.as_u16(), err_txt));
    }

    let resp_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取对端同步响应失败: {e}"))?;
    let resp_payload: SyncExchangeResponse = decrypt_and_decompress(&code, &resp_bytes)?;

    let mut pulled_new_accounts = 0usize;
    let mut local_total_healthy = 0usize;
    if cfg.sync_accounts {
        let mut guard = state.vault.lock().await;
        let _ = vault::merge_deleted_tombstones(&mut guard, &resp_payload.deleted_emails);
        let existing: HashSet<String> = guard
            .accounts
            .iter()
            .map(|a| a.email.trim().to_lowercase())
            .collect();
        for rec in resp_payload.accounts {
            if !is_healthy_account(&rec) {
                continue;
            }
            if vault::is_tombstoned(&guard, &rec.email, rec.added_at) {
                continue;
            }
            if !existing.contains(&rec.email.trim().to_lowercase()) {
                pulled_new_accounts += 1;
            }
            vault::upsert_account(&mut guard, rec);
        }
        vault::save_vault(&guard)?;
        local_total_healthy = guard.accounts.iter().filter(|a| is_healthy_account(a)).count();
    }

    let mut merged_usage_changes = 0usize;
    let mut local_total_events = 0usize;
    if cfg.sync_usage {
        let remote_usage = resp_payload.usage;
        let (chg, tot) =
            tokio::task::spawn_blocking(move || usage_tracker::merge_usage_sync_bundle(&remote_usage))
                .await
                .map_err(|e| format!("合并远端用量失败: {e}"))??;
        merged_usage_changes = chg;
        local_total_events = tot;
    }

    let now = Utc::now().timestamp();
    let summary = format!(
        "双向同步完成：新增账号 {} 个（双端可用 {} / {}），合并请求记录 {} 条（发送 {} 条，本机共 {} 条 / 对端 {} 条）",
        pulled_new_accounts,
        local_total_healthy,
        resp_payload.peer_total_accounts,
        merged_usage_changes,
        sent_events,
        local_total_events,
        resp_payload.peer_total_events,
    );

    {
        let mut settings = state.settings.lock().await;
        if cfg.sync_usage {
            settings.peer_sync.last_usage_sync_ts = now;
        }
        settings.peer_sync.last_sync_at = Some(now);
        settings.peer_sync.last_sync_summary = Some(summary.clone());
        let _ = vault::save_settings(&settings);
    }

    *state.last_sync_event.lock().await = Some(format!(
        "{} 已完成多设备双向同步",
        chrono::Local::now().format("%H:%M:%S")
    ));

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cloud_relay_auto_upload_min_interval_guard() {
        assert_eq!(CLOUD_MIN_AUTO_UPLOAD_INTERVAL_SECS, 1800);
        assert_eq!(CLOUD_IDLE_POLL_INTERVAL_SECS, 21600);
        // Same signature -> always skipped when not forced and slot exists
        assert!(should_skip_cloud_upload(false, true, Some("sig1"), "sig1", Some(100), 5000).is_some());
        // Different signature within 30m -> skipped to protect Cloudflare KV write quota
        assert!(should_skip_cloud_upload(false, true, Some("sig1"), "sig2", Some(1000), 2500).is_some());
        // Different signature after 30m -> allowed
        assert!(should_skip_cloud_upload(false, true, Some("sig1"), "sig2", Some(1000), 2800).is_none());
        // Missing cloud slot or forced manual full sync -> always allowed
        assert!(should_skip_cloud_upload(false, false, Some("sig1"), "sig1", Some(1000), 1005).is_none());
        assert!(should_skip_cloud_upload(true, true, Some("sig1"), "sig1", Some(1000), 1005).is_none());
    }
}
