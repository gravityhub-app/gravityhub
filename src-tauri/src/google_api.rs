use crate::models::{AccountRecord, NamedQuotaPool, ProxyTestResult, QuotaSnapshot, QuotaWindow};
use chrono::{Duration, Utc};
use reqwest::Client;
use serde_json::{json, Value};

const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const CLOUDCODE_BASE: &str = "https://daily-cloudcode-pa.googleapis.com";

pub fn get_cloudcode_user_agent() -> &'static str {
    static UA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    UA.get_or_init(|| {
        let ver = crate::paths::detect_antigravity_version()
            .unwrap_or_else(|| "2.43.0".to_string());
        let (os_type, arch) = if cfg!(target_os = "windows") {
            ("windows", "amd64")
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            ("darwin", "arm64")
        } else if cfg!(target_os = "macos") {
            ("darwin", "amd64")
        } else {
            ("linux", "amd64")
        };
        // `antigravity/hub/<ver>` is Google's native desktop client identifier required for
        // `retrieveUserQuotaSummary` / `fetchAvailableModels` to return Gemini pools & models.
        format!("antigravity/hub/{ver} (aidev_client; os_type={os_type}; arch={arch})")
    })
}

fn resolve_env_oauth_credentials() -> Option<(String, String)> {
    let runtime_id = std::env::var("GRAVITYHUB_OAUTH_CLIENT_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let runtime_sec = std::env::var("GRAVITYHUB_OAUTH_CLIENT_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let (Some(id), Some(sec)) = (runtime_id, runtime_sec) {
        return Some((id, sec));
    }

    let compile_id = option_env!("GRAVITYHUB_OAUTH_CLIENT_ID")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let compile_sec = option_env!("GRAVITYHUB_OAUTH_CLIENT_SECRET")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let (Some(id), Some(sec)) = (compile_id, compile_sec) {
        return Some((id.to_string(), sec.to_string()));
    }
    None
}

fn collect_antigravity_resource_dirs(override_path: Option<&str>) -> Vec<std::path::PathBuf> {
    let mut dirs_out: Vec<std::path::PathBuf> = Vec::new();
    let mut push_from_exe = |exe: &std::path::Path| {
        if let Some(exe_dir) = exe.parent() {
            dirs_out.push(exe_dir.join("resources"));
            if let Some(contents_dir) = exe_dir.parent() {
                dirs_out.push(contents_dir.join("Resources"));
            }
        }
        if exe.is_dir() {
            dirs_out.push(exe.join("resources"));
            dirs_out.push(exe.join("Contents").join("Resources"));
            dirs_out.push(exe.to_path_buf());
        }
    };

    if let Some(raw) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        push_from_exe(std::path::Path::new(raw));
    }
    if let Some(exe) = crate::paths::detect_antigravity_exe() {
        push_from_exe(&exe);
    }

    #[cfg(target_os = "linux")]
    {
        dirs_out.push(std::path::PathBuf::from("/usr/share/antigravity/resources"));
        dirs_out.push(std::path::PathBuf::from("/opt/Antigravity/resources"));
        dirs_out.push(std::path::PathBuf::from("/opt/antigravity/resources"));
        dirs_out.push(
            crate::paths::real_home_dir()
                .join(".local")
                .join("share")
                .join("antigravity")
                .join("resources"),
        );
    }

    let mut unique = Vec::new();
    for d in dirs_out {
        if d.is_dir() && !unique.iter().any(|x: &std::path::PathBuf| x == &d) {
            unique.push(d);
        }
    }
    unique
}

fn find_aicode_preferred_client_id(asar_path: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(asar_path).ok()?;
    if meta.len() == 0 || meta.len() > 64 * 1024 * 1024 {
        return None;
    }
    let data = std::fs::read(asar_path).ok()?;
    let id_re = regex::bytes::Regex::new(
        r"[0-9]{10,14}-[a-z0-9]{28,36}\.apps\.googleusercontent\.com",
    )
    .ok()?;
    for m in id_re.find_iter(&data) {
        let end = (m.end() + 450).min(data.len());
        let tail = &data[m.end()..end];
        if tail.windows(6).any(|w| w == b"aicode") {
            return String::from_utf8(m.as_bytes().to_vec()).ok();
        }
    }
    None
}

fn collect_language_server_candidates(res_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let bin_dir = res_dir.join("bin");
    if let Ok(entries) = std::fs::read_dir(&bin_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if name.starts_with("language_server") {
                    files.push(p);
                }
            }
        }
    }

    let ext_dir = res_dir.join("app").join("extensions");
    if ext_dir.is_dir() {
        let mut stack = vec![(ext_dir, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > 5 {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        stack.push((p, depth + 1));
                    } else if p.is_file() {
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if name.starts_with("language_server") {
                            files.push(p);
                        }
                    }
                }
            }
        }
    }
    files
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_i32_le(data: &[u8], off: usize) -> Option<i32> {
    let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

fn read_u64_le(data: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = data.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(b))
}

fn pair_by_x86_64_rip_lea(
    text: &[u8],
    text_base_va: u64,
    id_vas: &[Option<u64>],
    sec_vas: &[Option<u64>],
) -> Vec<Vec<usize>> {
    let mut id_refs: Vec<Vec<usize>> = vec![Vec::new(); id_vas.len()];
    let mut sec_refs: Vec<Vec<usize>> = vec![Vec::new(); sec_vas.len()];

    if text.len() < 7 {
        return vec![vec![0; sec_vas.len()]; id_vas.len()];
    }
    for idx in 0..=text.len() - 7 {
        let b0 = text[idx];
        let b1 = text[idx + 1];
        if (b0 == 0x48 || b0 == 0x4C) && b1 == 0x8D && (text[idx + 2] & 0xC7) == 0x05 {
            if let Some(disp) = read_i32_le(text, idx + 3) {
                let rip_next = text_base_va.wrapping_add(idx as u64).wrapping_add(7);
                let target = (rip_next as i64).wrapping_add(disp as i64) as u64;
                for (i, va) in id_vas.iter().enumerate() {
                    if *va == Some(target) {
                        id_refs[i].push(idx);
                    }
                }
                for (j, va) in sec_vas.iter().enumerate() {
                    if *va == Some(target) {
                        sec_refs[j].push(idx);
                    }
                }
            }
        }
    }

    let mut scores = vec![vec![0usize; sec_vas.len()]; id_vas.len()];
    for (i, irs) in id_refs.iter().enumerate() {
        for (j, srs) in sec_refs.iter().enumerate() {
            let mut hits = 0usize;
            for &ir in irs {
                if srs.iter().any(|&sr| ir.abs_diff(sr) <= 128) {
                    hits += 1;
                }
            }
            scores[i][j] = hits;
        }
    }
    scores
}

fn try_pair_pe64_xrefs(
    data: &[u8],
    id_offsets: &[usize],
    sec_offsets: &[usize],
) -> Option<Vec<Vec<usize>>> {
    if data.get(0..2)? != b"MZ" {
        return None;
    }
    let pe_off = read_u32_le(data, 0x3C)? as usize;
    if data.get(pe_off..pe_off + 4)? != b"PE\0\0" {
        return None;
    }
    let machine = read_u16_le(data, pe_off + 4)?;
    if machine != 0x8664 {
        return None;
    }
    let num_sec = read_u16_le(data, pe_off + 6)? as usize;
    let opt_size = read_u16_le(data, pe_off + 20)? as usize;
    let opt_off = pe_off + 24;
    if read_u16_le(data, opt_off)? != 0x020B {
        return None;
    }
    let image_base = read_u64_le(data, opt_off + 24)?;
    let sec_table = opt_off + opt_size;

    let mut sections: Vec<([u8; 8], u64, usize, usize)> = Vec::with_capacity(num_sec);
    for i in 0..num_sec {
        let off = sec_table + i * 40;
        let name: [u8; 8] = data.get(off..off + 8)?.try_into().ok()?;
        let va = read_u32_le(data, off + 12)? as u64;
        let rsize = read_u32_le(data, off + 16)? as usize;
        let roff = read_u32_le(data, off + 20)? as usize;
        sections.push((name, va, roff, rsize));
    }

    let file_to_va = |foff: usize| -> Option<u64> {
        for (_, va, roff, rsize) in &sections {
            if foff >= *roff && foff < roff.saturating_add(*rsize) {
                return Some(image_base + *va + (foff - *roff) as u64);
            }
        }
        None
    };

    let text_sec = sections
        .iter()
        .find(|(name, _, _, _)| name.starts_with(b".text"))?;
    let text_bytes = data.get(text_sec.2..text_sec.2.saturating_add(text_sec.3))?;
    let id_vas: Vec<Option<u64>> = id_offsets.iter().map(|&o| file_to_va(o)).collect();
    let sec_vas: Vec<Option<u64>> = sec_offsets.iter().map(|&o| file_to_va(o)).collect();
    Some(pair_by_x86_64_rip_lea(
        text_bytes,
        image_base + text_sec.1,
        &id_vas,
        &sec_vas,
    ))
}

fn try_pair_elf64_xrefs(
    data: &[u8],
    id_offsets: &[usize],
    sec_offsets: &[usize],
) -> Option<Vec<Vec<usize>>> {
    if data.get(0..4)? != b"\x7fELF" || *data.get(4)? != 2 || *data.get(5)? != 1 {
        return None;
    }
    if read_u16_le(data, 18)? != 0x003E {
        return None;
    }
    let shoff = read_u64_le(data, 40)? as usize;
    let shentsize = read_u16_le(data, 58)? as usize;
    let shnum = read_u16_le(data, 60)? as usize;
    let shstrndx = read_u16_le(data, 62)? as usize;
    if shentsize < 64 || shstrndx >= shnum {
        return None;
    }

    let str_hdr = shoff + shstrndx * shentsize;
    let str_off = read_u64_le(data, str_hdr + 24)? as usize;
    let str_size = read_u64_le(data, str_hdr + 32)? as usize;
    let shstrtab = data.get(str_off..str_off.saturating_add(str_size))?;

    let mut sections: Vec<(String, u64, usize, usize)> = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let hdr = shoff + i * shentsize;
        let name_idx = read_u32_le(data, hdr)? as usize;
        let sh_type = read_u32_le(data, hdr + 4)?;
        let addr = read_u64_le(data, hdr + 16)?;
        let offset = read_u64_le(data, hdr + 24)? as usize;
        let size = read_u64_le(data, hdr + 32)? as usize;
        if sh_type == 8 {
            continue; // SHT_NOBITS
        }
        let name = shstrtab
            .get(name_idx..)
            .and_then(|s| s.split(|&b| b == 0).next())
            .and_then(|s| std::str::from_utf8(s).ok())
            .unwrap_or("")
            .to_string();
        sections.push((name, addr, offset, size));
    }

    let file_to_va = |foff: usize| -> Option<u64> {
        for (_, addr, off, size) in &sections {
            if *addr != 0 && foff >= *off && foff < off.saturating_add(*size) {
                return Some(*addr + (foff - *off) as u64);
            }
        }
        None
    };

    let text_sec = sections.iter().find(|(n, _, _, _)| n == ".text")?;
    let text_bytes = data.get(text_sec.2..text_sec.2.saturating_add(text_sec.3))?;
    let id_vas: Vec<Option<u64>> = id_offsets.iter().map(|&o| file_to_va(o)).collect();
    let sec_vas: Vec<Option<u64>> = sec_offsets.iter().map(|&o| file_to_va(o)).collect();
    Some(pair_by_x86_64_rip_lea(
        text_bytes,
        text_sec.1,
        &id_vas,
        &sec_vas,
    ))
}

fn try_pair_macho64_xrefs(
    data: &[u8],
    id_offsets: &[usize],
    sec_offsets: &[usize],
) -> Option<Vec<Vec<usize>>> {
    let magic = read_u32_le(data, 0)?;
    if magic != 0xFEED_FACF {
        return None;
    }
    let cputype = read_u32_le(data, 4)?;
    let ncmds = read_u32_le(data, 16)? as usize;
    let mut cmd_off = 32usize;
    let mut sections: Vec<(String, u64, usize, usize)> = Vec::new();
    for _ in 0..ncmds {
        let cmd = read_u32_le(data, cmd_off)?;
        let cmdsize = read_u32_le(data, cmd_off + 4)? as usize;
        if cmdsize < 8 {
            break;
        }
        if cmd == 0x19 {
            // LC_SEGMENT_64
            let nsects = read_u32_le(data, cmd_off + 64)? as usize;
            for s in 0..nsects {
                let soff = cmd_off + 72 + s * 80;
                let sectname = data
                    .get(soff..soff + 16)?
                    .split(|&b| b == 0)
                    .next()
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .unwrap_or("")
                    .to_string();
                let addr = read_u64_le(data, soff + 32)?;
                let size = read_u64_le(data, soff + 40)? as usize;
                let offset = read_u32_le(data, soff + 48)? as usize;
                sections.push((sectname, addr, offset, size));
            }
        }
        cmd_off = cmd_off.saturating_add(cmdsize);
    }

    let file_to_va = |foff: usize| -> Option<u64> {
        for (_, addr, off, size) in &sections {
            if foff >= *off && foff < off.saturating_add(*size) {
                return Some(*addr + (foff - *off) as u64);
            }
        }
        None
    };

    let text_sec = sections.iter().find(|(n, _, _, _)| n == "__text")?;
    let text_bytes = data.get(text_sec.2..text_sec.2.saturating_add(text_sec.3))?;
    let id_vas: Vec<Option<u64>> = id_offsets.iter().map(|&o| file_to_va(o)).collect();
    let sec_vas: Vec<Option<u64>> = sec_offsets.iter().map(|&o| file_to_va(o)).collect();

    if cputype == 0x0100_0007 {
        return Some(pair_by_x86_64_rip_lea(
            text_bytes,
            text_sec.1,
            &id_vas,
            &sec_vas,
        ));
    }

    if cputype == 0x0100_000C {
        // ARM64 ADRP + ADD pair
        let mut id_refs: Vec<Vec<usize>> = vec![Vec::new(); id_vas.len()];
        let mut sec_refs: Vec<Vec<usize>> = vec![Vec::new(); sec_vas.len()];
        let insn_count = text_bytes.len() / 4;
        for i in 0..insn_count.saturating_sub(1) {
            let insn = read_u32_le(text_bytes, i * 4)?;
            if (insn & 0x9F00_0000) == 0x9000_0000 {
                let rd = insn & 0x1F;
                let immlo = ((insn >> 29) & 0x3) as i64;
                let immhi = ((insn >> 5) & 0x7_FFFF) as i64;
                let mut imm = (immhi << 2) | immlo;
                if (imm & (1 << 20)) != 0 {
                    imm |= !((1 << 21) - 1);
                }
                let pc_page = (text_sec.1.wrapping_add((i * 4) as u64)) & !0xFFF;
                let page_base = (pc_page as i64).wrapping_add(imm << 12) as u64;

                for look in 1..=2usize {
                    if i + look >= insn_count {
                        break;
                    }
                    let next = read_u32_le(text_bytes, (i + look) * 4)?;
                    if (next & 0xFFC0_0000) == 0x9100_0000 && ((next >> 5) & 0x1F) == rd {
                        let imm12 = ((next >> 10) & 0xFFF) as u64;
                        let target = page_base.wrapping_add(imm12);
                        for (k, va) in id_vas.iter().enumerate() {
                            if *va == Some(target) {
                                id_refs[k].push(i * 4);
                            }
                        }
                        for (k, va) in sec_vas.iter().enumerate() {
                            if *va == Some(target) {
                                sec_refs[k].push(i * 4);
                            }
                        }
                    }
                }
            }
        }
        let mut scores = vec![vec![0usize; sec_vas.len()]; id_vas.len()];
        for (i, irs) in id_refs.iter().enumerate() {
            for (j, srs) in sec_refs.iter().enumerate() {
                let mut hits = 0usize;
                for &ir in irs {
                    if srs.iter().any(|&sr| ir.abs_diff(sr) <= 128) {
                        hits += 1;
                    }
                }
                scores[i][j] = hits;
            }
        }
        return Some(scores);
    }

    None
}

