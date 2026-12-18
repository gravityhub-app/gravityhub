pub mod accounts_io;
pub mod cdp_retry;
pub mod credential;
pub mod daemon;
pub mod family_server;
pub mod family_sync;
pub mod google_api;
pub mod http_bridge;
pub mod instances;
pub mod model_registry;
pub mod models;
pub mod oauth_login;
pub mod orca_sync;
pub mod paths;
pub mod peer_sync;
pub mod runtime;
pub mod sync_and_startup;
pub mod totp_code;
pub mod totp_store;
pub mod updater;
pub mod usage_tracker;
pub mod vault;

use chrono::Utc;
pub(crate) use accounts_io::{build_export_accounts_json, import_pasted_accounts_core};
use std::path::Path;

#[cfg(feature = "gui")]
mod desktop_app;
#[cfg(feature = "gui")]
pub use desktop_app::*;

#[cfg(not(feature = "gui"))]
pub(crate) fn reveal_main_window(_app: &crate::runtime::AppHandle) {}

#[cfg(not(feature = "gui"))]
pub(crate) fn graceful_quit_app(_app: &crate::runtime::AppHandle) {
    std::process::exit(0);
}

#[cfg(not(feature = "gui"))]
pub(crate) fn execute_main_thread_relaunch(
    _app: &crate::runtime::AppHandle,
    _launch_exe: std::path::PathBuf,
    _background: bool,
) {}

/// 仅限当前可执行文件同目录的原子热替换（绝不接受外部任意路径）：
/// 将 `<stem>.new[.exe]` 原子切换为当前可执行文件，并将旧文件重命名为 `<stem>.old[.exe]`（Windows 允许重命名运行中的 exe）。
/// 返回 `Ok(true)` 表示执行了替换，`Ok(false)` 表示无暂存新版本文件（仅普通重启）。
pub(crate) fn swap_staged_executable_in_dir(current_exe: &Path) -> Result<bool, String> {
    let Some(dir) = current_exe.parent() else {
        return Err("无法确定当前可执行文件所在目录".to_string());
    };
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("gravityhub");
    let ext = current_exe
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let staged_name = if ext.is_empty() {
        format!("{stem}.new")
    } else {
        format!("{stem}.new.{ext}")
    };
    let staged_path = dir.join(staged_name);
    if !staged_path.is_file() {
        return Ok(false);
    }

    let backup_default = if ext.is_empty() {
        dir.join(format!("{stem}.old"))
    } else {
        dir.join(format!("{stem}.old.{ext}"))
    };
    let backup_path = if backup_default.exists() {
        if std::fs::remove_file(&backup_default).is_ok() {
            backup_default
        } else {
            let ts = Utc::now().timestamp_millis();
            if ext.is_empty() {
                dir.join(format!("{stem}.old.{ts}"))
            } else {
                dir.join(format!("{stem}.old.{ts}.{ext}"))
            }
        }
    } else {
        backup_default
    };

    std::fs::rename(current_exe, &backup_path)
        .map_err(|e| format!("重命名当前运行文件失败: {e}"))?;
    if let Err(e) = std::fs::rename(&staged_path, current_exe) {
        // 原子回滚，确保安装目录绝不缺主程序
        let _ = std::fs::rename(&backup_path, current_exe);
        return Err(format!("切换新版本文件失败（已回滚）: {e}"));
    }
    Ok(true)
}

/// 清理同目录残留的历史热更新备份文件（`<stem>.old*`）
#[allow(dead_code)]
pub(crate) fn cleanup_old_executables_in_dir(current_exe: &Path) {
    let Some(dir) = current_exe.parent() else {
        return;
    };
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("gravityhub")
        .to_ascii_lowercase();
    let prefix = format!("{stem}.old");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if fname.starts_with(&prefix) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// 在当前桌面会话中原地完成可选热替换并自重启新实例（天然继承物理桌面，零重影托盘、零沙箱越界）。
pub(crate) fn prepare_staged_update_for_relaunch(apply_staged: bool) -> Result<(std::path::PathBuf, bool), String> {
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("读取当前可执行文件路径失败: {e}"))?;
    let swapped = if apply_staged {
        swap_staged_executable_in_dir(&current_exe)?
    } else {
        false
    };
    Ok((current_exe, swapped))
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn test_swap_staged_executable_in_dir_atomic_and_cleanup() {
        let tmp = std::env::temp_dir().join(format!(
            "gravityhub_swap_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cur = tmp.join("gravityhub.exe");
        let staged = tmp.join("gravityhub.new.exe");
        let backup = tmp.join("gravityhub.old.exe");

        std::fs::write(&cur, b"OLD_BINARY_V1").unwrap();
        // 无暂存文件时应返回 Ok(false) 且原文件不动
        assert_eq!(swap_staged_executable_in_dir(&cur).unwrap(), false);
        assert_eq!(std::fs::read(&cur).unwrap(), b"OLD_BINARY_V1");

        // 写入暂存新版文件并执行原子热替换
        std::fs::write(&staged, b"NEW_BINARY_V2").unwrap();
        assert_eq!(swap_staged_executable_in_dir(&cur).unwrap(), true);
        assert_eq!(std::fs::read(&cur).unwrap(), b"NEW_BINARY_V2");
        assert_eq!(std::fs::read(&backup).unwrap(), b"OLD_BINARY_V1");
        assert!(!staged.exists());

        // 清理残留旧备份
        cleanup_old_executables_in_dir(&cur);
        assert!(!backup.exists());
        assert!(cur.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
