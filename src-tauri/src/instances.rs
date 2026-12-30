use crate::credential;
use crate::google_api;
use crate::models::{
    AccountRecord, ActiveSessionInfo, AgyCliProcessInfo, AgyCliStatus, InstanceInfo,
};
use crate::paths;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone)]
pub struct LanguageServerProc {
    pub pid: u32,
    pub csrf_token: String,
    pub slot_id: String,
    pub port: Option<u16>,
}

fn build_ls_client() -> Client {
    Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .unwrap_or_else(|_| Client::new())
}

/// Collect `daemon/` directories for primary + all isolated sub-slots (`slot-*` and `acc-*`).
fn collect_hub_daemon_dirs(real_home: &Path, inst_root: &Path) -> Vec<(String, PathBuf)> {
    let mut dirs: Vec<(String, PathBuf)> = vec![(
        "primary".to_string(),
        real_home.join(".gemini").join("antigravity").join("daemon"),
    )];
    if let Ok(entries) = std::fs::read_dir(inst_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                let lower = name.to_lowercase();
                if lower.starts_with("slot-") || lower.starts_with("acc-") {
                    dirs.push((
                        lower,
                        p.join("home")
                            .join(".gemini")
                            .join("antigravity")
                            .join("daemon"),
                    ));
                }
            }
        }
    }
    dirs
}

/// Merge Antigravity 2.x standalone hub language_server instances discovered from
/// `~/.gemini/antigravity/daemon/hub_*.json` (primary) and
/// `~/.antigravity_instances/{slot-N,acc-*}/home/.gemini/antigravity/daemon/hub_*.json` (slots).
fn merge_hub_daemon_files(res: &mut Vec<LanguageServerProc>, live_pids: &HashSet<u32>) {
    if live_pids.is_empty() {
        return;
    }
    let mut seen_pids: HashSet<u32> = res.iter().map(|p| p.pid).collect();
    let dirs = collect_hub_daemon_dirs(&paths::real_home_dir(), &paths::instances_root_dir());

    for (slot_id, dir) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(&content) else {
                continue;
            };
            let pid = v.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            if pid == 0 || !live_pids.contains(&pid) || seen_pids.contains(&pid) {
                continue;
            }
            let csrf = v
                .get("csrfToken")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if csrf.is_empty() {
                continue;
            }
            let port = v
                .get("httpsPort")
                .and_then(|x| x.as_u64())
                .filter(|&p| p > 0)
                .or_else(|| v.get("httpPort").and_then(|x| x.as_u64()).filter(|&p| p > 0))
                .map(|p| p as u16);
            seen_pids.insert(pid);
            res.push(LanguageServerProc {
                pid,
                csrf_token: csrf,
                slot_id: slot_id.clone(),
                port,
            });
        }
    }
}

#[cfg(target_os = "windows")]
mod win_proc {
    use core::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    #[repr(C)]
    struct ProcessBasicInfo {
        exit_status: i32,
        _pad0: u32,
        peb_base_address: usize,
        affinity_mask: usize,
        base_priority: i32,
        _pad1: u32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
    }

    #[repr(C)]
    struct UnicodeString64 {
        length: u16,
        maximum_length: u16,
        _pad: u32,
        buffer: usize,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    #[derive(Debug, Clone)]
    pub struct WinProcEntry {
        pub pid: u32,
        pub exe_lower: String,
        pub cmd: Option<String>,
    }

    fn read_usize(handle: HANDLE, addr: usize) -> Option<usize> {
        if addr == 0 {
            return None;
        }
        let mut val: usize = 0;
        let mut read: usize = 0;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                addr as *const c_void,
                (&mut val as *mut usize).cast::<c_void>(),
                size_of::<usize>(),
                &mut read,
            )
        };
        if ok != 0 && read == size_of::<usize>() {
            Some(val)
        } else {
            None
        }
    }

    fn read_process_cmdline(handle: HANDLE) -> Option<String> {
        let mut pbi: ProcessBasicInfo = unsafe { zeroed() };
        let mut ret_len: u32 = 0;
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                0,
                (&mut pbi as *mut ProcessBasicInfo).cast::<c_void>(),
                size_of::<ProcessBasicInfo>() as u32,
                &mut ret_len,
            )
        };
        if status < 0 || pbi.peb_base_address == 0 {
            return None;
        }
        // RTL_USER_PROCESS_PARAMETERS* at PEB+0x20 on 64-bit Windows
        let params_addr = read_usize(handle, pbi.peb_base_address.saturating_add(0x20))?;
        // UNICODE_STRING CommandLine at RTL_USER_PROCESS_PARAMETERS+0x70 on 64-bit Windows
        let mut us: UnicodeString64 = unsafe { zeroed() };
        let mut read: usize = 0;
        let ok_us = unsafe {
            ReadProcessMemory(
                handle,
                params_addr.saturating_add(0x70) as *const c_void,
                (&mut us as *mut UnicodeString64).cast::<c_void>(),
                size_of::<UnicodeString64>(),
                &mut read,
            )
        };
        if ok_us == 0
            || read != size_of::<UnicodeString64>()
            || us.length == 0
            || us.length > 32768
            || us.buffer == 0
        {
            return None;
        }
        let byte_len = us.length as usize;
        let mut wbuf = vec![0u16; (byte_len + 1) / 2];
        let mut read_cmd: usize = 0;
        let ok_cmd = unsafe {
            ReadProcessMemory(
                handle,
                us.buffer as *const c_void,
                wbuf.as_mut_ptr().cast::<c_void>(),
                byte_len,
                &mut read_cmd,
            )
        };
        if ok_cmd == 0 || read_cmd == 0 {
            return None;
        }
        let wchar_len = (read_cmd / 2).min(wbuf.len());
        Some(
            String::from_utf16_lossy(&wbuf[..wchar_len])
                .trim_end_matches('\0')
                .to_string(),
        )
    }

    pub fn enumerate_matching_processes() -> Vec<WinProcEntry> {
        let mut out = Vec::new();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return out;
        }
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_lower = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if exe_lower == "antigravity.exe"
                || exe_lower == "agy.exe"
                || exe_lower.starts_with("language_server")
            {
                let pid = entry.th32ProcessID;
                let handle = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid)
                };
                let cmd = if !handle.is_null() {
                    let c = read_process_cmdline(handle);
                    unsafe {
                        CloseHandle(handle);
                    }
                    c
                } else {
                    None
                };
                out.push(WinProcEntry {
                    pid,
                    exe_lower,
                    cmd,
                });
            }
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe {
            CloseHandle(snap);
        }
        out
    }

    pub fn is_pid_alive_native(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok != 0 && code == 259
        }
    }

    struct EnumHwndCtx {
        target_pid: u32,
        best_titled: windows_sys::Win32::Foundation::HWND,
        best_unowned: windows_sys::Win32::Foundation::HWND,
        best_visible: windows_sys::Win32::Foundation::HWND,
    }

    unsafe fn record_candidate_hwnd(ctx: &mut EnumHwndCtx, hwnd: windows_sys::Win32::Foundation::HWND) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
        };
        let mut wpid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut wpid);
        if wpid != ctx.target_pid {
            return;
        }
        if IsWindowVisible(hwnd) == 0 {
            return;
        }
        if ctx.best_visible.is_null() {
            ctx.best_visible = hwnd;
        }
        let owner = GetWindow(hwnd, GW_OWNER);
        if owner.is_null() {
            if ctx.best_unowned.is_null() {
                ctx.best_unowned = hwnd;
            }
            if ctx.best_titled.is_null() && GetWindowTextLengthW(hwnd) > 0 {
                ctx.best_titled = hwnd;
            }
        }
    }

    unsafe extern "system" fn enum_hwnd_proc(
        hwnd: windows_sys::Win32::Foundation::HWND,
        lparam: windows_sys::Win32::Foundation::LPARAM,
    ) -> windows_sys::Win32::Foundation::BOOL {
        let ctx = &mut *(lparam as *mut EnumHwndCtx);
        record_candidate_hwnd(ctx, hwnd);
        1
    }

    fn find_main_hwnd_for_pid(target_pid: u32) -> Option<windows_sys::Win32::Foundation::HWND> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetTopWindow, GetWindow, GW_HWNDNEXT,
        };
        if target_pid == 0 {
            return None;
        }
        let mut ctx = EnumHwndCtx {
            target_pid,
            best_titled: std::ptr::null_mut(),
            best_unowned: std::ptr::null_mut(),
            best_visible: std::ptr::null_mut(),
        };
        unsafe {
            EnumWindows(
                Some(enum_hwnd_proc),
                (&mut ctx as *mut EnumHwndCtx) as windows_sys::Win32::Foundation::LPARAM,
            );
            // Fallback walk via GetTopWindow + GetWindow(GW_HWNDNEXT) if EnumWindows returned nothing
            if ctx.best_titled.is_null()
                && ctx.best_unowned.is_null()
                && ctx.best_visible.is_null()
            {
                let mut cur = GetTopWindow(std::ptr::null_mut());
                let mut guard = 0usize;
                while !cur.is_null() && guard < 4096 {
                    record_candidate_hwnd(&mut ctx, cur);
                    if !ctx.best_titled.is_null() {
                        break;
                    }
                    cur = GetWindow(cur, GW_HWNDNEXT);
                    guard += 1;
                }
            }
        }
        let chosen = if !ctx.best_titled.is_null() {
            ctx.best_titled
        } else if !ctx.best_unowned.is_null() {
            ctx.best_unowned
        } else {
            ctx.best_visible
        };
        if chosen.is_null() {
            None
        } else {
            Some(chosen)
        }
    }

    fn restore_and_focus_hwnd(hwnd: windows_sys::Win32::Foundation::HWND) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
    }

    pub fn focus_window_by_pid_native(pid: u32) -> Result<(), String> {
        let hwnd = find_main_hwnd_for_pid(pid)
            .ok_or_else(|| format!("未找到进程 PID {pid} 的可见 Antigravity 窗口句柄"))?;
        restore_and_focus_hwnd(hwnd);
        Ok(())
    }

    fn make_key_input(vk: u16, key_up: bool) -> windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        };
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    pub fn send_ctrl_shift_n_windows(pid: u32) -> Result<(), String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, VK_CONTROL, VK_N, VK_SHIFT,
        };
        let hwnd = find_main_hwnd_for_pid(pid)
            .ok_or_else(|| format!("未找到进程 PID {pid} 的可见 Antigravity 窗口句柄"))?;
        restore_and_focus_hwnd(hwnd);
        std::thread::sleep(std::time::Duration::from_millis(120));

        let downs = [
            make_key_input(VK_CONTROL, false),
            make_key_input(VK_SHIFT, false),
            make_key_input(VK_N, false),
        ];
        let ups = [
            make_key_input(VK_N, true),
            make_key_input(VK_SHIFT, true),
            make_key_input(VK_CONTROL, true),
        ];
        let cb_size = size_of::<INPUT>() as i32;
        let sent_down = unsafe { SendInput(downs.len() as u32, downs.as_ptr(), cb_size) };
        if sent_down != downs.len() as u32 {
            // Release modifiers defensively so Ctrl/Shift never stay stuck down.
            unsafe {
                let _ = SendInput(ups.len() as u32, ups.as_ptr(), cb_size);
            }
            return Err(format!(
                "发送 Ctrl+Shift+N 按下事件失败 (PID {pid}，发送 {sent_down}/{})",
                downs.len()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        let sent_up = unsafe { SendInput(ups.len() as u32, ups.as_ptr(), cb_size) };
        if sent_up != ups.len() as u32 {
            return Err(format!(
                "发送 Ctrl+Shift+N 抬起事件失败 (PID {pid}，发送 {sent_up}/{})",
                ups.len()
            ));
        }
        Ok(())
    }
}

/// On-demand TCP listening port lookup for legacy `--csrf_token` language_server processes only.
#[cfg(target_os = "windows")]
fn lookup_legacy_listening_ports_windows(pids: &[u32]) -> HashMap<u32, u16> {
    let mut map = HashMap::new();
    if pids.is_empty() {
        return map;
    }
    let pid_list = pids
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let ps = format!(
        "@(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object {{ @({pid_list}) -contains $_.OwningProcess -and ($_.LocalAddress -eq '127.0.0.1' -or $_.LocalAddress -eq '::1') }} | ForEach-Object {{ [PSCustomObject]@{{ pid = $_.OwningProcess; port = $_.LocalPort }} }}) | ConvertTo-Json -Compress"
    );
    let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return map;
    };
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return map;
    }
    if let Ok(val) = serde_json::from_str::<Value>(&text) {
        let items = match val {
            Value::Array(a) => a,
            o @ Value::Object(_) => vec![o],
            _ => Vec::new(),
        };
        for item in items {
            let pid = item.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let port = item.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
            if pid > 0 && port > 0 {
                map.entry(pid).or_insert(port);
            }
        }
    }
    map
}

/// Discover all running Antigravity UI windows AND language_server processes using native Win32 APIs
/// (zero PowerShell subprocess spawning in modern Antigravity 2.x).
#[cfg(target_os = "windows")]
pub fn discover_windows_and_language_servers() -> (HashMap<String, (u32, Option<u16>)>, Vec<LanguageServerProc>) {
    let entries = win_proc::enumerate_matching_processes();
    let re_slot = regex::Regex::new(r"(?i)\.antigravity_instances[\\/](slot-\d+|acc-[a-z0-9-]+)").unwrap();
    let re_cdp = regex::Regex::new(r"--remote-debugging-port=(\d+)").unwrap();
    let re_csrf = regex::Regex::new(r"--csrf_token[=\s]+([^\s]+)").unwrap();

    let mut win_map = HashMap::new();
    let mut ls_res = Vec::new();
    let mut live_ls_pids: HashSet<u32> = HashSet::new();
    let mut legacy_ls: Vec<(u32, String, String)> = Vec::new();

    for e in entries {
        let cmd = e.cmd.as_deref().unwrap_or("");
        if e.exe_lower == "antigravity.exe" {
            if cmd.contains("--type=") || cmd.contains("--import=") || cmd.contains("sidecars") {
                continue;
            }
            let slot_id = re_slot
                .captures(cmd)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_lowercase())
                .unwrap_or_else(|| "primary".to_string());
            let cdp = re_cdp
                .captures(cmd)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<u16>().ok());
            win_map.entry(slot_id).or_insert((e.pid, cdp));
        } else if e.exe_lower.starts_with("language_server") {
            let cmd_low = cmd.to_ascii_lowercase();
            if !cmd_low.contains("antigravity") {
                continue;
            }
            live_ls_pids.insert(e.pid);
            if let Some(csrf) = re_csrf
                .captures(cmd)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
            {
                let slot_id = re_slot
                    .captures(cmd)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_lowercase())
                    .unwrap_or_else(|| "primary".to_string());
                legacy_ls.push((e.pid, csrf, slot_id));
            }
        }
    }

    merge_hub_daemon_files(&mut ls_res, &live_ls_pids);

    let known_pids: HashSet<u32> = ls_res.iter().map(|l| l.pid).collect();
    let missing_legacy_pids: Vec<u32> = legacy_ls
        .iter()
        .filter(|(pid, _, _)| !known_pids.contains(pid))
        .map(|(pid, _, _)| *pid)
        .collect();
    if !missing_legacy_pids.is_empty() {
        let port_map = lookup_legacy_listening_ports_windows(&missing_legacy_pids);
        for (pid, csrf, slot_id) in legacy_ls {
            if !known_pids.contains(&pid) {
                ls_res.push(LanguageServerProc {
                    pid,
                    csrf_token: csrf,
                    slot_id,
                    port: port_map.get(&pid).copied(),
                });
            }
        }
    }

    (win_map, ls_res)
}

/// Discover all running Antigravity language_server processes and map each to its slot_id.
#[cfg(target_os = "windows")]
pub fn discover_language_servers() -> Vec<LanguageServerProc> {
    discover_windows_and_language_servers().1
}

#[cfg(not(target_os = "windows"))]
fn find_listening_port_unix(pid: u32) -> Option<u16> {
    if let Ok(out) = Command::new("lsof")
        .args(["-nP", "-a", "-p", &pid.to_string(), "-iTCP", "-sTCP:LISTEN"])
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Ok(re) = regex::Regex::new(r":(\d+)\s+\(LISTEN\)") {
            for line in text.lines() {
                if let Some(cap) = re.captures(line) {
                    if let Some(port) = cap.get(1).and_then(|m| m.as_str().parse::<u16>().ok()) {
                        return Some(port);
                    }
                }
            }
        }
    }
    // Linux fallback using `ss -tlnp` when `lsof` is absent
    #[cfg(target_os = "linux")]
    if let Ok(out) = Command::new("ss").args(["-tlnp"]).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        let pid_marker = format!("pid={pid},");
        let pid_marker_end = format!("pid={pid})");
        if let Ok(re) = regex::Regex::new(r":(\d+)\s") {
            for line in text.lines() {
                if line.contains(&pid_marker) || line.contains(&pid_marker_end) {
                    if let Some(cap) = re.captures(line) {
                        if let Some(port) = cap.get(1).and_then(|m| m.as_str().parse::<u16>().ok()) {
                            return Some(port);
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
pub fn discover_windows_and_language_servers() -> (HashMap<String, (u32, Option<u16>)>, Vec<LanguageServerProc>) {
    let mut win_map = HashMap::new();
    let mut ls_res = Vec::new();
    let Ok(out) = Command::new("ps").args(["-axo", "pid,command"]).output() else {
        return (win_map, ls_res);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let re_csrf = regex::Regex::new(r"--csrf_token[=\s]+([^\s]+)").unwrap();
    let re_slot = regex::Regex::new(r"(?i)\.antigravity_instances/(slot-\d+|acc-[a-z0-9-]+)").unwrap();
    let re_cdp = regex::Regex::new(r"--remote-debugging-port=(\d+)").unwrap();
    let mut live_pids: HashSet<u32> = HashSet::new();

    for line in text.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let pid = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if pid == 0 {
            continue;
        }
        let cmd = parts.next().unwrap_or("");

        let is_desktop_bin = (cmd.contains("Antigravity.app/Contents/MacOS")
            || cmd.contains("/Antigravity")
            || cmd.contains("/antigravity "))
            && !cmd.contains("--type=")
            && !cmd.contains("gravityhub")
            && !cmd.contains("language_server");
        if is_desktop_bin {
            let slot_id = re_slot
                .captures(cmd)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_lowercase())
                .unwrap_or_else(|| "primary".to_string());
            let cdp = re_cdp
                .captures(cmd)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<u16>().ok());
            win_map.entry(slot_id).or_insert((pid, cdp));
            continue;
        }

        if cmd.contains("language_server") && cmd.contains("antigravity") {
            live_pids.insert(pid);
            if let Some(csrf) = re_csrf
                .captures(cmd)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
            {
                let slot_id = re_slot
                    .captures(cmd)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_lowercase())
                    .unwrap_or_else(|| "primary".to_string());
                let port = find_listening_port_unix(pid);
                ls_res.push(LanguageServerProc {
                    pid,
                    csrf_token: csrf,
                    slot_id,
                    port,
                });
            }
        }
    }
    merge_hub_daemon_files(&mut ls_res, &live_pids);
    (win_map, ls_res)
}

#[cfg(not(target_os = "windows"))]
pub fn discover_language_servers() -> Vec<LanguageServerProc> {
    discover_windows_and_language_servers().1
}

/// Discover running Antigravity UI windows (main PID + slot_id + CDP port).
#[cfg(target_os = "windows")]
pub fn discover_antigravity_windows() -> HashMap<String, (u32, Option<u16>)> {
    discover_windows_and_language_servers().0
}

#[cfg(not(target_os = "windows"))]
pub fn discover_antigravity_windows() -> HashMap<String, (u32, Option<u16>)> {
    let mut map = HashMap::new();
    let Ok(out) = Command::new("ps").args(["-axo", "pid,command"]).output() else {
        return map;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let re_slot = regex::Regex::new(r"(?i)\.antigravity_instances/(slot-\d+|acc-[a-z0-9-]+)").unwrap();
    let re_cdp = regex::Regex::new(r"--remote-debugging-port=(\d+)").unwrap();
    for line in text.lines() {
        if !line.contains("Antigravity.app/Contents/MacOS") || line.contains("--type=") {
            continue;
        }
        let mut parts = line.trim().splitn(2, char::is_whitespace);
        let pid = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let cmd = parts.next().unwrap_or("");
        let slot_id = re_slot
            .captures(cmd)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_lowercase())
            .unwrap_or_else(|| "primary".to_string());
        let cdp = re_cdp
            .captures(cmd)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u16>().ok());
        map.entry(slot_id).or_insert((pid, cdp));
    }
    map
}

pub async fn ls_rpc(
    port: u16,
    csrf: &str,
    method: &str,
    body: Value,
) -> Result<Value, String> {
    let client = build_ls_client();
    for scheme in ["https", "http"] {
        let url = format!(
            "{scheme}://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService/{method}"
        );
        if let Ok(resp) = client
            .post(&url)
            .header("X-Codeium-Csrf-Token", csrf)
            .header("Connect-Protocol-Version", "1")
            .json(&body)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    return Ok(v);
                }
            }
        }
    }
    Err(format!("RPC {method} 调用失败 (port={port})"))
}

