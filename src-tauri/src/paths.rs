use std::path::PathBuf;

/// Returns the true user home directory even when GravityHub is launched from inside
/// an Antigravity slot sub-window where USERPROFILE points to `.antigravity_instances/slot-N/home`.
pub fn real_home_dir() -> PathBuf {
    let raw = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let s = raw.to_string_lossy();
    let lower = s.to_lowercase();
    if let Some(idx) = lower.find("\\.antigravity_instances\\") {
        return PathBuf::from(&s[..idx]);
    }
    if let Some(idx) = lower.find("/.antigravity_instances/") {
        return PathBuf::from(&s[..idx]);
    }
    raw
}

pub fn gravityhub_dir() -> PathBuf {
    let dir = real_home_dir().join(".gravityhub");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn vault_file() -> PathBuf {
    gravityhub_dir().join("vault.enc")
}

pub fn vault_key_file() -> PathBuf {
    gravityhub_dir().join("vault.key")
}

pub fn config_file() -> PathBuf {
    gravityhub_dir().join("config.json")
}

pub fn usage_db_file() -> PathBuf {
    gravityhub_dir().join("usage.db")
}

pub fn family_config_file() -> PathBuf {
    gravityhub_dir().join("family.json")
}

pub fn family_lock_state_file() -> PathBuf {
    gravityhub_dir().join("family_lock_state.json")
}

pub fn family_board_cache_file() -> PathBuf {
    gravityhub_dir().join("family_board_cache.json")
}

pub fn family_sync_budget_file() -> PathBuf {
    gravityhub_dir().join("family_sync_budget.json")
}

pub fn family_server_db_file() -> PathBuf {
    gravityhub_dir().join("family_server.db")
}

pub fn model_catalog_file() -> PathBuf {
    gravityhub_dir().join("model_catalog.json")
}

pub fn model_prices_file() -> PathBuf {
    gravityhub_dir().join("model_prices.json")
}

pub fn instances_root_dir() -> PathBuf {
    let dir = real_home_dir().join(".antigravity_instances");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn antigravity_conversations_dir() -> PathBuf {
    real_home_dir().join(".gemini").join("antigravity").join("conversations")
}

pub fn primary_oauth_token_file() -> PathBuf {
    real_home_dir().join(".gemini").join("jetski-standalone-oauth-token")
}

#[cfg(any(target_os = "macos", test))]
pub fn macos_antigravity_exe_candidates() -> Vec<PathBuf> {
    let home = real_home_dir();
    vec![
        PathBuf::from("/Applications/Antigravity.app/Contents/MacOS/Antigravity"),
        home.join("Applications/Antigravity.app/Contents/MacOS/Antigravity"),
        PathBuf::from("/Applications/Antigravity.app/Contents/MacOS/Electron"),
        home.join("Applications/Antigravity.app/Contents/MacOS/Electron"),
    ]
}

pub fn detect_antigravity_exe() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(&local).join("Programs").join("Antigravity").join("Antigravity.exe"));
        }
        let home = real_home_dir();
        candidates.push(home.join("AppData").join("Local").join("Programs").join("Antigravity").join("Antigravity.exe"));
        candidates.push(PathBuf::from(r"C:\Program Files\Antigravity\Antigravity.exe"));
        for p in candidates {
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        for p in macos_antigravity_exe_candidates() {
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

fn sanitize_semver_like(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && trimmed.chars().any(|c| c.is_ascii_digit())
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(crate) fn extract_version_from_asar(asar_path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(asar_path).ok()?;
    let mut prefix = [0u8; 16];
    file.read_exact(&mut prefix).ok()?;
    let header_size = u32::from_le_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]) as u64;
    let json_size = u32::from_le_bytes([prefix[12], prefix[13], prefix[14], prefix[15]]) as usize;
    if json_size == 0 || json_size > 16 * 1024 * 1024 {
        return None;
    }
    let mut header_buf = vec![0u8; json_size];
    file.read_exact(&mut header_buf).ok()?;
    let header: serde_json::Value = serde_json::from_slice(&header_buf).ok()?;
    let pkg_meta = header.get("files")?.get("package.json")?;
    let offset: u64 = match pkg_meta.get("offset")? {
        serde_json::Value::String(s) => s.parse().ok()?,
        serde_json::Value::Number(n) => n.as_u64()?,
        _ => return None,
    };
    let size = pkg_meta.get("size")?.as_u64()? as usize;
    if size == 0 || size > 512 * 1024 {
        return None;
    }
    let data_start = 8u64.checked_add(header_size)?.checked_add(offset)?;
    file.seek(SeekFrom::Start(data_start)).ok()?;
    let mut pkg_buf = vec![0u8; size];
    file.read_exact(&mut pkg_buf).ok()?;
    let pkg: serde_json::Value = serde_json::from_slice(&pkg_buf).ok()?;
    pkg.get("version")
        .and_then(|v| v.as_str())
        .and_then(sanitize_semver_like)
}

/// Dynamically read the installed Antigravity Desktop version from `resources/app.asar`
/// (or unpacked `resources/app/package.json`) with zero subprocess overhead.
pub fn detect_antigravity_version() -> Option<String> {
    let exe = detect_antigravity_exe()?;
    let mut resource_dirs: Vec<PathBuf> = Vec::new();
    if let Some(exe_dir) = exe.parent() {
        resource_dirs.push(exe_dir.join("resources"));
        if let Some(contents_dir) = exe_dir.parent() {
            resource_dirs.push(contents_dir.join("Resources"));
        }
    }
    for res_dir in resource_dirs {
        let asar = res_dir.join("app.asar");
        if asar.is_file() {
            if let Some(v) = extract_version_from_asar(&asar) {
                return Some(v);
            }
        }
        let unpacked_pkg = res_dir.join("app").join("package.json");
        if unpacked_pkg.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&unpacked_pkg) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(v) = val
                        .get("version")
                        .and_then(|x| x.as_str())
                        .and_then(sanitize_semver_like)
                    {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_macos_antigravity_exe_candidates_priority() {
        let cands = macos_antigravity_exe_candidates();
        assert_eq!(
            cands[0],
            PathBuf::from("/Applications/Antigravity.app/Contents/MacOS/Antigravity")
        );
        for p in &cands {
            assert!(
                !p.to_string_lossy().ends_with(".app"),
                "不得将 .app 目录直接返回给 Command::new: {:?}",
                p
            );
        }
    }

    #[test]
    fn test_sanitize_semver_like() {
        assert_eq!(sanitize_semver_like(" 2.37.0 "), Some("2.37.0".to_string()));
        assert_eq!(sanitize_semver_like("2.40.1-rc.1"), Some("2.40.1-rc.1".to_string()));
        assert_eq!(sanitize_semver_like(""), None);
        assert_eq!(sanitize_semver_like("bad version; rm"), None);
    }
}
