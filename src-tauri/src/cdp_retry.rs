use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const CDP_HTTP_TIMEOUT_SECS: u64 = 3;
const CDP_EVAL_TIMEOUT_SECS: u64 = 5;
const RETRY_WINDOW_SECS: i64 = 300;

static NEXT_CDP_MSG_ID: AtomicU64 = AtomicU64::new(1);

/// 单个窗口（slot）的重试频率限制器，默认按 5 分钟滑动窗口限制最大重试次数。
#[derive(Debug, Default, Clone)]
pub struct RetryRateLimiter {
    records: HashMap<String, Vec<i64>>,
}

impl RetryRateLimiter {
    pub fn new() -> Self {
        Self {
            records: HashMap::new(),
        }
    }

    /// 检查指定窗口在最近 5 分钟内是否还可以触发自动重试。
    pub fn can_retry(&mut self, slot_id: &str, max_per_5m: u32) -> bool {
        if max_per_5m == 0 {
            return false;
        }
        let now = Utc::now().timestamp();
        let entry = self.records.entry(slot_id.to_string()).or_default();
        entry.retain(|&ts| now - ts < RETRY_WINDOW_SECS);
        entry.len() < max_per_5m as usize
    }

    /// 记录一次重试触发时间，并清理过期的历史记录。
    pub fn record_retry(&mut self, slot_id: &str) {
        let now = Utc::now().timestamp();
        let entry = self.records.entry(slot_id.to_string()).or_default();
        entry.retain(|&ts| now - ts < RETRY_WINDOW_SECS);
        entry.push(now);
    }
}

/// 请求本机 CDP `/json/list`，定位可调试的 page 目标 WebSocket 地址。
/// 优先选择 title 包含 `Antigravity` 的 page，若无则回退到首个可用 page。
async fn discover_cdp_page_ws_url(cdp_port: u16) -> Result<String, String> {
    if cdp_port == 0 {
        return Err("无效的 CDP 端口号 (0)".to_string());
    }

    let client = Client::builder()
        .timeout(Duration::from_secs(CDP_HTTP_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("初始化 CDP HTTP 客户端失败: {e}"))?;

    let list_url = format!("http://127.0.0.1:{cdp_port}/json/list");
    let resp = client
        .get(&list_url)
        .send()
        .await
        .map_err(|e| format!("连接 CDP 端口 {cdp_port} 失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "获取 CDP 页面列表失败，状态码: {}",
            resp.status().as_u16()
        ));
    }

    let targets: Vec<Value> = resp
        .json()
        .await
        .map_err(|e| format!("解析 CDP 页面列表 JSON 失败: {e}"))?;

    let mut local_app_ws: Option<String> = None;
    let mut fallback_ws: Option<String> = None;

    for target in &targets {
        let target_type = target.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if target_type != "page" {
            continue;
        }
        let Some(ws_url) = target
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };

        let url = target.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let title = target.get("title").and_then(|v| v.as_str()).unwrap_or("");
        // 忽略启动闪屏 data:text/html 页面
        if url.starts_with("data:") {
            continue;
        }
        let is_local_hub = url.starts_with("https://127.0.0.1:") || url.starts_with("http://127.0.0.1:");
        if title.to_lowercase().contains("antigravity") && is_local_hub {
            return Ok(ws_url.to_string());
        }
        if title.to_lowercase().contains("antigravity") && local_app_ws.is_none() {
            local_app_ws = Some(ws_url.to_string());
        } else if is_local_hub && local_app_ws.is_none() {
            local_app_ws = Some(ws_url.to_string());
        }
        if fallback_ws.is_none() {
            fallback_ws = Some(ws_url.to_string());
        }
    }

    local_app_ws
        .or(fallback_ws)
        .ok_or_else(|| format!("CDP 端口 {cdp_port} 未找到可用的 page 调试目标"))
}

/// 连接指定 CDP WebSocket 并执行 `Runtime.evaluate`（开启 `returnByValue: true`），超时 5 秒。
pub async fn eval_js(ws_url: &str, expression: &str) -> Result<Value, String> {
    let eval_future = async {
        let (mut ws_stream, _) = connect_async(ws_url)
            .await
            .map_err(|e| format!("连接 CDP WebSocket 失败: {e}"))?;

        let msg_id = NEXT_CDP_MSG_ID.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "id": msg_id,
            "method": "Runtime.evaluate",
            "params": {
                "expression": expression,
                "returnByValue": true
            }
        });

        ws_stream
            .send(Message::Text(payload.to_string()))
            .await
            .map_err(|e| format!("发送 CDP Evaluate 指令失败: {e}"))?;

        while let Some(incoming) = ws_stream.next().await {
            let msg = incoming.map_err(|e| format!("读取 CDP WebSocket 响应失败: {e}"))?;
            match msg {
                Message::Text(text) => {
                    let parsed: Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    if parsed.get("id").and_then(|v| v.as_u64()) != Some(msg_id) {
                        continue;
                    }

                    if let Some(err) = parsed.get("error") {
                        let err_msg = err
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("未知 CDP 错误");
                        return Err(format!("CDP 执行返回错误: {err_msg}"));
                    }

                    if let Some(exc) = parsed.pointer("/result/exceptionDetails") {
                        let exc_text = exc
                            .pointer("/exception/description")
                            .or_else(|| exc.get("text"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("脚本执行异常");
                        return Err(format!("页面脚本执行异常: {exc_text}"));
                    }

                    let value = parsed
                        .pointer("/result/result/value")
                        .cloned()
                        .unwrap_or(Value::Null);
                    return Ok(value);
                }
                Message::Close(_) => {
                    return Err("CDP WebSocket 连接在返回结果前已关闭".to_string());
                }
                _ => continue,
            }
        }

        Err("CDP WebSocket 流意外结束，未收到执行响应".to_string())
    };

    tokio::time::timeout(Duration::from_secs(CDP_EVAL_TIMEOUT_SECS), eval_future)
        .await
        .map_err(|_| format!("执行 CDP 脚本超时（超过 {CDP_EVAL_TIMEOUT_SECS} 秒）"))?
}