pub async fn query_ls_user_email(port: u16, csrf: &str) -> Option<String> {
    let res = ls_rpc(
        port,
        csrf,
        "GetUserStatus",
        json!({ "metadata": { "ideName": "antigravity", "extensionName": "antigravity" } }),
    )
    .await
    .ok()?;
    res.pointer("/userStatus/email")
        .or_else(|| res.pointer("/userStatus/name"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
}

pub async fn query_ls_trajectories(
    port: u16,
    csrf: &str,
) -> Vec<ActiveSessionInfo> {
    let Ok(res) = ls_rpc(port, csrf, "GetAllCascadeTrajectories", json!({})).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(map) = res.get("trajectorySummaries").and_then(|v| v.as_object()) {
        for (cid, info) in map {
            let status_raw = info
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("IDLE");
            let status = if status_raw.contains("RUNNING") || status_raw.contains("WAITING") {
                "running"
            } else if status_raw.contains("ERROR") || status_raw.contains("FAILED") {
                "error"
            } else {
                "idle"
            }
            .to_string();
            let title = info
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("未命名会话")
                .to_string();
            let updated_at = info
                .get("lastModifiedTime")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            out.push(ActiveSessionInfo {
                cascade_id: cid.clone(),
                title,
                status,
                updated_at,
            });
        }
    }
    out
}

pub async fn query_ls_model_map(port: u16, csrf: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(res) = ls_rpc(
        port,
        csrf,
        "GetAvailableModels",
        json!({ "metadata": { "ideName": "antigravity" } }),
    )
    .await
    else {
        return map;
    };
    if let Some(arr) = res.get("models").and_then(|v| v.as_array()) {
        for m in arr {
            let id = m
                .pointer("/modelOrAlias/model")
                .or_else(|| m.get("model"))
                .and_then(|v| v.as_str());
            let label = m.get("label").and_then(|v| v.as_str());
            if let (Some(i), Some(l)) = (id, label) {
                map.insert(i.to_string(), l.to_string());
            }
        }
    }
    map
}

pub async fn load_trajectory_on_ls(port: u16, csrf: &str, cascade_id: &str) -> bool {
    ls_rpc(
        port,
        csrf,
        "LoadTrajectory",
        json!({ "cascadeId": cascade_id }),
    )
    .await
    .is_ok()
}

pub fn slot_token_path(slot_id: &str) -> PathBuf {
    if slot_id == "primary" {
        paths::primary_oauth_token_file()
    } else {
        paths::instances_root_dir()
            .join(slot_id)
            .join("home")
            .join(".gemini")
            .join("jetski-standalone-oauth-token")
    }
}

fn decode_email_from_jwt(jwt: &str) -> Option<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let payload_b64 = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("email")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
}

fn extract_email_from_token_json(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if let Some(e) = v.get("id_token_email").and_then(|x| x.as_str()) {
        let s = e.trim().to_lowercase();
        if s.contains('@') {
            return Some(s);
        }
    }
    if let Some(jwt) = v.get("id_token").and_then(|x| x.as_str()) {
        if let Some(em) = decode_email_from_jwt(jwt) {
            return Some(em);
        }
    }
    None
}

pub fn read_primary_keyring_email() -> Option<String> {
    if let Ok(Some(raw)) = credential::read_primary_credential() {
        if let Some(em) = extract_email_from_token_json(&raw) {
            return Some(em);
        }
    }
    None
}

pub fn read_primary_standalone_token_email() -> Option<String> {
    let unified = paths::real_home_dir()
        .join(".gemini")
        .join("jetski-standalone-oauth-token-unified");
    if let Ok(raw) = std::fs::read_to_string(&unified) {
        if let Some(em) = extract_email_from_token_json(&raw) {
            return Some(em);
        }
    }
    let p = slot_token_path("primary");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Some(em) = extract_email_from_token_json(&raw) {
            return Some(em);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgySharedServerInfo {
    pid: u32,
    exe_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyCliSyncOutcome {
    SharedServerRestartScheduled,
    StandaloneRunning(usize),
    Inactive,
}

static AGY_SHARED_RESTART_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn agy_shared_server_discovery_path() -> PathBuf {
    paths::real_home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("daemon")
        .join("cli-server.json")
}

fn parse_agy_shared_server_json(raw: &str) -> Option<AgySharedServerInfo> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let pid = v.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    if pid == 0 {
        return None;
    }
    let exe_path = v
        .get("exePath")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Some(AgySharedServerInfo { pid, exe_path })
}

pub fn detect_agy_cli_exe() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local_app).join("agy").join("bin").join("agy.exe"));
        }
        candidates.push(
            paths::real_home_dir()
                .join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join("agy.exe"),
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        candidates.push(paths::real_home_dir().join(".local").join("bin").join("agy"));
        candidates.push(PathBuf::from("/opt/homebrew/bin/agy"));
        candidates.push(PathBuf::from("/usr/local/bin/agy"));
    }

    for cand in candidates {
        if cand.is_file() {
            return Some(cand);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("where.exe")
            .arg("agy.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                if let Some(first) = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                {
                    let p = PathBuf::from(first);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(out) = Command::new("which").arg("agy").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    let p = PathBuf::from(s);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn is_process_pid_alive(pid: u32) -> bool {
    win_proc::is_pid_alive_native(pid)
}

#[cfg(not(target_os = "windows"))]
fn is_process_pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn extract_conversation_id_from_cmd(cmd: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)--conversation(?:=|\s+)([a-z0-9-]+)").ok()?;
    re.captures(cmd)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "windows")]
pub fn discover_agy_cli_processes() -> Vec<AgyCliProcessInfo> {
    win_proc::enumerate_matching_processes()
        .into_iter()
        .filter(|e| e.exe_lower == "agy.exe")
        .map(|e| {
            let cmd = e.cmd.unwrap_or_default();
            let conversation_id = extract_conversation_id_from_cmd(&cmd);
            let command_hint = if let Some(ref cid) = conversation_id {
                format!("agy --conversation={cid}")
            } else {
                "agy".to_string()
            };
            AgyCliProcessInfo {
                pid: e.pid,
                conversation_id,
                command_hint,
            }
        })
        .collect()
}

#[cfg(not(target_os = "windows"))]
pub fn discover_agy_cli_processes() -> Vec<AgyCliProcessInfo> {
    let Ok(out) = Command::new("ps").args(["-eo", "pid=,comm=,args="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut res = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.splitn(3, char::is_whitespace);
        let pid = parts
            .next()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let comm = parts.next().unwrap_or("").trim();
        let args = parts.next().unwrap_or("").trim();
        if pid == 0 {
            continue;
        }
        let comm_base = comm.rsplit('/').next().unwrap_or(comm);
        if comm_base == "agy" {
            let conversation_id = extract_conversation_id_from_cmd(args);
            let command_hint = if let Some(ref cid) = conversation_id {
                format!("agy --conversation={cid}")
            } else {
                "agy".to_string()
            };
            res.push(AgyCliProcessInfo {
                pid,
                conversation_id,
                command_hint,
            });
        }
    }
    res
}

/// Detect running standalone `agy` CLI processes that share the OS keyring (`gemini:antigravity`).
pub fn count_running_agy_cli_processes() -> usize {
    discover_agy_cli_processes().len()
}

pub fn read_primary_cli_file_email() -> Option<String> {
    let raw = credential::read_primary_cli_token_file()?;
    extract_email_from_token_json(&raw)
}

/// Effective email seen by standalone `agy` CLI:
/// - On Windows/macOS, `agy` `ChainedAuth` prioritizes the shared OS keyring (`gemini:antigravity`),
///   falling back to `~/.gemini/antigravity-cli/antigravity-oauth-token`.
/// - On Linux, reads `~/.gemini/antigravity-cli/antigravity-oauth-token`.
pub fn read_primary_cli_email() -> Option<String> {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        if let Some(kr) = read_primary_keyring_email() {
            return Some(kr);
        }
    }
    read_primary_cli_file_email()
}

pub fn is_agy_shared_server_env_enabled() -> bool {
    if let Ok(v) = std::env::var("AGY_ENABLE_SHARED_SERVER") {
        let t = v.trim();
        if t == "1" || t.eq_ignore_ascii_case("true") {
            return true;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("reg")
            .args(["query", r"HKCU\Environment", "/v", "AGY_ENABLE_SHARED_SERVER"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if text.lines().any(|l| {
                    l.contains("AGY_ENABLE_SHARED_SERVER") && (l.trim_end().ends_with(" 1") || l.trim_end().ends_with("\t1"))
                }) {
                    return true;
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let zshrc = paths::real_home_dir().join(".zshrc");
        if let Ok(raw) = std::fs::read_to_string(zshrc) {
            if raw.contains("AGY_ENABLE_SHARED_SERVER=1") {
                return true;
            }
        }
    }
    false
}

pub fn find_recent_cli_conversation_id() -> Option<String> {
    let dir = paths::real_home_dir()
        .join(".gemini")
        .join("antigravity-cli")
        .join("conversations");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return None;
    };
    let mut latest: Option<(std::time::SystemTime, String)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) != Some("db") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let wal = PathBuf::from(format!("{}-wal", p.to_string_lossy()));
        let mt_db = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
        let mt_wal = std::fs::metadata(&wal).and_then(|m| m.modified()).ok();
        let eff_mt = match (mt_db, mt_wal) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            _ => None,
        };
        if let Some(mt) = eff_mt {
            if latest.as_ref().map(|(prev, _)| mt > *prev).unwrap_or(true) {
                latest = Some((mt, stem.to_string()));
            }
        }
    }
    latest.map(|(_, id)| id)
}

pub fn collect_agy_cli_status() -> AgyCliStatus {
    let exe = detect_agy_cli_exe();
    let email = read_primary_cli_email();
    let file_email = read_primary_cli_file_email();
    let keyring_mismatch = match (&email, &file_email) {
        (Some(eff), Some(fe)) => !eff.trim().eq_ignore_ascii_case(fe.trim()),
        _ => false,
    };
    let shared_info = std::fs::read_to_string(agy_shared_server_discovery_path())
        .ok()
        .and_then(|raw| parse_agy_shared_server_json(&raw))
        .filter(|info| is_process_pid_alive(info.pid));
    let procs = discover_agy_cli_processes();
    let recent_conversation_id = procs
        .iter()
        .find_map(|p| p.conversation_id.clone())
        .or_else(find_recent_cli_conversation_id);
    AgyCliStatus {
        installed: exe.is_some(),
        exe_path: exe.map(|p| p.to_string_lossy().to_string()),
        email,
        file_email,
        keyring_mismatch,
        shared_server_enabled: is_agy_shared_server_env_enabled() || shared_info.is_some(),
        shared_server_running: shared_info.is_some(),
        shared_server_pid: shared_info.as_ref().map(|s| s.pid),
        running_count: procs.len(),
        processes: procs,
        recent_conversation_id,
    }
}

pub fn set_agy_shared_server_env(enabled: bool) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        if enabled {
            let status = Command::new("reg")
                .args([
                    "add",
                    r"HKCU\Environment",
                    "/v",
                    "AGY_ENABLE_SHARED_SERVER",
                    "/t",
                    "REG_SZ",
                    "/d",
                    "1",
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("写入用户环境变量失败: {e}"))?;
            if !status.success() {
                return Err("写入 HKCU\\Environment\\AGY_ENABLE_SHARED_SERVER 失败".to_string());
            }
            std::env::set_var("AGY_ENABLE_SHARED_SERVER", "1");
            return Ok("已开启 AGY_ENABLE_SHARED_SERVER=1（之后新开的 agy 终端均支持切号自动无感热切）".to_string());
        } else {
            let _ = Command::new("reg")
                .args(["delete", r"HKCU\Environment", "/v", "AGY_ENABLE_SHARED_SERVER", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            std::env::remove_var("AGY_ENABLE_SHARED_SERVER");
            return Ok("已关闭 AGY_ENABLE_SHARED_SERVER（恢复为每终端独立进程模式）".to_string());
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let zshrc = paths::real_home_dir().join(".zshrc");
        let existing = std::fs::read_to_string(&zshrc).unwrap_or_default();
        let marker_start = "# >>> GRAVITYHUB_AGY_SHARED_SERVER >>>";
        let marker_end = "# <<< GRAVITYHUB_AGY_SHARED_SERVER <<<";
        let mut cleaned_lines = Vec::new();
        let mut skip = false;
        for line in existing.lines() {
            if line.trim() == marker_start {
                skip = true;
                continue;
            }
            if line.trim() == marker_end {
                skip = false;
                continue;
            }
            if !skip {
                cleaned_lines.push(line.to_string());
            }
        }
        if enabled {
            cleaned_lines.push(marker_start.to_string());
            cleaned_lines.push("export AGY_ENABLE_SHARED_SERVER=1".to_string());
            cleaned_lines.push(marker_end.to_string());
            std::env::set_var("AGY_ENABLE_SHARED_SERVER", "1");
        } else {
            std::env::remove_var("AGY_ENABLE_SHARED_SERVER");
        }
        let next = if cleaned_lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", cleaned_lines.join("\n"))
        };
        std::fs::write(&zshrc, next).map_err(|e| format!("更新 ~/.zshrc 失败: {e}"))?;
        return Ok(if enabled {
            "已写入 ~/.zshrc：export AGY_ENABLE_SHARED_SERVER=1（新开终端生效）".to_string()
        } else {
            "已从 ~/.zshrc 移除 AGY_ENABLE_SHARED_SERVER".to_string()
        });
    }
}

pub fn ensure_account_has_aicode_scope(acc: &AccountRecord) -> Result<(), String> {
    if acc.has_aicode_scope == Some(false) || acc.tos_status == "scope_outdated" {
        return Err(format!(
            "账号 {} 缺少 aicode 授权权限，切入新版客户端会自动退出登录，请在 GravityHub 点击「重新登录」完成 Google OAuth 授权",
            acc.email
        ));
    }
    Ok(())
}

pub async fn switch_agy_cli_account(
    state: &std::sync::Arc<crate::daemon::SharedState>,
    email: &str,
    restart_conversation_id: Option<&str>,
) -> Result<String, String> {
    let target = email.trim().to_lowercase();
    if target.is_empty() {
        return Err("请选择有效的账号".to_string());
    }
    let mut acc = {
        let v = state.vault.lock().await;
        v.accounts
            .iter()
            .find(|a| a.email.trim().to_lowercase() == target)
            .cloned()
            .ok_or_else(|| format!("账号库中未找到 {target}"))?
    };

    let client = crate::google_api::build_http_client_for_proxy(acc.proxy_url.as_deref())?;
    let prev_at = acc.access_token.clone();
    let prev_scope = acc.has_aicode_scope;
    let prev_status = acc.tos_status.clone();
    let access_token = crate::google_api::ensure_access_token(&client, &mut acc).await?;
    let meta_changed = prev_at.as_deref() != Some(access_token.as_str())
        || prev_scope != acc.has_aicode_scope
        || prev_status != acc.tos_status;
    if meta_changed {
        let mut v = state.vault.lock().await;
        if let Some(slot) = v
            .accounts
            .iter_mut()
            .find(|a| a.email.trim().to_lowercase() == target)
        {
            *slot = acc.clone();
        }
        let _ = crate::vault::save_vault(&v);
        crate::runtime::emit_event(state, "instances-changed", ());
    }
    ensure_account_has_aicode_scope(&acc)?;

    let prev_cli_email = read_primary_cli_email().unwrap_or_default();
    let payload = credential::build_compact_antigravity_oauth_payload(&acc, &access_token);
    // Write shared OS keyring (`gemini:antigravity` on Windows / Keychain on macOS) AND
    // `~/.gemini/antigravity-cli/antigravity-oauth-token` without touching desktop primary's
    // `jetski-standalone-oauth-token` file, so newly launched `agy` picks up the target account immediately.
    credential::write_primary_credential_store_only(&payload)?;

    // Coordinate with Primary Keyring Guard so it won't revert this deliberate CLI switch back
    // to another running desktop primary account 4 seconds later.
    {
        let mut guard = state.cli_override_keyring_email.lock().await;
        *guard = Some(target.clone());
    }

    // Read-back verification against the exact store `agy` prioritizes.
    let verified_email = read_primary_cli_email();
    if verified_email
        .as_deref()
        .map(|s| !s.trim().eq_ignore_ascii_case(&target))
        .unwrap_or(true)
    {
        let got = verified_email.unwrap_or_else(|| "none".to_string());
        return Err(format!(
            "CLI 凭据写入后回读校验不一致（期望 {}，实际 {}）",
            acc.email, got
        ));
    }

    let primary_diff_note = {
        let insts = state.cached_instances.lock().await;
        insts
            .iter()
            .find(|i| i.is_primary && i.running)
            .and_then(|i| i.email.as_deref())
            .filter(|em| !em.trim().is_empty() && !em.trim().eq_ignore_ascii_case(&target))
            .map(|prim| {
                format!(
                    "（已同步系统主凭据供 agy 立即生效，防反写守卫已放行本次切换；当前运行中的桌面主窗仍保持 {prim}）"
                )
            })
            .unwrap_or_default()
    };

    let tier_label = acc
        .quota
        .as_ref()
        .map(|q| q.plan_tier.clone())
        .unwrap_or_default();
    let switched_to = acc.email.clone();
    let log_reason = if primary_diff_note.is_empty() {
        format!("CLI 系统凭据与令牌文件已同步切换至 {switched_to}（回读核验通过）")
    } else {
        format!("CLI 系统凭据与令牌文件已同步切换至 {switched_to}（回读核验通过）{primary_diff_note}")
    };
    let _ = tokio::task::spawn_blocking(move || {
        let _ = crate::usage_tracker::record_switch_event(
            "cli",
            &prev_cli_email,
            &switched_to,
            "cli_switch",
            &tier_label,
            None,
            None,
            true,
            "ok",
            &log_reason,
        );
    })
    .await;

    let outcome = sync_agy_cli_on_primary_switch();
    let _ = restart_conversation_id; // Never auto-resume a prior account's conversation ID across accounts
    let base_msg = format!(
        "CLI 凭据已切换至 {}。为避免跨号复用轨迹触发风控，请新开 agy 会话，切勿使用 --conversation 续聊上一账号历史对话{primary_diff_note}",
        acc.email
    );
    Ok(append_agy_cli_sync_hint(base_msg, &outcome))
}

/// After GravityHub writes new primary credentials (`gemini:antigravity` + `antigravity-oauth-token`),
/// if `agy` Shared CLI Server (`AGY_ENABLE_SHARED_SERVER=1`) is running, trigger `agy server restart --wait`
/// in the background so every open `agy` terminal seamlessly rebinds to the new account without closing.
pub fn sync_agy_cli_on_primary_switch() -> AgyCliSyncOutcome {
    let disc_path = agy_shared_server_discovery_path();
    if let Ok(raw) = std::fs::read_to_string(&disc_path) {
        if let Some(info) = parse_agy_shared_server_json(&raw) {
            if is_process_pid_alive(info.pid) {
                let exe = info
                    .exe_path
                    .filter(|p| p.is_file())
                    .or_else(detect_agy_cli_exe);
                if let Some(agy_exe) = exe {
                    if !AGY_SHARED_RESTART_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::SeqCst)
                    {
                        std::thread::spawn(move || {
                            struct ResetGuard;
                            impl Drop for ResetGuard {
                                fn drop(&mut self) {
                                    AGY_SHARED_RESTART_IN_FLIGHT
                                        .store(false, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                            let _guard = ResetGuard;
                            let mut cmd = Command::new(&agy_exe);
                            cmd.args(["server", "restart", "--wait"])
                                .env("AGY_ENABLE_SHARED_SERVER", "1")
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null());
                            #[cfg(target_os = "windows")]
                            {
                                cmd.creation_flags(CREATE_NO_WINDOW);
                            }
                            let _ = cmd.status();
                        });
                    }
                    return AgyCliSyncOutcome::SharedServerRestartScheduled;
                }
            }
        }
    }

    let standalone = count_running_agy_cli_processes();
    if standalone > 0 {
        AgyCliSyncOutcome::StandaloneRunning(standalone)
    } else {
        AgyCliSyncOutcome::Inactive
    }
}

fn append_agy_cli_sync_hint(message: String, outcome: &AgyCliSyncOutcome) -> String {
    match outcome {
        AgyCliSyncOutcome::SharedServerRestartScheduled => format!(
            "{message}（已触发 agy 共享服务自动同步新号，已打开的共享模式终端将无感重连生效，无需关闭终端）"
        ),
        AgyCliSyncOutcome::StandaloneRunning(n) => format!(
            "{message}（检测到 {n} 个独立模式旧 agy 终端，已启用共享凭据防反写守卫；开启 AGY_ENABLE_SHARED_SERVER=1 后切主号可自动无感同步当前终端）"
        ),
        AgyCliSyncOutcome::Inactive => message,
    }
}

pub fn read_slot_email_from_file(slot_id: &str) -> Option<String> {
    if slot_id == "primary" {
        if let Some(em) = read_primary_keyring_email() {
            return Some(em);
        }
    }
    let p = slot_token_path(slot_id);
    if let Ok(raw) = std::fs::read_to_string(&p) {
        if let Some(em) = extract_email_from_token_json(&raw) {
            return Some(em);
        }
    }
    None
}

async fn poll_slot_live_email(slot_id: &str, expected_email: &str, max_wait_ms: u64) -> Option<String> {
    let expected = expected_email.trim().to_lowercase();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms);
    let mut last_seen: Option<String> = None;
    while std::time::Instant::now() < deadline {
        let ls_list = discover_language_servers();
        if let Some(ls) = ls_list.into_iter().find(|l| l.slot_id == slot_id) {
            if let Some(port) = ls.port {
                if let Some(live) = query_ls_user_email(port, &ls.csrf_token).await {
                    if live.to_lowercase() == expected {
                        return Some(live);
                    }
                    last_seen = Some(live);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    }
    last_seen
}

#[cfg(target_os = "windows")]
fn wait_windows_pids_exit(pids: &[u32], timeout_ms: u64) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    if pids.is_empty() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    for &pid in pids {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        let rem_ms = (deadline - now).as_millis().min(u32::MAX as u128) as u32;
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                let _ = WaitForSingleObject(h, rem_ms) == WAIT_OBJECT_0;
                CloseHandle(h);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn restart_primary_antigravity_app(
    primary_win_pid: Option<u32>,
    primary_ls_pids: &[u32],
    exe_override: Option<&str>,
    post_kill_payload: Option<&str>,
) -> Result<(), String> {
    const DETACHED_PROCESS: u32 = 0x00000008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

    let exe = exe_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(paths::detect_antigravity_exe)
        .ok_or_else(|| "未检测到 Antigravity 客户端路径，无法自动重启主窗".to_string())?;

    // Only terminate the official primary Antigravity window & its standalone hub LS (never touch slot-* or schedule jobs)
    let mut waited_pids: Vec<u32> = Vec::new();
    if let Some(pid) = primary_win_pid {
        waited_pids.push(pid);
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    for &pid in primary_ls_pids {
        if !waited_pids.contains(&pid) {
            waited_pids.push(pid);
        }
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    if !waited_pids.is_empty() {
        wait_windows_pids_exit(&waited_pids, 3500);
        std::thread::sleep(std::time::Duration::from_millis(350));
    }

    // Re-apply credential AFTER old primary window & language_server have fully exited so
    // any shutdown-time flush from the old process can NEVER overwrite the target account or resurrect unified files.
    if let Some(payload) = post_kill_payload {
        credential::write_primary_credential(payload)?;
    }

    Command::new(&exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| format!("启动 Antigravity 主窗失败: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn restart_primary_antigravity_app(
    primary_win_pid: Option<u32>,
    primary_ls_pids: &[u32],
    exe_override: Option<&str>,
    post_kill_payload: Option<&str>,
) -> Result<(), String> {
    let mut target_pids: Vec<u32> = Vec::new();
    if let Some(pid) = primary_win_pid {
        target_pids.push(pid);
    }
    for &pid in primary_ls_pids {
        if !target_pids.contains(&pid) {
            target_pids.push(pid);
        }
    }

    for &pid in &target_pids {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).output();
    }

    // 轮询等待最多 4000ms 确认主窗及主 language_server 彻底退出，超时补 KILL
    if !target_pids.is_empty() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4000);
        loop {
            let any_alive = target_pids.iter().any(|&pid| {
                Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            });
            if !any_alive {
                break;
            }
            if std::time::Instant::now() >= deadline {
                for &pid in &target_pids {
                    let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).output();
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }

    if let Some(payload) = post_kill_payload {
        credential::write_primary_credential(payload)?;
    }

    if let Some(custom) = exe_override.filter(|s| !s.trim().is_empty()) {
        Command::new(custom)
            .spawn()
            .map_err(|e| format!("重新启动 Antigravity 主窗失败: {e}"))?;
    } else {
        Command::new("open")
            .args(["-a", "/Applications/Antigravity.app"])
            .spawn()
            .map_err(|e| format!("重新启动 Antigravity 主窗失败: {e}"))?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn restart_primary_antigravity_app(
    _primary_win_pid: Option<u32>,
    _primary_ls_pids: &[u32],
    _exe_override: Option<&str>,
    _post_kill_payload: Option<&str>,
) -> Result<(), String> {
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SwitchOutcome {
    pub verified: bool,
    pub message: String,
}

fn default_slot_cdp_port(slot_id: &str) -> u16 {
    let num = slot_id
        .trim_start_matches("slot-")
        .parse::<u16>()
        .unwrap_or(1);
    9222u16.saturating_add(num)
}

fn proxy_url_has_credentials(url: &str) -> bool {
    reqwest::Url::parse(url)
        .map(|u| !u.username().is_empty() || u.password().is_some())
        .unwrap_or_else(|_| url.contains('@'))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SlotProxyPlan {
    pub env_set: Vec<(&'static str, String)>,
    pub env_remove: Vec<&'static str>,
    pub cli_arg: Option<String>,
}

pub(crate) fn build_slot_proxy_plan(proxy_url: Option<&str>) -> SlotProxyPlan {
    let normalized = google_api::normalize_proxy_url(proxy_url).ok().flatten();
    match normalized {
        None => SlotProxyPlan::default(),
        Some(ref mode) if mode == "direct" => SlotProxyPlan {
            env_set: vec![
                ("NO_PROXY", "*".to_string()),
                ("no_proxy", "*".to_string()),
            ],
            env_remove: vec![
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "http_proxy",
                "https_proxy",
                "all_proxy",
            ],
            cli_arg: Some("--no-proxy-server".to_string()),
        },
        Some(url) => {
            let cli_arg = if proxy_url_has_credentials(&url) {
                None
            } else {
                Some(format!("--proxy-server={url}"))
            };
            SlotProxyPlan {
                env_set: vec![
                    ("HTTP_PROXY", url.clone()),
                    ("HTTPS_PROXY", url.clone()),
                    ("ALL_PROXY", url.clone()),
                    ("http_proxy", url.clone()),
                    ("https_proxy", url.clone()),
                    ("all_proxy", url),
                ],
                env_remove: Vec::new(),
                cli_arg,
            }
        }
    }
}

pub(crate) fn apply_account_proxy_to_command(cmd: &mut Command, proxy_url: Option<&str>) {
    let plan = build_slot_proxy_plan(proxy_url);
    for key in plan.env_remove {
        cmd.env_remove(key);
    }
    for (k, v) in plan.env_set {
        cmd.env(k, v);
    }
    if let Some(arg) = plan.cli_arg {
        cmd.arg(arg);
    }
}

const FORCE_FILE_TOKEN_ENV_KEY: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
const FORCE_FILE_TOKEN_ENV_VAL: &str = "1";

/// Force Antigravity 2.40+ language_server to bypass OS keyring / macOS Keychain across all platforms
/// (macOS `sshDetector` checks `probeDarwinKeychainUnlocked()` and ignores `SSH_CONNECTION` on unlocked
/// desktop sessions, whereas `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` unconditionally forces file storage).
/// `SSH_CONNECTION` is retained for backwards compatibility with older Antigravity builds.
fn apply_isolated_file_token_env(cmd: &mut Command) {
    cmd.env("SSH_CONNECTION", "127.0.0.1 1 127.0.0.1 22")
        .env(FORCE_FILE_TOKEN_ENV_KEY, FORCE_FILE_TOKEN_ENV_VAL);
}

#[cfg(target_os = "windows")]
fn restart_slot_antigravity_app(
    slot_id: &str,
    slot_win_pid: Option<u32>,
    slot_ls_pids: &[u32],
    cdp_port: u16,
    exe_override: Option<&str>,
    post_kill_payload: Option<&str>,
    proxy_url: Option<&str>,
) -> Result<(), String> {
    const DETACHED_PROCESS: u32 = 0x00000008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

    let exe = exe_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(paths::detect_antigravity_exe)
        .ok_or_else(|| format!("未检测到 Antigravity 客户端路径，无法重启副窗 {slot_id}"))?;

    // Strictly terminate ONLY this target slot window tree & its own language_server (never touch primary or other slots)
    let mut waited_pids: Vec<u32> = Vec::new();
    if let Some(pid) = slot_win_pid {
        waited_pids.push(pid);
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    for &pid in slot_ls_pids {
        if !waited_pids.contains(&pid) {
            waited_pids.push(pid);
        }
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    if !waited_pids.is_empty() {
        wait_windows_pids_exit(&waited_pids, 3500);
        std::thread::sleep(std::time::Duration::from_millis(450));
    }

    let (slot_home, slot_user_data) = prepare_slot_home(slot_id)?;
    if let Some(payload) = post_kill_payload {
        credential::write_home_tokens_in_place(&slot_home, payload)?;
    }
    let real_home = paths::real_home_dir();
    let appdata = std::env::var("APPDATA")
        .unwrap_or_else(|_| real_home.join("AppData").join("Roaming").to_string_lossy().to_string());
    let localappdata = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| real_home.join("AppData").join("Local").to_string_lossy().to_string());

    let mut cmd = Command::new(&exe);
    cmd.arg(format!("--user-data-dir={}", slot_user_data.to_string_lossy()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--remote-debugging-port={cdp_port}"))
        .env("USERPROFILE", &slot_home)
        .env("HOME", &slot_home)
        .env("APPDATA", appdata)
        .env("LOCALAPPDATA", localappdata)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    apply_isolated_file_token_env(&mut cmd);
    apply_account_proxy_to_command(&mut cmd, proxy_url);
    cmd.spawn()
        .map_err(|e| format!("重新启动副窗 {slot_id} 失败: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn restart_slot_antigravity_app(
    slot_id: &str,
    slot_win_pid: Option<u32>,
    slot_ls_pids: &[u32],
    cdp_port: u16,
    exe_override: Option<&str>,
    post_kill_payload: Option<&str>,
    proxy_url: Option<&str>,
) -> Result<(), String> {
    let exe = exe_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(paths::detect_antigravity_exe)
        .ok_or_else(|| format!("未检测到 Antigravity 客户端路径，无法重启副窗 {slot_id}"))?;

    let mut target_pids: Vec<u32> = Vec::new();
    if let Some(pid) = slot_win_pid {
        target_pids.push(pid);
    }
    for &pid in slot_ls_pids {
        if !target_pids.contains(&pid) {
            target_pids.push(pid);
        }
    }

    for &pid in &target_pids {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).output();
    }

    if !target_pids.is_empty() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(4000);
        loop {
            let any_alive = target_pids.iter().any(|&pid| {
                Command::new("kill")
                    .args(["-0", &pid.to_string()])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            });
            if !any_alive {
                break;
            }
            if std::time::Instant::now() >= deadline {
                for &pid in &target_pids {
                    let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).output();
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }

    let (slot_home, slot_user_data) = prepare_slot_home(slot_id)?;
    if let Some(payload) = post_kill_payload {
        credential::write_home_tokens_in_place(&slot_home, payload)?;
    }
    let mut cmd = Command::new(&exe);
    cmd.arg(format!("--user-data-dir={}", slot_user_data.to_string_lossy()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--remote-debugging-port={cdp_port}"))
        .env("HOME", &slot_home);
    apply_isolated_file_token_env(&mut cmd);
    apply_account_proxy_to_command(&mut cmd, proxy_url);
    cmd.spawn()
        .map_err(|e| format!("重新启动副窗 {slot_id} 失败: {e}"))?;
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn restart_slot_antigravity_app(
    _slot_id: &str,
    _slot_win_pid: Option<u32>,
    _slot_ls_pids: &[u32],
    _cdp_port: u16,
    _exe_override: Option<&str>,
    _post_kill_payload: Option<&str>,
    _proxy_url: Option<&str>,
) -> Result<(), String> {
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoppedSlotAction {
    LaunchNow,
    WriteOnly,
}

/// Decide what to do when switching a slot whose window is currently closed:
/// when auto launch/restart is enabled (default), directly launch the window so the new account takes effect immediately.
pub fn decide_stopped_slot_action(restart_window: bool) -> StoppedSlotAction {
    if restart_window {
        StoppedSlotAction::LaunchNow
    } else {
        StoppedSlotAction::WriteOnly
    }
}

/// Switch account and return whether the live running language_server actually verified the new email.
pub async fn switch_slot_account_verified(
    slot_id: &str,
    acc: &mut AccountRecord,
    restart_window: bool,
    exe_override: Option<&str>,
) -> Result<SwitchOutcome, String> {
    let client = google_api::build_http_client_for_account(acc)?;
    let access_token = google_api::ensure_access_token_for_credential(&client, acc).await?;
    ensure_account_has_aicode_scope(acc)?;
    let payload = credential::build_antigravity_oauth_payload(acc, &access_token);
    let target_email = acc.email.trim().to_lowercase();

    if slot_id == "primary" {
        credential::write_primary_credential(&payload)?;
        let agy_sync_outcome = tokio::task::spawn_blocking(sync_agy_cli_on_primary_switch)
            .await
            .unwrap_or(AgyCliSyncOutcome::Inactive);

        let (win_map, ls_list) =
            tokio::task::spawn_blocking(discover_windows_and_language_servers)
                .await
                .unwrap_or_default();
        let primary_win_pid = win_map.get("primary").map(|(pid, _)| *pid);
        let primary_ls_pids: Vec<u32> = ls_list
            .iter()
            .filter(|l| l.slot_id == "primary")
            .map(|l| l.pid)
            .collect();
        let was_running = primary_win_pid.is_some() || !primary_ls_pids.is_empty();

        if !was_running && decide_stopped_slot_action(restart_window) == StoppedSlotAction::WriteOnly
        {
            return Ok(SwitchOutcome {
                verified: true,
                message: append_agy_cli_sync_hint(
                    format!(
                        "已将主账号凭据切换至 {}（未开启自动启动，下次手动打开主窗即生效）",
                        acc.email
                    ),
                    &agy_sync_outcome,
                ),
            });
        }

        // Brief check when already running in case primary window supports file-watch hot reload
        if was_running {
            if let Some(live) = poll_slot_live_email("primary", &target_email, 1800).await {
                if live.to_lowercase() == target_email {
                    return Ok(SwitchOutcome {
                        verified: true,
                        message: append_agy_cli_sync_hint(
                            format!(
                                "主账号窗口已实时切换为 {}（GetUserStatus 核验生效）",
                                acc.email
                            ),
                            &agy_sync_outcome,
                        ),
                    });
                }
            }
        }

        if restart_window {
            let exe_owned = exe_override.map(|s| s.to_string());
            let ls_pids_owned = primary_ls_pids.clone();
            let payload_owned = payload.clone();
            tokio::task::spawn_blocking(move || {
                restart_primary_antigravity_app(
                    primary_win_pid,
                    &ls_pids_owned,
                    exe_owned.as_deref(),
                    Some(&payload_owned),
                )
            })
            .await
            .map_err(|e| {
                if was_running {
                    format!("执行主窗重启失败: {e}")
                } else {
                    format!("启动主账号窗口失败: {e}")
                }
            })??;

            if let Some(live) = poll_slot_live_email("primary", &target_email, 14000).await {
                if live.to_lowercase() == target_email {
                    return Ok(SwitchOutcome {
                        verified: true,
                        message: append_agy_cli_sync_hint(
                            if was_running {
                                format!(
                                    "主账号窗口已退出重启并切换为 {}（GetUserStatus 核验生效）",
                                    acc.email
                                )
                            } else {
                                format!(
                                    "已切换主账号为 {} 并直接启动主账号窗口（GetUserStatus 核验生效）",
                                    acc.email
                                )
                            },
                            &agy_sync_outcome,
                        ),
                    });
                }
                return Ok(SwitchOutcome {
                    verified: false,
                    message: append_agy_cli_sync_hint(
                        format!(
                            "主窗已{}但当前仍检测到 {}，请稍候数秒刷新确认",
                            if was_running { "重启" } else { "启动" },
                            live
                        ),
                        &agy_sync_outcome,
                    ),
                });
            }
            return Ok(SwitchOutcome {
                verified: false,
                message: append_agy_cli_sync_hint(
                    format!(
                        "已写入 {} 凭据并{}主账号窗口（窗口仍在启动中，数秒后自动生效）",
                        acc.email,
                        if was_running { "重启" } else { "启动" }
                    ),
                    &agy_sync_outcome,
                ),
            });
        }

        Ok(SwitchOutcome {
            verified: false,
            message: append_agy_cli_sync_hint(
                format!(
                    "已写入主账号凭据 {}（未开启自动重启，请退出并重新打开主窗使其生效）",
                    acc.email
                ),
                &agy_sync_outcome,
            ),
        })
    } else {
        let slot_home = paths::instances_root_dir().join(slot_id).join("home");
        credential::write_home_tokens_in_place(&slot_home, &payload)?;

        let (win_map, ls_list) =
            tokio::task::spawn_blocking(discover_windows_and_language_servers)
                .await
                .unwrap_or_default();
        let slot_win = win_map.get(slot_id).copied();
        let slot_win_pid = slot_win.map(|(pid, _)| pid);
        let cdp_port = slot_win
            .and_then(|(_, cdp)| cdp)
            .unwrap_or_else(|| default_slot_cdp_port(slot_id));
        let slot_ls_pids: Vec<u32> = ls_list
            .iter()
            .filter(|l| l.slot_id == slot_id)
            .map(|l| l.pid)
            .collect();
        let was_running = slot_win_pid.is_some() || !slot_ls_pids.is_empty();

        if !was_running && decide_stopped_slot_action(restart_window) == StoppedSlotAction::WriteOnly
        {
            return Ok(SwitchOutcome {
                verified: true,
                message: format!(
                    "已写入 {slot_id} 凭据至 {}（未开启自动启动，下次启动即生效）",
                    acc.email
                ),
            });
        }

        // First try a short 2.5s window when running in case this Antigravity build supports hot reload
        let pre_live = if was_running {
            poll_slot_live_email(slot_id, &target_email, 2500).await
        } else {
            None
        };
        if let Some(ref live) = pre_live {
            if live.to_lowercase() == target_email {
                return Ok(SwitchOutcome {
                    verified: true,
                    message: format!(
                        "{slot_id} 已零重启秒切为 {}（GetUserStatus 核验生效）",
                        acc.email
                    ),
                });
            }
        }

        // Antigravity 2.35+ slots cache OAuth session in memory; cleanly launch/restart ONLY this slot when allowed
        if restart_window {
            let slot_owned = slot_id.to_string();
            let exe_owned = exe_override.map(|s| s.to_string());
            let ls_pids_owned = slot_ls_pids.clone();
            let payload_owned = payload.clone();
            let proxy_owned = acc.proxy_url.clone();
            tokio::task::spawn_blocking(move || {
                restart_slot_antigravity_app(
                    &slot_owned,
                    slot_win_pid,
                    &ls_pids_owned,
                    cdp_port,
                    exe_owned.as_deref(),
                    Some(&payload_owned),
                    proxy_owned.as_deref(),
                )
            })
            .await
            .map_err(|e| format!("执行副窗 {slot_id} 启动/重启失败: {e}"))??;

            if let Some(live) = poll_slot_live_email(slot_id, &target_email, 16000).await {
                if live.to_lowercase() == target_email {
                    return Ok(SwitchOutcome {
                        verified: true,
                        message: format!(
                            "{slot_id} 已{}并切换为 {}（GetUserStatus 核验生效）",
                            if was_running { "重启" } else { "启动" },
                            acc.email
                        ),
                    });
                }
                return Ok(SwitchOutcome {
                    verified: false,
                    message: format!(
                        "{slot_id} 已{}但仍检测到旧号 {live}（未完成切换，请重试）",
                        if was_running { "重启" } else { "启动" }
                    ),
                });
            }
            return Ok(SwitchOutcome {
                verified: false,
                message: format!(
                    "已写入 {} 并{} {slot_id}（副窗仍在初始化中，请数秒后刷新确认）",
                    acc.email,
                    if was_running { "重启" } else { "启动" }
                ),
            });
        }

        let live_hint = pre_live
            .map(|l| format!("当前窗口仍登录 {l}，"))
            .unwrap_or_default();
        Ok(SwitchOutcome {
            verified: false,
            message: format!(
                "已写入 {} 凭据到 {slot_id}（{live_hint}未开启自动重启，请关闭并重启该副窗使其生效）",
                acc.email
            ),
        })
    }
}

/// Pure, identity-free shared subdirectories under `~/.gemini/antigravity` linked into every slot.
/// Conversation/trajectory/context directories are STRICTLY isolated per account slot to prevent cross-account linkage.
/// NEVER add `daemon`, `presence`, `crashes`, `cache`, or any item from `AGY_ISOLATED_DIRS` here.
const AGY_SHARED_DIRS: &[&str] = &[
    "builtin",
    "lib",
    "global_workflows",
    "plugin_data",
    "sidecar_data",
    "mcp",
    "bin",
];

/// Conversation, trajectory, memory, and scratch directories that MUST be physically isolated per slot.
/// Existing Junctions/symlinks at these paths are detached safely (link only, target data untouched).
const AGY_ISOLATED_DIRS: &[&str] = &[
    "conversations",
    "brain",
    "chapter_titles",
    "annotations",
    "context_state",
    "worktrees",
    "browser_recordings",
    "playground",
    "knowledge",
    "implicit",
    "code_tracker",
    "scratch",
];

const AGY_INIT_COPY_FILES: &[&str] = &[
    "user_settings.pb",
    "browserAllowlist.txt",
    "browserOnboardingStatus.txt",
    "mcp_config.json",
];

const GEMINI_SHARED_FILES: &[&str] = &["GEMINI.md"];

/// Generic user folders and developer tool config directories shared with isolated slot homes
/// so OS file dialogs (Desktop/Downloads/Pictures...) and embedded terminals work seamlessly.
/// NEVER link macOS `Library` or project-specific private directories here.
#[cfg(target_os = "windows")]
const HOME_SHARED_DIRS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Videos",
    "Music",
    ".ssh",
    ".config",
    ".claude",
    ".codex",
    ".factory",
    ".gravityhub",
    ".cargo",
    ".rustup",
    ".aws",
    ".kube",
    ".docker",
    ".npm",
    ".cache",
    "scoop",
];

#[cfg(not(target_os = "windows"))]
const HOME_SHARED_DIRS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
    ".ssh",
    ".config",
    ".claude",
    ".codex",
    ".factory",
    ".gravityhub",
    ".cargo",
    ".rustup",
    ".aws",
    ".kube",
    ".docker",
    ".npm",
    ".cache",
];

#[cfg(target_os = "windows")]
const HOME_SHARED_FILES: &[&str] = &[".gitconfig", ".npmrc", ".pypirc"];

#[cfg(not(target_os = "windows"))]
const HOME_SHARED_FILES: &[&str] = &[
    ".gitconfig",
    ".npmrc",
    ".pypirc",
    ".zshrc",
    ".zprofile",
    ".bashrc",
    ".bash_profile",
];

fn link_shared_dir(src: &Path, dst: &Path) {
    if !src.is_dir() || dst.symlink_metadata().is_ok() {
        return;
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                &dst.to_string_lossy(),
                &src.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::os::unix::fs::symlink(src, dst);
    }
}

/// Link a shared config file into a slot home without spawning subprocesses:
/// prefers symlink (survives atomic temp-file rename saves), then falls back to hard link, then copy.
fn link_shared_file(src: &Path, dst: &Path) {
    if !src.is_file() || dst.symlink_metadata().is_ok() {
        return;
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    #[cfg(target_os = "windows")]
    {
        if std::os::windows::fs::symlink_file(src, dst).is_ok() {
            return;
        }
        if std::fs::hard_link(src, dst).is_ok() {
            return;
        }
        let _ = std::fs::copy(src, dst);
    }
    #[cfg(not(target_os = "windows"))]
    {
        if std::os::unix::fs::symlink(src, dst).is_ok() {
            return;
        }
        if std::fs::hard_link(src, dst).is_ok() {
            return;
        }
        let _ = std::fs::copy(src, dst);
    }
}

#[cfg(test)]
fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let ft = meta.file_type();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        ft.is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(target_os = "windows"))]
    {
        ft.is_symlink()
    }
}

fn should_skip_gemini_config_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "config.json"
        || lower.starts_with("config.json.bak")
        || lower == "config.json.tmp"
        || lower == "plugins"
        || lower == ".remote_plugin_sync_state.lock"
        || lower == "remote_plugin_sync_state.json"
        || lower.starts_with("remote_plugin_sync_state.json.")
}

fn is_same_or_unchanged_file(src_meta: &std::fs::Metadata, dst_meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if src_meta.dev() == dst_meta.dev() && src_meta.ino() == dst_meta.ino() {
            return true;
        }
    }
    src_meta.len() == dst_meta.len()
        && src_meta.modified().ok().is_some()
        && src_meta.modified().ok() == dst_meta.modified().ok()
}

fn materialize_file_with_hardlink(src: &Path, dst: &Path) -> Result<(), String> {
    let _ = detach_reparse_point_if_link(dst)?;
    let src_meta = std::fs::metadata(src)
        .map_err(|e| format!("读取源文件元数据失败 {}: {e}", src.display()))?;
    if let Ok(dst_meta) = std::fs::symlink_metadata(dst) {
        if dst_meta.is_dir() {
            return Err(format!("目标路径已是目录，跳过覆盖: {}", dst.display()));
        }
        if is_same_or_unchanged_file(&src_meta, &dst_meta) {
            return Ok(());
        }
        // Unlink existing file first so fallback copy never writes through an old hard link.
        std::fs::remove_file(dst)
            .map_err(|e| format!("移除过期文件失败 {}: {e}", dst.display()))?;
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建父目录失败 {}: {e}", parent.display()))?;
    }
    if std::fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("复制文件失败 {} -> {}: {e}", src.display(), dst.display()))
}

/// Materialize `src` into a real directory tree at `dst`, preferring hard links for files
/// (with copy fallback across volumes) so Antigravity plugin loaders never hit symlink errors.
pub(crate) fn materialize_dir_with_hardlinks(src: &Path, dst: &Path) -> Result<(), String> {
    let _ = detach_reparse_point_if_link(dst)?;
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("创建真实插件目录失败 {}: {e}", dst.display()))?;
    let entries = std::fs::read_dir(src)
        .map_err(|e| format!("读取源插件目录失败 {}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let src_entry = entry.path();
        let dst_entry = dst.join(entry.file_name());
        if src_entry.is_dir() {
            materialize_dir_with_hardlinks(&src_entry, &dst_entry)?;
        } else if src_entry.is_file() {
            materialize_file_with_hardlink(&src_entry, &dst_entry)?;
        }
    }
    Ok(())
}

/// Prepare `slot_gemini/config` with fine-grained isolation:
/// - Real `config/` and `plugins/` dirs (migrating any legacy Junction/symlink safely).
/// - Per-window standalone `config.json` (copied once on init, never linked or overwritten).
/// - Theme plugins (containing `themes/`) materialized via real dirs + hard links.
/// - Non-theme plugins and other config items remain linked for zero-duplication sharing.
pub(crate) fn prepare_slot_gemini_config(real_home: &Path, slot_gemini: &Path) {
    let src_config = real_home.join(".gemini").join("config");
    if !src_config.is_dir() {
        return;
    }
    let slot_config = slot_gemini.join("config");
    if detach_reparse_point_if_link(&slot_config).is_err() {
        return;
    }
    if std::fs::create_dir_all(&slot_config).is_err() {
        return;
    }

    // Standalone per-window `config.json`: copy once when absent, never link or overwrite.
    let src_cfg_json = src_config.join("config.json");
    let dst_cfg_json = slot_config.join("config.json");
    if detach_reparse_point_if_link(&dst_cfg_json).is_ok()
        && src_cfg_json.is_file()
        && dst_cfg_json.symlink_metadata().is_err()
    {
        let _ = std::fs::copy(&src_cfg_json, &dst_cfg_json);
    }

    // Fine-grained `plugins/`: materialize theme plugins with hard links; link non-theme plugins.
    let src_plugins = src_config.join("plugins");
    if src_plugins.is_dir() {
        let slot_plugins = slot_config.join("plugins");
        if detach_reparse_point_if_link(&slot_plugins).is_ok()
            && std::fs::create_dir_all(&slot_plugins).is_ok()
        {
            if let Ok(entries) = std::fs::read_dir(&src_plugins) {
                for entry in entries.flatten() {
                    let src_entry = entry.path();
                    let dst_entry = slot_plugins.join(entry.file_name());
                    if src_entry.is_dir() {
                        if src_entry.join("themes").is_dir() {
                            let _ = materialize_dir_with_hardlinks(&src_entry, &dst_entry);
                        } else {
                            link_shared_dir(&src_entry, &dst_entry);
                        }
                    } else if src_entry.is_file() {
                        link_shared_file(&src_entry, &dst_entry);
                    }
                }
            }
        }
    }

    // Link remaining non-lock/non-state entries inside `.gemini/config`.
    if let Ok(entries) = std::fs::read_dir(&src_config) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if should_skip_gemini_config_entry(&name) {
                continue;
            }
            let src_entry = entry.path();
            let dst_entry = slot_config.join(&file_name);
            if src_entry.is_dir() {
                link_shared_dir(&src_entry, &dst_entry);
            } else if src_entry.is_file() {
                link_shared_file(&src_entry, &dst_entry);
            }
        }
    }
}

/// Safely detach a directory Junction or symlink WITHOUT deleting anything inside its target.
/// Returns `Ok(true)` if a reparse point / symlink was removed, `Ok(false)` if path didn't exist or is a regular dir/file.
pub(crate) fn detach_reparse_point_if_link(dst: &Path) -> Result<bool, String> {
    let Ok(meta) = std::fs::symlink_metadata(dst) else {
        return Ok(false);
    };
    let ft = meta.file_type();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        let is_reparse = ft.is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0);
        if !is_reparse {
            return Ok(false);
        }
        // RemoveDirectoryW removes ONLY the directory junction/symlink itself, never target contents.
        if std::fs::remove_dir(dst).is_ok() {
            return Ok(true);
        }
        std::fs::remove_file(dst)
            .map(|_| true)
            .map_err(|e| format!("摘除旧链接 {} 失败: {e}", dst.display()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        if !ft.is_symlink() {
            return Ok(false);
        }
        std::fs::remove_file(dst)
            .map(|_| true)
            .map_err(|e| format!("摘除旧符号链接 {} 失败: {e}", dst.display()))
    }
}

/// Sanitize an account email into a dedicated, path-safe isolated desktop slot id (`acc-<email>`).
pub fn sanitize_account_slot_id(email: &str) -> String {
    let raw = email
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let mut collapsed = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch == '-' {
            if !prev_dash && !collapsed.is_empty() {
                collapsed.push('-');
                prev_dash = true;
            }
        } else {
            collapsed.push(ch);
            prev_dash = false;
        }
    }
    let trimmed = collapsed.trim_matches('-');
    if trimmed.is_empty() {
        return "acc-default".to_string();
    }
    format!("acc-{trimmed}").chars().take(64).collect()
}

pub(crate) fn write_slot_account_marker(slot_root: &Path, email: &str) {
    let norm = email.trim().to_lowercase();
    if !norm.is_empty() && norm.contains('@') {
        let _ = std::fs::create_dir_all(slot_root);
        let _ = std::fs::write(slot_root.join(".slot_account"), format!("{norm}\n"));
    }
}

/// Read the account email bound to an isolated desktop/CLI slot if previously stamped.
pub(crate) fn read_slot_account_marker(slot_root: &Path) -> Option<String> {
    std::fs::read_to_string(slot_root.join(".slot_account"))
        .ok()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
}

fn allocate_cdp_port_for_slot(slot_id: &str, running: &HashMap<String, (u32, Option<u16>)>) -> u16 {
    if let Some(&(_, Some(p))) = running.get(slot_id) {
        return p;
    }
    let used: HashSet<u16> = running.values().filter_map(|(_, p)| *p).collect();
    let hash = slot_id
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    let start = 9230u16 + (hash % 70) as u16;
    for offset in 0..70u16 {
        let cand = 9230u16 + ((start - 9230 + offset) % 70);
        if !used.contains(&cand) {
            return cand;
        }
    }
    9299
}

/// Prepare a slot directory with identity-free tool/plugin links and physically isolated conversation dirs.
///
/// SAFETY WARNING: Because `slot_home` contains directory Junctions/Symlinks pointing at the user's real
/// Desktop/Documents/Downloads/etc., NEVER invoke blind recursive deletion tools on `slot_home`; unlink first.
pub(crate) fn prepare_slot_home_in(
    real_home: &Path,
    slot_root: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let slot_home = slot_root.join("home");
    let slot_user_data = slot_root.join("user-data");
    let slot_gemini = slot_home.join(".gemini");
    let slot_agy = slot_gemini.join("antigravity");

    std::fs::create_dir_all(&slot_user_data).map_err(|e| format!("创建副窗数据目录失败: {e}"))?;
    std::fs::create_dir_all(&slot_agy).map_err(|e| format!("创建副窗配置目录失败: {e}"))?;

    // Copy antigravity_state.pbtxt (exact path prevents ghost projects_migration!)
    let src_state = real_home
        .join(".gemini")
        .join("antigravity")
        .join("antigravity_state.pbtxt");
    let dst_state = slot_agy.join("antigravity_state.pbtxt");
    if src_state.is_file() && dst_state.symlink_metadata().is_err() {
        let _ = std::fs::copy(&src_state, &dst_state);
    }

    // Safely detach any legacy cross-account Junctions/symlinks on isolated conversation/trajectory dirs,
    // then materialize real per-slot directories so accounts never share trajectories.
    for sub in AGY_ISOLATED_DIRS {
        let dst = slot_agy.join(sub);
        let _ = detach_reparse_point_if_link(&dst);
        let _ = std::fs::create_dir_all(&dst);
    }

    // Create Junctions (Windows) / Symlinks (macOS/Unix) ONLY for identity-free shared tool/plugin dirs.
    for sub in AGY_SHARED_DIRS {
        let src = real_home.join(".gemini").join("antigravity").join(sub);
        let dst = slot_agy.join(sub);
        link_shared_dir(&src, &dst);
    }

    // Copy non-identity settings files on first init
    for fname in AGY_INIT_COPY_FILES {
        let src = real_home.join(".gemini").join("antigravity").join(fname);
        let dst = slot_agy.join(fname);
        if src.is_file() && dst.symlink_metadata().is_err() {
            let _ = std::fs::copy(&src, &dst);
        }
    }

    // Fine-grained `.gemini/config` isolation (real config/plugins dirs, per-window config.json,
    // hard-linked theme plugins) & shared global GEMINI.md instructions
    prepare_slot_gemini_config(real_home, &slot_gemini);
    for fname in GEMINI_SHARED_FILES {
        let src = real_home.join(".gemini").join(fname);
        let dst = slot_gemini.join(fname);
        link_shared_file(&src, &dst);
    }

    // Share OS personal directories (prevents "Location is not available" in file pickers) & common dev tool dirs
    for sub in HOME_SHARED_DIRS {
        let src = real_home.join(sub);
        let dst = slot_home.join(sub);
        link_shared_dir(&src, &dst);
    }

    // Share common root developer config files (git/npm/pypi/shell rc)
    for fname in HOME_SHARED_FILES {
        let src = real_home.join(fname);
        let dst = slot_home.join(fname);
        link_shared_file(&src, &dst);
    }

    Ok((slot_home, slot_user_data))
}

fn prepare_slot_home(slot_id: &str) -> Result<(PathBuf, PathBuf), String> {
    let real_home = paths::real_home_dir();
    let slot_root = paths::instances_root_dir().join(slot_id);
    prepare_slot_home_in(&real_home, &slot_root)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CliSlotPreparation {
    pub slot_id: String,
    pub email: String,
    pub slot_home: String,
    pub token_path: String,
    pub proxy: Option<String>,
    pub env: HashMap<String, String>,
    pub shell_cmd: String,
    pub shell_cmd_ps: String,
    pub shell_cmd_sh: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CliSlotSummary {
    pub slot_id: String,
    pub email: Option<String>,
    pub slot_home: String,
    pub updated_at: Option<i64>,
}

/// Sanitize a CLI slot id so it always starts with `cli-` and never contains path traversal chars.
pub fn sanitize_cli_slot_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed: String = cleaned
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let trimmed = collapsed.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        return "cli-default".to_string();
    }
    let prefixed = if trimmed.starts_with("cli-") {
        trimmed.to_string()
    } else {
        format!("cli-{trimmed}")
    };
    prefixed.chars().take(64).collect()
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn sh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Pure, testable core for preparing an isolated `agy` CLI slot directory, writing its
/// `.gemini/antigravity-cli/antigravity-oauth-token` in-place, and producing OS-safe env & launch commands.
pub(crate) fn prepare_cli_slot_in(
    real_home: &Path,
    instances_root: &Path,
    slot_id: &str,
    oauth_payload: &str,
    email: &str,
    proxy: Option<&str>,
    extra_args: &[String],
) -> Result<CliSlotPreparation, String> {
    let safe_slot = sanitize_cli_slot_id(slot_id);
    let slot_root = instances_root.join(&safe_slot);
    let (slot_home, _user_data) = prepare_slot_home_in(real_home, &slot_root)?;

    let slot_cli_dir = slot_home.join(".gemini").join("antigravity-cli");
    std::fs::create_dir_all(&slot_cli_dir).map_err(|e| format!("创建 CLI 槽位目录失败: {e}"))?;

    // Copy non-identity CLI onboarding state once so first launch skips onboarding prompts cleanly
    let src_cli_state = real_home
        .join(".gemini")
        .join("antigravity-cli")
        .join("jetski_state.pbtxt");
    let dst_cli_state = slot_cli_dir.join("jetski_state.pbtxt");
    if src_cli_state.is_file() && dst_cli_state.symlink_metadata().is_err() {
        let _ = std::fs::copy(&src_cli_state, &dst_cli_state);
    }

    credential::write_home_tokens_in_place(&slot_home, oauth_payload)?;
    write_slot_account_marker(&slot_root, email);
    let token_path = slot_cli_dir.join("antigravity-oauth-token");
    let slot_home_str = slot_home.to_string_lossy().to_string();
    let clean_proxy = proxy
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.eq_ignore_ascii_case("direct") {
                "direct".to_string()
            } else {
                s.to_string()
            }
        });
    let is_direct_proxy = clean_proxy.as_deref() == Some("direct");

    let ssh_conn = "192.168.1.10 54321 192.168.1.1 22".to_string();
    let mut env: HashMap<String, String> = HashMap::new();
    env.insert("HOME".to_string(), slot_home_str.clone());
    env.insert("SSH_CONNECTION".to_string(), ssh_conn.clone());
    env.insert(
        FORCE_FILE_TOKEN_ENV_KEY.to_string(),
        FORCE_FILE_TOKEN_ENV_VAL.to_string(),
    );
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA").unwrap_or_else(|_| {
            real_home
                .join("AppData")
                .join("Roaming")
                .to_string_lossy()
                .to_string()
        });
        let localappdata = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| {
            real_home
                .join("AppData")
                .join("Local")
                .to_string_lossy()
                .to_string()
        });
        env.insert("USERPROFILE".to_string(), slot_home_str.clone());
        env.insert("APPDATA".to_string(), appdata);
        env.insert("LOCALAPPDATA".to_string(), localappdata);
    }
    if is_direct_proxy {
        env.insert("NO_PROXY".to_string(), "*".to_string());
    } else if let Some(ref p) = clean_proxy {
        env.insert("HTTPS_PROXY".to_string(), p.clone());
        env.insert("HTTP_PROXY".to_string(), p.clone());
        env.insert("ALL_PROXY".to_string(), p.clone());
    }

    // Build copy-pasteable / terminal.create-ready commands for both PowerShell and POSIX shells
    let mut ps_parts = vec![
        format!("$env:USERPROFILE={}", ps_single_quote(&slot_home_str)),
        format!("$env:HOME={}", ps_single_quote(&slot_home_str)),
        format!("$env:SSH_CONNECTION={}", ps_single_quote(&ssh_conn)),
        format!(
            "$env:{FORCE_FILE_TOKEN_ENV_KEY}={}",
            ps_single_quote(FORCE_FILE_TOKEN_ENV_VAL)
        ),
    ];
    if is_direct_proxy {
        ps_parts.push("$env:HTTPS_PROXY=''; $env:HTTP_PROXY=''; $env:ALL_PROXY=''; $env:NO_PROXY='*'".to_string());
    } else if let Some(ref p) = clean_proxy {
        ps_parts.push(format!("$env:HTTPS_PROXY={}", ps_single_quote(p)));
        ps_parts.push(format!("$env:HTTP_PROXY={}", ps_single_quote(p)));
        ps_parts.push(format!("$env:ALL_PROXY={}", ps_single_quote(p)));
    }
    let ps_args = extra_args
        .iter()
        .map(|a| ps_single_quote(a))
        .collect::<Vec<_>>()
        .join(" ");
    let ps_agy = if ps_args.is_empty() {
        "agy".to_string()
    } else {
        format!("agy {ps_args}")
    };
    ps_parts.push(ps_agy);
    let shell_cmd_ps = ps_parts.join("; ");

    let mut sh_env = vec![
        format!("HOME={}", sh_single_quote(&slot_home_str)),
        format!("SSH_CONNECTION={}", sh_single_quote(&ssh_conn)),
        format!(
            "{FORCE_FILE_TOKEN_ENV_KEY}={}",
            sh_single_quote(FORCE_FILE_TOKEN_ENV_VAL)
        ),
    ];
    if is_direct_proxy {
        sh_env.push("HTTPS_PROXY='' HTTP_PROXY='' ALL_PROXY='' NO_PROXY='*'".to_string());
    } else if let Some(ref p) = clean_proxy {
        sh_env.push(format!("HTTPS_PROXY={}", sh_single_quote(p)));
        sh_env.push(format!("HTTP_PROXY={}", sh_single_quote(p)));
        sh_env.push(format!("ALL_PROXY={}", sh_single_quote(p)));
    }
    let sh_args = extra_args
        .iter()
        .map(|a| sh_single_quote(a))
        .collect::<Vec<_>>()
        .join(" ");
    let shell_cmd_sh = if sh_args.is_empty() {
        format!("{} agy", sh_env.join(" "))
    } else {
        format!("{} agy {}", sh_env.join(" "), sh_args)
    };

    #[cfg(target_os = "windows")]
    let shell_cmd = shell_cmd_ps.clone();
    #[cfg(not(target_os = "windows"))]
    let shell_cmd = shell_cmd_sh.clone();

    Ok(CliSlotPreparation {
        slot_id: safe_slot,
        email: email.trim().to_lowercase(),
        slot_home: slot_home_str,
        token_path: token_path.to_string_lossy().to_string(),
        proxy: clean_proxy,
        env,
        shell_cmd,
        shell_cmd_ps,
        shell_cmd_sh,
    })
}


fn account_bound_proxy(acc: &AccountRecord) -> Option<String> {
    acc.proxy_url
        .as_deref()
        .and_then(|s| google_api::normalize_proxy_url(Some(s)).ok().flatten())
}

pub async fn prepare_cli_slot_account(
    acc: &mut AccountRecord,
    requested_slot_id: Option<&str>,
    proxy_override: Option<&str>,
    use_account_proxy: bool,
    extra_args: &[String],
) -> Result<CliSlotPreparation, String> {
    let client = google_api::build_http_client_for_account(acc)?;
    let access_token = google_api::ensure_access_token_for_credential(&client, acc).await?;
    let payload = credential::build_antigravity_oauth_payload(acc, &access_token);
    let email = acc.email.trim().to_lowercase();
    let slot_id = requested_slot_id
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(sanitize_cli_slot_id)
        .unwrap_or_else(|| sanitize_cli_slot_id(&email));

    let effective_proxy: Option<String> = proxy_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if use_account_proxy {
                account_bound_proxy(acc)
            } else {
                None
            }
        });

    let real_home = paths::real_home_dir();
    let inst_root = paths::instances_root_dir();
    let args_owned = extra_args.to_vec();
    tokio::task::spawn_blocking(move || {
        prepare_cli_slot_in(
            &real_home,
            &inst_root,
            &slot_id,
            &payload,
            &email,
            effective_proxy.as_deref(),
            &args_owned,
        )
    })
    .await
    .map_err(|e| format!("初始化 CLI 隔离槽位失败: {e}"))?
}

fn decode_email_from_oauth_file(path: &Path) -> Option<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let id_token = val.get("id_token").and_then(|v| v.as_str())?;
    let payload_b64 = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
}

/// List existing `cli-*` isolated slots and the account email currently bound to each slot.
pub fn list_cli_slots() -> Vec<CliSlotSummary> {
    let root = paths::instances_root_dir();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("cli-") || !entry.path().is_dir() {
            continue;
        }
        let home = entry.path().join("home");
        let tok_path = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("antigravity-oauth-token");
        let email = decode_email_from_oauth_file(&tok_path);
        let updated_at = std::fs::metadata(&tok_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        out.push(CliSlotSummary {
            slot_id: name,
            email,
            slot_home: home.to_string_lossy().to_string(),
            updated_at,
        });
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.slot_id.cmp(&b.slot_id)));
    out
}

/// Primary Antigravity Electron `app_storage.json` path (Windows & macOS).
pub fn primary_app_storage_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA").ok().map(PathBuf::from).unwrap_or_else(|| {
            paths::real_home_dir().join("AppData").join("Roaming")
        });
        let p = appdata.join("Antigravity").join("app_storage.json");
        if p.exists() { Some(p) } else { None }
    }
    #[cfg(target_os = "macos")]
    {
        let p = paths::real_home_dir()
            .join("Library")
            .join("Application Support")
            .join("Antigravity")
            .join("app_storage.json");
        if p.exists() { Some(p) } else { None }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

fn is_whitelisted_layout_key(key: &str) -> bool {
    matches!(
        key,
        "aux-pane-session"
            | "aux-pane-v2-session"
            | "auxPaneWidth"
            | "sidebarWidth"
            | "sidebar_collapsed_sections"
            | "sidebar_collapsed_section_headers"
            | "projectsOrder"
            | "projectsGroupBy"
            | "pinned_conversations_order"
            | "new-convo-last-selected-project"
            | "browserSubagentWebviewUx"
            | "ide-install-wizard-shown"
    ) || key.starts_with("antigravity-multi-conversation-layout-")
}

/// Appearance & locale preference keys inherited ONCE when missing/null/empty in the target slot,
/// then preserved independently so per-window themes and languages are never overwritten.
fn is_init_only_appearance_key(key: &str) -> bool {
    matches!(
        key,
        "agy.locale"
            | "agy.i18n.autoLocaleBannerDismissed"
            | "theme-preset-light"
            | "theme-preset-dark"
            | "jetski.pluginThemePresetCache.v1"
            | "hubSurfaceBackgroundColor"
            | "jetski.fontSize"
            | "jetski.contrast"
            | "jetski.typeface"
            | "jetski.seasonalTouches.enabled"
            | "zoomLevel"
    )
}

fn is_missing_or_empty_value(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    }
}

fn path_to_file_uri_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    if trimmed.starts_with('/') {
        format!("file://{trimmed}/")
    } else {
        format!("file:///{trimmed}/")
    }
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let mut sc = s.char_indices();
    let mut pc = prefix.chars();
    loop {
        match (pc.next(), sc.next()) {
            (None, Some((idx, _))) => return Some(&s[idx..]),
            (None, None) => return Some(""),
            (Some(_), None) => return None,
            (Some(p), Some((_, c))) => {
                if !p.eq_ignore_ascii_case(&c) {
                    return None;
                }
            }
        }
    }
}