pub(crate) fn extract_oauth_pair_from_bytes(
    data: &[u8],
    preferred_id: Option<&str>,
) -> Option<(String, String)> {
    let id_re = regex::bytes::Regex::new(
        r"[0-9]{10,14}-[a-z0-9]{28,36}\.apps\.googleusercontent\.com",
    )
    .ok()?;
    let sec_re = regex::bytes::Regex::new(&format!("{}{}", std::hint::black_box("GOCSPX"), "-[A-Za-z0-9_-]{28}")).ok()?;

    let mut ids: Vec<(usize, String)> = Vec::new();
    for m in id_re.find_iter(data) {
        if let Ok(s) = std::str::from_utf8(m.as_bytes()) {
            ids.push((m.start(), s.to_string()));
        }
    }
    let mut secs: Vec<(usize, String)> = Vec::new();
    for m in sec_re.find_iter(data) {
        if let Ok(s) = std::str::from_utf8(m.as_bytes()) {
            secs.push((m.start(), s.to_string()));
        }
    }
    if ids.is_empty() || secs.is_empty() {
        return None;
    }

    let id_offsets: Vec<usize> = ids.iter().map(|(o, _)| *o).collect();
    let sec_offsets: Vec<usize> = secs.iter().map(|(o, _)| *o).collect();

    let id_priority = |id: &str| -> u8 {
        if preferred_id == Some(id) {
            3
        } else if id.starts_with("1071") {
            2
        } else {
            1
        }
    };

    if let Some(scores) = try_pair_pe64_xrefs(data, &id_offsets, &sec_offsets)
        .or_else(|| try_pair_elf64_xrefs(data, &id_offsets, &sec_offsets))
        .or_else(|| try_pair_macho64_xrefs(data, &id_offsets, &sec_offsets))
    {
        let mut best: Option<((u8, usize), String, String)> = None;
        for (i, (_, id)) in ids.iter().enumerate() {
            for (j, (_, sec)) in secs.iter().enumerate() {
                let hits = scores[i][j];
                if hits == 0 {
                    continue;
                }
                let key = (id_priority(id), hits);
                if best.as_ref().map_or(true, |(bk, _, _)| key > *bk) {
                    best = Some((key, id.clone(), sec.clone()));
                }
            }
        }
        if let Some((_, id, sec)) = best {
            return Some((id, sec));
        }
    }

    // Text / JS fallback: pair by nearest span-to-span byte distance
    let mut best_prox: Option<((u8, usize), String, String)> = None;
    for (ioff, id) in &ids {
        for (soff, sec) in &secs {
            let i_end = ioff + id.len();
            let s_end = soff + sec.len();
            let dist = if *soff >= i_end {
                *soff - i_end
            } else if *ioff >= s_end {
                *ioff - s_end
            } else {
                0
            };
            let prio = id_priority(id);
            let inv_dist = usize::MAX - dist;
            let key = (prio, inv_dist);
            if best_prox.as_ref().map_or(true, |(bk, _, _)| key > *bk) {
                best_prox = Some((key, id.clone(), sec.clone()));
            }
        }
    }
    best_prox.map(|(_, id, sec)| (id, sec))
}

fn scan_antigravity_oauth_credentials(override_path: Option<&str>) -> Option<(String, String)> {
    let res_dirs = collect_antigravity_resource_dirs(override_path);
    for res_dir in res_dirs {
        let preferred_id = find_aicode_preferred_client_id(&res_dir.join("app.asar"));
        let candidates = collect_language_server_candidates(&res_dir);
        for path in candidates {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Some(pair) = extract_oauth_pair_from_bytes(&bytes, preferred_id.as_deref()) {
                    return Some(pair);
                }
            }
        }
    }
    None
}

static SCANNED_OAUTH_CACHE: std::sync::OnceLock<
    std::sync::RwLock<Option<(String, String)>>,
> = std::sync::OnceLock::new();

pub fn invalidate_oauth_credentials_cache() {
    if let Some(cache) = SCANNED_OAUTH_CACHE.get() {
        if let Ok(mut guard) = cache.write() {
            *guard = None;
        }
    }
}

/// Resolve OAuth client credentials without embedding secrets in source code:
/// 1) Runtime / compile-time `GRAVITYHUB_OAUTH_CLIENT_ID` & `GRAVITYHUB_OAUTH_CLIENT_SECRET`;
/// 2) `~/.gravityhub/config.json` `oauth_client_id` & `oauth_client_secret`;
/// 3) Cached read-only scan of locally installed Antigravity desktop client (`language_server*`);
/// 4) Actionable Chinese error message if none is available.
pub fn resolve_oauth_client_credentials() -> Result<(String, String), String> {
    if let Some(pair) = resolve_env_oauth_credentials() {
        return Ok(pair);
    }

    let settings = crate::vault::load_settings();
    if let (Some(id), Some(sec)) = (
        settings
            .oauth_client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        settings
            .oauth_client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        return Ok((id.to_string(), sec.to_string()));
    }

    let cache = SCANNED_OAUTH_CACHE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(guard) = cache.read() {
        if let Some(ref cached) = *guard {
            return Ok(cached.clone());
        }
    }

    if let Some(pair) = scan_antigravity_oauth_credentials(settings.antigravity_path_override.as_deref()) {
        if let Ok(mut guard) = cache.write() {
            *guard = Some(pair.clone());
        }
        return Ok(pair);
    }

    Err(
        "未找到 Google OAuth 客户端凭据。请在「设置」中填写 oauth_client_id 与 oauth_client_secret（或设置环境变量 GRAVITYHUB_OAUTH_CLIENT_ID / GRAVITYHUB_OAUTH_CLIENT_SECRET），或先安装官方 Antigravity 桌面客户端以便自动读取。"
            .to_string(),
    )
}

/// Normalize an optional per-account proxy setting.
/// - `None` or whitespace -> `Ok(None)` (inherit system proxy / network).
/// - `"direct"` (case-insensitive) -> `Ok(Some("direct".to_string()))` (bypass system proxy).
/// - `http://`, `https://`, `socks5://`, `socks5h://` (with optional `user:pass@`) -> validated canonical string.
pub fn normalize_proxy_url(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.eq_ignore_ascii_case("direct") {
        return Ok(Some("direct".to_string()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("代理 URL 格式无效: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err(format!(
            "不支持的代理协议 `{scheme}`，仅支持 http://、https://、socks5://、socks5h:// 或 direct"
        ));
    }
    let host = parsed.host_str().map(str::trim).unwrap_or("");
    if host.is_empty() {
        return Err("代理 URL 缺少有效主机名或 IP".to_string());
    }
    if parsed.port().is_none() {
        return Err("代理 URL 必须包含端口号（例如 http://127.0.0.1:7890）".to_string());
    }
    Ok(Some(trimmed.to_string()))
}

pub fn build_http_client() -> Client {
    #[allow(unused_mut)]
    let mut builder = Client::builder().timeout(std::time::Duration::from_secs(20));
    #[cfg(target_os = "macos")]
    if let Some(proxy_url) = crate::peer_sync::detect_macos_remote_dns_proxy() {
        if let Ok(p) = reqwest::Proxy::all(&proxy_url) {
            builder = builder.no_proxy().proxy(p);
        }
    }
    builder.build().unwrap_or_else(|_| Client::new())
}

static HTTP_CLIENT_POOL: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<String, Client>>> =
    std::sync::OnceLock::new();

/// Build or reuse a pooled HTTP client for a specific proxy configuration (Fail-Closed).
/// When an explicit `proxy_url` is invalid or fails to construct, this returns `Err`
/// and MUST NEVER silently fall back to the default system network/IP.
pub fn build_http_client_for_proxy(proxy_url: Option<&str>) -> Result<Client, String> {
    let normalized = normalize_proxy_url(proxy_url)?;
    let key = normalized.clone().unwrap_or_default();
    let pool = HTTP_CLIENT_POOL.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
    if let Ok(guard) = pool.read() {
        if let Some(cached) = guard.get(&key) {
            return Ok(cached.clone());
        }
    }
    let client = match normalized {
        None => build_http_client(),
        Some(mode) if mode == "direct" => Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| format!("构造直连 HTTP 客户端失败: {e}"))?,
        Some(url) => {
            let proxy = reqwest::Proxy::all(&url)
                .map_err(|e| format!("无效的代理地址 ({e})"))?;
            Client::builder()
                .no_proxy()
                .proxy(proxy)
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|e| format!("构造代理 HTTP 客户端失败: {e}"))?
        }
    };
    if let Ok(mut guard) = pool.write() {
        guard.insert(key, client.clone());
    }
    Ok(client)
}

pub fn build_http_client_for_account(acc: &AccountRecord) -> Result<Client, String> {
    build_http_client_for_proxy(acc.proxy_url.as_deref())
}

/// Lightweight proxy egress connectivity test without touching Google OAuth or inference endpoints.
pub async fn test_proxy_connectivity(proxy_url: Option<&str>) -> ProxyTestResult {
    let normalized = match normalize_proxy_url(proxy_url) {
        Ok(n) => n,
        Err(e) => {
            return ProxyTestResult {
                ok: false,
                proxy_mode: "custom".to_string(),
                normalized_proxy: None,
                latency_ms: 0,
                egress_ip: None,
                http_status: None,
                error: Some(e),
            };
        }
    };
    let proxy_mode = match normalized.as_deref() {
        None => "system".to_string(),
        Some("direct") => "direct".to_string(),
        Some(_) => "custom".to_string(),
    };
    let client = match build_http_client_for_proxy(normalized.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            return ProxyTestResult {
                ok: false,
                proxy_mode,
                normalized_proxy: normalized,
                latency_ms: 0,
                egress_ip: None,
                http_status: None,
                error: Some(e),
            };
        }
    };

    let t0 = std::time::Instant::now();
    // 1) Try lightweight IP echo endpoint first so the user can verify egress IP differentiation
    match client
        .get("https://api.ipify.org?format=json")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                let ip = resp
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("ip").and_then(|x| x.as_str()).map(str::to_string));
                if ip.is_some() {
                    return ProxyTestResult {
                        ok: true,
                        proxy_mode,
                        normalized_proxy: normalized,
                        latency_ms: t0.elapsed().as_millis() as u64,
                        egress_ip: ip,
                        http_status: Some(status),
                        error: None,
                    };
                }
            }
        }
        Err(_) => {}
    }

    // 2) Fallback to gstatic generate_204 (strict Fail-Closed: propagates connection error directly)
    match client
        .get("https://www.gstatic.com/generate_204")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ok = resp.status().is_success() || status == 204;
            ProxyTestResult {
                ok,
                proxy_mode,
                normalized_proxy: normalized,
                latency_ms: t0.elapsed().as_millis() as u64,
                egress_ip: None,
                http_status: Some(status),
                error: if ok {
                    None
                } else {
                    Some(format!("探测返回异常状态码 HTTP {status}"))
                },
            }
        }
        Err(e) => ProxyTestResult {
            ok: false,
            proxy_mode,
            normalized_proxy: normalized,
            latency_ms: t0.elapsed().as_millis() as u64,
            egress_ip: None,
            http_status: None,
            error: Some(format!("代理连通失败（未回退默认网络）：{e}")),
        },
    }
}

pub const SCOPE_OUTDATED_REASON: &str =
    "缺少 aicode 授权权限，切入新版客户端会自动退出登录，需重新 OAuth 登录补齐";

#[derive(Debug, Clone)]
pub struct RefreshedOAuthToken {
    pub access_token: String,
    pub expiry: String,
    pub id_token: Option<String>,
    pub has_aicode_scope: Option<bool>,
}

pub fn scope_contains_aicode(scope_str: &str) -> bool {
    scope_str
        .split_whitespace()
        .any(|s| s == crate::models::REQUIRED_AICODE_SCOPE)
}

pub fn parse_aicode_scope_from_token_json(body: &Value) -> Option<bool> {
    body.get("scope")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(scope_contains_aicode)
}

pub(crate) const COUNTRY_ASSOCIATION_FORM_URL: &str =
    "https://policies.google.com/country-association-form";

