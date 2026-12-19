use crate::config::{AppConfig, TranslateEngine};
use crate::win_util::wide_null;
use serde_json::{json, Value};
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone, Copy)]
pub struct LangOption {
    pub code: &'static str,
    pub label: &'static str,
    pub english_name: &'static str,
}

pub const SOURCE_LANGS: &[LangOption] = &[
    LangOption {
        code: "auto",
        label: "自动检测",
        english_name: "auto",
    },
    LangOption {
        code: "zh-CN",
        label: "简体中文",
        english_name: "Simplified Chinese",
    },
    LangOption {
        code: "zh-TW",
        label: "繁体中文",
        english_name: "Traditional Chinese",
    },
    LangOption {
        code: "en",
        label: "英语",
        english_name: "English",
    },
    LangOption {
        code: "ja",
        label: "日语",
        english_name: "Japanese",
    },
    LangOption {
        code: "ko",
        label: "韩语",
        english_name: "Korean",
    },
    LangOption {
        code: "fr",
        label: "法语",
        english_name: "French",
    },
    LangOption {
        code: "de",
        label: "德语",
        english_name: "German",
    },
    LangOption {
        code: "es",
        label: "西班牙语",
        english_name: "Spanish",
    },
    LangOption {
        code: "ru",
        label: "俄语",
        english_name: "Russian",
    },
    LangOption {
        code: "pt",
        label: "葡萄牙语",
        english_name: "Portuguese",
    },
    LangOption {
        code: "it",
        label: "意大利语",
        english_name: "Italian",
    },
    LangOption {
        code: "vi",
        label: "越南语",
        english_name: "Vietnamese",
    },
    LangOption {
        code: "th",
        label: "泰语",
        english_name: "Thai",
    },
];

pub const TARGET_LANGS: &[LangOption] = &[
    LangOption {
        code: "zh-CN",
        label: "简体中文",
        english_name: "Simplified Chinese",
    },
    LangOption {
        code: "zh-TW",
        label: "繁体中文",
        english_name: "Traditional Chinese",
    },
    LangOption {
        code: "en",
        label: "英语",
        english_name: "English",
    },
    LangOption {
        code: "ja",
        label: "日语",
        english_name: "Japanese",
    },
    LangOption {
        code: "ko",
        label: "韩语",
        english_name: "Korean",
    },
    LangOption {
        code: "fr",
        label: "法语",
        english_name: "French",
    },
    LangOption {
        code: "de",
        label: "德语",
        english_name: "German",
    },
    LangOption {
        code: "es",
        label: "西班牙语",
        english_name: "Spanish",
    },
    LangOption {
        code: "ru",
        label: "俄语",
        english_name: "Russian",
    },
    LangOption {
        code: "pt",
        label: "葡萄牙语",
        english_name: "Portuguese",
    },
    LangOption {
        code: "it",
        label: "意大利语",
        english_name: "Italian",
    },
    LangOption {
        code: "vi",
        label: "越南语",
        english_name: "Vietnamese",
    },
    LangOption {
        code: "th",
        label: "泰语",
        english_name: "Thai",
    },
];

pub fn lang_english_name(code: &str) -> &str {
    SOURCE_LANGS
        .iter()
        .find(|l| l.code == code)
        .map(|l| l.english_name)
        .unwrap_or(code)
}

pub fn lang_label(code: &str) -> &str {
    SOURCE_LANGS
        .iter()
        .find(|l| l.code == code)
        .map(|l| l.label)
        .unwrap_or(code)
}

/// If source is auto and text is predominantly Chinese while target is zh-CN/zh-TW,
/// automatically switches target to English so users don't get Chinese->Chinese.
pub fn resolve_effective_target(text: &str, source: &str, target: &str) -> String {
    if source == "auto" && (target == "zh-CN" || target == "zh-TW") && looks_chinese(text) {
        return "en".to_string();
    }
    target.to_string()
}

pub fn looks_chinese(text: &str) -> bool {
    let mut cjk = 0usize;
    let mut total = 0usize;
    for c in text.chars() {
        if c.is_whitespace() || c.is_ascii_punctuation() {
            continue;
        }
        total += 1;
        if ('\u{4E00}'..='\u{9FFF}').contains(&c) {
            cjk += 1;
        }
    }
    total > 0 && cjk * 100 >= total * 35
}