fn rewrite_file_uri_prefix_in_str(input: &str, src_prefix: &str, dst_prefix: &str) -> String {
    let mut patterns: Vec<(String, String)> = vec![(src_prefix.to_string(), dst_prefix.to_string())];
    let bytes = src_prefix.as_bytes();
    if bytes.len() > 10 && src_prefix.starts_with("file:///") && bytes[9] == b':' {
        patterns.push((
            format!("file:///{}%3A{}", &src_prefix[8..9], &src_prefix[10..]),
            dst_prefix.to_string(),
        ));
    }
    if src_prefix.contains(' ') {
        let encoded_src = src_prefix.replace(' ', "%20");
        let encoded_dst = dst_prefix.replace(' ', "%20");
        if bytes.len() > 10 && encoded_src.starts_with("file:///") && encoded_src.as_bytes()[9] == b':' {
            patterns.push((
                format!("file:///{}%3A{}", &encoded_src[8..9], &encoded_src[10..]),
                encoded_dst.clone(),
            ));
        }
        patterns.push((encoded_src, encoded_dst));
    }

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let mut matched = None;
        for (pat, rep) in &patterns {
            if let Some(after) = strip_prefix_ignore_ascii_case(rest, pat) {
                matched = Some((rep.as_str(), after));
                break;
            }
        }
        if let Some((rep, after)) = matched {
            out.push_str(rep);
            rest = after;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn rewrite_plugin_uris_in_json(val: &mut Value, src_prefix: &str, dst_prefix: &str) {
    match val {
        Value::String(s) => {
            *s = rewrite_file_uri_prefix_in_str(s, src_prefix, dst_prefix);
        }
        Value::Array(arr) => {
            for item in arr {
                rewrite_plugin_uris_in_json(item, src_prefix, dst_prefix);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                rewrite_plugin_uris_in_json(v, src_prefix, dst_prefix);
            }
        }
        _ => {}
    }
}

fn rewrite_plugin_theme_cache_uris(val: &Value, real_home: &Path, slot_home: &Path) -> Value {
    let src_prefix = path_to_file_uri_prefix(&real_home.join(".gemini").join("config").join("plugins"));
    let dst_prefix = path_to_file_uri_prefix(&slot_home.join(".gemini").join("config").join("plugins"));
    match val {
        Value::String(s) => {
            if let Ok(mut parsed) = serde_json::from_str::<Value>(s) {
                rewrite_plugin_uris_in_json(&mut parsed, &src_prefix, &dst_prefix);
                if let Ok(serialized) = serde_json::to_string(&parsed) {
                    return Value::String(serialized);
                }
            }
            Value::String(rewrite_file_uri_prefix_in_str(s, &src_prefix, &dst_prefix))
        }
        other => {
            let mut cloned = other.clone();
            rewrite_plugin_uris_in_json(&mut cloned, &src_prefix, &dst_prefix);
            cloned
        }
    }
}

/// Core layout & appearance/locale sync between two `app_storage.json` files.
/// Layout keys are overwritten; appearance/locale keys are insert-if-missing (never clobbering
/// a slot's own choice), with `jetski.pluginThemePresetCache.v1` URIs rewritten to `slot_home`.
pub(crate) fn sync_layout_between(
    src_path: &Path,
    dst_path: &Path,
    real_home: &Path,
    slot_home: &Path,
) -> Result<usize, String> {
    let raw = std::fs::read_to_string(src_path).map_err(|e| format!("读取主窗布局失败: {e}"))?;
    let src_val: Value = serde_json::from_str(&raw).map_err(|e| format!("解析主窗布局失败: {e}"))?;
    let Some(src_obj) = src_val.as_object() else {
        return Err("主窗布局格式无效".to_string());
    };

    let dst_dir = dst_path
        .parent()
        .ok_or_else(|| format!("目标布局路径无效: {}", dst_path.display()))?;
    std::fs::create_dir_all(dst_dir).map_err(|e| format!("创建目标布局目录失败: {e}"))?;

    let mut dst_map: serde_json::Map<String, Value> = if dst_path.exists() {
        let bak_path = dst_dir.join("app_storage.json.bak");
        let _ = std::fs::copy(dst_path, &bak_path);
        std::fs::read_to_string(dst_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    let mut merged = 0usize;
    for (k, v) in src_obj {
        if is_whitelisted_layout_key(k) {
            dst_map.insert(k.clone(), v.clone());
            merged += 1;
        } else if is_init_only_appearance_key(k)
            && is_missing_or_empty_value(dst_map.get(k))
            && !is_missing_or_empty_value(Some(v))
        {
            let next_val = if k == "jetski.pluginThemePresetCache.v1" {
                rewrite_plugin_theme_cache_uris(v, real_home, slot_home)
            } else {
                v.clone()
            };
            dst_map.insert(k.clone(), next_val);
            merged += 1;
        }
    }

    let out = serde_json::to_string(&Value::Object(dst_map))
        .map_err(|e| format!("序列化目标布局失败: {e}"))?;
    let tmp = dst_dir.join("app_storage.json.tmp");
    std::fs::write(&tmp, out).map_err(|e| format!("写入临时布局失败: {e}"))?;
    std::fs::rename(&tmp, dst_path).map_err(|e| format!("落盘目标布局失败: {e}"))?;
    Ok(merged)
}

/// Merge whitelisted UI/Side-pane layout keys (~30KB) from primary `app_storage.json` into a slot's
/// `user-data/app_storage.json`, strictly excluding identity keys, 26MB `comments`, and browser history.
pub fn sync_layout_to_slot(slot_id: &str) -> Result<usize, String> {
    let Some(src_path) = primary_app_storage_path() else {
        return Err("未找到主窗布局配置文件".to_string());
    };
    let slot_root = paths::instances_root_dir().join(slot_id);
    let dst_path = slot_root.join("user-data").join("app_storage.json");
    let real_home = paths::real_home_dir();
    let slot_home = slot_root.join("home");
    sync_layout_between(&src_path, &dst_path, &real_home, &slot_home)
}

/// Sync primary UI & Side-pane layout to all slots.
/// Idle/stopped slots are updated immediately; running slots are queued safely (never overwritten mid-session).
pub fn sync_primary_layout_all() -> Result<String, String> {
    let root = paths::instances_root_dir();
    let running = discover_antigravity_windows();
    let mut synced = 0usize;
    let mut queued = 0usize;

    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let slot_id = name.to_lowercase();
            if !slot_id.starts_with("slot-") && !slot_id.starts_with("acc-") {
                continue;
            }
            if running.contains_key(&slot_id) {
                let flag = p.join(".pending_layout_sync");
                let _ = std::fs::write(&flag, "1");
                queued += 1;
            } else if sync_layout_to_slot(&slot_id).is_ok() {
                synced += 1;
            }
        }
    }

    if synced == 0 && queued == 0 {
        return Ok("当前尚无副窗记录，下次新开窗口时将自动继承主窗布局".to_string());
    }
    Ok(format!(
        "主窗布局同步完成：已立即更新 {synced} 个空闲副窗，{queued} 个运行中副窗已排队（下次启动生效）"
    ))
}

/// Check whether an account is restricted before launching a desktop window.
/// Returns `Err("ACCOUNT_RESTRICTED:<status>: <reason>")` when `!force` and `acc.tos_status`
/// is a known restricted state.
pub fn check_launch_restriction(acc: &AccountRecord, force: bool) -> Result<(), String> {
    if force {
        return Ok(());
    }
    let status = acc.tos_status.trim().to_ascii_lowercase();
    let default_reason = match status.as_str() {
        "validation_required" => "需要完成 Google 账号身份验证",
        "unsupported_location" => {
            "Google 账号关联地区不受支持 (UNSUPPORTED_LOCATION)，请检测当前出口 IP 或申请更改账号关联地区"
        }
        "tos_violation" => "账号触发服务条款风控 (TOS_VIOLATION)",
        "suspended" => "账号已被暂停或封禁 (SUSPENDED)",
        "scope_outdated" => "OAuth 授权范围已过期，请重新登录",
        "auth_expired" => "OAuth 授权已失效，请重新登录",
        _ => return Ok(()),
    };
    let reason = acc
        .tos_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_reason);
    Err(format!("ACCOUNT_RESTRICTED:{status}: {reason}"))
}

/// Format an OAuth login/callback result message, explicitly warning when the imported
/// account has a restricted `tos_status`.
pub fn format_restricted_oauth_message(prefix: &str, rec: &AccountRecord) -> String {
    match check_launch_restriction(rec, false) {
        Ok(()) => format!("{prefix} {}", rec.email),
        Err(err) => {
            let detail = err
                .strip_prefix("ACCOUNT_RESTRICTED:")
                .unwrap_or(err.as_str());
            if let Some(url) = rec
                .appeal_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!(
                    "已保存账号 {}，但当前受限（{detail}）。请先处理后再打开窗口：{url}",
                    rec.email
                )
            } else {
                format!(
                    "已保存账号 {}，但当前受限（{detail}）。请先处理后再打开窗口。",
                    rec.email
                )
            }
        }
    }
}