/// Parse HTTP 200 `loadCodeAssist` `ineligibleTiers` and update `acc` eligibility metadata.
/// Antigravity `language_server` treats any `ineligibleTiers` entry as `reason=ineligible`
/// even when `currentTier` / `paidTier` are present, so we honor it directly.
pub(crate) fn apply_load_code_assist_eligibility(
    acc: &mut AccountRecord,
    body: &Value,
    now: i64,
) -> Option<&'static str> {
    let mut validation_match: Option<(Option<String>, Option<String>)> = None;
    let mut location_match = false;
    let mut tos_match: Option<(Option<String>, Option<String>)> = None;

    if let Some(tiers) = body.get("ineligibleTiers").and_then(|v| v.as_array()) {
        for tier in tiers {
            let reason_code = tier
                .get("reasonCode")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .unwrap_or("");
            let reason_code_upper = reason_code.to_ascii_uppercase();
            let reason_msg = tier
                .get("reasonMessage")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let validation_url = tier
                .get("validationUrl")
                .or_else(|| tier.get("validation_url"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let appeal_url = tier
                .get("appealUrl")
                .or_else(|| tier.get("appeal_url"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            if reason_code_upper.contains("VALIDATION_REQUIRED") || validation_url.is_some() {
                if validation_match.is_none()
                    || (validation_match
                        .as_ref()
                        .map(|(_, u)| u.is_none())
                        .unwrap_or(false)
                        && validation_url.is_some())
                {
                    validation_match = Some((reason_msg, validation_url));
                }
            } else if reason_code_upper.contains("UNSUPPORTED_LOCATION") {
                location_match = true;
            } else if reason_code_upper.contains("TOS") || reason_code_upper.contains("SUSPEND") {
                if tos_match.is_none() {
                    let msg = reason_msg.or_else(|| {
                        if !reason_code.is_empty() {
                            Some(reason_code.to_string())
                        } else {
                            None
                        }
                    });
                    tos_match = Some((msg, appeal_url));
                }
            }
        }
    }

    if let Some((reason_msg, validation_url)) = validation_match {
        let prev_status = acc.tos_status.clone();
        acc.tos_status = "validation_required".to_string();
        acc.tos_reason = Some(
            reason_msg.unwrap_or_else(|| "需要完成 Google 账号身份验证".to_string()),
        );
        if let Some(u) = validation_url {
            acc.appeal_url = Some(u);
        } else if prev_status != "validation_required" {
            acc.appeal_url = None;
        }
        acc.tos_checked_at = Some(now);
        return Some("validation_required");
    }

    if location_match {
        acc.tos_status = "unsupported_location".to_string();
        acc.tos_reason = Some(
            "Google 账号关联地区不受支持 (UNSUPPORTED_LOCATION)，请检测当前出口 IP 或申请更改账号关联地区"
                .to_string(),
        );
        acc.appeal_url = Some(COUNTRY_ASSOCIATION_FORM_URL.to_string());
        acc.tos_checked_at = Some(now);
        return Some("unsupported_location");
    }

    if let Some((reason_msg, appeal_url)) = tos_match {
        let prev_status = acc.tos_status.clone();
        acc.tos_status = "tos_violation".to_string();
        acc.tos_reason = Some(
            reason_msg.unwrap_or_else(|| "Google 服务条款受限 (TOS_VIOLATION)".to_string()),
        );
        if let Some(u) = appeal_url {
            acc.appeal_url = Some(u);
        } else if prev_status != "tos_violation" {
            acc.appeal_url = None;
        }
        acc.tos_checked_at = Some(now);
        return Some("tos_violation");
    }

    if matches!(
        acc.tos_status.as_str(),
        "unknown" | "validation_required" | "unsupported_location"
    ) && acc.has_aicode_scope != Some(false)
    {
        acc.tos_status = "ok".to_string();
        acc.tos_reason = None;
        acc.appeal_url = None;
        acc.tos_checked_at = Some(now);
        return Some("ok");
    }

    None
}

pub fn apply_aicode_scope_status(acc: &mut AccountRecord, has_aicode: Option<bool>) {
    match has_aicode {
        Some(true) => {
            acc.has_aicode_scope = Some(true);
            if acc.tos_status == "scope_outdated" {
                acc.tos_status = "ok".to_string();
                acc.tos_reason = None;
                acc.appeal_url = None;
                acc.tos_checked_at = Some(Utc::now().timestamp());
            }
        }
        Some(false) => {
            acc.has_aicode_scope = Some(false);
            if !matches!(
                acc.tos_status.as_str(),
                "tos_violation"
                    | "suspended"
                    | "validation_required"
                    | "unsupported_location"
                    | "auth_expired"
            ) {
                acc.tos_status = "scope_outdated".to_string();
                acc.tos_reason = Some(SCOPE_OUTDATED_REASON.to_string());
                acc.appeal_url = None;
                acc.tos_checked_at = Some(Utc::now().timestamp());
            }
        }
        None => {}
    }
}

pub async fn refresh_access_token(
    client: &Client,
    refresh_token: &str,
) -> Result<RefreshedOAuthToken, String> {
    let (client_id, client_secret) = resolve_oauth_client_credentials()?;

    let resp = client
        .post(OAUTH_TOKEN_URL)
        .form(&[
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await
        .map_err(|e| format!("刷新 OAuth Token 网络失败: {e}"))?;

    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 OAuth 响应失败: {e}"))?;

    if !status.is_success() {
        let msg = body
            .get("error_description")
            .or_else(|| body.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("OAuth refresh failed");
        return Err(format!("OAuth 刷新失败 ({status}): {msg}"));
    }

    let access_token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "响应缺少 access_token".to_string())?
        .to_string();
    let id_token = body
        .get("id_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let has_aicode_scope = parse_aicode_scope_from_token_json(&body);
    let expires_in = body
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3599);
    let expiry = (Utc::now() + Duration::seconds(expires_in.saturating_sub(30).max(60)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    Ok(RefreshedOAuthToken {
        access_token,
        expiry,
        id_token,
        has_aicode_scope,
    })
}

pub async fn fetch_userinfo_email(client: &Client, access_token: &str) -> Result<String, String> {
    let resp = client
        .get("https://www.googleapis.com/oauth2/v2/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| format!("查询 Google 账号邮箱失败: {e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 Google 用户信息失败: {e}"))?;
    if !status.is_success() {
        return Err(format!("查询用户信息失败 ({status})"));
    }
    body.get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| s.contains('@'))
        .ok_or_else(|| "Google 返回中缺少有效 email".to_string())
}

pub(crate) fn compute_token_refresh_lead_secs(email: &str) -> i64 {
    let norm = email.trim().to_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let stable_offset = (hash % 721) as i64; // 0..=720s (12 min spread across accounts)
    let jitter: i64 = {
        use rand::Rng;
        rand::thread_rng().gen_range(0..=180)
    };
    (180 + stable_offset + jitter).clamp(180, 1080)
}

async fn ensure_access_token_inner(
    client: &Client,
    acc: &mut AccountRecord,
    require_id_token: bool,
) -> Result<String, String> {
    let has_id = acc
        .id_token
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if (!require_id_token || has_id) && acc.has_aicode_scope.is_some() {
        if let (Some(tok), Some(exp)) = (&acc.access_token, &acc.expiry) {
            if !tok.is_empty() {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(exp) {
                    let lead = compute_token_refresh_lead_secs(&acc.email);
                    if dt.with_timezone(&Utc) > Utc::now() + Duration::seconds(lead) {
                        return Ok(tok.clone());
                    }
                }
            }
        }
    }
    let refreshed = refresh_access_token(client, &acc.refresh_token).await?;
    let tok = refreshed.access_token.clone();
    acc.access_token = Some(refreshed.access_token);
    if let Some(it) = refreshed.id_token {
        acc.id_token = Some(it);
    }
    acc.expiry = Some(refreshed.expiry);
    apply_aicode_scope_status(acc, refreshed.has_aicode_scope);
    Ok(tok)
}

pub async fn ensure_access_token(
    client: &Client,
    acc: &mut AccountRecord,
) -> Result<String, String> {
    ensure_access_token_inner(client, acc, false).await
}

pub async fn ensure_access_token_for_credential(
    client: &Client,
    acc: &mut AccountRecord,
) -> Result<String, String> {
    ensure_access_token_inner(client, acc, true).await
}

fn pct_status(rem: f64) -> String {
    if rem <= 0.1 {
        "locked".to_string()
    } else if rem <= 15.0 {
        "low".to_string()
    } else {
        "ok".to_string()
    }
}

fn compact_group_display_name(raw: &str, desc: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Quota".to_string();
    }
    let lower = trimmed.to_lowercase();
    let desc_lower = desc.to_lowercase();
    if lower.contains("claude") && lower.contains("gpt") {
        if !desc_lower.is_empty() && !desc_lower.contains("gpt") && !desc_lower.contains("openai") {
            return "Claude".to_string();
        }
        return "Claude/GPT".to_string();
    }
    let mut cleaned = trimmed.to_string();
    for suffix in [" Models", " models", " Model", " model"] {
        if let Some(stripped) = cleaned.strip_suffix(suffix) {
            cleaned = stripped.trim().to_string();
        }
    }
    if cleaned.is_empty() {
        trimmed.to_string()
    } else {
        cleaned
    }
}

fn pool_family_rank(name: &str, bucket_id: &str) -> u8 {
    let n = name.to_lowercase();
    let b = bucket_id.to_lowercase();
    if n.contains("gemini") || b.starts_with("gemini-") || b.contains("gemini") {
        0
    } else if n.contains("claude") || n.contains("3p") || b.starts_with("3p-") || b.contains("3p") {
        1
    } else if n.contains("argon") || b.contains("argon") {
        2
    } else {
        3
    }
}

fn sort_quota_pools(pools: &mut [NamedQuotaPool]) {
    let win_rank = |w: &str| match w {
        "5h" => 0u8,
        "7d" => 1u8,
        _ => 2u8,
    };
    pools.sort_by(|a, b| {
        pool_family_rank(&a.name, &a.bucket_id)
            .cmp(&pool_family_rank(&b.name, &b.bucket_id))
            .then_with(|| win_rank(&a.window_label).cmp(&win_rank(&b.window_label)))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.bucket_id.cmp(&b.bucket_id))
    });
}

pub(crate) fn classify_subscription_tier(tier_id: &str, tier_name: &str) -> String {
    let combined = format!("{tier_id} {tier_name}").to_lowercase();
    let mult = crate::models::extract_tier_multiplier(&combined);
    if combined.contains("ultra") {
        if let Some(m) = mult {
            format!("ULTRA_{m}X")
        } else if combined.contains("lite") {
            "ULTRA_5X".to_string()
        } else {
            "ULTRA_20X".to_string()
        }
    } else if combined.contains("pro")
        || combined.contains("plus")
        || combined.contains("standard")
    {
        if let Some(m) = mult.filter(|&m| m > 1) {
            format!("PRO_{m}X")
        } else {
            "PRO".to_string()
        }
    } else if combined.contains("free")
        || combined.contains("legacy")
        || (tier_id.trim().is_empty() && tier_name.trim().is_empty())
    {
        "FREE".to_string()
    } else {
        // Dynamically preserve any new upstream paid tier (e.g. team-tier -> TEAM, max -> MAX)
        let raw_source = if !tier_id.trim().is_empty() {
            tier_id.trim()
        } else {
            tier_name.trim()
        };
        let tokens: Vec<String> = raw_source
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| {
                !s.is_empty()
                    && !s.eq_ignore_ascii_case("tier")
                    && !s.eq_ignore_ascii_case("g1")
                    && !s.eq_ignore_ascii_case("google")
            })
            .map(|s| s.to_ascii_uppercase())
            .collect();
        if tokens.is_empty() {
            "PRO".to_string()
        } else {
            tokens.join("_")
        }
    }
}

/// Detect Google's expected `403 PERMISSION_DENIED / SUBSCRIPTION_REQUIRED (#3501)` response
/// returned by `retrieveUserQuotaSummary` for `free-tier` accounts (NOT a TOS ban).
pub(crate) fn is_subscription_required_403(
    status_code: u16,
    body_text: &str,
    plan_tier: &str,
) -> bool {
    if status_code != 403 {
        return false;
    }
    let upper = body_text.to_uppercase();
    if upper.contains("TOS_VIOLATION") || upper.contains("ACCOUNT_DISABLED") {
        return false;
    }
    upper.contains("SUBSCRIPTION_REQUIRED")
        || body_text.contains("#3501")
        || body_text.to_lowercase().contains("do not have a valid license")
        || plan_tier.eq_ignore_ascii_case("FREE")
}

struct ModelCoverageResult {
    model_count: usize,
    recommended_count: usize,
    model_families: Vec<String>,
    fallback_pools: Vec<NamedQuotaPool>,
    fallback_seven_day: Option<QuotaWindow>,
    fallback_claude: Option<QuotaWindow>,
}

/// Fetch 100% dynamic real-time quota pools directly from Google CloudCode
/// `loadCodeAssist` + `retrieveUserQuotaSummary` + `fetchAvailableModels` (strictly serial, zero burst joins).
/// When `force_full_metadata` is false, reuses cached `project_id`/`plan_tier`/`model_families` for up to 6 hours
/// so steady-state hot-account refreshes normally send only 1 read-only POST (`retrieveUserQuotaSummary`).
pub async fn fetch_account_quota(
    client: &Client,
    acc: &mut AccountRecord,
) -> Result<QuotaSnapshot, String> {
    fetch_account_quota_with_options(client, acc, false).await
}

async fn mild_serial_step_pause() {
    let ms = {
        use rand::Rng;
        rand::thread_rng().gen_range(120..=280u64)
    };
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

const METADATA_CACHE_TTL_SECS: i64 = 6 * 3600;

static LAST_METADATA_FETCH_AT: once_cell::sync::Lazy<
    std::sync::Mutex<std::collections::HashMap<String, (i64, i64)>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn get_last_metadata_ts(email: &str) -> (Option<i64>, Option<i64>) {
    let key = email.trim().to_lowercase();
    let Ok(map) = LAST_METADATA_FETCH_AT.lock() else {
        return (None, None);
    };
    match map.get(&key).copied() {
        Some((la, cov)) => (
            if la > 0 { Some(la) } else { None },
            if cov > 0 { Some(cov) } else { None },
        ),
        None => (None, None),
    }
}

fn mark_metadata_fetched(email: &str, load_assist_ts: Option<i64>, coverage_ts: Option<i64>) {
    let key = email.trim().to_lowercase();
    if let Ok(mut map) = LAST_METADATA_FETCH_AT.lock() {
        let entry = map.entry(key).or_insert((0, 0));
        if let Some(ts) = load_assist_ts {
            entry.0 = ts;
        }
        if let Some(ts) = coverage_ts {
            entry.1 = ts;
        }
    }
}

fn should_fetch_load_code_assist(
    force_full_metadata: bool,
    cached_project: Option<&str>,
    prev_updated_at: Option<i64>,
    now: i64,
) -> bool {
    if force_full_metadata {
        return true;
    }
    if cached_project.map(|s| s.trim().is_empty()).unwrap_or(true) {
        return true;
    }
    match prev_updated_at {
        Some(ts) if ts > 0 && now.saturating_sub(ts) < METADATA_CACHE_TTL_SECS => false,
        _ => true,
    }
}

fn should_fetch_model_coverage(
    force_full_metadata: bool,
    degraded_from_403: bool,
    has_summary: bool,
    prev_model_count: usize,
    prev_has_families: bool,
    prev_updated_at: Option<i64>,
    now: i64,
) -> bool {
    if force_full_metadata || degraded_from_403 || !has_summary {
        return true;
    }
    if prev_model_count == 0 || !prev_has_families {
        return true;
    }
    match prev_updated_at {
        Some(ts) if ts > 0 && now.saturating_sub(ts) < METADATA_CACHE_TTL_SECS => false,
        _ => true,
    }
}

pub async fn fetch_account_quota_with_options(
    client: &Client,
    acc: &mut AccountRecord,
    force_full_metadata: bool,
) -> Result<QuotaSnapshot, String> {
    fetch_account_quota_from_base(client, acc, CLOUDCODE_BASE, force_full_metadata).await
}

async fn fetch_account_quota_from_base(
    client: &Client,
    acc: &mut AccountRecord,
    base_url: &str,
    force_full_metadata: bool,
) -> Result<QuotaSnapshot, String> {
    let token = match ensure_access_token(client, acc).await {
        Ok(t) => t,
        Err(e) => {
            if e.contains("400")
                || e.contains("invalid_grant")
                || e.contains("invalid_client")
                || e.contains("unauthorized_client")
            {
                acc.tos_status = "auth_expired".to_string();
                acc.tos_reason = Some("登录凭证已过期，需重新授权登录".to_string());
                acc.appeal_url = None;
                acc.tos_checked_at = Some(Utc::now().timestamp());
            }
            return Err(e);
        }
    };

    let now = Utc::now().timestamp();
    let (last_la_ts, last_cov_ts) = get_last_metadata_ts(&acc.email);
    let prev_model_count = acc.quota.as_ref().map(|q| q.model_count).unwrap_or(0);
    let prev_has_families = acc
        .quota
        .as_ref()
        .map(|q| !q.model_families.is_empty())
        .unwrap_or(false);
    let prev_had_non_empty_pools = acc
        .quota
        .as_ref()
        .map(|q| !q.pools.is_empty())
        .unwrap_or(false);
    let prev_had_gemini_pool = acc
        .quota
        .as_ref()
        .map(|q| {
            q.pools.iter().any(|p| {
                p.bucket_id.to_lowercase().contains("gemini")
                    || p.name.to_lowercase().contains("gemini")
            })
        })
        .unwrap_or(false);

    let mut plan_tier = acc
        .quota
        .as_ref()
        .map(|q| q.plan_tier.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "FREE".to_string());
    let cached_project = acc
        .project_id
        .clone()
        .filter(|s| !s.trim().is_empty());
    let mut raw_user_tier: Option<String> = None;
    let mut raw_tier_for_log: Option<String> = None;

    let parse_load_assist = |v: &Value,
                             project_out: &mut Option<String>,
                             raw_user_tier_out: &mut Option<String>,
                             raw_tier_log_out: &mut Option<String>,
                             plan_tier_out: &mut String| {
        if let Some(pid) = v.get("cloudaicompanionProject").and_then(|x| x.as_str()) {
            if !pid.is_empty() {
                *project_out = Some(pid.to_string());
            }
        }
        let tier_id = v
            .pointer("/paidTier/id")
            .or_else(|| v.pointer("/currentTier/id"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if !tier_id.is_empty() {
            *raw_tier_log_out = Some(tier_id.to_string());
        }
        if !tier_id.is_empty() && tier_id != "free-tier" && tier_id != "legacy-tier" {
            *raw_user_tier_out = Some(tier_id.to_string());
        }
        let tier_name = v
            .pointer("/paidTier/name")
            .or_else(|| v.pointer("/currentTier/name"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if !tier_id.trim().is_empty() || !tier_name.trim().is_empty() {
            *plan_tier_out = classify_subscription_tier(tier_id, tier_name);
        }
    };

    let mut made_cloud_call = false;
    let need_load_assist = should_fetch_load_code_assist(
        force_full_metadata,
        cached_project.as_deref(),
        last_la_ts,
        now,
    );

    // Step 1 (serial): loadCodeAssist only when forced, missing project_id, or metadata cache > 6h old.
    if need_load_assist {
        made_cloud_call = true;
        if let Ok(resp) = client
            .post(format!("{base_url}/v1internal:loadCodeAssist"))
            .bearer_auth(&token)
            .header("User-Agent", get_cloudcode_user_agent())
            .json(&json!({
                "metadata": {
                    "ideType": "ANTIGRAVITY"
                }
            }))
            .send()
            .await
        {
            let status_code = resp.status().as_u16();
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let text = resp.text().await.unwrap_or_default();
            // Never keep hitting quota/model endpoints after Google signals throttling or temporary overload.
            if status_code == 429 || status_code == 503 {
                return Err(match retry_after {
                    Some(ra) => format!("查询配额被限流 (HTTP {status_code}, Retry-After: {ra})"),
                    None => format!("查询配额被限流或服务繁忙 (HTTP {status_code})"),
                });
            }
            match classify_tos_probe_response(status_code, &text) {
                TosProbeOutcome::TosViolation { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "tos_violation".to_string();
                    acc.tos_reason = Some("Google 服务条款违规封禁 (TOS_VIOLATION)".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询配额失败 ({status_code} TOS_VIOLATION)"));
                }
                TosProbeOutcome::ValidationRequired { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "validation_required".to_string();
                    acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询配额失败 ({status_code} VALIDATION_REQUIRED)"));
                }
                TosProbeOutcome::Ok => {
                    mark_metadata_fetched(&acc.email, Some(now), None);
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        parse_load_assist(
                            &v,
                            &mut acc.project_id,
                            &mut raw_user_tier,
                            &mut raw_tier_for_log,
                            &mut plan_tier,
                        );
                        // Do not return Err here: preserve updated tos_status/tos_reason/appeal_url/tos_checked_at
                        // so callers persist HTTP 200 ineligibleTiers reliably.
                        let _ = apply_load_code_assist_eligibility(acc, &v, now);
                    }
                }
                _ => {
                    if text.contains("VALIDATION_REQUIRED") {
                        acc.tos_checked_at = Some(now);
                        acc.tos_status = "validation_required".to_string();
                        acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                        if let Some(url) = crate::vault::extract_first_url(&text, None) {
                            acc.appeal_url = Some(url);
                        }
                        return Err(format!("查询配额失败 ({status_code} VALIDATION_REQUIRED)"));
                    }
                    if force_full_metadata && (400..500).contains(&status_code) {
                        let detail = summarize_google_error_body(&text);
                        return Err(format!("只读状态核验返回异常 (HTTP {status_code}): {detail}"));
                    }
                }
            }
        } else if force_full_metadata {
            return Err("只读状态核验网络失败".to_string());
        }
    }

    let mut five_h = QuotaWindow {
        remaining_pct: 0.0,
        reset_time: None,
        status: "unknown".to_string(),
    };
    let mut seven_d = QuotaWindow {
        remaining_pct: 0.0,
        reset_time: None,
        status: "unknown".to_string(),
    };
    let mut argon = QuotaWindow {
        remaining_pct: 0.0,
        reset_time: None,
        status: "unavailable".to_string(),
    };
    let mut claude = QuotaWindow {
        remaining_pct: 0.0,
        reset_time: None,
        status: "unknown".to_string(),
    };

    let mut summary_val: Option<Value> = None;
    let mut degraded_from_403 = false;
    let project_str = acc.project_id.clone().unwrap_or_default();

    // Step 2 (serial): retrieveUserQuotaSummary (skipped for confirmed free-tier accounts).
    if crate::models::is_free_plan_tier(&plan_tier) && (need_load_assist || acc.quota.is_some()) {
        degraded_from_403 = true;
        if raw_tier_for_log.is_none() {
            raw_tier_for_log = Some("free-tier".to_string());
        }
    } else {
        if made_cloud_call {
            mild_serial_step_pause().await;
        }
        made_cloud_call = true;
        let resp = client
            .post(format!("{base_url}/v1internal:retrieveUserQuotaSummary"))
            .bearer_auth(&token)
            .header("User-Agent", get_cloudcode_user_agent())
            .json(&json!({ "project": project_str }))
            .send()
            .await
            .map_err(|e| format!("查询配额网络失败: {e}"))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let status_u16 = code.as_u16();
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let txt = resp.text().await.unwrap_or_default();
            if status_u16 == 429 || status_u16 == 503 {
                return Err(match retry_after {
                    Some(ra) => format!("查询配额被限流 (HTTP {status_u16}, Retry-After: {ra})"),
                    None => format!("查询配额被限流或服务繁忙 (HTTP {status_u16})"),
                });
            }
            match classify_tos_probe_response(status_u16, &txt) {
                TosProbeOutcome::TosViolation { url } => {
                    acc.tos_status = "tos_violation".to_string();
                    acc.tos_reason = Some("Google 服务条款受限 (TOS_VIOLATION)".to_string());
                    acc.tos_checked_at = Some(now);
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询配额失败 ({code})"));
                }
                TosProbeOutcome::ValidationRequired { url } => {
                    acc.tos_status = "validation_required".to_string();
                    acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                    acc.tos_checked_at = Some(now);
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询配额失败 ({code})"));
                }
                _ => {}
            }
            if is_subscription_required_403(status_u16, &txt, &plan_tier) {
                plan_tier = "FREE".to_string();
                if raw_tier_for_log.is_none() {
                    raw_tier_for_log = Some("free-tier".to_string());
                }
                degraded_from_403 = true;
            } else {
                return Err(format!("查询配额失败 ({code})"));
            }
        } else {
            let val: Value = resp
                .json()
                .await
                .map_err(|e| format!("解析配额响应失败: {e}"))?;
            summary_val = Some(val);
        }
    }

    let summary_has_gemini = summary_val
        .as_ref()
        .and_then(|val| val.get("groups"))
        .and_then(|g| g.as_array())
        .map(|groups| {
            groups.iter().any(|group| {
                let g_name = group
                    .get("displayName")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                let has_gemini_bucket = group
                    .get("buckets")
                    .and_then(|b| b.as_array())
                    .map(|bs| {
                        bs.iter().any(|b| {
                            b.get("bucketId")
                                .and_then(|s| s.as_str())
                                .unwrap_or("")
                                .to_lowercase()
                                .contains("gemini")
                        })
                    })
                    .unwrap_or(false);
                g_name.contains("gemini") || has_gemini_bucket
            })
        })
        .unwrap_or(false);
    let heal_degraded_cache =
        summary_has_gemini && prev_had_non_empty_pools && !prev_had_gemini_pool;

    // Step 3 (serial): fetchAvailableModels when forced, degraded to free-tier,
    // recovering from a previously degraded non-Gemini cache, or real metadata TTL > 6h old.
    let need_coverage = heal_degraded_cache
        || should_fetch_model_coverage(
            force_full_metadata,
            degraded_from_403,
            summary_val.is_some(),
            prev_model_count,
            prev_has_families,
            last_cov_ts,
            now,
        );
    let coverage: ModelCoverageResult = if need_coverage {
        if made_cloud_call {
            mild_serial_step_pause().await;
        }
        let cov = fetch_account_model_coverage_from_base(
            client,
            base_url,
            &token,
            &project_str,
            raw_user_tier.as_deref(),
            acc,
            now,
        )
        .await?;
        mark_metadata_fetched(&acc.email, None, Some(now));
        cov
    } else {
        ModelCoverageResult {
            model_count: 0,
            recommended_count: 0,
            model_families: Vec::new(),
            fallback_pools: Vec::new(),
            fallback_seven_day: None,
            fallback_claude: None,
        }
    };

    let mut dynamic_pools: Vec<NamedQuotaPool> = Vec::new();

    if let Some(groups) = summary_val
        .as_ref()
        .and_then(|val| val.get("groups"))
        .and_then(|g| g.as_array())
    {
        for group in groups {
            let g_display = group
                .get("displayName")
                .and_then(|s| s.as_str())
                .unwrap_or("Quota")
                .trim()
                .to_string();
            let g_name = g_display.to_lowercase();
            let g_desc = group
                .get("description")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_lowercase();
            let is_argon_group = g_name.contains("argon") || g_desc.contains("argon");
            let is_claude_group = g_name.contains("claude") || g_desc.contains("claude");
            let is_gemini_group = !is_argon_group && !is_claude_group && g_name.contains("gemini");

            let Some(buckets) = group.get("buckets").and_then(|b| b.as_array()) else {
                continue;
            };

            let mut claude_min: Option<(f64, Option<String>)> = None;
            let mut argon_min: Option<(f64, Option<String>)> = None;

            for b in buckets {
                let bid = b
                    .get("bucketId")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                let win = b
                    .get("window")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                let rem_opt = b
                    .get("remainingFraction")
                    .and_then(|x| x.as_f64())
                    .filter(|f| f.is_finite())
                    .map(|f| (f * 100.0).clamp(0.0, 100.0));
                let reset = b
                    .get("resetTime")
                    .and_then(|x| x.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                // Protobuf3 omits default float 0.0 when a bucket is genuinely locked (always paired with resetTime).
                // When BOTH remainingFraction and resetTime are absent, treat the bucket as `unknown` instead of false 0%.
                let (rem, bucket_status) = match rem_opt {
                    Some(v) => (v, pct_status(v)),
                    None if reset.is_some() => (0.0, "locked".to_string()),
                    None => (0.0, "unknown".to_string()),
                };

                let short_group = compact_group_display_name(&g_display, &g_desc);
                let win_label = if win == "5h" || bid.contains("5h") {
                    "5h".to_string()
                } else if win == "weekly" || bid.contains("weekly") || bid.contains("7d") {
                    "7d".to_string()
                } else if !win.is_empty() {
                    win.clone()
                } else {
                    bid.clone()
                };
                dynamic_pools.push(NamedQuotaPool {
                    name: short_group,
                    bucket_id: bid.clone(),
                    window_label: win_label,
                    remaining_pct: rem,
                    reset_time: reset.clone(),
                    status: bucket_status.clone(),
                });

                if bucket_status == "unknown" {
                    continue;
                }

                if is_argon_group || bid.contains("argon") {
                    match &argon_min {
                        None => argon_min = Some((rem, reset)),
                        Some((cur, _)) if rem < *cur => argon_min = Some((rem, reset)),
                        _ => {}
                    }
                } else if is_claude_group || bid.starts_with("3p-") {
                    match &claude_min {
                        None => claude_min = Some((rem, reset)),
                        Some((cur, _)) if rem < *cur => claude_min = Some((rem, reset)),
                        _ => {}
                    }
                } else if is_gemini_group || bid.starts_with("gemini-") {
                    if win == "5h" || bid.contains("5h") {
                        five_h = QuotaWindow {
                            remaining_pct: rem,
                            reset_time: reset,
                            status: bucket_status,
                        };
                    } else if win == "weekly" || bid.contains("weekly") || bid.contains("7d") {
                        seven_d = QuotaWindow {
                            remaining_pct: rem,
                            reset_time: reset,
                            status: bucket_status,
                        };
                    }
                }
            }

            if let Some((rem, reset)) = argon_min {
                argon = QuotaWindow {
                    remaining_pct: rem,
                    reset_time: reset,
                    status: pct_status(rem),
                };
            }
            if let Some((rem, reset)) = claude_min {
                claude = QuotaWindow {
                    remaining_pct: rem,
                    reset_time: reset,
                    status: pct_status(rem),
                };
            }
        }
    }

    // Sort pools deterministically: Gemini first, then Claude/3P, Argon, others; within each family 5h before 7d.
    sort_quota_pools(&mut dynamic_pools);

    // If `five_hour` / `seven_day` weren't populated under a `gemini-` prefix, fall back dynamically to
    // the first verified 5h / 7d pool so overall overview metrics work regardless of future bucket renames.
    if five_h.status == "unknown" {
        if let Some(p) = dynamic_pools
            .iter()
            .find(|p| p.window_label == "5h" && p.is_verified())
        {
            five_h = QuotaWindow {
                remaining_pct: p.remaining_pct,
                reset_time: p.reset_time.clone(),
                status: p.status.clone(),
            };
        }
    }
    if seven_d.status == "unknown" {
        if let Some(p) = dynamic_pools
            .iter()
            .find(|p| p.window_label == "7d" && p.is_verified())
        {
            seven_d = QuotaWindow {
                remaining_pct: p.remaining_pct,
                reset_time: p.reset_time.clone(),
                status: p.status.clone(),
            };
        }
    }

    // When `retrieveUserQuotaSummary` returned 403 SUBSCRIPTION_REQUIRED (free-tier),
    // synthesize 7d quota pools from `fetchAvailableModels` per-model `quotaInfo`.
    if degraded_from_403 {
        if coverage.model_count == 0 {
            return Err("查询配额失败 (403 Forbidden，且无法拉取 Free 模型列表)".to_string());
        }
        five_h = QuotaWindow {
            remaining_pct: 0.0,
            reset_time: None,
            status: "unavailable".to_string(),
        };
        if let Some(g7) = coverage.fallback_seven_day {
            seven_d = g7;
        }
        if let Some(c7) = coverage.fallback_claude {
            claude = c7;
        }
        if dynamic_pools.is_empty() {
            dynamic_pools = coverage.fallback_pools;
        }
    }

    // Preserve previous model coverage if the secondary call temporarily failed
    let (final_mc, final_rc, final_mf) = if coverage.model_count > 0 {
        (
            coverage.model_count,
            coverage.recommended_count,
            coverage.model_families,
        )
    } else if !degraded_from_403 {
        if let Some(prev) = acc.quota.as_ref() {
            (
                prev.model_count,
                prev.recommended_count,
                prev.model_families.clone(),
            )
        } else {
            (0, 0, Vec::new())
        }
    } else {
        (0, 0, Vec::new())
    };

    let prev_tier = acc.quota.as_ref().map(|q| q.plan_tier.clone());
    let snap = QuotaSnapshot {
        five_hour: five_h,
        seven_day: seven_d,
        argon,
        claude,
        pools: dynamic_pools,
        plan_tier,
        model_count: final_mc,
        recommended_count: final_rc,
        model_families: final_mf,
        updated_at: Utc::now().timestamp(),
    };
    let _ = crate::usage_tracker::record_tier_change_if_needed(
        &acc.email,
        prev_tier.as_deref(),
        &snap.plan_tier,
        raw_tier_for_log.as_deref(),
        snap.model_count,
    );
    let _ = crate::usage_tracker::observe_account_quota_reset(&acc.email, &snap);
    acc.quota = Some(snap.clone());
    Ok(snap)
}

/// Normalize a model's live `displayName` into a clean family label by stripping effort/thinking suffixes,
/// completely dynamically with zero hardcoded model names.
fn extract_dynamic_model_family(display_name: &str) -> String {
    let mut s = display_name.trim().to_string();
    // Strip parenthesized effort/mode suffixes like "(High)", "(Low)", "(Thinking)", "(Medium)"
    loop {
        let trimmed = s.trim_end();
        if let Some(open) = trimmed.rfind('(') {
            if trimmed.ends_with(')') && open > 0 {
                let inner = trimmed[open + 1..trimmed.len() - 1].trim().to_lowercase();
                if matches!(
                    inner.as_str(),
                    "high" | "low" | "medium" | "minimal" | "xhigh" | "thinking" | "fast" | "preview"
                ) {
                    s = trimmed[..open].trim().to_string();
                    continue;
                }
            }
        }
        break;
    }
    // Strip trailing standalone effort tokens like " High", " Low", " XHigh", " Thinking"
    loop {
        let low = s.to_lowercase();
        let mut stripped = false;
        for suf in [
            " xhigh",
            " high",
            " medium",
            " low",
            " minimal",
            " thinking",
            " preview",
        ] {
            if low.ends_with(suf) && s.len() > suf.len() + 2 {
                s = s[..s.len() - suf.len()].trim().to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

fn parse_model_coverage_from_root(root: &Value) -> ModelCoverageResult {
    let Some(models_obj) = root.get("models").and_then(|m| m.as_object()) else {
        return ModelCoverageResult {
            model_count: 0,
            recommended_count: 0,
            model_families: Vec::new(),
            fallback_pools: Vec::new(),
            fallback_seven_day: None,
            fallback_claude: None,
        };
    };

    // Build official display priority directly from Google's `agentModelSorts`
    let mut official_rank: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    if let Some(sorts) = root.get("agentModelSorts").and_then(|s| s.as_array()) {
        for s in sorts {
            if let Some(groups) = s.get("groups").and_then(|g| g.as_array()) {
                for g in groups {
                    if let Some(mids) = g.get("modelIds").and_then(|m| m.as_array()) {
                        for mid in mids {
                            if let Some(id_str) = mid.as_str() {
                                if !official_rank.contains_key(id_str) {
                                    let rank = official_rank.len() + 1;
                                    official_rank.insert(id_str.to_string(), rank);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut visible: Vec<(usize, bool, String, String)> = Vec::new();
    let mut recommended_count = 0usize;
    let mut gemini_min: Option<(f64, Option<String>)> = None;
    let mut claude_min: Option<(f64, Option<String>)> = None;
    let mut has_gpt_quota_model = false;

    for (id, meta) in models_obj {
        if meta.get("isInternal").and_then(|b| b.as_bool()) == Some(true)
            || meta.get("disabled").and_then(|b| b.as_bool()) == Some(true)
        {
            continue;
        }
        let low = id.to_lowercase();
        if low.contains("disabled")
            || low.starts_with("chat_")
            || low.starts_with("tab_")
            || low.contains("embedding")
            || low.contains("imagen")
            || low.contains("starcoder")
        {
            continue;
        }
        let is_rec = meta
            .get("recommended")
            .and_then(|b| b.as_bool())
            .unwrap_or(false);
        if is_rec {
            recommended_count += 1;
        }
        let dn = meta
            .get("displayName")
            .and_then(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id.as_str())
            .to_string();
        let rank = official_rank.get(id).copied().unwrap_or(usize::MAX);
        visible.push((rank, is_rec, dn, id.clone()));

        if let Some(qinfo) = meta.get("quotaInfo") {
            if let Some(rf) = qinfo.get("remainingFraction").and_then(|x| x.as_f64()) {
                let pct = (rf * 100.0).clamp(0.0, 100.0);
                let reset = qinfo
                    .get("resetTime")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string());
                if low.contains("claude") || low.contains("gpt") {
                    if low.contains("gpt") {
                        has_gpt_quota_model = true;
                    }
                    match &claude_min {
                        None => claude_min = Some((pct, reset)),
                        Some((cur, _)) if pct < *cur => claude_min = Some((pct, reset)),
                        _ => {}
                    }
                } else if low.contains("gemini") {
                    match &gemini_min {
                        None => gemini_min = Some((pct, reset)),
                        Some((cur, _)) if pct < *cur => gemini_min = Some((pct, reset)),
                        _ => {}
                    }
                }
            }
        }
    }

    visible.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut families: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (_, _, dn, _) in &visible {
        let fam = extract_dynamic_model_family(dn);
        let key = fam.to_lowercase();
        if !fam.is_empty() && seen.insert(key) {
            families.push(fam);
        }
    }

    let mut fallback_pools = Vec::new();
    let third_party_name = if has_gpt_quota_model {
        "Claude/GPT"
    } else {
        "Claude"
    };
    let fallback_claude = claude_min.map(|(rem, reset)| {
        fallback_pools.push(NamedQuotaPool {
            name: third_party_name.to_string(),
            bucket_id: "free-3p-weekly".to_string(),
            window_label: "7d".to_string(),
            remaining_pct: rem,
            reset_time: reset.clone(),
            status: pct_status(rem),
        });
        QuotaWindow {
            remaining_pct: rem,
            reset_time: reset,
            status: pct_status(rem),
        }
    });
    let fallback_seven_day = gemini_min.map(|(rem, reset)| {
        fallback_pools.push(NamedQuotaPool {
            name: "Gemini".to_string(),
            bucket_id: "free-gemini-weekly".to_string(),
            window_label: "7d".to_string(),
            remaining_pct: rem,
            reset_time: reset.clone(),
            status: pct_status(rem),
        });
        QuotaWindow {
            remaining_pct: rem,
            reset_time: reset,
            status: pct_status(rem),
        }
    });
    sort_quota_pools(&mut fallback_pools);

    ModelCoverageResult {
        model_count: visible.len(),
        recommended_count,
        model_families: families,
        fallback_pools,
        fallback_seven_day,
        fallback_claude,
    }
}

/// Dynamically query `v1internal:fetchAvailableModels` for this account to measure real model coverage
/// (total visible models, recommended models, deduplicated dynamic model families, and free-tier fallback quotas).
/// Propagates HTTP 429/503 (with `Retry-After`) and 403 `TOS_VIOLATION`/`VALIDATION_REQUIRED` instead of masking errors.
async fn fetch_account_model_coverage_from_base(
    client: &Client,
    base_url: &str,
    token: &str,
    project: &str,
    user_tier: Option<&str>,
    acc: &mut AccountRecord,
    now: i64,
) -> Result<ModelCoverageResult, String> {
    let ua = get_cloudcode_user_agent();
    let mut root_val: Option<Value> = None;
    let mut allow_fallback = user_tier.is_none();

    if let Some(t) = user_tier {
        let req_payload = json!({
            "project": project,
            "entitlement": { "userTier": t }
        });
        let resp = client
            .post(format!("{base_url}/v1internal:fetchAvailableModels"))
            .bearer_auth(token)
            .header("User-Agent", ua)
            .json(&req_payload)
            .send()
            .await
            .map_err(|e| format!("查询可用模型网络失败: {e}"))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let text = resp.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            root_val = serde_json::from_str::<Value>(&text).ok();
        } else if status == 429 || status == 503 {
            return Err(match retry_after {
                Some(ra) => format!("查询可用模型被限流 (HTTP {status}, Retry-After: {ra})"),
                None => format!("查询可用模型被限流或服务繁忙 (HTTP {status})"),
            });
        } else {
            match classify_tos_probe_response(status, &text) {
                TosProbeOutcome::TosViolation { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "tos_violation".to_string();
                    acc.tos_reason = Some("Google 服务条款违规封禁 (TOS_VIOLATION)".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询可用模型失败 ({status} TOS_VIOLATION)"));
                }
                TosProbeOutcome::ValidationRequired { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "validation_required".to_string();
                    acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询可用模型失败 ({status} VALIDATION_REQUIRED)"));
                }
                _ => {}
            }
            if status == 400 {
                allow_fallback = true;
            }
        }
    }

    if root_val.is_none() && allow_fallback {
        let resp = client
            .post(format!("{base_url}/v1internal:fetchAvailableModels"))
            .bearer_auth(token)
            .header("User-Agent", ua)
            .json(&json!({ "project": project }))
            .send()
            .await
            .map_err(|e| format!("查询可用模型网络失败: {e}"))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let text = resp.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            root_val = serde_json::from_str::<Value>(&text).ok();
        } else if status == 429 || status == 503 {
            return Err(match retry_after {
                Some(ra) => format!("查询可用模型被限流 (HTTP {status}, Retry-After: {ra})"),
                None => format!("查询可用模型被限流或服务繁忙 (HTTP {status})"),
            });
        } else {
            match classify_tos_probe_response(status, &text) {
                TosProbeOutcome::TosViolation { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "tos_violation".to_string();
                    acc.tos_reason = Some("Google 服务条款违规封禁 (TOS_VIOLATION)".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询可用模型失败 ({status} TOS_VIOLATION)"));
                }
                TosProbeOutcome::ValidationRequired { url } => {
                    acc.tos_checked_at = Some(now);
                    acc.tos_status = "validation_required".to_string();
                    acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                    if url.is_some() {
                        acc.appeal_url = url;
                    }
                    return Err(format!("查询可用模型失败 ({status} VALIDATION_REQUIRED)"));
                }
                _ => {}
            }
        }
    }

    Ok(match root_val {
        Some(ref root) => parse_model_coverage_from_root(root),
        None => ModelCoverageResult {
            model_count: 0,
            recommended_count: 0,
            model_families: Vec::new(),
            fallback_pools: Vec::new(),
            fallback_seven_day: None,
            fallback_claude: None,
        },
    })
}

pub(crate) fn parse_google_403_tos_info(body: &str) -> (bool, Option<String>, Option<String>) {
    let mut is_validation = body.contains("VALIDATION_REQUIRED");
    let mut extracted_url: Option<String> = None;
    let mut summary_msg = String::new();

    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let err_obj = val.get("error").unwrap_or(&val);
        if let Some(m) = err_obj.get("message").and_then(|v| v.as_str()) {
            summary_msg = m.trim().to_string();
        }
        if let Some(details) = err_obj.get("details").and_then(|v| v.as_array()) {
            for d in details {
                if let Some(reason) = d.get("reason").and_then(|v| v.as_str()) {
                    if reason.eq_ignore_ascii_case("VALIDATION_REQUIRED") {
                        is_validation = true;
                    }
                }
                if let Some(meta) = d.get("metadata") {
                    if is_validation {
                        if let Some(u) = meta
                            .get("validation_url")
                            .or_else(|| meta.get("appeal_url"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                        {
                            extracted_url = Some(u.to_string());
                        }
                    } else if let Some(u) = meta
                        .get("appeal_url")
                        .or_else(|| meta.get("validation_url"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        extracted_url = Some(u.to_string());
                    }
                }
            }
        }
    }

    if extracted_url.is_none() {
        extracted_url = crate::vault::extract_first_url(body, Some("https://forms.gle/"));
    }

    let summary_opt = if summary_msg.is_empty() {
        let truncated: String = body.chars().take(240).collect();
        if truncated.trim().is_empty() {
            None
        } else {
            Some(truncated)
        }
    } else {
        Some(summary_msg)
    };

    (is_validation, extracted_url, summary_opt)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TosProbeOutcome {
    Ok,
    TosViolation { url: Option<String> },
    ValidationRequired { url: Option<String> },
    RetryNextModel,
    Unresolved(u16),
}

pub(crate) fn classify_tos_probe_response(status_code: u16, body: &str) -> TosProbeOutcome {
    // 2xx / 429 (quota limited) / 503 (server capacity exhausted) all prove auth & account validation passed.
    if (200..300).contains(&status_code) || status_code == 429 || status_code == 503 {
        return TosProbeOutcome::Ok;
    }

    let upper = body.to_uppercase();
    if upper.contains("TOS_VIOLATION") || upper.contains("ACCOUNT_DISABLED") {
        let (_, url, _) = parse_google_403_tos_info(body);
        return TosProbeOutcome::TosViolation { url };
    }
    if upper.contains("VALIDATION_REQUIRED")
        || upper.contains("VERIFY_YOUR_ACCOUNT")
        || (status_code == 403 && upper.contains("VERIFY"))
    {
        let (_, url, _) = parse_google_403_tos_info(body);
        return TosProbeOutcome::ValidationRequired { url };
    }
    if status_code == 400 || status_code == 404 {
        return TosProbeOutcome::RetryNextModel;
    }
    TosProbeOutcome::Unresolved(status_code)
}

fn summarize_google_error_body(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let err_obj = val.get("error").unwrap_or(&val);
        let status = err_obj
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let reasons: Vec<&str> = err_obj
            .get("details")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| d.get("reason").and_then(|r| r.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let message = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut parts: Vec<String> = Vec::new();
        if let Some(st) = status {
            parts.push(st.to_string());
        }
        if !reasons.is_empty() {
            parts.push(format!("reasons=[{}]", reasons.join(", ")));
        }
        if let Some(msg) = message {
            let truncated: String = msg.chars().take(240).collect();
            parts.push(truncated);
        }
        if !parts.is_empty() {
            return parts.join(" | ");
        }
    }
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = flat.chars().take(240).collect();
    if truncated.is_empty() {
        "empty response".to_string()
    } else {
        truncated
    }
}

/// Read-only TOS / Validation status check using official Antigravity UA (zero `generateContent("ping")` requests).
pub async fn probe_account_tos(
    client: &Client,
    acc: &mut AccountRecord,
) -> Result<String, String> {
    let token = match ensure_access_token(client, acc).await {
        Ok(t) => t,
        Err(e) => {
            if e.contains("400")
                || e.contains("invalid_grant")
                || e.contains("invalid_client")
                || e.contains("unauthorized_client")
            {
                acc.tos_status = "auth_expired".to_string();
                acc.tos_reason = Some("登录凭证已过期，需重新授权登录".to_string());
                acc.appeal_url = None;
                acc.tos_checked_at = Some(Utc::now().timestamp());
                return Ok("auth_expired".to_string());
            }
            return Err(e);
        }
    };

    let now = Utc::now().timestamp();
    // Strictly read-only: query loadCodeAssist first (extracts project_id, tos/validation errors & links).
    let lca_resp = client
        .post(format!("{CLOUDCODE_BASE}/v1internal:loadCodeAssist"))
        .bearer_auth(&token)
        .header("User-Agent", get_cloudcode_user_agent())
        .json(&json!({
            "metadata": {
                "ideType": "ANTIGRAVITY"
            }
        }))
        .send()
        .await
        .map_err(|e| format!("只读状态核验网络失败: {e}"))?;

    let lca_status = lca_resp.status().as_u16();
    let lca_text = lca_resp.text().await.unwrap_or_default();

    match classify_tos_probe_response(lca_status, &lca_text) {
        TosProbeOutcome::TosViolation { url } => {
            acc.tos_checked_at = Some(now);
            acc.tos_status = "tos_violation".to_string();
            acc.tos_reason = Some("Google 服务条款违规封禁 (TOS_VIOLATION)".to_string());
            if url.is_some() {
                acc.appeal_url = url;
            }
            return Ok("tos_violation".to_string());
        }
        TosProbeOutcome::ValidationRequired { url } => {
            acc.tos_checked_at = Some(now);
            acc.tos_status = "validation_required".to_string();
            acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
            if url.is_some() {
                acc.appeal_url = url;
            }
            return Ok("validation_required".to_string());
        }
        TosProbeOutcome::Ok => {
            if let Ok(v) = serde_json::from_str::<Value>(&lca_text) {
                if let Some(pid) = v.get("cloudaicompanionProject").and_then(|x| x.as_str()) {
                    if !pid.trim().is_empty() {
                        acc.project_id = Some(pid.to_string());
                    }
                }
                if let Some(status) = apply_load_code_assist_eligibility(acc, &v, now) {
                    if matches!(
                        status,
                        "validation_required" | "unsupported_location" | "tos_violation"
                    ) {
                        return Ok(status.to_string());
                    }
                }
            }
        }
        _ => {
            if lca_text.contains("VALIDATION_REQUIRED") {
                acc.tos_checked_at = Some(now);
                acc.tos_status = "validation_required".to_string();
                acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                if let Some(url) = crate::vault::extract_first_url(&lca_text, None) {
                    acc.appeal_url = Some(url);
                }
                return Ok("validation_required".to_string());
            }
            let detail = summarize_google_error_body(&lca_text);
            return Err(format!("只读状态核验返回异常 (HTTP {lca_status}): {detail}"));
        }
    }

    // Secondary read-only check via retrieveUserQuotaSummary (no generative inference).
    let project = acc.project_id.clone().unwrap_or_default();
    let q_resp = client
        .post(format!("{CLOUDCODE_BASE}/v1internal:retrieveUserQuotaSummary"))
        .bearer_auth(&token)
        .header("User-Agent", get_cloudcode_user_agent())
        .json(&json!({ "project": project }))
        .send()
        .await;

    if let Ok(resp) = q_resp {
        let q_status = resp.status().as_u16();
        let q_text = resp.text().await.unwrap_or_default();
        match classify_tos_probe_response(q_status, &q_text) {
            TosProbeOutcome::TosViolation { url } => {
                acc.tos_checked_at = Some(now);
                acc.tos_status = "tos_violation".to_string();
                acc.tos_reason = Some("Google 服务条款违规封禁 (TOS_VIOLATION)".to_string());
                if url.is_some() {
                    acc.appeal_url = url;
                }
                return Ok("tos_violation".to_string());
            }
            TosProbeOutcome::ValidationRequired { url } => {
                acc.tos_checked_at = Some(now);
                acc.tos_status = "validation_required".to_string();
                acc.tos_reason = Some("需要完成 Google 账号身份验证".to_string());
                if url.is_some() {
                    acc.appeal_url = url;
                }
                return Ok("validation_required".to_string());
            }
            _ => {}
        }
    }

    acc.tos_checked_at = Some(now);
    if acc.has_aicode_scope == Some(false) {
        acc.tos_status = "scope_outdated".to_string();
        acc.tos_reason = Some(SCOPE_OUTDATED_REASON.to_string());
        acc.appeal_url = None;
        return Ok("scope_outdated".to_string());
    }
    acc.tos_status = "ok".to_string();
    acc.tos_reason = None;
    acc.appeal_url = None;
    Ok("ok".to_string())
}

/// Disabled for account safety: unofficial generative `generateContent` warmup requests are no longer sent.
pub async fn warmup_account_weekly_window(
    _client: &Client,
    _acc: &mut AccountRecord,
) -> Result<(String, QuotaSnapshot), String> {
    Err("为保障账号安全，已停用非官方周重置自动推理激活功能".to_string())
}


#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn test_classify_subscription_tier() {
        assert_eq!(classify_subscription_tier("g1-ultra-tier", "Google AI Ultra"), "ULTRA_20X");
        assert_eq!(classify_subscription_tier("g1-ultra-lite-tier", ""), "ULTRA_5X");
        assert_eq!(classify_subscription_tier("g1-pro-tier", "Google AI Pro"), "PRO");
        assert_eq!(classify_subscription_tier("free-tier", "Free"), "FREE");
        assert_eq!(classify_subscription_tier("legacy-tier", ""), "FREE");
    }

    #[test]
    fn test_is_subscription_required_403() {
        let free_403_body = r#"{
          "error": {
            "code": 403,
            "message": "You do not have a valid license of this product... (#3501)",
            "status": "PERMISSION_DENIED",
            "details": [{ "reason": "SUBSCRIPTION_REQUIRED" }]
          }
        }"#;
        assert!(is_subscription_required_403(403, free_403_body, "FREE"));
        assert!(is_subscription_required_403(403, free_403_body, "ULTRA_5X"));
        assert!(is_subscription_required_403(403, "{}", "FREE"));

        let tos_403_body = r#"{"error":{"details":[{"reason":"TOS_VIOLATION"}]}}"#;
        assert!(!is_subscription_required_403(403, tos_403_body, "FREE"));
        assert!(!is_subscription_required_403(401, free_403_body, "FREE"));
        assert!(!is_subscription_required_403(500, free_403_body, "FREE"));
    }

    #[test]
    fn test_parse_model_coverage_free_fallback_quotas() {
        let root = json!({
            "models": {
                "gemini-4-hydrogen-high": {
                    "displayName": "Gemini 4 Hydrogen (High)",
                    "recommended": true,
                    "quotaInfo": {
                        "remainingFraction": 0.92,
                        "resetTime": "2026-12-03T15:03:08Z"
                    }
                },
                "gemini-3-flash": {
                    "displayName": "Gemini 3 Flash",
                    "quotaInfo": {
                        "remainingFraction": 0.98,
                        "resetTime": "2026-12-03T15:03:08Z"
                    }
                },
                "claude-opus-4-6-thinking": {
                    "displayName": "Claude Opus 4.6 (Thinking)",
                    "quotaInfo": {
                        "remainingFraction": 1.0,
                        "resetTime": "2026-12-04T00:00:00Z"
                    }
                },
                "chat_internal": {
                    "displayName": "Hidden",
                    "quotaInfo": { "remainingFraction": 0.0 }
                }
            }
        });
        let res = parse_model_coverage_from_root(&root);
        assert_eq!(res.model_count, 3);
        assert_eq!(res.recommended_count, 1);
        assert_eq!(res.fallback_pools.len(), 2);

        let g7 = res.fallback_seven_day.expect("gemini 7d fallback");
        assert!((g7.remaining_pct - 92.0).abs() < 0.01);
        assert_eq!(g7.status, "ok");

        let c7 = res.fallback_claude.expect("claude 7d fallback");
        assert!((c7.remaining_pct - 100.0).abs() < 0.01);
        assert_eq!(c7.status, "ok");
    }

    #[test]
    fn test_tier_events_persistence_and_dedup() {
        let conn = Connection::open_in_memory().unwrap();
        crate::usage_tracker::init_usage_schema(&conn).unwrap();

        // 1. First observation records ULTRA_5X
        let inserted = crate::usage_tracker::record_tier_change_in_conn(
            &conn,
            "tier_user@example.com",
            None,
            "ULTRA_5X",
            Some("g1-ultra-lite-tier"),
            38,
            1000,
        )
        .unwrap();
        assert!(inserted);

        // 2. Duplicate same tier is deduplicated
        let dup = crate::usage_tracker::record_tier_change_in_conn(
            &conn,
            "tier_user@example.com",
            Some("ULTRA_5X"),
            "ULTRA_5X",
            Some("g1-ultra-lite-tier"),
            38,
            1300,
        )
        .unwrap();
        assert!(!dup);

        // 3. Downgrade to FREE is recorded with old_tier = ULTRA_5X
        let down = crate::usage_tracker::record_tier_change_in_conn(
            &conn,
            "tier_user@example.com",
            Some("ULTRA_5X"),
            "FREE",
            Some("free-tier"),
            20,
            2000,
        )
        .unwrap();
        assert!(down);

        // 4. Recovery back to ULTRA_5X is recorded with old_tier = FREE
        let up = crate::usage_tracker::record_tier_change_in_conn(
            &conn,
            "tier_user@example.com",
            Some("FREE"),
            "ULTRA_5X",
            Some("g1-ultra-lite-tier"),
            38,
            3000,
        )
        .unwrap();
        assert!(up);

        let mut stmt = conn
            .prepare("SELECT old_tier, new_tier, raw_tier, model_count, recorded_at FROM tier_events ORDER BY id ASC")
            .unwrap();
        let rows: Vec<(String, String, String, i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ("".to_string(), "ULTRA_5X".to_string(), "g1-ultra-lite-tier".to_string(), 38, 1000));
        assert_eq!(rows[1], ("ULTRA_5X".to_string(), "FREE".to_string(), "free-tier".to_string(), 20, 2000));
        assert_eq!(rows[2], ("FREE".to_string(), "ULTRA_5X".to_string(), "g1-ultra-lite-tier".to_string(), 38, 3000));
    }

    #[test]
    fn test_classify_tos_probe_response_outcomes() {
        assert_eq!(classify_tos_probe_response(200, "{}"), TosProbeOutcome::Ok);
        assert_eq!(classify_tos_probe_response(429, "rate limit"), TosProbeOutcome::Ok);
        assert_eq!(
            classify_tos_probe_response(503, "MODEL_CAPACITY_EXHAUSTED"),
            TosProbeOutcome::Ok
        );
        assert_eq!(
            classify_tos_probe_response(404, "model not found"),
            TosProbeOutcome::RetryNextModel
        );
        assert_eq!(
            classify_tos_probe_response(401, "unauthorized"),
            TosProbeOutcome::Unresolved(401)
        );

        let val_body = r#"{"error":{"code":403,"details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com/signin/continue?plt=xyz"}}],"message":"Verify your account"}}"#;
        assert_eq!(
            classify_tos_probe_response(403, val_body),
            TosProbeOutcome::ValidationRequired {
                url: Some("https://accounts.google.com/signin/continue?plt=xyz".to_string())
            }
        );

        let tos_body = r#"{"error":{"code":403,"details":[{"reason":"TOS_VIOLATION","metadata":{"appeal_url":"https://forms.gle/hGzM9MEUv2azZsrb9"}}],"message":"Disabled"}}"#;
        assert_eq!(
            classify_tos_probe_response(403, tos_body),
            TosProbeOutcome::TosViolation {
                url: Some("https://forms.gle/hGzM9MEUv2azZsrb9".to_string())
            }
        );
    }

    #[test]
    fn test_classify_subscription_tier_dynamic_future_proof() {
        assert_eq!(classify_subscription_tier("g1-ultra-tier", "Google AI Ultra"), "ULTRA_20X");
        assert_eq!(classify_subscription_tier("g1-ultra-lite-tier", "Ultra Lite"), "ULTRA_5X");
        assert_eq!(classify_subscription_tier("g1-ultra-50x-tier", "Ultra 50x"), "ULTRA_50X");
        assert_eq!(classify_subscription_tier("g1-pro-tier", "Google AI Pro"), "PRO");
        assert_eq!(classify_subscription_tier("team-tier", "Antigravity Team"), "TEAM");
        assert_eq!(classify_subscription_tier("enterprise", "Enterprise Plan"), "ENTERPRISE");
        assert_eq!(classify_subscription_tier("free-tier", "Free"), "FREE");
    }

    #[test]
    fn test_parse_google_403_tos_info_standalone() {
        let val_body = r#"{"error":{"code":403,"details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com/signin/continue?plt=abc"}}],"message":"Verify required"}}"#;
        let (is_val, url, msg) = parse_google_403_tos_info(val_body);
        assert!(is_val);
        assert_eq!(
            url.as_deref(),
            Some("https://accounts.google.com/signin/continue?plt=abc")
        );
        assert_eq!(msg.as_deref(), Some("Verify required"));

        let tos_body = r#"Account disabled, appeal at https://forms.gle/TestAppeal123"#;
        let (is_val2, url2, msg2) = parse_google_403_tos_info(tos_body);
        assert!(!is_val2);
        assert_eq!(url2.as_deref(), Some("https://forms.gle/TestAppeal123"));
        assert!(msg2.is_some());
    }

    #[test]
    fn test_extract_oauth_pair_from_bytes_synthetic_and_preferred() {
        let sec_prefix = "GOCSPX";
        let id_a = "111111111111-aaaaaaaaaaaaaaaaaaaaaaaaaaaa0000.apps.googleusercontent.com";
        let sec_a = format!("{sec_prefix}-TestSecretAlpha0000000000000");
        let id_b = "222222222222-bbbbbbbbbbbbbbbbbbbbbbbbbbbb1111.apps.googleusercontent.com";
        let sec_b = format!("{sec_prefix}-TestSecretBravo1111111111111");

        let blob = format!(
            "noise... clientA={id_a}&secretA={sec_a} ...padding... clientB={id_b}&secretB={sec_b} ..."
        );
        let pair = extract_oauth_pair_from_bytes(blob.as_bytes(), Some(id_b)).unwrap();
        assert_eq!(pair.0, id_b);
        assert_eq!(pair.1, sec_b);
    }

    #[test]
    fn test_extract_oauth_pair_trims_go_rdata_adjacent_ascii() {
        // Go .rdata string pool packs constants without NUL terminators (e.g. secret immediately followed by "cloudcode-pa.")
        let sec_prefix = "GOCSPX";
        let id = "1071000000000-syntheticclientid000000000000000.apps.googleusercontent.com";
        let exact_sec = format!("{sec_prefix}-AbCdEfGhIjKlMnOpQrStUvWxYz01");
        assert_eq!(exact_sec.len(), 35);
        let packed_rdata = format!("oesn't divide it{id}go package net: {exact_sec}cloudcode-pa.googleapis.com");
        let pair = extract_oauth_pair_from_bytes(packed_rdata.as_bytes(), None).unwrap();
        assert_eq!(pair.0, id);
        assert_eq!(pair.1, exact_sec);
        assert_eq!(pair.1.len(), 35);
    }

    #[test]
    fn test_extract_oauth_pair_pe64_xref_pairing() {
        // Build minimal synthetic PE64 with .text (offset 0x200, VA 0x1000) and .rdata (offset 0x400, VA 0x2000)
        // Cross-order strings in .rdata: sec0 belongs to id1, sec1 belongs to id0.
        let mut buf = vec![0u8; 0x800];
        buf[0..2].copy_from_slice(b"MZ");
        let pe_off = 0x80usize;
        buf[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        buf[pe_off + 4..pe_off + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
        buf[pe_off + 6..pe_off + 8].copy_from_slice(&2u16.to_le_bytes()); // 2 sections
        let opt_size = 240u16;
        buf[pe_off + 20..pe_off + 22].copy_from_slice(&opt_size.to_le_bytes());
        let opt_off = pe_off + 24;
        buf[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        let image_base = 0x1_4000_0000u64;
        buf[opt_off + 24..opt_off + 32].copy_from_slice(&image_base.to_le_bytes());

        let sec_tbl = opt_off + opt_size as usize;
        // Section 0: .text
        buf[sec_tbl..sec_tbl + 5].copy_from_slice(b".text");
        buf[sec_tbl + 12..sec_tbl + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[sec_tbl + 16..sec_tbl + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sec_tbl + 20..sec_tbl + 24].copy_from_slice(&0x200u32.to_le_bytes());
        // Section 1: .rdata
        let s1 = sec_tbl + 40;
        buf[s1..s1 + 6].copy_from_slice(b".rdata");
        buf[s1 + 12..s1 + 16].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[s1 + 16..s1 + 20].copy_from_slice(&0x400u32.to_le_bytes());
        buf[s1 + 20..s1 + 24].copy_from_slice(&0x400u32.to_le_bytes());

        let sec_prefix = "GOCSPX";
        let sec0_s = format!("{sec_prefix}-WrongOrderFirst0000000000000");
        let sec1_s = format!("{sec_prefix}-RightMatchSecond111111111111");
        let sec0 = sec0_s.as_bytes();
        let sec1 = sec1_s.as_bytes();
        let id0 = b"888888888888-firstclientid0000000000000000.apps.googleusercontent.com";
        let id1 = b"999999999999-secondclientid111111111111111.apps.googleusercontent.com";

        let rdata_off = 0x400usize;
        let off_sec0 = rdata_off;
        let off_sec1 = off_sec0 + sec0.len() + 4;
        let off_id0 = off_sec1 + sec1.len() + 4;
        let off_id1 = off_id0 + id0.len() + 4;
        buf[off_sec0..off_sec0 + sec0.len()].copy_from_slice(sec0);
        buf[off_sec1..off_sec1 + sec1.len()].copy_from_slice(sec1);
        buf[off_id0..off_id0 + id0.len()].copy_from_slice(id0);
        buf[off_id1..off_id1 + id1.len()].copy_from_slice(id1);

        let va_of = |foff: usize| -> u64 { image_base + 0x2000 + (foff - rdata_off) as u64 };
        // Emit two adjacent LEA instructions in .text pairing id1 with sec0
        let text_off = 0x200usize;
        let emit_lea = |b: &mut [u8], pos: usize, target_va: u64| {
            let instr_va = image_base + 0x1000 + (pos - text_off) as u64;
            let disp = (target_va as i64 - (instr_va + 7) as i64) as i32;
            b[pos] = 0x48;
            b[pos + 1] = 0x8D;
            b[pos + 2] = 0x05;
            b[pos + 3..pos + 7].copy_from_slice(&disp.to_le_bytes());
        };
        emit_lea(&mut buf, text_off, va_of(off_id1));
        emit_lea(&mut buf, text_off + 18, va_of(off_sec0));

        let id1_str = std::str::from_utf8(id1).unwrap();
        let sec0_str = std::str::from_utf8(sec0).unwrap();
        let pair = extract_oauth_pair_from_bytes(&buf, Some(id1_str)).unwrap();
        assert_eq!(pair.0, id1_str);
        assert_eq!(pair.1, sec0_str);
    }

    #[test]
    #[ignore = "Requires locally installed official Antigravity client"]
    fn test_local_antigravity_oauth_scan_smoke() {
        // Test the raw binary scanner directly (not short-circuited by config.json)
        let (id, sec) = scan_antigravity_oauth_credentials(None)
            .expect("should scan local Antigravity language_server binary");
        let id_prefix: String = id.chars().take(16).collect();
        let sec_prefix: String = sec.chars().take(10).collect();
        println!(
            "local_oauth_scan ok: id_prefix={id_prefix}... (len={}), sec_prefix={sec_prefix}... (len={})",
            id.len(),
            sec.len()
        );
        assert!(id.ends_with(".apps.googleusercontent.com"));
        assert!(sec.starts_with(&format!("{}{}", std::hint::black_box("GOCSPX"), "-")));
        assert_eq!(sec.len(), 35, "GOCSPX secret must be exactly 35 bytes without trailing rdata");
    }

    #[test]
    fn test_token_refresh_lead_secs_bounds_and_dispersion() {
        let mut leads = std::collections::HashSet::new();
        for email in [
            "alpha@example.com",
            "beta@example.com",
            "gamma@example.com",
            "delta@example.com",
            "epsilon@example.com",
        ] {
            let lead = compute_token_refresh_lead_secs(email);
            assert!(
                (180..=1080).contains(&lead),
                "lead {lead} out of [180, 1080] for {email}"
            );
            leads.insert(lead);
        }
        assert!(
            leads.len() >= 2,
            "multiple accounts should stagger refresh leads instead of firing at one fixed second"
        );
    }

    #[tokio::test]
    async fn test_ensure_access_token_reuses_without_id_token() {
        let future_exp = (Utc::now() + Duration::seconds(2400))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let mut acc = AccountRecord {
            email: "no-id@example.com".to_string(),
            label: None,
            refresh_token: "1//invalid-should-not-be-called".to_string(),
            access_token: Some("ya29.cached-token-ok".to_string()),
            id_token: None,
            expiry: Some(future_exp),
            has_aicode_scope: Some(true),
            project_id: None,
            source: "test".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        let client = Client::new();
        let tok = ensure_access_token(&client, &mut acc)
            .await
            .expect("should reuse valid cached access_token even without id_token");
        assert_eq!(tok, "ya29.cached-token-ok");
    }

    #[test]
    fn test_normalize_proxy_url_validation() {
        assert_eq!(normalize_proxy_url(None).unwrap(), None);
        assert_eq!(normalize_proxy_url(Some("   ")).unwrap(), None);
        assert_eq!(
            normalize_proxy_url(Some(" DIRECT ")).unwrap(),
            Some("direct".to_string())
        );
        assert_eq!(
            normalize_proxy_url(Some("http://127.0.0.1:7890")).unwrap(),
            Some("http://127.0.0.1:7890".to_string())
        );
        assert_eq!(
            normalize_proxy_url(Some("socks5h://u:p@127.0.0.1:1080")).unwrap(),
            Some("socks5h://u:p@127.0.0.1:1080".to_string())
        );
        assert!(normalize_proxy_url(Some("ftp://127.0.0.1:21")).is_err());
        assert!(normalize_proxy_url(Some("http://127.0.0.1")).is_err());
        assert!(normalize_proxy_url(Some("not-a-proxy-url")).is_err());
    }

    #[tokio::test]
    async fn test_account_proxy_routing_isolation_and_fail_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn spawn_mock_http_server(tag: &'static str) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_c = hits.clone();
            tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    let h = hits_c.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = sock.read(&mut buf).await;
                        h.fetch_add(1, Ordering::SeqCst);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            tag.len(),
                            tag
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    });
                }
            });
            (addr, hits)
        }

        // Start Proxy A, Proxy B, and a direct target listener
        let (proxy_a_addr, hits_a) = spawn_mock_http_server("proxy-a").await;
        let (proxy_b_addr, hits_b) = spawn_mock_http_server("proxy-b").await;
        let (direct_addr, hits_direct) = spawn_mock_http_server("direct-ok").await;

        // Allocate a closed port for dead-proxy Fail-Closed verification
        let dead_addr = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };

        // 1. Account A uses Proxy A; Account B uses Proxy B -> traffic strictly isolated
        let client_a = build_http_client_for_proxy(Some(&format!("http://{proxy_a_addr}"))).unwrap();
        let client_b = build_http_client_for_proxy(Some(&format!("http://{proxy_b_addr}"))).unwrap();

        let body_a = client_a
            .get("http://isolated.example.invalid/ping")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body_a, "proxy-a");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(Ordering::SeqCst), 0);

        let body_b = client_b
            .get("http://isolated.example.invalid/ping")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body_b, "proxy-b");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(Ordering::SeqCst), 1);

        // 2. Account C configured with unreachable proxy -> Fail-Closed (error, zero leak to direct target)
        let client_c = build_http_client_for_proxy(Some(&format!("http://{dead_addr}"))).unwrap();
        let res_c = client_c
            .get(format!("http://{direct_addr}/should-not-leak"))
            .send()
            .await;
        assert!(res_c.is_err(), "broken proxy must fail closed without falling back");
        assert_eq!(hits_direct.load(Ordering::SeqCst), 0);

        // 3. Account D with empty/None proxy builds system-default client cleanly
        assert!(build_http_client_for_proxy(None).is_ok());
        assert!(build_http_client_for_proxy(Some("")).is_ok());

        // 4. Account E with "direct" connects directly via .no_proxy() cleanly
        let client_e = build_http_client_for_proxy(Some("direct")).unwrap();
        let body_e = client_e
            .get(format!("http://{direct_addr}/direct-check"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body_e, "direct-ok");
        assert_eq!(hits_direct.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_aicode_scope_parsing_and_status_transitions() {
        assert!(scope_contains_aicode(
            "openid email https://www.googleapis.com/auth/aicode https://www.googleapis.com/auth/cloud-platform"
        ));
        assert!(!scope_contains_aicode(
            "openid email https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/aicode_other"
        ));
        assert_eq!(
            parse_aicode_scope_from_token_json(&json!({ "scope": "openid email" })),
            Some(false)
        );
        assert_eq!(
            parse_aicode_scope_from_token_json(&json!({
                "scope": "openid https://www.googleapis.com/auth/aicode"
            })),
            Some(true)
        );
        assert_eq!(parse_aicode_scope_from_token_json(&json!({})), None);

        let mut acc = AccountRecord {
            email: "legacy@example.com".to_string(),
            refresh_token: "1//rt".to_string(),
            access_token: None,
            id_token: None,
            expiry: None,
            has_aicode_scope: None,
            project_id: None,
            label: None,
            source: "paste".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        };
        apply_aicode_scope_status(&mut acc, Some(false));
        assert_eq!(acc.has_aicode_scope, Some(false));
        assert_eq!(acc.tos_status, "scope_outdated");
        assert!(acc.is_restricted_tos());
        assert!(!acc.is_schedulable());

        // Re-auth with full scope revives account
        apply_aicode_scope_status(&mut acc, Some(true));
        assert_eq!(acc.has_aicode_scope, Some(true));
        assert_eq!(acc.tos_status, "ok");
        assert!(acc.tos_reason.is_none());
        assert!(acc.is_schedulable());

        // Missing scope must NOT overwrite tos_violation / validation_required / auth_expired
        for preserved in ["tos_violation", "validation_required", "auth_expired"] {
            acc.tos_status = preserved.to_string();
            acc.has_aicode_scope = None;
            apply_aicode_scope_status(&mut acc, Some(false));
            assert_eq!(acc.tos_status, preserved);
            assert_eq!(acc.has_aicode_scope, Some(false));
        }

        // None scope must not alter existing state
        acc.tos_status = "ok".to_string();
        acc.has_aicode_scope = Some(true);
        apply_aicode_scope_status(&mut acc, None);
        assert_eq!(acc.tos_status, "ok");
        assert_eq!(acc.has_aicode_scope, Some(true));
    }

    #[test]
    fn test_cloudcode_user_agent_matches_official_hub_format() {
        let ua = get_cloudcode_user_agent();
        assert!(ua.starts_with("antigravity/hub/"), "unexpected UA: {ua}");
        assert!(ua.contains("aidev_client; os_type="), "unexpected UA: {ua}");
    }

    #[test]
    fn test_compact_group_display_name_and_gemini_first_sorting() {
        assert_eq!(
            compact_group_display_name(
                "Claude and GPT models",
                "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5"
            ),
            "Claude"
        );
        assert_eq!(
            compact_group_display_name(
                "Claude and GPT models",
                "Models within this group: Claude Opus 5.5, GPT-5"
            ),
            "Claude/GPT"
        );
        assert_eq!(compact_group_display_name("Gemini Models", ""), "Gemini");

        let mut pools = vec![
            NamedQuotaPool {
                name: "Claude".to_string(),
                bucket_id: "3p-weekly".to_string(),
                window_label: "7d".to_string(),
                remaining_pct: 96.0,
                reset_time: None,
                status: "ok".to_string(),
            },
            NamedQuotaPool {
                name: "Claude".to_string(),
                bucket_id: "3p-5h".to_string(),
                window_label: "5h".to_string(),
                remaining_pct: 93.0,
                reset_time: None,
                status: "ok".to_string(),
            },
            NamedQuotaPool {
                name: "Gemini".to_string(),
                bucket_id: "gemini-weekly".to_string(),
                window_label: "7d".to_string(),
                remaining_pct: 75.0,
                reset_time: None,
                status: "ok".to_string(),
            },
            NamedQuotaPool {
                name: "Gemini".to_string(),
                bucket_id: "gemini-5h".to_string(),
                window_label: "5h".to_string(),
                remaining_pct: 100.0,
                reset_time: None,
                status: "ok".to_string(),
            },
        ];
        sort_quota_pools(&mut pools);
        let keys: Vec<String> = pools
            .iter()
            .map(|p| format!("{} {}", p.name, p.window_label))
            .collect();
        assert_eq!(keys, vec!["Gemini 5h", "Gemini 7d", "Claude 5h", "Claude 7d"]);
    }

    #[tokio::test]
    async fn test_fetch_account_quota_serial_single_call_and_early_abort() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(AtomicUsize::new(0)); // 0 = ok summary, 1 = tos_violation on loadCodeAssist
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls_srv = calls.clone();
        let mode_srv = mode.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let calls_s = calls_srv.clone();
                let mode_s = mode_srv.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("").to_string();
                    calls_s.lock().unwrap().push(path.clone());

                    let (status, body) = if mode_s.load(Ordering::Relaxed) == 1
                        && path.contains("loadCodeAssist")
                    {
                        (
                            "403 Forbidden",
                            r#"{"error":{"code":403,"message":"TOS_VIOLATION","details":[{"reason":"TOS_VIOLATION","metadata":{"appeal_url":"https://forms.gle/test"}}]}}"#,
                        )
                    } else if mode_s.load(Ordering::Relaxed) == 2
                        && path.contains("loadCodeAssist")
                    {
                        ("429 Too Many Requests", r#"{"error":{"code":429,"message":"RATE_LIMITED"}}"#)
                    } else if path.contains("retrieveUserQuotaSummary") {
                        (
                            "200 OK",
                            r#"{"groups":[{"displayName":"Gemini","buckets":[{"bucketId":"gemini-5h","window":"5h","remainingFraction":0.8,"resetTime":"2026-12-22T00:00:00Z"}]}]}"#,
                        )
                    } else {
                        ("200 OK", r#"{"cloudaicompanionProject":"proj-1","paidTier":{"id":"pro"}}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = Client::builder().no_proxy().build().unwrap();
        let now = Utc::now().timestamp();
        let mut acc = AccountRecord {
            email: "cached@example.com".to_string(),
            refresh_token: "1//dummy".to_string(),
            access_token: Some("ya29.fresh".to_string()),
            id_token: None,
            expiry: Some(
                (Utc::now() + Duration::seconds(3600))
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string(),
            ),
            has_aicode_scope: Some(true),
            project_id: Some("proj-1".to_string()),
            label: None,
            source: "test".to_string(),
            disabled: false,
            tos_status: "ok".to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: Some(now),
            quota: Some(QuotaSnapshot {
                plan_tier: "PRO".to_string(),
                model_count: 5,
                recommended_count: 3,
                model_families: vec!["Gemini 4 Neon".to_string()],
                updated_at: now - 60,
                ..Default::default()
            }),
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: now - 1000,
        };

        // Pre-seed real metadata fetch timestamps so steady-state test expects 1 POST only.
        mark_metadata_fetched("cached@example.com", Some(now - 60), Some(now - 60));

        let base = format!("http://{addr}");
        let snap = fetch_account_quota_from_base(&client, &mut acc, &base, false)
            .await
            .unwrap();
        assert_eq!(snap.model_count, 5);
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["/v1internal:retrieveUserQuotaSummary".to_string()],
            "steady-state refresh must issue only 1 POST"
        );

        // Forced full metadata check hitting TOS_VIOLATION on loadCodeAssist must abort immediately (1 POST only)
        calls.lock().unwrap().clear();
        mode.store(1, Ordering::Relaxed);
        let err = fetch_account_quota_from_base(&client, &mut acc, &base, true)
            .await
            .unwrap_err();
        assert!(err.contains("TOS_VIOLATION"));
        assert_eq!(acc.tos_status, "tos_violation");
        assert_eq!(acc.appeal_url.as_deref(), Some("https://forms.gle/test"));
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["/v1internal:loadCodeAssist".to_string()],
            "TOS_VIOLATION on loadCodeAssist must abort without sending subsequent calls"
        );

        // HTTP 429 on loadCodeAssist must abort immediately (1 POST only)
        calls.lock().unwrap().clear();
        mode.store(2, Ordering::Relaxed);
        let err429 = fetch_account_quota_from_base(&client, &mut acc, &base, true)
            .await
            .unwrap_err();
        assert!(err429.contains("429"));
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["/v1internal:loadCodeAssist".to_string()],
            "HTTP 429 on loadCodeAssist must abort without sending subsequent calls"
        );

        server.abort();
    }

    fn make_test_account(status: &str) -> AccountRecord {
        AccountRecord {
            email: "elig@example.com".to_string(),
            refresh_token: "1//dummy".to_string(),
            access_token: Some("ya29.fresh".to_string()),
            id_token: None,
            expiry: Some(
                (Utc::now() + Duration::seconds(3600))
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string(),
            ),
            has_aicode_scope: Some(true),
            project_id: None,
            label: None,
            source: "test".to_string(),
            disabled: false,
            tos_status: status.to_string(),
            tos_reason: None,
            appeal_url: None,
            tos_checked_at: None,
            quota: None,
            totp_secret: None,
            backup_codes: None,
            proxy_url: None,
            added_at: 0,
        }
    }

    #[test]
    fn test_load_code_assist_ineligible_validation_required() {
        let mut acc = make_test_account("ok");
        let body = json!({
            "cloudaicompanionProject": "proj-val",
            "ineligibleTiers": [{
                "reasonCode": "VALIDATION_REQUIRED",
                "reasonMessage": "Please verify your account to continue.",
                "validationUrl": "https://accounts.google.com/signin/continue?plt=test123",
                "tierId": "free-tier"
            }]
        });
        let res = apply_load_code_assist_eligibility(&mut acc, &body, 1_765_500_000);
        assert_eq!(res, Some("validation_required"));
        assert_eq!(acc.tos_status, "validation_required");
        assert_eq!(
            acc.tos_reason.as_deref(),
            Some("Please verify your account to continue.")
        );
        assert_eq!(
            acc.appeal_url.as_deref(),
            Some("https://accounts.google.com/signin/continue?plt=test123")
        );
        assert_eq!(acc.tos_checked_at, Some(1_765_500_000));
    }

    #[test]
    fn test_load_code_assist_ineligible_unsupported_location_even_with_paid_tier() {
        let mut acc = make_test_account("unknown");
        let body = json!({
            "cloudaicompanionProject": "proj-pro",
            "currentTier": { "id": "standard-tier", "name": "Standard" },
            "paidTier": { "id": "g1-pro-tier", "name": "Google AI Pro" },
            "ineligibleTiers": [{
                "reasonCode": "UNSUPPORTED_LOCATION",
                "reasonMessage": "Your current account is not eligible for Antigravity, because it is not currently available in your location.",
                "tierId": "free-tier"
            }]
        });
        let res = apply_load_code_assist_eligibility(&mut acc, &body, 1_765_500_123);
        assert_eq!(res, Some("unsupported_location"));
        assert_eq!(acc.tos_status, "unsupported_location");
        assert!(acc
            .tos_reason
            .as_deref()
            .unwrap_or("")
            .contains("UNSUPPORTED_LOCATION"));
        assert_eq!(
            acc.appeal_url.as_deref(),
            Some(COUNTRY_ASSOCIATION_FORM_URL)
        );
        assert_eq!(acc.tos_checked_at, Some(1_765_500_123));
    }

    #[test]
    fn test_load_code_assist_clears_stale_ineligible_when_empty() {
        for stale in ["unknown", "validation_required", "unsupported_location"] {
            let mut acc = make_test_account(stale);
            acc.tos_reason = Some("stale reason".to_string());
            acc.appeal_url = Some(COUNTRY_ASSOCIATION_FORM_URL.to_string());
            let body = json!({
                "cloudaicompanionProject": "proj-ok",
                "paidTier": { "id": "g1-pro-tier" },
                "ineligibleTiers": []
            });
            let res = apply_load_code_assist_eligibility(&mut acc, &body, 1_765_500_456);
            assert_eq!(res, Some("ok"));
            assert_eq!(acc.tos_status, "ok");
            assert!(acc.tos_reason.is_none());
            assert!(acc.appeal_url.is_none());
            assert_eq!(acc.tos_checked_at, Some(1_765_500_456));
        }

        // Absent ineligibleTiers with scope_outdated must NOT overwrite scope_outdated
        let mut outdated = make_test_account("unsupported_location");
        outdated.has_aicode_scope = Some(false);
        let body = json!({ "cloudaicompanionProject": "proj-scope" });
        let res = apply_load_code_assist_eligibility(&mut outdated, &body, 1_765_500_789);
        assert_eq!(res, None);
        assert_eq!(outdated.tos_status, "unsupported_location");
    }

    #[tokio::test]
    async fn test_fetch_account_quota_preserves_http_200_ineligible_tiers_without_err() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("");
                    let body = if path.contains("loadCodeAssist") {
                        r#"{"cloudaicompanionProject":"proj-geo","currentTier":{"id":"standard-tier"},"paidTier":{"id":"g1-pro-tier"},"ineligibleTiers":[{"reasonCode":"UNSUPPORTED_LOCATION","reasonMessage":"Not available in your location.","tierId":"free-tier"}]}"#
                    } else if path.contains("retrieveUserQuotaSummary") {
                        r#"{"groups":[{"displayName":"Gemini","buckets":[{"bucketId":"gemini-5h","window":"5h","remainingFraction":1.0,"resetTime":"2026-12-31T00:00:00Z"}]}]}"#
                    } else {
                        r#"{"models":{}}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = Client::builder().no_proxy().build().unwrap();
        let mut acc = make_test_account("unknown");
        acc.email = "geo@example.com".to_string();
        let base = format!("http://{addr}");
        let snap = fetch_account_quota_from_base(&client, &mut acc, &base, true)
            .await
            .expect("HTTP 200 ineligibleTiers must not return Err");
        assert_eq!(snap.plan_tier, "PRO");
        assert_eq!(acc.tos_status, "unsupported_location");
        assert_eq!(
            acc.appeal_url.as_deref(),
            Some(COUNTRY_ASSOCIATION_FORM_URL)
        );
        assert!(acc.tos_checked_at.is_some());

        server.abort();
    }
}