const JS_CHECK_QUOTA_EXHAUSTED_AND_RETRY: &str = r#"(() => {
    const isVisible = (el) => {
        if (!el || !el.isConnected) return false;
        const style = window.getComputedStyle(el);
        if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') {
            return false;
        }
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (el.disabled === true || el.getAttribute('aria-disabled') === 'true') return false;
        return true;
    };

    const getBtnLabel = (el) => {
        return (el.innerText || el.textContent || el.getAttribute('aria-label') || el.getAttribute('title') || '')
            .replace(/\s+/g, ' ')
            .trim();
    };

    const isRetryButton = (el) => {
        if (!isVisible(el)) return false;
        const txt = getBtnLabel(el);
        return /^(retry|重试|try again|再试一次)$/i.test(txt);
    };

    // 严禁扫描整页 document.body（防止正常聊到 429/配额 时误触），
    // 仅检查紧邻 Retry 按钮的紧凑报错容器自身文本（最多向上 6 层且总字符 <= 1200）
    const quotaPattern = /(resource[\s_-]*exhausted|quota[\s_-]*exceeded|rate[\s_-]*limit|too many requests|you have reached your.*limit|model quota|配额已用尽|配额耗尽|额度已用尽|额度耗尽|超出配额|请求过于频繁|\b429\b)/i;

    const findScopedQuotaErrorButton = () => {
        const candidates = Array.from(document.querySelectorAll('button, [role="button"], a.monaco-button, .monaco-button'))
            .filter(isRetryButton);
        const matched = [];
        for (const btn of candidates) {
            let cur = btn.parentElement;
            let hit = false;
            for (let depth = 0; depth < 6 && cur && cur !== document.body; depth++) {
                const txt = (cur.innerText || cur.textContent || '').replace(/\s+/g, ' ').trim();
                if (txt.length > 1200) break;
                if (txt.length >= 10 && quotaPattern.test(txt)) {
                    hit = true;
                    break;
                }
                cur = cur.parentElement;
            }
            if (hit) matched.push(btn);
        }
        return matched.length > 0 ? matched[matched.length - 1] : null;
    };

    return Boolean(findScopedQuotaErrorButton());
})()"#;

const JS_CLICK_NATIVE_RETRY: &str = r#"(() => {
    const isVisible = (el) => {
        if (!el || !el.isConnected) return false;
        const style = window.getComputedStyle(el);
        if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') {
            return false;
        }
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        if (el.disabled === true || el.getAttribute('aria-disabled') === 'true') return false;
        return true;
    };

    const getBtnLabel = (el) => {
        return (el.innerText || el.textContent || el.getAttribute('aria-label') || el.getAttribute('title') || '')
            .replace(/\s+/g, ' ')
            .trim();
    };

    const isRetryButton = (el) => {
        if (!isVisible(el)) return false;
        const txt = getBtnLabel(el);
        return /^(retry|重试|try again|再试一次)$/i.test(txt);
    };

    const quotaPattern = /(resource[\s_-]*exhausted|quota[\s_-]*exceeded|rate[\s_-]*limit|too many requests|you have reached your.*limit|model quota|配额已用尽|配额耗尽|额度已用尽|额度耗尽|超出配额|请求过于频繁|\b429\b)/i;

    const candidates = Array.from(document.querySelectorAll('button, [role="button"], a.monaco-button, .monaco-button'))
        .filter(isRetryButton);
    const matched = [];
    for (const btn of candidates) {
        let cur = btn.parentElement;
        let hit = false;
        for (let depth = 0; depth < 6 && cur && cur !== document.body; depth++) {
            const txt = (cur.innerText || cur.textContent || '').replace(/\s+/g, ' ').trim();
            if (txt.length > 1200) break;
            if (txt.length >= 10 && quotaPattern.test(txt)) {
                hit = true;
                break;
            }
            cur = cur.parentElement;
        }
        if (hit) matched.push(btn);
    }

    if (matched.length === 0) return false;
    const target = matched[matched.length - 1];
    target.click();
    return true;
})()"#;

/// 检测页面 DOM 中是否出现配额耗尽 / 429 / Resource Exhausted 等提示，且存在可见的 Retry / 重试按钮。
pub async fn has_quota_exhausted_banner(cdp_port: u16) -> bool {
    let Ok(ws_url) = discover_cdp_page_ws_url(cdp_port).await else {
        return false;
    };
    match eval_js(&ws_url, JS_CHECK_QUOTA_EXHAUSTED_AND_RETRY).await {
        Ok(val) => val.as_bool().unwrap_or(false),
        Err(_) => false,
    }
}

/// 在页面 DOM 中定位可见的原生 `Retry` / `重试` 按钮并触发点击，返回是否成功点击。
pub async fn click_native_retry(cdp_port: u16) -> Result<bool, String> {
    let ws_url = discover_cdp_page_ws_url(cdp_port).await?;
    let val = eval_js(&ws_url, JS_CLICK_NATIVE_RETRY).await?;
    Ok(val.as_bool().unwrap_or(false))
}