/// Open an additional native window sharing the EXACT same account, HOME,
/// device identity, and conversation store (safe same-account multi-window for local + SSH remote work).
///
/// Antigravity 2.43.1+ uses Electron `requestSingleInstanceLock()`, whose `second-instance` handler
/// ignores `--new-window` and merely focuses the existing window. When `target_slot` already has a
/// running PID, send native `Ctrl+Shift+N` (Windows) or trigger `File -> New Window` (macOS).
pub fn open_same_account_window(
    slot_id: &str,
    exe_override: Option<&str>,
    proxy_url: Option<&str>,
) -> Result<String, String> {
    let raw_slot = slot_id.trim().to_lowercase();
    let target_slot = if raw_slot.is_empty() {
        "primary".to_string()
    } else {
        raw_slot
    };

    let running = discover_antigravity_windows();
    if let Some(&(pid, _)) = running.get(&target_slot) {
        if pid > 0 {
            #[cfg(target_os = "windows")]
            {
                win_proc::send_ctrl_shift_n_windows(pid)?;
                return if target_slot == "primary" {
                    Ok(format!(
                        "已通过 Ctrl+Shift+N 为主账号窗口 (PID {pid}) 打开同号新窗口（共用同一身份与会话列表）"
                    ))
                } else {
                    Ok(format!(
                        "已通过 Ctrl+Shift+N 为槽位 {target_slot} (PID {pid}) 打开同号新窗口（共用同一身份与会话列表）"
                    ))
                };
            }
            #[cfg(target_os = "macos")]
            {
                let menu_script = format!(
                    "tell application \"System Events\" to tell (first process whose unix id is {pid})\n\
                       set frontmost to true\n\
                       delay 0.12\n\
                       click menu item \"New Window\" of menu 1 of menu bar item \"File\" of menu bar 1\n\
                     end tell"
                );
                let menu_ok = Command::new("osascript")
                    .args(["-e", &menu_script])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !menu_ok {
                    let key_script = format!(
                        "tell application \"System Events\" to tell (first process whose unix id is {pid})\n\
                           set frontmost to true\n\
                           delay 0.12\n\
                           keystroke \"n\" using {{command down, shift down}}\n\
                         end tell"
                    );
                    let out = Command::new("osascript")
                        .args(["-e", &key_script])
                        .output()
                        .map_err(|e| format!("执行 macOS AppleScript 打开同号窗口失败: {e}"))?;
                    if !out.status.success() {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        return Err(format!(
                            "通过菜单 File -> New Window 与 Cmd+Shift+N 打开槽位 {target_slot} (PID {pid}) 新窗口均失败: {stderr}"
                        ));
                    }
                }
                return if target_slot == "primary" {
                    Ok(format!(
                        "已为主账号窗口 (PID {pid}) 打开同号新窗口（共用同一身份与会话列表）"
                    ))
                } else {
                    Ok(format!(
                        "已为槽位 {target_slot} (PID {pid}) 打开同号新窗口（共用同一身份与会话列表）"
                    ))
                };
            }
        }
    }

    let exe = exe_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(paths::detect_antigravity_exe)
        .ok_or_else(|| "未检测到 Antigravity 客户端，请在设置中指定可执行文件路径".to_string())?;

    if target_slot == "primary" {
        #[cfg(target_os = "windows")]
        {
            const DETACHED_PROCESS: u32 = 0x00000008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
            let mut cmd = Command::new(&exe);
            cmd.arg("--new-window")
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn()
                .map_err(|e| format!("新开主账号窗口失败: {e}"))?;
        }
        #[cfg(target_os = "macos")]
        {
            let res = Command::new("open")
                .args(["-n", "-a", "Antigravity", "--args", "--new-window"])
                .spawn();
            if res.is_err() {
                Command::new(&exe)
                    .arg("--new-window")
                    .spawn()
                    .map_err(|e| format!("新开主账号窗口失败: {e}"))?;
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Command::new(&exe)
                .arg("--new-window")
                .spawn()
                .map_err(|e| format!("新开主账号窗口失败: {e}"))?;
        }
        return Ok("已新开主账号同号窗口（共用同一套身份与会话列表，安全适用于多项目/SSH远程）".to_string());
    }

    let (slot_home, slot_user_data) = prepare_slot_home(&target_slot)?;
    let mut cmd = Command::new(&exe);
    cmd.arg(format!("--user-data-dir={}", slot_user_data.to_string_lossy()))
        .arg("--new-window");
    apply_isolated_file_token_env(&mut cmd);
    #[cfg(target_os = "windows")]
    {
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        let real_home = paths::real_home_dir();
        let appdata = std::env::var("APPDATA")
            .unwrap_or_else(|_| real_home.join("AppData").join("Roaming").to_string_lossy().to_string());
        let localappdata = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| real_home.join("AppData").join("Local").to_string_lossy().to_string());
        cmd.env("USERPROFILE", &slot_home)
            .env("HOME", &slot_home)
            .env("APPDATA", appdata)
            .env("LOCALAPPDATA", localappdata)
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd.env("HOME", &slot_home);
    }
    apply_account_proxy_to_command(&mut cmd, proxy_url);
    cmd.spawn()
        .map_err(|e| format!("新开同号窗口 {target_slot} 失败: {e}"))?;
    Ok(format!("已为槽位 {target_slot} 新开同号窗口（共用同一身份与会话列表）"))
}

