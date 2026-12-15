use crate::paths;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandaloneTotpItem {
    pub id: String,
    pub name: String,
    pub issuer: String,
    pub secret: String,
    pub backup_codes: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct TotpStoreData {
    version: u32,
    items: Vec<StandaloneTotpItem>,
}

fn totp_file() -> PathBuf {
    paths::gravityhub_dir().join("totp_vault.enc")
}

fn load_key() -> Result<[u8; 32], String> {
    let key_path = paths::vault_key_file();
    if key_path.exists() {
        let raw = fs::read_to_string(&key_path).map_err(|e| format!("读取密钥失败: {e}"))?;
        let bytes = B64
            .decode(raw.trim())
            .map_err(|e| format!("解码密钥失败: {e}"))?;
        if bytes.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(arr);
        }
    }
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    fs::write(&key_path, B64.encode(key)).map_err(|e| format!("写入密钥失败: {e}"))?;
    Ok(key)
}

fn load_store() -> Result<TotpStoreData, String> {
    let p = totp_file();
    if !p.exists() {
        return Ok(TotpStoreData {
            version: 1,
            items: Vec::new(),
        });
    }
    let key = load_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化加密器失败: {e}"))?;
    let raw = fs::read(&p).map_err(|e| format!("读取 2FA 库失败: {e}"))?;
    if raw.len() < 13 {
        return Err("2FA 加密文件长度异常".to_string());
    }
    let nonce = Nonce::from_slice(&raw[..12]);
    let pt = cipher
        .decrypt(nonce, &raw[12..])
        .map_err(|e| format!("解密 2FA 库失败: {e}"))?;
    serde_json::from_slice(&pt).map_err(|e| format!("解析 2FA 库失败: {e}"))
}

fn save_store(data: &TotpStoreData) -> Result<(), String> {
    let key = load_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("初始化加密器失败: {e}"))?;
    let pt = serde_json::to_vec(data).map_err(|e| format!("序列化 2FA 库失败: {e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, pt.as_ref())
        .map_err(|e| format!("加密 2FA 库失败: {e}"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    let p = totp_file();
    let tmp = p.with_extension("enc.tmp");
    fs::write(&tmp, &out).map_err(|e| format!("写入临时 2FA 库失败: {e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("保存 2FA 库失败: {e}"))?;
    Ok(())
}

pub fn list_items() -> Result<Vec<StandaloneTotpItem>, String> {
    Ok(load_store()?.items)
}

pub fn add_or_update_item(
    name: String,
    issuer: String,
    secret: String,
    backup_codes: String,
) -> Result<StandaloneTotpItem, String> {
    let clean_name = name.trim().to_string();
    let clean_secret = secret.trim().to_string();
    if clean_name.is_empty() || clean_secret.is_empty() {
        return Err("请填写名称与 2FA 密钥".to_string());
    }
    let mut store = load_store()?;
    let item = StandaloneTotpItem {
        id: Uuid::new_v4().to_string(),
        name: clean_name,
        issuer: issuer.trim().to_string(),
        secret: clean_secret,
        backup_codes: backup_codes.trim().to_string(),
        created_at: Utc::now().timestamp(),
    };
    store.items.insert(0, item.clone());
    save_store(&store)?;
    Ok(item)
}

pub fn delete_item(id: &str) -> Result<(), String> {
    let mut store = load_store()?;
    store.items.retain(|i| i.id != id);
    save_store(&store)
}
