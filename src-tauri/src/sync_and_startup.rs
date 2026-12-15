use crate::models::{AccountRecord, SshSyncSettings};
use crate::vault::{upsert_account, VaultData};
use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn new_command(program: &str) -> Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new(program);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new(program)
    }
}

#[cfg(target_os = "macos")]
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 应用或取消开机自启动配置。
pub fn apply_launch_on_startup(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "GravityHub";

        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取当前可执行文件路径失败: {e}"))?;
            let exe_val = format!("\"{}\" --background", exe.display());
            let out = new_command("reg.exe")
                .args(["add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &exe_val, "/f"])
                .output()
                .map_err(|e| format!("执行 reg.exe 添加开机自启失败: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!("写入 Windows 开机自启注册表失败: {err}"));
            }
        } else {
            let exists = new_command("reg.exe")
                .args(["query", RUN_KEY, "/v", VALUE_NAME])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);

            if exists {
                let out = new_command("reg.exe")
                    .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
                    .output()
                    .map_err(|e| format!("执行 reg.exe 删除开机自启失败: {e}"))?;
                if !out.status.success() {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    return Err(format!("移除 Windows 开机自启注册表失败: {err}"));
                }
            }
        }
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let plist_dir = crate::paths::real_home_dir()
            .join("Library")
            .join("LaunchAgents");
        let plist_path = plist_dir.join("io.gravityhub.desktop.plist");

        if enabled {
            std::fs::create_dir_all(&plist_dir)
                .map_err(|e| format!("创建 LaunchAgents 目录失败: {e}"))?;
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取当前可执行文件路径失败: {e}"))?;
            let exe_escaped = xml_escape(&exe.to_string_lossy());
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>io.gravityhub.desktop</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_escaped}</string>
        <string>--background</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
            );
            std::fs::write(&plist_path, plist)
                .map_err(|e| format!("写入 macOS 开机自启 plist 失败: {e}"))?;
        } else if plist_path.exists() {
            std::fs::remove_file(&plist_path)
                .map_err(|e| format!("删除 macOS 开机自启 plist 失败: {e}"))?;
        }
        return Ok(());
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = enabled;
        Ok(())
    }
}