/// Launch a dedicated physically-isolated Antigravity sub-window (`acc-<email>`) bound to a specific account.
/// If the account is already active in a running window, safely opens a same-account `--new-window` instead
/// of creating a second isolated HOME slot.
pub async fn launch_new_slot(
    acc: &mut AccountRecord,
    exe_override: Option<&str>,
) -> Result<String, String> {
    let exe = exe_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(paths::detect_antigravity_exe)
        .ok_or_else(|| "未检测到 Antigravity 客户端，请在设置中指定可执行文件路径".to_string())?;

    let target_email = acc.email.trim().to_lowercase();
    let dedicated_slot_id = sanitize_account_slot_id(&target_email);
    let running = discover_antigravity_windows();

    // If this exact account is already active in primary or its dedicated slot, open a same-account window.
    if running.contains_key(&dedicated_slot_id) {
        return open_same_account_window(&dedicated_slot_id, exe_override, acc.proxy_url.as_deref());
    }
    let primary_live_email = if running.contains_key("primary") {
        let (_, ls_procs) = tokio::task::spawn_blocking(discover_windows_and_language_servers)
            .await
            .unwrap_or_default();
        if let Some(pls) = ls_procs.into_iter().find(|p| p.slot_id == "primary") {
            if let Some(port) = pls.port {
                query_ls_user_email(port, &pls.csrf_token).await
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    if primary_live_email
        .as_deref()
        .map(|s| s.trim().eq_ignore_ascii_case(&target_email))
        .unwrap_or(false)
    {
        return open_same_account_window("primary", exe_override, acc.proxy_url.as_deref());
    }

    let slot_id = dedicated_slot_id;
    let cdp_port: u16 = allocate_cdp_port_for_slot(&slot_id, &running);

    let (slot_home, slot_user_data) = prepare_slot_home(&slot_id)?;
    let slot_root = paths::instances_root_dir().join(&slot_id);
    write_slot_account_marker(&slot_root, &target_email);

    // Silently inherit primary window Side-pane & UI layout before launching slot
    let _ = sync_layout_to_slot(&slot_id);
    let _ = std::fs::remove_file(slot_root.join(".pending_layout_sync"));

    // Write account OAuth token before launch (both Desktop App & agy CLI paths)
    let client = google_api::build_http_client_for_account(acc)?;
    let access_token = google_api::ensure_access_token_for_credential(&client, acc).await?;
    ensure_account_has_aicode_scope(acc)?;
    let payload = credential::build_antigravity_oauth_payload(acc, &access_token);
    credential::write_home_tokens_in_place(&slot_home, &payload)?;

    let mut cmd = Command::new(&exe);
    cmd.arg(format!("--user-data-dir={}", slot_user_data.to_string_lossy()))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--remote-debugging-port={cdp_port}"));
    apply_isolated_file_token_env(&mut cmd);

    #[cfg(target_os = "windows")]
    {
        let real_home = paths::real_home_dir();
        let appdata = std::env::var("APPDATA")
            .unwrap_or_else(|_| real_home.join("AppData").join("Roaming").to_string_lossy().to_string());
        let localappdata = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| real_home.join("AppData").join("Local").to_string_lossy().to_string());
        cmd.env("USERPROFILE", &slot_home)
            .env("HOME", &slot_home)
            .env("APPDATA", appdata)
            .env("LOCALAPPDATA", localappdata);
    }
    #[cfg(not(target_os = "windows"))]
    {
        cmd.env("HOME", &slot_home);
    }
    apply_account_proxy_to_command(&mut cmd, acc.proxy_url.as_deref());

    cmd.spawn()
        .map_err(|e| format!("启动副窗 {slot_id} 失败: {e}"))?;

    // 短轮询确认新副窗主进程已出现在进程表中（最长 2.6s），确保随后缓存刷新即可见到新窗，防止用户误判没点上而重复点击开出 2 个窗口
    let slot_wait = slot_id.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2600);
        while std::time::Instant::now() < deadline {
            if discover_antigravity_windows().contains_key(&slot_wait) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(220));
        }
    })
    .await;

    Ok(format!("已启动副窗 {slot_id} (账号: {}, CDP: {cdp_port})", acc.email))
}

