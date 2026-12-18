use crate::models::AccountRecord;
use crate::paths;
#[cfg(any(target_os = "macos", test))]
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{Duration, Utc};
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

#[cfg(any(target_os = "macos", test))]
const GO_KEYRING_B64_PREFIX: &str = "go-keyring-base64:";

/// 将 OAuth JSON payload 编码为 `zalando/go-keyring` 在 macOS Keychain 中使用的
/// `go-keyring-base64:<base64>` 格式，避免多行/长 JSON 被 `security` 自动转为 HEX 乱码。
#[cfg(any(target_os = "macos", test))]
pub fn encode_go_keyring_secret(payload: &str) -> String {
    format!("{GO_KEYRING_B64_PREFIX}{}", B64.encode(payload.as_bytes()))
}

#[cfg(any(target_os = "macos", test))]
fn try_decode_hex_utf8(s: &str) -> Option<String> {
    if s.is_empty() || s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.chunks_exact(2) {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    String::from_utf8(out).ok()
}

/// 解码 macOS Keychain 返回值：兼容 `go-keyring-base64:` 前缀、十六进制 HEX 编码以及明文 JSON。
#[cfg(any(target_os = "macos", test))]
pub fn decode_go_keyring_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(b64) = trimmed.strip_prefix(GO_KEYRING_B64_PREFIX) {
        if let Ok(bytes) = B64.decode(b64.trim()) {
            if let Ok(text) = String::from_utf8(bytes) {
                return text;
            }
        }
    }
    if let Some(hex_text) = try_decode_hex_utf8(trimmed) {
        let hex_trimmed = hex_text.trim();
        if let Some(b64) = hex_trimmed.strip_prefix(GO_KEYRING_B64_PREFIX) {
            if let Ok(bytes) = B64.decode(b64.trim()) {
                if let Ok(text) = String::from_utf8(bytes) {
                    return text;
                }
            }
        }
        return hex_text;
    }
    trimmed.to_string()
}

/// Build the exact UTF-8 JSON payload expected by Antigravity 2.0 (both Windows Credential Manager
/// `gemini:antigravity` and `jetski-standalone-oauth-token` / `antigravity-oauth-token` files).
pub fn build_antigravity_oauth_payload(account: &AccountRecord, access_token: &str) -> String {
    let payload = build_antigravity_oauth_value(account, access_token);
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
}

/// Compact single-line JSON variant used when syncing to OS credential stores (Windows Generic
/// Credential has a strict 2560-byte blob limit enforced by both Windows and Orca).
pub fn build_compact_antigravity_oauth_payload(
    account: &AccountRecord,
    access_token: &str,
) -> String {
    let payload = build_antigravity_oauth_value(account, access_token);
    serde_json::to_string(&payload).unwrap_or_else(|_| payload.to_string())
}

fn build_antigravity_oauth_value(account: &AccountRecord, access_token: &str) -> serde_json::Value {
    let expiry = account
        .expiry
        .clone()
        .unwrap_or_else(|| {
            (Utc::now() + Duration::seconds(3500))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        });
    let id_token = account.id_token.clone().unwrap_or_default();
    json!({
        "token": {
            "access_token": access_token,
            "token_type": "Bearer",
            "refresh_token": account.refresh_token,
            "expiry": expiry
        },
        "auth_method": "consumer",
        "id_token": id_token
    })
}

/// Path to `~/.gemini/antigravity-cli/antigravity-oauth-token` for the real user home.
pub fn primary_cli_token_file() -> std::path::PathBuf {
    paths::real_home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token")
}

/// Read `~/.gemini/antigravity-cli/antigravity-oauth-token` if present.
pub fn read_primary_cli_token_file() -> Option<String> {
    std::fs::read_to_string(primary_cli_token_file()).ok()
}