pub fn translate_text(
    text: &str,
    source: &str,
    target: &str,
    cfg: &AppConfig,
) -> Result<(String, String), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok((String::new(), target.to_string()));
    }
    let effective_target = resolve_effective_target(trimmed, source, target);
    let translated = match cfg.translate_engine {
        TranslateEngine::IndexTranslate => {
            translate_index(trimmed, source, &effective_target).or_else(|_| {
                // Friendly fallback to Index-Translate-2B handled inside translate_index;
                // propagate error clearly.
                translate_index_with_model(trimmed, source, &effective_target, "Index-Translate-2B")
            })?
        }
        TranslateEngine::Google => translate_google(trimmed, source, &effective_target)?,
        TranslateEngine::MyMemory => translate_mymemory(trimmed, source, &effective_target)?,
        TranslateEngine::CustomOpenAi => {
            translate_openai_compat(trimmed, source, &effective_target, cfg)?
        }
    };
    Ok((translated, effective_target))
}

fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("API 地址要以 http:// 或 https:// 开头".to_string());
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rfind(':') {
        Some(idx) if !authority[idx + 1..].contains(']') => {
            let p = authority[idx + 1..]
                .parse::<u16>()
                .map_err(|_| "API 端口号无效".to_string())?;
            (&authority[..idx], p)
        }
        _ => (authority, if https { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err("API 主机名为空".to_string());
    }
    Ok((https, host.to_string(), port, path.to_string()))
}

struct HttpHandle(*mut std::ffi::c_void);
impl Drop for HttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn winhttp_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let (https, host, port, path) = parse_url(url)?;
    let w_method = wide_null(method);
    let w_host = wide_null(&host);
    let w_path = wide_null(&path);

    let mut hdr_text = String::new();
    for (k, v) in headers {
        hdr_text.push_str(k);
        hdr_text.push_str(": ");
        hdr_text.push_str(v);
        hdr_text.push_str("\r\n");
    }
    let w_hdrs = wide_null(&hdr_text);

    unsafe {
        let session = WinHttpOpen(
            w!("LiteShot/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("初始化 WinHTTP 会话失败".to_string());
        }
        let _session_guard = HttpHandle(session);
        let _ = WinHttpSetTimeouts(session, 10_000, 10_000, 15_000, 20_000);

        let conn = WinHttpConnect(session, PCWSTR(w_host.as_ptr()), port, 0);
        if conn.is_null() {
            return Err(format!("连不上服务器：{host}"));
        }
        let _conn_guard = HttpHandle(conn);

        let flags = if https {
            WINHTTP_FLAG_SECURE
        } else {
            windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            conn,
            PCWSTR(w_method.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            return Err("创建 HTTP 请求失败".to_string());
        }
        let _req_guard = HttpHandle(req);

        let (body_ptr, body_len) = match body {
            Some(b) => (Some(b.as_ptr() as *const _), b.len() as u32),
            None => (None, 0u32),
        };
        let hdr_opt = if hdr_text.is_empty() {
            None
        } else {
            Some(w_hdrs[..w_hdrs.len() - 1].as_ref())
        };
        WinHttpSendRequest(req, hdr_opt, body_ptr, body_len, body_len, 0)
            .map_err(|e| format!("发送请求失败: {e}"))?;
        WinHttpReceiveResponse(req, std::ptr::null_mut())
            .map_err(|e| format!("接收响应失败: {e}"))?;

        let mut status: u32 = 0;
        let mut status_sz = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut _ as *mut _),
            &mut status_sz,
            std::ptr::null_mut(),
        );

        let mut data = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(req, buf.as_mut_ptr() as *mut _, avail, &mut read).is_err()
                || read == 0
            {
                break;
            }
            data.extend_from_slice(&buf[..read as usize]);
            if data.len() > 4 * 1024 * 1024 {
                break;
            }
        }

        if status >= 400 {
            let snippet = String::from_utf8_lossy(&data);
            let short: String = snippet.chars().take(120).collect();
            return Err(format!("HTTP {status}: {short}"));
        }
        Ok(data)
    }
}

fn build_translate_prompt(text: &str, source: &str, target: &str) -> String {
    let src_phrase = if source.is_empty() || source == "auto" {
        String::new()
    } else {
        format!("{} ", lang_english_name(source))
    };
    format!(
        "Translate the following {src_phrase}text into {}. Output only the translation, without any explanation. Preserve the original formatting.\n\n{text}",
        lang_english_name(target)
    )
}

fn translate_index(text: &str, source: &str, target: &str) -> Result<String, String> {
    translate_index_with_model(text, source, target, "Index-Translate-9B")
}

fn translate_index_with_model(
    text: &str,
    source: &str,
    target: &str,
    model: &str,
) -> Result<String, String> {
    let url = "https://index-translate.bilibili.com/v1/chat/completions";
    let body = json!({
        "model": model,
        "messages": [
            { "role": "user", "content": build_translate_prompt(text, source, target) }
        ],
        "temperature": 0,
        "max_tokens": 4096,
        "stream": false,
        "chat_template_kwargs": { "enable_thinking": false }
    });
    let payload = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let bytes = winhttp_request(
        "POST",
        url,
        &[("Content-Type", "application/json")],
        Some(&payload),
    )
    .map_err(|e| format!("Index Translate 请求失败: {e}"))?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("解析 Index Translate 响应失败: {e}"))?;
    parse_openai_chat_content(&val)
}