#[cfg(target_os = "windows")]
pub fn focus_window_by_pid(pid: u32) -> Result<(), String> {
    win_proc::focus_window_by_pid_native(pid)
}

#[cfg(target_os = "macos")]
pub fn focus_window_by_pid(pid: u32) -> Result<(), String> {
    let script = format!(
        "tell application \"System Events\" to set frontmost of (first process whose unix id is {pid}) to true"
    );
    let _ = Command::new("osascript").args(["-e", &script]).output();
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn focus_window_by_pid(_pid: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn close_slot_window(slot_id: &str, pid: u32) -> Result<(), String> {
    let slot_key = slot_id.trim().to_lowercase();
    if slot_key.is_empty() {
        return Err("缺少目标窗口标识".to_string());
    }
    let mut ls_pids: Vec<u32> = discover_language_servers()
        .into_iter()
        .filter(|l| l.slot_id == slot_key)
        .map(|l| l.pid)
        .collect();
    if pid > 0 {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    ls_pids.retain(|&p| p > 0 && p != pid);
    for lpid in &ls_pids {
        let _ = Command::new("taskkill")
            .args(["/PID", &lpid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    // 短轮询等待目标窗口主进程退出（最多 2.2s），确保紧接着的实例刷新不再读到滞留进程
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2200);
    while std::time::Instant::now() < deadline {
        if !discover_antigravity_windows().contains_key(&slot_key) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(180));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn close_slot_window(slot_id: &str, pid: u32) -> Result<(), String> {
    let slot_key = slot_id.trim().to_lowercase();
    if slot_key.is_empty() {
        return Err("缺少目标窗口标识".to_string());
    }
    let mut target_pids: Vec<u32> = Vec::new();
    if pid > 0 {
        target_pids.push(pid);
    }
    for l in discover_language_servers() {
        if l.slot_id == slot_key && l.pid > 0 && !target_pids.contains(&l.pid) {
            target_pids.push(l.pid);
        }
    }
    for &p in &target_pids {
        let _ = Command::new("kill").args(["-TERM", &p.to_string()]).output();
    }
    if !target_pids.is_empty() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2200);
        loop {
            let any_alive = target_pids.iter().any(|&p| {
                Command::new("kill")
                    .args(["-0", &p.to_string()])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            });
            if !any_alive {
                break;
            }
            if std::time::Instant::now() >= deadline {
                for &p in &target_pids {
                    let _ = Command::new("kill").args(["-KILL", &p.to_string()]).output();
                }
                std::thread::sleep(std::time::Duration::from_millis(180));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
    }
    Ok(())
}

/// Build the ordered list of slots to display in the UI.
/// Always keeps `"primary"` first so users can inspect/pre-switch the primary account even when closed,
/// and ONLY includes sub-slots (`slot-N`) that have a real running UI window process (ignoring orphan
/// `language_server` processes so closed windows never linger as unclosable ghost cards).
pub fn resolve_display_slots(win_map: &HashMap<String, (u32, Option<u16>)>) -> Vec<String> {
    let mut all_slots: HashSet<String> = HashSet::new();
    all_slots.insert("primary".to_string());
    for k in win_map.keys() {
        all_slots.insert(k.clone());
    }
    let mut slot_list: Vec<String> = all_slots.into_iter().collect();
    slot_list.sort_by(|a, b| {
        if a == "primary" {
            std::cmp::Ordering::Less
        } else if b == "primary" {
            std::cmp::Ordering::Greater
        } else {
            let na = a.trim_start_matches("slot-").parse::<u32>().ok();
            let nb = b.trim_start_matches("slot-").parse::<u32>().ok();
            match (na, nb) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => a.cmp(b),
            }
        }
    });
    slot_list
}

/// Build full snapshot of all running instances (primary + slot-N) with live LS status & sessions.
pub async fn collect_instances(
    accounts: &[AccountRecord],
    pending_map: &HashMap<String, String>,
    last_switch_map: &HashMap<String, i64>,
) -> (Vec<InstanceInfo>, HashMap<String, String>) {
    let (win_map, ls_procs) = tokio::task::spawn_blocking(discover_windows_and_language_servers)
        .await
        .unwrap_or_default();

    let mut ls_by_slot: HashMap<String, LanguageServerProc> = HashMap::new();
    for ls in ls_procs {
        ls_by_slot.entry(ls.slot_id.clone()).or_insert(ls);
    }

    let slot_list = resolve_display_slots(&win_map);

    let mut instances = Vec::new();
    let mut model_name_map: HashMap<String, String> = HashMap::new();

    for slot_id in slot_list {
        let win = win_map.get(&slot_id);
        let ls = ls_by_slot.get(&slot_id);
        // 严格以实体桌面 UI 窗口存活为准，杜绝孤儿 language_server 造成已关窗仍报“运行中”的幽灵窗口
        let running = win.is_some();

        let mut email = read_slot_email_from_file(&slot_id);
        let mut email_verified_live = false;
        let mut sessions = Vec::new();
        if running {
            if let Some(l) = ls {
                if let Some(port) = l.port {
                    if let Some(live_email) = query_ls_user_email(port, &l.csrf_token).await {
                        email = Some(live_email);
                        email_verified_live = true;
                    }
                    sessions = query_ls_trajectories(port, &l.csrf_token).await;
                    if model_name_map.is_empty() {
                        model_name_map = query_ls_model_map(port, &l.csrf_token).await;
                    }
                }
            }
        }

        let total_sessions = sessions.len();
        // Keep 30-minute recent window so background session->account attribution stays accurate
        let cutoff_recent = chrono::Utc::now() - chrono::Duration::seconds(1800);
        let active_sessions: Vec<ActiveSessionInfo> = sessions
            .into_iter()
            .filter(|s| {
                if s.status == "running" {
                    return true;
                }
                if let Some(ref ts_str) = s.updated_at {
                    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str) {
                        return dt.with_timezone(&chrono::Utc) >= cutoff_recent;
                    }
                }
                false
            })
            .collect();
        let busy = running && active_sessions.iter().any(|s| s.status == "running");

        let mut quota_5h = None;
        let mut quota_argon = None;
        let mut plan_tier = None;
        if let Some(ref em) = email {
            if let Some(acc) = accounts
                .iter()
                .find(|a| a.email.trim().to_lowercase() == *em)
            {
                if let Some(ref q) = acc.quota {
                    if q.five_hour.is_verified() {
                        quota_5h = Some(q.five_hour.remaining_pct);
                    }
                    if q.argon.is_verified() {
                        quota_argon = Some(q.argon.remaining_pct);
                    }
                    plan_tier = Some(q.plan_tier.clone());
                }
            }
        }

        let display_name = if slot_id == "primary" {
            "主账号窗口".to_string()
        } else if slot_id.starts_with("acc-") {
            let label = read_slot_account_marker(&paths::instances_root_dir().join(&slot_id))
                .unwrap_or_else(|| slot_id.trim_start_matches("acc-").to_string());
            format!("专属副窗 {label}")
        } else {
            format!("多开窗口 {}", slot_id.trim_start_matches("slot-"))
        };

        instances.push(InstanceInfo {
            slot_id: slot_id.clone(),
            display_name,
            is_primary: slot_id == "primary",
            running,
            pid: win.map(|w| w.0),
            ls_pid: if running { ls.map(|l| l.pid) } else { None },
            ls_port: if running { ls.and_then(|l| l.port) } else { None },
            cdp_port: win.and_then(|w| w.1),
            email,
            email_verified_live,
            active_sessions,
            total_sessions,
            busy,
            pending_failover: running && pending_map.contains_key(&slot_id),
            failover_target: if running {
                pending_map.get(&slot_id).cloned()
            } else {
                None
            },
            quota_5h_pct: quota_5h,
            quota_argon_pct: quota_argon,
            plan_tier,
            last_switch_at: last_switch_map.get(&slot_id).copied(),
        });
    }

    (instances, model_name_map)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConversationMigrationSource {
    pub id: String,
    pub label: String,
    pub path: String,
    pub conversation_count: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConversationMigrationResult {
    pub copied_conversations: usize,
    pub skipped_existing: usize,
    pub rewritten_uuids: usize,
    pub copied_aux_files: usize,
    pub message: String,
}

fn count_conv_dbs(agy_dir: &Path) -> usize {
    let conv_dir = agy_dir.join("conversations");
    let Ok(rd) = std::fs::read_dir(conv_dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.eq_ignore_ascii_case("db"))
                .unwrap_or(false)
        })
        .count()
}

fn resolve_slot_agy_dir(slot_id: &str) -> Result<PathBuf, String> {
    let norm = slot_id.trim();
    if norm.is_empty() {
        return Err("槽位 ID 不能为空".to_string());
    }
    if norm == "primary" {
        return Ok(paths::real_home_dir().join(".gemini").join("antigravity"));
    }
    if norm.contains('/') || norm.contains('\\') || norm.contains("..") {
        return Err("非法的槽位 ID".to_string());
    }
    Ok(paths::instances_root_dir().join(norm).join(".gemini").join("antigravity"))
}

pub fn list_conversation_migration_sources(
    accounts: &[AccountRecord],
) -> Vec<ConversationMigrationSource> {
    let mut out = Vec::new();
    let primary_dir = paths::real_home_dir().join(".gemini").join("antigravity");
    out.push(ConversationMigrationSource {
        id: "primary".to_string(),
        label: "主账号窗口 (primary)".to_string(),
        path: primary_dir.to_string_lossy().to_string(),
        conversation_count: count_conv_dbs(&primary_dir),
    });

    let mut seen_ids = std::collections::HashSet::new();
    seen_ids.insert("primary".to_string());

    if let Ok(rd) = std::fs::read_dir(paths::instances_root_dir()) {
        let mut entries: Vec<String> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.is_dir() {
                    e.file_name().to_str().map(|s| s.to_string())
                } else {
                    None
                }
            })
            .filter(|name| name.starts_with("acc-") || name.starts_with("slot-"))
            .collect();
        entries.sort();
        for sid in entries {
            let agy_dir = paths::instances_root_dir().join(&sid).join(".gemini").join("antigravity");
            let cnt = count_conv_dbs(&agy_dir);
            let email_hint = accounts
                .iter()
                .find(|a| sanitize_account_slot_id(&a.email) == sid)
                .map(|a| a.email.clone())
                .or_else(|| {
                    std::fs::read_to_string(paths::instances_root_dir().join(&sid).join(".slot_account"))
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| s.contains('@'))
                });
            let label = match email_hint {
                Some(em) => format!("{em} ({sid})"),
                None => sid.clone(),
            };
            if seen_ids.insert(sid.clone()) {
                out.push(ConversationMigrationSource {
                    id: sid,
                    label,
                    path: agy_dir.to_string_lossy().to_string(),
                    conversation_count: cnt,
                });
            }
        }
    }
    out
}

fn is_uuid36(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if *ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn replace_bytes_equal_len(data: &mut [u8], pairs: &[(&[u8], &[u8])]) -> usize {
    let mut hits = 0usize;
    for &(from, to) in pairs {
        if from.len() != to.len() || from.is_empty() || data.len() < from.len() {
            continue;
        }
        let mut i = 0usize;
        while i + from.len() <= data.len() {
            if &data[i..i + from.len()] == from {
                data[i..i + to.len()].copy_from_slice(to);
                hits += 1;
                i += to.len();
            } else {
                i += 1;
            }
        }
    }
    hits
}

fn replace_text_pairs(s: &str, pairs: &[(String, String)]) -> (String, usize) {
    let mut out = s.to_string();
    let mut hits = 0usize;
    for (from, to) in pairs {
        if from.is_empty() || from == to {
            continue;
        }
        let c = out.matches(from.as_str()).count();
        if c > 0 {
            out = out.replace(from.as_str(), to.as_str());
            hits += c;
        }
    }
    (out, hits)
}

fn rewrite_conversation_db_uuids(
    db_path: &Path,
    old_cid: &str,
    new_cid: &str,
) -> Result<usize, String> {
    let conn = rusqlite::Connection::open(db_path)
        .map_err(|e| format!("打开目标会话库 {} 失败: {e}", db_path.display()))?;
    let mut uuid_pairs: Vec<(String, String)> = Vec::new();
    let mut seen_from = std::collections::HashSet::new();
    if is_uuid36(old_cid) && old_cid != new_cid {
        uuid_pairs.push((old_cid.to_lowercase(), new_cid.to_lowercase()));
        seen_from.insert(old_cid.to_lowercase());
    }

    let has_table = |name: &str| -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1 LIMIT 1",
            [name],
            |_| Ok(true),
        )
        .unwrap_or(false)
    };

    if has_table("trajectory_meta") {
        let mut meta_rows: Vec<(String, String)> = Vec::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT trajectory_id, cascade_id FROM trajectory_meta")
        {
            if let Ok(iter) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            }) {
                for row in iter.flatten() {
                    meta_rows.push(row);
                }
            }
        }
        for (old_tid, old_row_cid) in &meta_rows {
            let tid_low = old_tid.trim().to_lowercase();
            if is_uuid36(&tid_low) && seen_from.insert(tid_low.clone()) {
                let replacement = if tid_low == old_cid.to_lowercase() {
                    new_cid.to_lowercase()
                } else {
                    uuid::Uuid::new_v4().to_string()
                };
                uuid_pairs.push((tid_low, replacement));
            }
            let cid_low = old_row_cid.trim().to_lowercase();
            if is_uuid36(&cid_low) && seen_from.insert(cid_low.clone()) {
                uuid_pairs.push((cid_low, new_cid.to_lowercase()));
            }
        }

        // Update primary trajectory_meta rows safely using a lookup map
        let map: std::collections::HashMap<String, String> = uuid_pairs.iter().cloned().collect();
        for (old_tid, old_row_cid) in meta_rows {
            let new_tid = map
                .get(&old_tid.trim().to_lowercase())
                .cloned()
                .unwrap_or_else(|| old_tid.clone());
            let new_row_cid = map
                .get(&old_row_cid.trim().to_lowercase())
                .cloned()
                .unwrap_or_else(|| new_cid.to_string());
            conn.execute(
                "UPDATE trajectory_meta SET trajectory_id = ?1, cascade_id = ?2 WHERE trajectory_id = ?3",
                rusqlite::params![new_tid, new_row_cid, old_tid],
            )
            .map_err(|e| format!("重写 trajectory_meta 失败: {e}"))?;
        }
    }

    if uuid_pairs.is_empty() {
        return Ok(0);
    }

    let byte_pairs_owned: Vec<(Vec<u8>, Vec<u8>)> = uuid_pairs
        .iter()
        .map(|(a, b)| (a.as_bytes().to_vec(), b.as_bytes().to_vec()))
        .collect();
    let byte_pairs: Vec<(&[u8], &[u8])> = byte_pairs_owned
        .iter()
        .map(|(a, b)| (a.as_slice(), b.as_slice()))
        .collect();

    let mut total_rewritten = uuid_pairs.len();

    // Rewrite equal-length 36-byte UUIDs inside all protobuf/blob tables without changing varint length prefixes.
    // Intentionally leaves `gen_metadata` untouched so `usage_tracker` fingerprint deduplication prevents double-counting.
    let targets: &[(&str, &str, &[&str])] = &[
        (
            "steps",
            "idx",
            &[
                "metadata",
                "error_details",
                "permissions",
                "task_details",
                "render_info",
                "step_payload",
            ],
        ),
        ("trajectory_metadata_blob", "id", &["data"]),
        ("executor_metadata", "idx", &["data"]),
        ("parent_references", "idx", &["data"]),
        ("battle_mode_infos", "idx", &["data"]),
    ];

    for (table, pk, cols) in targets {
        if !has_table(table) {
            continue;
        }
        let mut existing_cols = std::collections::HashSet::new();
        if let Ok(mut ti) = conn.prepare(&format!("PRAGMA table_info(\"{table}\")")) {
            if let Ok(iter) = ti.query_map([], |r| r.get::<_, String>(1)) {
                for name in iter.flatten() {
                    existing_cols.insert(name);
                }
            }
        }
        let present_cols: Vec<&str> = cols
            .iter()
            .copied()
            .filter(|c| existing_cols.contains(*c))
            .collect();
        if present_cols.is_empty() || !existing_cols.contains(*pk) {
            continue;
        }
        let select_cols = present_cols.join(", ");
        let sql = format!("SELECT {pk}, {select_cols} FROM {table}");
        let mut updates: Vec<(rusqlite::types::Value, Vec<(String, rusqlite::types::Value)>)> =
            Vec::new();
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(row)) = rows.next() {
                    let Ok(pk_val) = row.get::<_, rusqlite::types::Value>(0) else {
                        continue;
                    };
                    let mut changed_cols = Vec::new();
                    for (ci, col_name) in present_cols.iter().enumerate() {
                        let Ok(val) = row.get::<_, rusqlite::types::Value>(ci + 1) else {
                            continue;
                        };
                        match val {
                            rusqlite::types::Value::Blob(mut bytes) => {
                                let n = replace_bytes_equal_len(&mut bytes, &byte_pairs);
                                if n > 0 {
                                    total_rewritten += n;
                                    changed_cols.push((
                                        (*col_name).to_string(),
                                        rusqlite::types::Value::Blob(bytes),
                                    ));
                                }
                            }
                            rusqlite::types::Value::Text(text) => {
                                let (new_text, n) = replace_text_pairs(&text, &uuid_pairs);
                                if n > 0 {
                                    total_rewritten += n;
                                    changed_cols.push((
                                        (*col_name).to_string(),
                                        rusqlite::types::Value::Text(new_text),
                                    ));
                                }
                            }
                            _ => {}
                        }
                    }
                    if !changed_cols.is_empty() {
                        updates.push((pk_val, changed_cols));
                    }
                }
            }
        }
        for (pk_val, cols_vec) in updates {
            for (col_name, new_val) in cols_vec {
                let upd_sql = format!("UPDATE {table} SET {col_name} = ?1 WHERE {pk} = ?2");
                let _ = conn.execute(&upd_sql, rusqlite::params![new_val, pk_val]);
            }
        }
    }

    Ok(total_rewritten)
}