fn is_healthy_account(acc: &AccountRecord) -> bool {
    acc.is_schedulable()
        && !acc.email.trim().is_empty()
        && !acc.refresh_token.trim().is_empty()
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn shell_remote_path_expr(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed == "~" {
        "\"$HOME\"".to_string()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        format!("\"$HOME\"/{}", shell_single_quote(rest))
    } else {
        shell_single_quote(trimmed)
    }
}

fn parse_remote_accounts(raw: &str) -> Result<Vec<AccountRecord>, String> {
    if let Ok(list) = serde_json::from_str::<Vec<AccountRecord>>(raw) {
        return Ok(list);
    }
    if let Ok(vault) = serde_json::from_str::<VaultData>(raw) {
        return Ok(vault.accounts);
    }
    Err("解析远端同步文件 JSON 失败，格式不是有效的账号列表".to_string())
}

/// 通过 SSH 与远端节点执行双向健康账号同步，自动过滤禁用或 TOS 异常账号。
pub fn run_ssh_bidirectional_sync(
    cfg: &SshSyncSettings,
    local_vault: &mut VaultData,
) -> Result<String, String> {
    let host = cfg.remote_host.trim();
    if host.is_empty() {
        return Err("SSH 同步失败：远端主机地址 (remote_host) 不能为空".to_string());
    }
    if host.chars().any(char::is_whitespace) {
        return Err("SSH 同步失败：远端主机地址不能包含空白字符".to_string());
    }

    let remote_path = cfg.remote_path.trim();
    if remote_path.is_empty() {
        return Err("SSH 同步失败：远端同步路径 (remote_path) 不能为空".to_string());
    }

    let user = cfg.remote_user.trim();
    if user.chars().any(char::is_whitespace) {
        return Err("SSH 同步失败：远端用户名不能包含空白字符".to_string());
    }

    let target = if user.is_empty() {
        host.to_string()
    } else {
        format!("{user}@{host}")
    };
    let port = if cfg.port == 0 { 22 } else { cfg.port };
    let port_str = port.to_string();
    let remote_path_expr = shell_remote_path_expr(remote_path);

    // 1. 拉取远端账号 JSON
    let read_cmd = format!("p={remote_path_expr}; if [ -f \"$p\" ]; then cat \"$p\"; fi");
    let read_out = new_command("ssh")
        .args([
            "-p",
            &port_str,
            "-o",
            "ConnectTimeout=10",
            "-o",
            "BatchMode=yes",
            &target,
            &read_cmd,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("启动 ssh 拉取命令失败: {e}"))?;

    if !read_out.status.success() {
        let stderr = String::from_utf8_lossy(&read_out.stderr).trim().to_string();
        return Err(format!("SSH 拉取远端数据失败: {stderr}"));
    }

    let local_existing: HashSet<String> = local_vault
        .accounts
        .iter()
        .map(|a| a.email.trim().to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();

    let mut pulled_emails: HashSet<String> = HashSet::new();
    let mut skipped_emails: HashSet<String> = HashSet::new();

    let remote_raw = String::from_utf8_lossy(&read_out.stdout);
    let remote_trimmed = remote_raw.trim();
    if !remote_trimmed.is_empty() {
        let remote_accounts = parse_remote_accounts(remote_trimmed)?;
        for mut rec in remote_accounts {
            let email_lower = rec.email.trim().to_lowercase();
            if email_lower.is_empty() {
                continue;
            }
            rec.email = email_lower.clone();
            if !is_healthy_account(&rec) || crate::vault::is_tombstoned(local_vault, &email_lower, rec.added_at) {
                skipped_emails.insert(email_lower);
                continue;
            }
            if !local_existing.contains(&email_lower) {
                pulled_emails.insert(email_lower);
            }
            upsert_account(local_vault, rec);
        }
    }

    // 2. 筛选合并后的本地所有健康账号（按邮箱去重）
    let mut seen_healthy: HashSet<String> = HashSet::new();
    let mut healthy_accounts: Vec<AccountRecord> = Vec::new();
    for acc in &local_vault.accounts {
        let email_lower = acc.email.trim().to_lowercase();
        if email_lower.is_empty() {
            continue;
        }
        if !is_healthy_account(acc) {
            skipped_emails.insert(email_lower);
            continue;
        }
        if seen_healthy.insert(email_lower) {
            healthy_accounts.push(acc.clone());
        }
    }

    let payload = serde_json::to_vec_pretty(&healthy_accounts)
        .map_err(|e| format!("序列化本地健康账号失败: {e}"))?;

    // 3. 通过 ssh 管道写回远端（自动创建父目录）
    let write_cmd = format!("p={remote_path_expr}; mkdir -p \"$(dirname \"$p\")\" && cat > \"$p\"");
    let mut child = new_command("ssh")
        .args([
            "-p",
            &port_str,
            "-o",
            "ConnectTimeout=10",
            "-o",
            "BatchMode=yes",
            &target,
            &write_cmd,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 ssh 写入命令失败: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&payload)
            .map_err(|e| format!("向 ssh 管道写入账号数据失败: {e}"))?;
    }

    let write_out = child
        .wait_with_output()
        .map_err(|e| format!("等待 ssh 写入进程退出失败: {e}"))?;

    if !write_out.status.success() {
        let stderr = String::from_utf8_lossy(&write_out.stderr).trim().to_string();
        return Err(format!("SSH 推送健康账号到远端失败: {stderr}"));
    }

    let pulled = pulled_emails.len();
    let pushed = healthy_accounts.len();
    let skipped_tos = skipped_emails.len();

    Ok(format!(
        "SSH 双向同步完成（目标 {target}:{port}）：拉取 {pulled} 个新账号，推送 {pushed} 个健康账号，跳过 {skipped_tos} 个禁用或风控账号 (pulled={pulled}, pushed={pushed}, skipped_tos={skipped_tos})"
    ))
}