fn translate_openai_compat(
    text: &str,
    source: &str,
    target: &str,
    cfg: &AppConfig,
) -> Result<String, String> {
    let base = cfg.custom_api_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("还没填 API 地址，先去「设置」里补上".to_string());
    }
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    };
    let model = if cfg.custom_api_model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        cfg.custom_api_model.trim()
    };
    let body = json!({
        "model": model,
        "messages": [
            { "role": "user", "content": build_translate_prompt(text, source, target) }
        ],
        "temperature": 0
    });
    let payload = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let auth_header;
    let mut headers = vec![("Content-Type", "application/json")];
    if !cfg.custom_api_key.trim().is_empty() {
        auth_header = format!("Bearer {}", cfg.custom_api_key.trim());
        headers.push(("Authorization", auth_header.as_str()));
    }
    let bytes = winhttp_request("POST", &url, &headers, Some(&payload))
        .map_err(|e| format!("自定义 API 请求失败: {e}"))?;
    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析自定义 API 响应失败: {e}"))?;
    parse_openai_chat_content(&val)
}

fn translate_google(text: &str, source: &str, target: &str) -> Result<String, String> {
    let sl = if source.is_empty() { "auto" } else { source };
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl={}&tl={}&dt=t&q={}",
        url_encode(sl),
        url_encode(target),
        url_encode(text)
    );
    let bytes =
        winhttp_request("GET", &url, &[], None).map_err(|e| format!("Google 翻译请求失败: {e}"))?;
    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析 Google 翻译响应失败: {e}"))?;
    parse_google_response(&val)
}

fn translate_mymemory(text: &str, source: &str, target: &str) -> Result<String, String> {
    let sl = if source.is_empty() || source == "auto" {
        if looks_chinese(text) {
            "zh-CN"
        } else {
            "en"
        }
    } else {
        source
    };
    let pair = format!("{sl}|{target}");
    let url = format!(
        "https://api.mymemory.translated.net/get?q={}&langpair={}",
        url_encode(text),
        url_encode(&pair)
    );
    let bytes =
        winhttp_request("GET", &url, &[], None).map_err(|e| format!("MyMemory 请求失败: {e}"))?;
    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析 MyMemory 响应失败: {e}"))?;
    val.pointer("/responseData/translatedText")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "MyMemory 响应缺少译文".to_string())
}

fn parse_openai_chat_content(val: &Value) -> Result<String, String> {
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "接口返回缺少 choices[0].message.content".to_string())?;
    Ok(content.trim().to_string())
}

fn parse_google_response(val: &Value) -> Result<String, String> {
    let arr = val
        .get(0)
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Google 响应格式异常".to_string())?;
    let mut out = String::new();
    for seg in arr {
        if let Some(s) = seg.get(0).and_then(|v| v.as_str()) {
            out.push_str(s);
        }
    }
    Ok(out.trim().to_string())
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_flips_chinese_to_english() {
        assert_eq!(
            resolve_effective_target("你好，世界", "auto", "zh-CN"),
            "en"
        );
        assert_eq!(
            resolve_effective_target("Hello world", "auto", "zh-CN"),
            "zh-CN"
        );
        assert_eq!(
            resolve_effective_target("你好，世界", "zh-CN", "zh-CN"),
            "zh-CN"
        );
    }

    #[test]
    fn parses_openai_and_google_responses() {
        let oa = json!({
            "choices": [{ "message": { "content": "  你好世界\n" } }]
        });
        assert_eq!(parse_openai_chat_content(&oa).unwrap(), "你好世界");

        let g = json!([[
            ["你好", "Hello", null, null],
            ["世界", " world", null, null]
        ]]);
        assert_eq!(parse_google_response(&g).unwrap(), "你好世界");
    }

    #[test]
    fn encodes_utf8_query_properly() {
        assert_eq!(url_encode("a b中文"), "a%20b%E4%B8%AD%E6%96%87");
    }

    #[test]
    #[ignore = "hits live index-translate.bilibili.com API"]
    fn live_index_translate_works() {
        let cfg = AppConfig::default();
        let (translated, eff) =
            translate_text("Hello world", "auto", "zh-CN", &cfg).expect("index translate failed");
        println!("Index Translate result ({eff}): {translated}");
        assert!(!translated.trim().is_empty());
    }
}