fn is_text_rewrite_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|x| x.to_str())
            .map(|x| x.to_ascii_lowercase())
            .as_deref(),
        Some("md" | "txt" | "json" | "jsonl" | "yaml" | "yml" | "toml" | "html" | "log")
    )
}

fn copy_dir_one_way_with_uuid_rewrite(
    src_dir: &Path,
    dst_dir: &Path,
    uuid_pairs: &[(String, String)],
) -> usize {
    if !src_dir.is_dir() {
        return 0;
    }
    let _ = std::fs::create_dir_all(dst_dir);
    let mut copied = 0usize;
    let Ok(rd) = std::fs::read_dir(src_dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        let sp = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let raw_name = entry.file_name().to_string_lossy().to_string();
        let (new_name, _) = replace_text_pairs(&raw_name, uuid_pairs);
        let dp = dst_dir.join(new_name);
        if ft.is_dir() {
            copied += copy_dir_one_way_with_uuid_rewrite(&sp, &dp, uuid_pairs);
        } else if ft.is_file() && !dp.exists() {
            if let Some(parent) = dp.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !uuid_pairs.is_empty() && is_text_rewrite_ext(&sp) {
                if let Ok(content) = std::fs::read_to_string(&sp) {
                    let (rewritten, _) = replace_text_pairs(&content, uuid_pairs);
                    if std::fs::write(&dp, rewritten).is_ok() {
                        copied += 1;
                    }
                    continue;
                }
            }
            if std::fs::copy(&sp, &dp).is_ok() {
                copied += 1;
            }
        }
    }
    copied
}

pub(crate) fn migrate_conversations_one_way_between_dirs(
    src_agy_dir: &Path,
    dst_agy_dir: &Path,
    rewrite_ids: bool,
) -> Result<ConversationMigrationResult, String> {
    if !src_agy_dir.is_dir() {
        return Err(format!("来源目录不存在: {}", src_agy_dir.display()));
    }
    let src_conv = src_agy_dir.join("conversations");
    let dst_conv = dst_agy_dir.join("conversations");
    if !src_conv.is_dir() {
        return Err("来源目录中没有可迁移的 conversations 对话文件夹".to_string());
    }
    std::fs::create_dir_all(&dst_conv).map_err(|e| format!("创建目标对话目录失败: {e}"))?;
    for sub in AGY_ISOLATED_DIRS {
        let _ = std::fs::create_dir_all(dst_agy_dir.join(sub));
    }

    let mut copied_conversations = 0usize;
    let mut skipped_existing = 0usize;
    let mut rewritten_uuids = 0usize;
    let mut copied_aux_files = 0usize;
    let mut cid_map: Vec<(String, String)> = Vec::new();

    let rd = std::fs::read_dir(&src_conv).map_err(|e| format!("读取来源对话目录失败: {e}"))?;
    for entry in rd.flatten() {
        let sp = entry.path();
        if !sp.is_file() {
            continue;
        }
        let is_db = sp
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("db"))
            .unwrap_or(false);
        if !is_db {
            continue;
        }
        let old_stem = sp
            .file_stem()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_string();
        if old_stem.is_empty() {
            continue;
        }
        if rewrite_ids && is_uuid36(&old_stem) {
            let new_cid = uuid::Uuid::new_v4().to_string();
            let dp = dst_conv.join(format!("{new_cid}.db"));
            std::fs::copy(&sp, &dp)
                .map_err(|e| format!("复制对话库 {} 失败: {e}", sp.display()))?;
            let n = rewrite_conversation_db_uuids(&dp, &old_stem, &new_cid)?;
            rewritten_uuids += n;
            copied_conversations += 1;
            cid_map.push((old_stem.to_lowercase(), new_cid));
        } else {
            let dp = dst_conv.join(entry.file_name());
            if dp.exists() {
                skipped_existing += 1;
                continue;
            }
            std::fs::copy(&sp, &dp)
                .map_err(|e| format!("复制对话库 {} 失败: {e}", sp.display()))?;
            copied_conversations += 1;
        }
    }

    // One-way copy all remaining 11 isolated trajectory/context subdirectories with UUID rename/rewrite (no symlinks).
    for sub in AGY_ISOLATED_DIRS {
        if *sub == "conversations" {
            continue;
        }
        let src_sub = src_agy_dir.join(sub);
        let dst_sub = dst_agy_dir.join(sub);
        copied_aux_files += copy_dir_one_way_with_uuid_rewrite(&src_sub, &dst_sub, &cid_map);
    }

    let message = if rewrite_ids {
        format!(
            "单向迁移完成：复制 {copied_conversations} 条对话（重写 {rewritten_uuids} 处 UUID 引用防关联），同步辅助文件 {copied_aux_files} 个，跳过已存在 {skipped_existing} 条（源目录未修改未删除）"
        )
    } else {
        format!(
            "单向迁移完成：原样复制 {copied_conversations} 条对话，同步辅助文件 {copied_aux_files} 个，跳过已存在 {skipped_existing} 条（源目录未修改未删除）"
        )
    };

    Ok(ConversationMigrationResult {
        copied_conversations,
        skipped_existing,
        rewritten_uuids,
        copied_aux_files,
        message,
    })
}