/// Restore or remove `~/.gemini/antigravity-cli/antigravity-oauth-token` after a temporary sync.
pub fn restore_primary_cli_token_file(original: Option<&str>) {
    let p = primary_cli_token_file();
    match original {
        Some(text) => {
            let _ = write_token_file_in_place(&p, text);
        }
        None => {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Write ONLY `~/.gemini/antigravity-cli/antigravity-oauth-token` (cleaning any unified shadow marker
/// under `antigravity-cli`) without touching desktop windows or the OS keyring.
pub fn write_primary_cli_token_only(payload: &str) -> Result<(), String> {
    let cli_unified = paths::real_home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token-unified");
    if cli_unified.exists() {
        let _ = std::fs::remove_file(&cli_unified);
    }
    write_token_file_in_place(&primary_cli_token_file(), payload)
}

/// Remove Antigravity 2.40+ unified token & session marker files under `home_dir/.gemini`
/// so legacy desktop OAuth credentials (`<legacy-desktop-client-id>`) take effect cleanly without being
/// shadowed by a stale unified session from an earlier manual sign-in.
pub fn clear_home_unified_tokens(home_dir: &Path) {
    let g = home_dir.join(".gemini");
    for rel in [
        "jetski-standalone-oauth-token-unified",
        "jetski-standalone-oauth-token-unified-session",
        "antigravity-unified-session",
        "antigravity-cli/antigravity-oauth-token-unified",
    ] {
        let p = g.join(rel);
        if p.exists() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Write both `jetski-standalone-oauth-token` (Desktop App 2.0) and
/// `antigravity-cli/antigravity-oauth-token` (agy CLI) in-place under `home_dir`,
/// after clearing any stale Antigravity 2.40+ unified token/session shadow files.
pub fn write_home_tokens_in_place(home_dir: &Path, payload: &str) -> Result<(), String> {
    clear_home_unified_tokens(home_dir);
    let p1 = home_dir
        .join(".gemini")
        .join("jetski-standalone-oauth-token");
    let p2 = home_dir
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token");
    write_token_file_in_place(&p1, payload)?;
    let _ = write_token_file_in_place(&p2, payload);
    Ok(())
}

/// Write UTF-8 JSON IN-PLACE (preserving file inode/handle) so running Antigravity slots
/// detect the file modification and perform zero-restart hot account switching.
pub fn write_token_file_in_place(path: &Path, payload: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建 token 目录失败: {e}"))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| format!("打开 token 文件失败: {e}"))?;
    file.write_all(payload.as_bytes())
        .map_err(|e| format!("写入 token 文件失败: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("刷盘 token 文件失败: {e}"))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn read_windows_generic_credential(target_name: &str) -> Result<Option<String>, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let target: Vec<u16> = format!("{target_name}\0").encode_utf16().collect();
    let mut pcred: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut pcred) };
    if ok == 0 || pcred.is_null() {
        return Ok(None);
    }
    let result = unsafe {
        let cred = &*pcred;
        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            None
        } else {
            let slice =
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            String::from_utf8(slice.to_vec()).ok()
        }
    };
    unsafe { CredFree(pcred as *const core::ffi::c_void) };
    Ok(result)
}

#[cfg(target_os = "windows")]
fn write_windows_generic_credential(
    target_name: &str,
    user_name: &str,
    payload: &str,
) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let mut target: Vec<u16> = format!("{target_name}\0").encode_utf16().collect();
    let mut user: Vec<u16> = format!("{user_name}\0").encode_utf16().collect();
    let mut blob = payload.as_bytes().to_vec();

    let cred = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: unsafe { std::mem::zeroed() },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user.as_mut_ptr(),
    };

    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(format!("CredWriteW 写入 {target_name} 失败 (code={err})"));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn delete_windows_generic_credential(target_name: &str) {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let target: Vec<u16> = format!("{target_name}\0").encode_utf16().collect();
    unsafe {
        let _ = CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
}

/// Read Antigravity 2.40+ unified OS credential (`gemini:antigravity-unified`), if present.
#[cfg(target_os = "windows")]
pub fn read_primary_unified_credential() -> Result<Option<String>, String> {
    read_windows_generic_credential("gemini:antigravity-unified")
}

#[cfg(target_os = "macos")]
pub fn read_primary_unified_credential() -> Result<Option<String>, String> {
    let out = std::process::Command::new("security")
        .args([
            "find-generic-password",
            "-s",
            "gemini",
            "-a",
            "antigravity-unified",
            "-w",
        ])
        .output()
        .map_err(|e| format!("调用 macOS Keychain 失败: {e}"))?;
    if out.status.success() {
        let raw = String::from_utf8_lossy(&out.stdout);
        let decoded = decode_go_keyring_secret(&raw);
        if !decoded.trim().is_empty() {
            return Ok(Some(decoded));
        }
    }
    Ok(None)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn read_primary_unified_credential() -> Result<Option<String>, String> {
    Ok(None)
}

/// Delete Antigravity 2.40+ unified OS credential (`gemini:antigravity-unified`).
#[cfg(target_os = "windows")]
pub fn delete_primary_unified_credential() {
    delete_windows_generic_credential("gemini:antigravity-unified");
}

#[cfg(target_os = "macos")]
pub fn delete_primary_unified_credential() {
    let _ = std::process::Command::new("security")
        .args([
            "delete-generic-password",
            "-s",
            "gemini",
            "-a",
            "antigravity-unified",
        ])
        .output();
    let _ = std::process::Command::new("security")
        .args(["delete-generic-password", "-s", "gemini:antigravity-unified"])
        .output();
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn delete_primary_unified_credential() {}

/// Restore Antigravity 2.40+ unified OS credential (used by Orca sync snapshot restore).
#[cfg(target_os = "windows")]
pub fn write_primary_unified_credential(payload: &str) -> Result<(), String> {
    write_windows_generic_credential("gemini:antigravity-unified", "antigravity-unified", payload)
}

#[cfg(target_os = "macos")]
pub fn write_primary_unified_credential(payload: &str) -> Result<(), String> {
    let encoded = encode_go_keyring_secret(payload);
    delete_primary_unified_credential();
    let out = std::process::Command::new("security")
        .args([
            "add-generic-password",
            "-a",
            "antigravity-unified",
            "-s",
            "gemini",
            "-w",
            &encoded,
            "-A",
        ])
        .output()
        .map_err(|e| format!("还原 macOS Keychain unified 凭据失败: {e}"))?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("还原 macOS Keychain unified 凭据失败: {detail}"));
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn write_primary_unified_credential(_payload: &str) -> Result<(), String> {
    Ok(())
}

/// Read ONLY the legacy primary OS credential (`gemini:antigravity`) without unified fallback.
#[cfg(target_os = "windows")]
pub fn read_primary_legacy_credential() -> Result<Option<String>, String> {
    read_windows_generic_credential("gemini:antigravity")
}

#[cfg(target_os = "macos")]
pub fn read_primary_legacy_credential() -> Result<Option<String>, String> {
    let out = std::process::Command::new("security")
        .args(["find-generic-password", "-s", "gemini", "-a", "antigravity", "-w"])
        .output()
        .map_err(|e| format!("调用 macOS Keychain 失败: {e}"))?;
    if out.status.success() {
        let raw = String::from_utf8_lossy(&out.stdout);
        let decoded = decode_go_keyring_secret(&raw);
        if !decoded.trim().is_empty() {
            return Ok(Some(decoded));
        }
    }
    Ok(None)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn read_primary_legacy_credential() -> Result<Option<String>, String> {
    Ok(None)
}

/// Read the effective official Antigravity primary credential matching Antigravity 2.40+ precedence:
/// checks `gemini:antigravity-unified` first, then falls back to legacy `gemini:antigravity`.
#[cfg(target_os = "windows")]
pub fn read_primary_credential() -> Result<Option<String>, String> {
    if let Ok(Some(unified)) = read_primary_unified_credential() {
        if !unified.trim().is_empty() {
            return Ok(Some(unified));
        }
    }
    read_primary_legacy_credential()
}

#[cfg(target_os = "macos")]
pub fn read_primary_credential() -> Result<Option<String>, String> {
    if let Ok(Some(unified)) = read_primary_unified_credential() {
        if !unified.trim().is_empty() {
            return Ok(Some(unified));
        }
    }
    if let Ok(Some(legacy)) = read_primary_legacy_credential() {
        if !legacy.trim().is_empty() {
            return Ok(Some(legacy));
        }
    }
    // 兼容回退：若主 Keychain 暂不可读，回退读取本地 standalone token 文件（同样优先 unified）
    let unified_file = paths::real_home_dir()
        .join(".gemini")
        .join("jetski-standalone-oauth-token-unified");
    if unified_file.exists() {
        if let Ok(text) = std::fs::read_to_string(&unified_file) {
            if !text.trim().is_empty() {
                return Ok(Some(text));
            }
        }
    }
    let fallback_path = paths::primary_oauth_token_file();
    if fallback_path.exists() {
        if let Ok(text) = std::fs::read_to_string(&fallback_path) {
            if !text.trim().is_empty() {
                return Ok(Some(text));
            }
        }
    }
    Ok(None)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn read_primary_credential() -> Result<Option<String>, String> {
    for p in [primary_cli_token_file(), paths::primary_oauth_token_file()] {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if !raw.trim().is_empty() {
                return Ok(Some(raw));
            }
        }
    }
    Ok(None)
}

/// Switch official Antigravity primary desktop App account (standalone, zero Cockpit dependency):
/// 1. Clears any stale Antigravity 2.40+ unified credential (`gemini:antigravity-unified` + session flags);
/// 2. Writes UTF-8 JSON to Windows Credential Manager `gemini:antigravity` (or macOS Keychain);
/// 3. Also updates `~/.gemini/jetski-standalone-oauth-token` and CLI token in-place.
#[cfg(target_os = "windows")]
pub fn write_primary_credential(payload: &str) -> Result<(), String> {
    delete_primary_unified_credential();
    write_windows_generic_credential("gemini:antigravity", "antigravity", payload)?;
    // Mirror to primary standalone & CLI token files (and clean any unified shadow files)
    let _ = write_home_tokens_in_place(&paths::real_home_dir(), payload);
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn write_primary_credential(payload: &str) -> Result<(), String> {
    // 1. 清理 unified 凭据与标志文件，并更新 standalone & CLI token 文件
    delete_primary_unified_credential();
    let _ = write_home_tokens_in_place(&paths::real_home_dir(), payload);

    // 2. 编码为 zalando/go-keyring 原生支持的 go-keyring-base64: 格式（避免多行 JSON 变 HEX）
    let encoded = encode_go_keyring_secret(payload);

    // 3. 先删除旧项（避开覆盖官方 Antigravity 创建条目时的 ACL 拒绝/弹窗冲突），顺手清掉旧版错误服务名残留
    let _ = std::process::Command::new("security")
        .args(["delete-generic-password", "-s", "gemini", "-a", "antigravity"])
        .output();
    let _ = std::process::Command::new("security")
        .args(["delete-generic-password", "-s", "gemini:antigravity"])
        .output();

    // 4. 写入官方服务名 service="gemini", account="antigravity"，加 -A 防止升级重签名后反复弹系统密码框
    let out = std::process::Command::new("security")
        .args([
            "add-generic-password",
            "-a",
            "antigravity",
            "-s",
            "gemini",
            "-w",
            &encoded,
            "-A",
        ])
        .output()
        .map_err(|e| format!("写入 macOS Keychain 失败: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!(
            "macOS Keychain 更新 gemini/antigravity 失败 (exit={}): {}",
            out.status.code().unwrap_or(-1),
            detail
        ));
    }
    Ok(())
}

/// Write ONLY the OS keyring (`gemini:antigravity`) and `~/.gemini/antigravity-cli/antigravity-oauth-token`
/// without touching `~/.gemini/jetski-standalone-oauth-token`. Used during Orca native account sync so running
/// Antigravity Desktop primary windows are not disturbed.
#[cfg(target_os = "windows")]
pub fn write_primary_credential_store_only(payload: &str) -> Result<(), String> {
    if payload.len() > 2560 {
        return Err(format!(
            "凭据长度为 {} 字节，超过 Windows 凭据管理器 2560 字节上限",
            payload.len()
        ));
    }
    delete_primary_unified_credential();
    write_windows_generic_credential("gemini:antigravity", "antigravity", payload)?;
    let _ = write_token_file_in_place(&primary_cli_token_file(), payload);
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn write_primary_credential_store_only(payload: &str) -> Result<(), String> {
    delete_primary_unified_credential();
    let _ = write_token_file_in_place(&primary_cli_token_file(), payload);
    let encoded = encode_go_keyring_secret(payload);
    let _ = std::process::Command::new("security")
        .args(["delete-generic-password", "-s", "gemini", "-a", "antigravity"])
        .output();
    let out = std::process::Command::new("security")
        .args([
            "add-generic-password",
            "-a",
            "antigravity",
            "-s",
            "gemini",
            "-w",
            &encoded,
            "-A",
        ])
        .output()
        .map_err(|e| format!("写入 macOS Keychain 失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!(
            "macOS Keychain 更新 gemini/antigravity 失败 (exit={}): {}",
            out.status.code().unwrap_or(-1),
            detail
        ));
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn write_primary_credential_store_only(payload: &str) -> Result<(), String> {
    write_token_file_in_place(&primary_cli_token_file(), payload)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn write_primary_credential(payload: &str) -> Result<(), String> {
    write_token_file_in_place(&paths::primary_oauth_token_file(), payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_go_keyring_base64_roundtrip_and_hex_decoding() {
        let sample_json = "{\n  \"token\": {\n    \"access_token\": \"ya29.abc\",\n    \"refresh_token\": \"1//xyz\"\n  },\n  \"auth_method\": \"consumer\"\n}";
        let encoded = encode_go_keyring_secret(sample_json);
        assert!(encoded.starts_with("go-keyring-base64:"));
        assert!(!encoded.contains('\n'), "编码后不得包含换行符，避免触发 macOS security HEX 转码");

        let decoded = decode_go_keyring_secret(&encoded);
        assert_eq!(decoded, sample_json);

        // 模拟 macOS security 直接输出十六进制 HEX 编码的 JSON
        let hex_json: String = sample_json.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode_go_keyring_secret(&hex_json), sample_json);

        // 模拟 macOS security 输出 HEX 包裹的 go-keyring-base64:
        let hex_wrapped_b64: String = encoded.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode_go_keyring_secret(&hex_wrapped_b64), sample_json);
    }

    #[test]
    fn test_write_home_tokens_clears_stale_unified_shadow_files() {
        let tmp = std::env::temp_dir().join(format!(
            "gh_unified_clear_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let g = tmp.join(".gemini");
        let cli = g.join("antigravity-cli");
        std::fs::create_dir_all(&cli).unwrap();
        let u1 = g.join("jetski-standalone-oauth-token-unified");
        let u2 = g.join("jetski-standalone-oauth-token-unified-session");
        let u3 = g.join("antigravity-unified-session");
        let u4 = cli.join("antigravity-oauth-token-unified");
        for p in [&u1, &u2, &u3, &u4] {
            std::fs::write(p, b"stale-unified").unwrap();
            assert!(p.exists());
        }

        let payload = r#"{"token":{"access_token":"a","refresh_token":"1//r"},"auth_method":"consumer"}"#;
        write_home_tokens_in_place(&tmp, payload).unwrap();

        for p in [&u1, &u2, &u3, &u4] {
            assert!(!p.exists(), "stale unified file {:?} should be removed on switch", p);
        }
        assert_eq!(
            std::fs::read_to_string(g.join("jetski-standalone-oauth-token")).unwrap(),
            payload
        );
        assert_eq!(
            std::fs::read_to_string(cli.join("antigravity-oauth-token")).unwrap(),
            payload
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