pub fn migrate_conversations_one_way(
    source_id: &str,
    target_slot_id: &str,
    rewrite_ids: bool,
) -> Result<ConversationMigrationResult, String> {
    let src = source_id.trim();
    let dst = target_slot_id.trim();
    if src.is_empty() || dst.is_empty() {
        return Err("请选择有效的来源和目标账号".to_string());
    }
    if src == dst {
        return Err("来源和目标不能是同一个账号目录".to_string());
    }
    let src_dir = resolve_slot_agy_dir(src)?;
    let dst_dir = if dst == "primary" {
        resolve_slot_agy_dir(dst)?
    } else {
        let (_, agy_dir) = prepare_slot_home(dst)?;
        agy_dir
    };
    migrate_conversations_one_way_between_dirs(&src_dir, &dst_dir, rewrite_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_display_slots_ignores_orphan_ls_and_orders_numerically() {
        let mut wins: HashMap<String, (u32, Option<u16>)> = HashMap::new();
        wins.insert("slot-10".to_string(), (10010, Some(9232)));
        wins.insert("slot-2".to_string(), (10002, Some(9224)));
        wins.insert("slot-1".to_string(), (10001, Some(9223)));

        // primary 即使未运行也排第一，且副窗按数值顺序排列（slot-2 在 slot-10 之前）
        let slots = resolve_display_slots(&wins);
        assert_eq!(slots, vec!["primary", "slot-1", "slot-2", "slot-10"]);

        // 仅主窗运行时，结果严格只有 1 项，不会凭空混入已关闭副窗
        let mut only_primary: HashMap<String, (u32, Option<u16>)> = HashMap::new();
        only_primary.insert("primary".to_string(), (36740, None));
        assert_eq!(resolve_display_slots(&only_primary), vec!["primary"]);
    }

    #[test]
    fn test_decide_stopped_slot_action_launches_when_restart_enabled() {
        assert_eq!(decide_stopped_slot_action(true), StoppedSlotAction::LaunchNow);
        assert_eq!(decide_stopped_slot_action(false), StoppedSlotAction::WriteOnly);
    }

    #[test]
    fn test_slot_shared_lists_exclude_private_and_isolated_dirs() {
        for forbidden in [
            "daemon",
            "presence",
            "crashes",
            "cache",
            "conversations",
            "brain",
            "chapter_titles",
            "annotations",
            "context_state",
            "worktrees",
            "browser_recordings",
            "playground",
            "knowledge",
            "implicit",
            "code_tracker",
            "scratch",
        ] {
            assert!(
                !AGY_SHARED_DIRS.contains(&forbidden),
                "AGY_SHARED_DIRS must keep `{forbidden}` isolated per slot"
            );
        }
        for required in ["builtin", "lib", "global_workflows", "plugin_data", "sidecar_data", "mcp", "bin"] {
            assert!(
                AGY_SHARED_DIRS.contains(&required),
                "AGY_SHARED_DIRS missing `{required}`"
            );
        }
        assert_eq!(AGY_ISOLATED_DIRS.len(), 12);
        for forbidden_home in ["Library", ".golgi", ".antigravity_cockpit"] {
            assert!(
                !HOME_SHARED_DIRS.contains(&forbidden_home),
                "HOME_SHARED_DIRS must not hardcode `{forbidden_home}`"
            );
        }
        for required_home in ["Desktop", "Documents", "Downloads", "Pictures", ".ssh", ".config", ".gravityhub"] {
            assert!(
                HOME_SHARED_DIRS.contains(&required_home),
                "HOME_SHARED_DIRS missing `{required_home}`"
            );
        }
        assert!(GEMINI_SHARED_FILES.contains(&"GEMINI.md"));
        assert!(HOME_SHARED_FILES.contains(&".gitconfig"));
    }

    #[test]
    fn test_prepare_slot_home_links_shared_dirs_and_files_safely() {
        let tmp = std::env::temp_dir().join(format!(
            "gravityhub_slot_home_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let real_home = tmp.join("real_home");
        let slot_root = tmp.join("acc-test-example-com");

        // Populate subset of real home dirs/files (intentionally omit Music/Videos/etc.)
        std::fs::create_dir_all(real_home.join("Desktop")).unwrap();
        std::fs::write(real_home.join("Desktop").join("note.txt"), "hello desktop").unwrap();
        std::fs::create_dir_all(real_home.join(".config")).unwrap();
        std::fs::create_dir_all(real_home.join(".gemini").join("antigravity").join("mcp")).unwrap();
        std::fs::write(
            real_home.join(".gemini").join("antigravity").join("mcp").join("tool.json"),
            "{}",
        )
        .unwrap();
        // Isolated conversation dir with a real file AND a legacy pre-existing link in the slot
        let real_convs = real_home.join(".gemini").join("antigravity").join("conversations");
        std::fs::create_dir_all(&real_convs).unwrap();
        std::fs::write(real_convs.join("history.db"), "keep-me").unwrap();
        let legacy_slot_convs = slot_root.join("home").join(".gemini").join("antigravity").join("conversations");
        link_shared_dir(&real_convs, &legacy_slot_convs);

        // Isolated dir that must NOT be linked
        std::fs::create_dir_all(real_home.join(".gemini").join("antigravity").join("daemon")).unwrap();
        std::fs::write(real_home.join(".gemini").join("GEMINI.md"), "# global rules").unwrap();
        std::fs::write(real_home.join(".gitconfig"), "[user]\nname = Test\n").unwrap();

        // Pre-create an existing local dir & file in slot_home to verify we never overwrite or delete user data
        let existing_slot_cache = slot_root.join("home").join(".cache");
        std::fs::create_dir_all(&existing_slot_cache).unwrap();
        std::fs::write(existing_slot_cache.join("keep.txt"), "precious").unwrap();
        std::fs::create_dir_all(real_home.join(".cache")).unwrap();

        let (slot_home, slot_user_data) = prepare_slot_home_in(&real_home, &slot_root).unwrap();
        assert!(slot_user_data.is_dir());

        // Shared identity-free dirs & files work and reflect real_home content
        assert_eq!(
            std::fs::read_to_string(slot_home.join("Desktop").join("note.txt")).unwrap(),
            "hello desktop"
        );
        assert!(slot_home.join(".config").is_dir());
        assert_eq!(
            std::fs::read_to_string(
                slot_home
                    .join(".gemini")
                    .join("antigravity")
                    .join("mcp")
                    .join("tool.json")
            )
            .unwrap(),
            "{}"
        );
        // Legacy conversations junction was safely detached into an empty real directory,
        // and real_home/conversations/history.db MUST remain 100% intact!
        let slot_convs = slot_home.join(".gemini").join("antigravity").join("conversations");
        assert!(slot_convs.is_dir());
        assert!(!slot_convs.join("history.db").exists(), "slot must not share primary conversations");
        assert_eq!(std::fs::read_to_string(real_convs.join("history.db")).unwrap(), "keep-me");
        assert_eq!(
            std::fs::read_to_string(slot_home.join(".gemini").join("GEMINI.md")).unwrap(),
            "# global rules"
        );
        assert_eq!(
            std::fs::read_to_string(slot_home.join(".gitconfig")).unwrap(),
            "[user]\nname = Test\n"
        );

        // Missing source dirs are skipped (no broken links)
        assert!(slot_home.join("Downloads").symlink_metadata().is_err());
        assert!(slot_home.join("Music").symlink_metadata().is_err());

        // Isolated dir is NOT linked
        assert!(slot_home
            .join(".gemini")
            .join("antigravity")
            .join("daemon")
            .symlink_metadata()
            .is_err());

        // Existing slot dir was preserved untouched
        assert_eq!(
            std::fs::read_to_string(slot_home.join(".cache").join("keep.txt")).unwrap(),
            "precious"
        );

        // Idempotent second call succeeds cleanly
        let _ = prepare_slot_home_in(&real_home, &slot_root).unwrap();

        // Clean up safely: unlink junctions/symlinks before removing temp dir
        for rel in ["Desktop", ".config"] {
            let p = slot_home.join(rel);
            let _ = std::fs::remove_dir(&p).or_else(|_| std::fs::remove_file(&p));
        }
        let mcp_p = slot_home.join(".gemini").join("antigravity").join("mcp");
        let _ = std::fs::remove_dir(&mcp_p).or_else(|_| std::fs::remove_file(&mcp_p));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_sanitize_account_slot_id_is_dedicated_and_safe() {
        assert_eq!(sanitize_account_slot_id("Alice@Example.com"), "acc-alice-example-com");
        assert_eq!(sanitize_account_slot_id("..\\..\\evil/user@x.io"), "acc-evil-user-x-io");
        assert_eq!(sanitize_account_slot_id("   "), "acc-default");
    }

    #[test]
    fn test_sanitize_cli_slot_id_blocks_path_traversal() {
        assert_eq!(sanitize_cli_slot_id("user@example.com"), "cli-user-example-com");
        assert_eq!(sanitize_cli_slot_id("cli-orca-1"), "cli-orca-1");
        assert_eq!(sanitize_cli_slot_id("..\\..\\evil/slot"), "cli-evil-slot");
        assert_eq!(sanitize_cli_slot_id("   "), "cli-default");
    }

    #[test]
    fn test_prepare_cli_slot_in_writes_token_and_builds_isolated_env_with_proxy() {
        let tmp = std::env::temp_dir().join(format!(
            "gravityhub_cli_slot_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let real_home = tmp.join("real_home");
        let inst_root = tmp.join("instances");
        std::fs::create_dir_all(real_home.join(".gemini").join("antigravity-cli")).unwrap();
        std::fs::write(
            real_home
                .join(".gemini")
                .join("antigravity-cli")
                .join("jetski_state.pbtxt"),
            "state: ok\n",
        )
        .unwrap();

        let payload = r#"{"token":{"access_token":"at","refresh_token":"rt"},"auth_method":"consumer","id_token":""}"#;
        let prep = prepare_cli_slot_in(
            &real_home,
            &inst_root,
            "orca-pane-1",
            payload,
            "Alice@Example.com",
            Some("http://127.0.0.1:7891"),
            &["--model".to_string(), "gemini-4-neon".to_string()],
        )
        .unwrap();

        assert_eq!(prep.slot_id, "cli-orca-pane-1");
        assert_eq!(prep.email, "alice@example.com");
        assert_eq!(prep.proxy.as_deref(), Some("http://127.0.0.1:7891"));
        assert_eq!(
            std::fs::read_to_string(&prep.token_path).unwrap(),
            payload
        );
        assert!(Path::new(&prep.slot_home)
            .join(".gemini")
            .join("antigravity-cli")
            .join("jetski_state.pbtxt")
            .is_file());
        assert_eq!(prep.env.get("HOME").map(String::as_str), Some(prep.slot_home.as_str()));
        assert!(prep.env.contains_key("SSH_CONNECTION"));
        assert_eq!(
            prep.env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            prep.env.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:7891")
        );
        assert!(prep.shell_cmd_ps.contains("$env:SSH_CONNECTION="));
        assert!(prep.shell_cmd_ps.contains("$env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(prep.shell_cmd_ps.contains("$env:HTTPS_PROXY='http://127.0.0.1:7891'"));
        assert!(prep.shell_cmd_ps.contains("agy '--model' 'gemini-4-neon'"));
        assert!(prep.shell_cmd_sh.contains("SSH_CONNECTION="));
        assert!(prep.shell_cmd_sh.contains("AGY_CLI_FORCE_FILE_TOKEN_STORAGE='1'"));
        assert!(prep.shell_cmd_sh.contains("HTTPS_PROXY='http://127.0.0.1:7891'"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_collect_hub_daemon_dirs_includes_primary_slot_and_acc() {
        let tmp = std::env::temp_dir().join(format!(
            "ghub_daemon_dirs_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let real_home = tmp.join("home");
        let inst_root = tmp.join("instances");
        std::fs::create_dir_all(inst_root.join("slot-1")).unwrap();
        std::fs::create_dir_all(inst_root.join("acc-orange-gmail-com")).unwrap();
        std::fs::create_dir_all(inst_root.join("cli-temp")).unwrap();

        let dirs = collect_hub_daemon_dirs(&real_home, &inst_root);
        let ids: HashSet<String> = dirs.iter().map(|(id, _)| id.clone()).collect();
        assert!(ids.contains("primary"));
        assert!(ids.contains("slot-1"));
        assert!(ids.contains("acc-orange-gmail-com"));
        assert!(!ids.contains("cli-temp"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_parse_agy_shared_server_json_and_hints() {
        let raw = r#"{"schemaVersion":1,"pid":110572,"port":50232,"exePath":"C:\\Users\\demo\\AppData\\Local\\agy\\bin\\agy.exe","mode":"local"}"#;
        let info = parse_agy_shared_server_json(raw).unwrap();
        assert_eq!(info.pid, 110572);
        assert_eq!(
            info.exe_path.as_deref(),
            Some(Path::new(r"C:\Users\demo\AppData\Local\agy\bin\agy.exe"))
        );

        assert!(parse_agy_shared_server_json(r#"{"pid":0}"#).is_none());
        assert!(parse_agy_shared_server_json("not json").is_none());

        let m_shared = append_agy_cli_sync_hint(
            "切换成功".to_string(),
            &AgyCliSyncOutcome::SharedServerRestartScheduled,
        );
        assert!(m_shared.contains("无需关闭终端"));

        let m_standalone = append_agy_cli_sync_hint(
            "切换成功".to_string(),
            &AgyCliSyncOutcome::StandaloneRunning(2),
        );
        assert!(m_standalone.contains("AGY_ENABLE_SHARED_SERVER=1"));

        let m_inactive =
            append_agy_cli_sync_hint("切换成功".to_string(), &AgyCliSyncOutcome::Inactive);
        assert_eq!(m_inactive, "切换成功");
    }

    #[test]
    fn test_slot_proxy_plan_and_cli_direct_isolation() {
        // 1. None -> empty plan (inherit system proxy)
        assert_eq!(build_slot_proxy_plan(None), SlotProxyPlan::default());

        // 2. "direct" -> clear proxy envs, set NO_PROXY=*, add --no-proxy-server
        let direct_plan = build_slot_proxy_plan(Some("direct"));
        assert_eq!(direct_plan.cli_arg.as_deref(), Some("--no-proxy-server"));
        assert!(direct_plan.env_set.iter().any(|(k, v)| *k == "NO_PROXY" && v == "*"));
        assert!(direct_plan.env_remove.contains(&"HTTPS_PROXY"));

        // 3. Unauthenticated proxy -> injects env + --proxy-server arg
        let plain_plan = build_slot_proxy_plan(Some("http://127.0.0.1:7890"));
        assert_eq!(
            plain_plan.cli_arg.as_deref(),
            Some("--proxy-server=http://127.0.0.1:7890")
        );

        // 4. Authenticated proxy -> injects env ONLY, omits --proxy-server to protect credentials from argv
        let auth_plan = build_slot_proxy_plan(Some("socks5h://alice:s3cr3t@127.0.0.1:1080"));
        assert!(auth_plan.cli_arg.is_none());
        assert!(auth_plan
            .env_set
            .iter()
            .any(|(k, v)| *k == "ALL_PROXY" && v == "socks5h://alice:s3cr3t@127.0.0.1:1080"));

        // 5. CLI slot preparation supports "direct" cleanly
        let tmp = std::env::temp_dir().join(format!(
            "gravityhub_cli_direct_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let real_home = tmp.join("real_home");
        let inst_root = tmp.join("instances");
        std::fs::create_dir_all(&real_home).unwrap();
        let prep = prepare_cli_slot_in(
            &real_home,
            &inst_root,
            "direct-slot",
            r#"{"token":{"access_token":"at","refresh_token":"rt"}}"#,
            "bob@example.com",
            Some("direct"),
            &[],
        )
        .unwrap();
        assert_eq!(prep.proxy.as_deref(), Some("direct"));
        assert_eq!(prep.env.get("NO_PROXY").map(String::as_str), Some("*"));
        assert!(!prep.env.contains_key("HTTPS_PROXY"));
        assert!(prep.shell_cmd_ps.contains("$env:NO_PROXY='*'"));
        assert!(prep.shell_cmd_sh.contains("NO_PROXY='*'"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_extract_conversation_id_and_native_pid_alive() {
        assert_eq!(
            extract_conversation_id_from_cmd(
                r#""C:\Users\demo\agy.exe" --conversation=0424a533-47a0-4ab4-9020-1427c3be155a"#
            )
            .as_deref(),
            Some("0424a533-47a0-4ab4-9020-1427c3be155a")
        );
        assert_eq!(
            extract_conversation_id_from_cmd("agy --conversation abc-123").as_deref(),
            Some("abc-123")
        );
        assert!(extract_conversation_id_from_cmd("agy").is_none());
        assert!(is_process_pid_alive(std::process::id()));
        assert!(!is_process_pid_alive(u32::MAX - 3));
    }

    #[test]
    fn test_ensure_account_has_aicode_scope_blocks_outdated() {
        let mut acc = AccountRecord {
            email: "legacy@example.com".to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: Some(false),
            project_id: None,
            label: None,
            source: "paste".to_string(),
            disabled: false,
            tos_status: "scope_outdated".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        let err = ensure_account_has_aicode_scope(&acc).unwrap_err();
        assert!(err.contains("aicode"));
        assert!(err.contains("重新登录"));

        acc.has_aicode_scope = Some(true);
        acc.tos_status = "ok".to_string();
        assert!(ensure_account_has_aicode_scope(&acc).is_ok());
    }

    #[test]
    fn test_migrate_conversations_one_way_rewrites_uuids_losslessly() {
        let root = std::env::temp_dir().join(format!(
            "ghub_conv_mig_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src_agy = root.join("src");
        let dst_agy = root.join("dst");
        let src_conv = src_agy.join("conversations");
        let src_brain = src_agy.join("brain");
        std::fs::create_dir_all(&src_conv).unwrap();
        let old_cid = "11111111-2222-3333-4444-555555555555";
        let old_tid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        std::fs::create_dir_all(src_brain.join(old_cid)).unwrap();
        std::fs::write(
            src_brain.join(old_cid).join("notes.md"),
            format!("ref={old_cid}"),
        )
        .unwrap();

        let src_db = src_conv.join(format!("{old_cid}.db"));
        {
            let conn = rusqlite::Connection::open(&src_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE trajectory_meta (trajectory_id TEXT PRIMARY KEY, cascade_id TEXT, trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB, step_payload BLOB);
                 CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB, size INTEGER);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO trajectory_meta VALUES (?1, ?2, 1, 1)",
                rusqlite::params![old_tid, old_cid],
            )
            .unwrap();
            let mut blob = b"\x0a\x24".to_vec();
            blob.extend_from_slice(old_cid.as_bytes());
            blob.extend_from_slice(b"\x12\x24");
            blob.extend_from_slice(old_tid.as_bytes());
            let orig_len = blob.len();
            conn.execute(
                "INSERT INTO steps VALUES (1, ?1, ?1)",
                rusqlite::params![blob],
            )
            .unwrap();
            assert_eq!(orig_len, 76);
            conn.execute(
                "INSERT INTO gen_metadata VALUES (1, X'010203', 3)",
                [],
            )
            .unwrap();
        }

        let res = migrate_conversations_one_way_between_dirs(&src_agy, &dst_agy, true).unwrap();
        assert_eq!(res.copied_conversations, 1);
        assert!(res.rewritten_uuids >= 4);
        assert_eq!(res.copied_aux_files, 1);

        // Source must stay 100% untouched
        assert!(src_db.exists());
        assert!(src_brain.join(old_cid).join("notes.md").exists());

        // Destination must have a brand new UUID db & brain folder
        let dst_dbs: Vec<PathBuf> = std::fs::read_dir(dst_agy.join("conversations"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("db"))
            .collect();
        assert_eq!(dst_dbs.len(), 1);
        let new_cid = dst_dbs[0].file_stem().unwrap().to_string_lossy().to_string();
        assert_ne!(new_cid, old_cid);
        assert!(is_uuid36(&new_cid));

        let dst_note = std::fs::read_to_string(dst_agy.join("brain").join(&new_cid).join("notes.md")).unwrap();
        assert_eq!(dst_note, format!("ref={new_cid}"));

        let conn = rusqlite::Connection::open(&dst_dbs[0]).unwrap();
        let (got_tid, got_cid): (String, String) = conn
            .query_row("SELECT trajectory_id, cascade_id FROM trajectory_meta LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_ne!(got_tid, old_tid);
        assert_eq!(got_cid, new_cid);

        let got_blob: Vec<u8> = conn
            .query_row("SELECT metadata FROM steps WHERE idx = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(got_blob.len(), 76, "equal-length UUID rewrite must preserve protobuf length prefix");
        let blob_str = String::from_utf8_lossy(&got_blob);
        assert!(!blob_str.contains(old_cid));
        assert!(!blob_str.contains(old_tid));
        assert!(blob_str.contains(&new_cid));
        assert!(blob_str.contains(&got_tid));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn make_test_account(status: &str, reason: Option<&str>, appeal_url: Option<&str>) -> AccountRecord {
        AccountRecord {
            email: "tester@example.com".to_string(),
            refresh_token: "1//fake".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: Some(true),
            project_id: None,
            label: None,
            source: "manual".to_string(),
            disabled: false,
            tos_status: status.to_string(),
            tos_reason: reason.map(|s| s.to_string()),
            appeal_url: appeal_url.map(|s| s.to_string()),
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        }
    }

    #[test]
    fn check_launch_restriction_blocks_all_restricted_statuses_unless_forced() {
        let cases = [
            ("validation_required", Some("请验证身份")),
            ("unsupported_location", None),
            ("tos_violation", Some("violated terms")),
            ("suspended", None),
            ("scope_outdated", None),
            ("auth_expired", Some("token revoked")),
        ];
        for (status, reason) in cases {
            let acc = make_test_account(status, reason, None);
            let err = check_launch_restriction(&acc, false)
                .expect_err(&format!("{status} should be blocked when force=false"));
            assert!(
                err.starts_with(&format!("ACCOUNT_RESTRICTED:{status}: ")),
                "unexpected error prefix for {status}: {err}"
            );
            if let Some(r) = reason {
                assert!(err.contains(r), "expected reason '{r}' in '{err}'");
            }
            assert!(
                check_launch_restriction(&acc, true).is_ok(),
                "{status} should pass when force=true"
            );
        }

        let upper = make_test_account(" UNSUPPORTED_LOCATION ", Some(""), None);
        let err = check_launch_restriction(&upper, false).unwrap_err();
        assert!(err.starts_with("ACCOUNT_RESTRICTED:unsupported_location: "));
        assert!(err.contains("UNSUPPORTED_LOCATION"));

        for allowed in ["ok", "unknown", ""] {
            let acc = make_test_account(allowed, None, None);
            assert!(
                check_launch_restriction(&acc, false).is_ok(),
                "status '{allowed}' should be allowed"
            );
        }
    }

    #[test]
    fn format_restricted_oauth_message_surfaces_restriction_and_url() {
        let ok_acc = make_test_account("ok", None, None);
        assert_eq!(
            format_restricted_oauth_message("已保存账号", &ok_acc),
            "已保存账号 tester@example.com"
        );

        let loc_acc = make_test_account(
            "unsupported_location",
            Some("地区不受支持"),
            Some("https://policies.google.com/country-association-form"),
        );
        let msg = format_restricted_oauth_message("已保存账号", &loc_acc);
        assert!(msg.contains("unsupported_location"));
        assert!(msg.contains("地区不受支持"));
        assert!(msg.contains("https://policies.google.com/country-association-form"));

        let val_acc = make_test_account("validation_required", None, None);
        let msg = format_restricted_oauth_message("已保存账号", &val_acc);
        assert!(msg.contains("validation_required"));
        assert!(msg.contains("需要完成 Google 账号身份验证"));
    }

    #[test]
    fn prepare_slot_gemini_config_migrates_legacy_link_and_isolates_config_json() {
        let tmp = std::env::temp_dir().join(format!(
            "ghub_gemini_cfg_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let real_home = tmp.join("real_home");
        let slot_gemini = tmp.join("slot-1").join("home").join(".gemini");
        let src_cfg = real_home.join(".gemini").join("config");
        let src_plugins = src_cfg.join("plugins");

        // Build primary `.gemini/config` with config.json, backup/lock files, skills, theme plugin & non-theme plugin.
        std::fs::create_dir_all(src_plugins.join("sakura-theme").join("themes")).unwrap();
        std::fs::write(
            src_plugins.join("sakura-theme").join("themes").join("sakura.json"),
            r#"{"name":"Sakura"}"#,
        )
        .unwrap();
        std::fs::write(
            src_plugins.join("sakura-theme").join("plugin.json"),
            r#"{"id":"sakura-theme"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(src_plugins.join("heavy-tool-plugin")).unwrap();
        std::fs::write(
            src_plugins.join("heavy-tool-plugin").join("index.js"),
            "console.log('tool');",
        )
        .unwrap();
        std::fs::write(src_plugins.join("plugins.lock"), "lock").unwrap();
        std::fs::create_dir_all(src_cfg.join("skills").join("demo-skill")).unwrap();
        std::fs::write(
            src_cfg.join("skills").join("demo-skill").join("SKILL.md"),
            "# demo",
        )
        .unwrap();
        std::fs::write(src_cfg.join("config.json"), r#"{"theme":"primary"}"#).unwrap();
        std::fs::write(src_cfg.join("config.json.bak.1"), "bak").unwrap();
        std::fs::write(src_cfg.join(".remote_plugin_sync_state.lock"), "sync-lock").unwrap();
        std::fs::write(src_cfg.join("remote_plugin_sync_state.json"), "{}").unwrap();

        // Simulate legacy whole-directory Junction/symlink on `slot_gemini/config`.
        let slot_cfg = slot_gemini.join("config");
        link_shared_dir(&src_cfg, &slot_cfg);
        assert!(is_reparse_or_symlink(&slot_cfg));

        prepare_slot_gemini_config(&real_home, &slot_gemini);

        // Primary data intact.
        assert_eq!(
            std::fs::read_to_string(src_cfg.join("config.json")).unwrap(),
            r#"{"theme":"primary"}"#
        );
        assert!(src_plugins.join("sakura-theme").join("themes").join("sakura.json").is_file());

        // Slot `config` and `plugins` are real directories (not links).
        let slot_plugins = slot_cfg.join("plugins");
        assert!(slot_cfg.is_dir() && !is_reparse_or_symlink(&slot_cfg));
        assert!(slot_plugins.is_dir() && !is_reparse_or_symlink(&slot_plugins));

        // Slot `config.json` is an independent real file.
        let slot_cfg_json = slot_cfg.join("config.json");
        assert!(slot_cfg_json.is_file() && !is_reparse_or_symlink(&slot_cfg_json));
        assert_eq!(
            std::fs::read_to_string(&slot_cfg_json).unwrap(),
            r#"{"theme":"primary"}"#
        );
        std::fs::write(&slot_cfg_json, r#"{"theme":"slot-custom"}"#).unwrap();
        std::fs::write(src_cfg.join("config.json"), r#"{"theme":"primary-updated"}"#).unwrap();
        assert_eq!(
            std::fs::read_to_string(&slot_cfg_json).unwrap(),
            r#"{"theme":"slot-custom"}"#
        );

        // Theme plugin is materialized as real directories with files present.
        let slot_sakura = slot_plugins.join("sakura-theme");
        assert!(slot_sakura.is_dir() && !is_reparse_or_symlink(&slot_sakura));
        assert!(slot_sakura.join("themes").is_dir() && !is_reparse_or_symlink(&slot_sakura.join("themes")));
        assert_eq!(
            std::fs::read_to_string(slot_sakura.join("themes").join("sakura.json")).unwrap(),
            r#"{"name":"Sakura"}"#
        );

        // Non-theme plugin & `skills` remain linked.
        let slot_heavy = slot_plugins.join("heavy-tool-plugin");
        let slot_skills = slot_cfg.join("skills");
        assert!(is_reparse_or_symlink(&slot_heavy));
        assert!(is_reparse_or_symlink(&slot_skills));

        // Lock / backup / sync state files are skipped.
        assert!(slot_cfg.join("config.json.bak.1").symlink_metadata().is_err());
        assert!(slot_cfg.join(".remote_plugin_sync_state.lock").symlink_metadata().is_err());
        assert!(slot_cfg.join("remote_plugin_sync_state.json").symlink_metadata().is_err());

        // Add a new theme plugin to primary and re-run: incrementally synced without clobbering slot config.json.
        std::fs::create_dir_all(src_plugins.join("matcha-theme").join("themes")).unwrap();
        std::fs::write(
            src_plugins.join("matcha-theme").join("themes").join("matcha.json"),
            r#"{"name":"Matcha"}"#,
        )
        .unwrap();
        prepare_slot_gemini_config(&real_home, &slot_gemini);
        assert!(slot_plugins.join("matcha-theme").is_dir());
        assert!(!is_reparse_or_symlink(&slot_plugins.join("matcha-theme")));
        assert_eq!(
            std::fs::read_to_string(slot_plugins.join("matcha-theme").join("themes").join("matcha.json")).unwrap(),
            r#"{"name":"Matcha"}"#
        );
        assert_eq!(
            std::fs::read_to_string(&slot_cfg_json).unwrap(),
            r#"{"theme":"slot-custom"}"#
        );

        // Clean up links safely before removing temp dir.
        for link in [slot_heavy, slot_skills] {
            let _ = detach_reparse_point_if_link(&link);
        }
        let _ = detach_reparse_point_if_link(&slot_plugins.join("plugins.lock"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sync_layout_between_inherits_locale_and_theme_once_without_overwriting_slot_choices() {
        let tmp = std::env::temp_dir().join(format!(
            "ghub_layout_sync_test_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let real_home = tmp.join("real_home");
        let slot_home = tmp.join("slot-1").join("home");
        let src_path = tmp.join("primary_app_storage.json");
        let dst_path = tmp.join("slot-1").join("user-data").join("app_storage.json");
        std::fs::create_dir_all(&real_home).unwrap();
        std::fs::create_dir_all(&slot_home).unwrap();

        let src_plugin_uri = format!(
            "{}sakura-theme/themes/bg.png",
            path_to_file_uri_prefix(&real_home.join(".gemini").join("config").join("plugins"))
        );
        let expected_slot_uri = format!(
            "{}sakura-theme/themes/bg.png",
            path_to_file_uri_prefix(&slot_home.join(".gemini").join("config").join("plugins"))
        );
        let plugin_cache_str = json!({
            "sakura": { "backgroundImage": src_plugin_uri }
        })
        .to_string();

        // First sync into empty destination inherits layout + all locale/appearance keys and excludes identity keys.
        let src_json = json!({
            "sidebarWidth": 280,
            "auxPaneWidth": 420,
            "authToken": "must-not-sync",
            "agy.locale": "zh-CN",
            "agy.i18n.autoLocaleBannerDismissed": true,
            "theme-preset-light": "Default Light",
            "theme-preset-dark": "Midnight",
            "jetski.pluginThemePresetCache.v1": plugin_cache_str,
            "hubSurfaceBackgroundColor": "#FFFFFF",
            "jetski.fontSize": 14,
            "jetski.contrast": "normal",
            "jetski.typeface": "Inter",
            "jetski.seasonalTouches.enabled": false,
            "zoomLevel": 1.0
        });
        std::fs::write(&src_path, serde_json::to_string(&src_json).unwrap()).unwrap();

        let count1 = sync_layout_between(&src_path, &dst_path, &real_home, &slot_home).unwrap();
        assert_eq!(count1, 13);
        let dst1: Value = serde_json::from_str(&std::fs::read_to_string(&dst_path).unwrap()).unwrap();
        assert!(dst1.get("authToken").is_none());
        assert_eq!(dst1["sidebarWidth"], 280);
        assert_eq!(dst1["agy.locale"], "zh-CN");
        assert_eq!(dst1["agy.i18n.autoLocaleBannerDismissed"], true);
        assert_eq!(dst1["theme-preset-light"], "Default Light");
        assert_eq!(dst1["theme-preset-dark"], "Midnight");
        assert_eq!(dst1["hubSurfaceBackgroundColor"], "#FFFFFF");
        assert_eq!(dst1["jetski.fontSize"], 14);
        assert_eq!(dst1["jetski.contrast"], "normal");
        assert_eq!(dst1["jetski.typeface"], "Inter");
        assert_eq!(dst1["jetski.seasonalTouches.enabled"], false);
        assert_eq!(dst1["zoomLevel"], 1.0);
        let got_cache = dst1["jetski.pluginThemePresetCache.v1"].as_str().unwrap();
        assert!(
            got_cache.contains(&expected_slot_uri),
            "expected rewritten slot URI '{expected_slot_uri}' in '{got_cache}'"
        );
        assert!(!got_cache.contains(&src_plugin_uri));

        // Slot customizes locale, light theme, and background color; also clears fontSize to null and contrast to "".
        let mut dst_custom = dst1.as_object().unwrap().clone();
        dst_custom.insert("agy.locale".to_string(), json!("en"));
        dst_custom.insert("theme-preset-light".to_string(), json!("樱花和纸"));
        dst_custom.insert("hubSurfaceBackgroundColor".to_string(), json!("#FFF0F5"));
        dst_custom.insert("jetski.fontSize".to_string(), Value::Null);
        dst_custom.insert("jetski.contrast".to_string(), json!(""));
        std::fs::write(&dst_path, serde_json::to_string(&dst_custom).unwrap()).unwrap();

        // Primary updates layout + tries to push different locale/theme/background.
        let mut src_updated = src_json.as_object().unwrap().clone();
        src_updated.insert("sidebarWidth".to_string(), json!(360));
        src_updated.insert("agy.locale".to_string(), json!("ja"));
        src_updated.insert("theme-preset-light".to_string(), json!("Solarized Light"));
        src_updated.insert("hubSurfaceBackgroundColor".to_string(), json!("#000000"));
        src_updated.insert("jetski.fontSize".to_string(), json!(15));
        src_updated.insert("jetski.contrast".to_string(), json!("high"));
        std::fs::write(&src_path, serde_json::to_string(&src_updated).unwrap()).unwrap();

        let _count2 = sync_layout_between(&src_path, &dst_path, &real_home, &slot_home).unwrap();
        let dst2: Value = serde_json::from_str(&std::fs::read_to_string(&dst_path).unwrap()).unwrap();
        assert_eq!(dst2["sidebarWidth"], 360);
        assert_eq!(dst2["agy.locale"], "en");
        assert_eq!(dst2["theme-preset-light"], "樱花和纸");
        assert_eq!(dst2["hubSurfaceBackgroundColor"], "#FFF0F5");
        assert_eq!(dst2["jetski.fontSize"], 15);
        assert_eq!(dst2["jetski.contrast"], "high");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
