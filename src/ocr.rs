use crate::image_buf::ImageBuf;
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

#[derive(Debug, Clone)]
pub struct OcrRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
pub struct OcrLineItem {
    pub text: String,
    pub rect: OcrRect,
}

#[derive(Debug, Clone)]
pub struct OcrOutput {
    pub language: String,
    pub text: String,
    pub lines: Vec<OcrLineItem>,
}

#[derive(Debug, Clone)]
pub struct OcrLangInfo {
    pub tag: String,
    pub display_name: String,
}

/// Lists all Windows installed OCR recognizer languages.
pub fn available_languages() -> Vec<OcrLangInfo> {
    let mut list = Vec::new();
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let count = langs.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(lang) = langs.GetAt(i) {
                let tag = lang
                    .LanguageTag()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let name = lang
                    .DisplayName()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| tag.clone());
                if !tag.is_empty() {
                    list.push(OcrLangInfo {
                        tag,
                        display_name: name,
                    });
                }
            }
        }
    }
    list
}

fn create_engine(lang_tag: &str) -> Result<(OcrEngine, String), String> {
    if !lang_tag.is_empty() && lang_tag != "auto" {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(lang_tag)) {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                let used = lang
                    .LanguageTag()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| lang_tag.to_string());
                return Ok((engine, used));
            }
        }
    }
    // Prefer Simplified Chinese when installed, otherwise user profile default.
    if lang_tag == "auto" || lang_tag.is_empty() {
        if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
            let count = langs.Size().unwrap_or(0);
            for i in 0..count {
                if let Ok(lang) = langs.GetAt(i) {
                    let tag = lang
                        .LanguageTag()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    if tag.to_ascii_lowercase().starts_with("zh") {
                        if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                            return Ok((engine, tag));
                        }
                    }
                }
            }
        }
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("初始化 Windows OCR 引擎失败: {e}"))?;
    let used = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "system".to_string());
    Ok((engine, used))
}

/// Runs native offline Windows OCR on `img`. Automatically chunks tall scrolling screenshots.
pub fn recognize_image(img: &ImageBuf, lang_tag: &str) -> Result<OcrOutput, String> {
    if img.width < 4 || img.height < 4 {
        return Ok(OcrOutput {
            language: lang_tag.to_string(),
            text: String::new(),
            lines: Vec::new(),
        });
    }

    let (engine, used_lang) = create_engine(lang_tag)?;
    let max_chunk_h = 2600u32;
    let overlap_h = 260u32;

    if img.height <= max_chunk_h {
        let lines = recognize_chunk(&engine, img, 0.0)?;
        let text = join_lines(&lines);
        return Ok(OcrOutput {
            language: used_lang,
            text,
            lines,
        });
    }

    // Tall scrolling screenshot: process overlapping strips and deduplicate overlap lines.
    let mut all_lines: Vec<OcrLineItem> = Vec::new();
    let mut y = 0u32;
    while y < img.height {
        let h = max_chunk_h.min(img.height - y);
        let chunk = img.crop(0, y, img.width, h);
        let chunk_lines = recognize_chunk(&engine, &chunk, y as f32)?;
        merge_chunk_lines(&mut all_lines, chunk_lines);
        if y + h >= img.height {
            break;
        }
        y = y + h - overlap_h;
    }

    let text = join_lines(&all_lines);
    Ok(OcrOutput {
        language: used_lang,
        text,
        lines: all_lines,
    })
}

fn recognize_chunk(
    engine: &OcrEngine,
    img: &ImageBuf,
    y_offset: f32,
) -> Result<Vec<OcrLineItem>, String> {
    // WinRT SoftwareBitmap supports direct BGRA8 buffer creation via InMemoryRandomAccessStream + DataWriter.
    let stream = InMemoryRandomAccessStream::new().map_err(|e| format!("创建内存流失败: {e}"))?;
    let writer =
        DataWriter::CreateDataWriter(&stream).map_err(|e| format!("创建 DataWriter 失败: {e}"))?;
    writer
        .WriteBytes(&img.bgra)
        .map_err(|e| format!("写入像素数据失败: {e}"))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("分离像素缓冲区失败: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        img.width as i32,
        img.height as i32,
    )
    .map_err(|e| format!("创建 SoftwareBitmap 失败: {e}"))?;

    let op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("启动 OCR 识别失败: {e}"))?;
    let res = op.join().map_err(|e| format!("OCR 识别执行失败: {e}"))?;

    let lines = res.Lines().map_err(|e| format!("读取 OCR 行失败: {e}"))?;
    let count = lines.Size().unwrap_or(0);
    let mut items = Vec::with_capacity(count as usize);

    for i in 0..count {
        let Ok(line) = lines.GetAt(i) else { continue };
        let Ok(words) = line.Words() else { continue };
        let wc = words.Size().unwrap_or(0);
        if wc == 0 {
            continue;
        }
        let mut word_texts = Vec::with_capacity(wc as usize);
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for j in 0..wc {
            if let Ok(w) = words.GetAt(j) {
                if let Ok(t) = w.Text() {
                    word_texts.push(t.to_string());
                }
                if let Ok(r) = w.BoundingRect() {
                    min_x = min_x.min(r.X);
                    min_y = min_y.min(r.Y);
                    max_x = max_x.max(r.X + r.Width);
                    max_y = max_y.max(r.Y + r.Height);
                }
            }
        }
        let cleaned = join_ocr_words(&word_texts);
        if !cleaned.is_empty() && min_x < max_x && min_y < max_y {
            items.push(OcrLineItem {
                text: cleaned,
                rect: OcrRect {
                    x: min_x,
                    y: min_y + y_offset,
                    w: max_x - min_x,
                    h: max_y - min_y,
                },
            });
        }
    }

    // Sort top-to-bottom then left-to-right for natural reading order.
    items.sort_by(|a, b| {
        let dy = a.rect.y - b.rect.y;
        if dy.abs() < 6.0 {
            a.rect
                .x
                .partial_cmp(&b.rect.x)
                .unwrap_or(std::cmp::Ordering::Equal)
        } else {
            dy.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        }
    });
    Ok(items)
}

fn join_lines(lines: &[OcrLineItem]) -> String {
    lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Deduplicates lines falling in the overlap band of chunked long-screenshot OCR.
fn merge_chunk_lines(acc: &mut Vec<OcrLineItem>, next: Vec<OcrLineItem>) {
    for item in next {
        let duplicate = acc.iter().rev().take(30).any(|prev| {
            let cy_prev = prev.rect.y + prev.rect.h * 0.5;
            let cy_item = item.rect.y + item.rect.h * 0.5;
            (cy_prev - cy_item).abs() < (prev.rect.h.max(item.rect.h) * 0.65)
                && (prev.rect.x - item.rect.x).abs() < 40.0
                && prev.text.trim() == item.text.trim()
        });
        if !duplicate {
            acc.push(item);
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2EFF |
        0x3000..=0x303F |
        0x3040..=0x30FF |
        0x3400..=0x4DBF |
        0x4E00..=0x9FFF |
        0xF900..=0xFAFF |
        0xFF00..=0xFFEF |
        0x20000..=0x2A6DF
    )
}

/// Joins WinRT OCR word tokens without bogus spaces between adjacent CJK characters.
pub fn join_ocr_words(words: &[String]) -> String {
    let mut out = String::new();
    for raw in words {
        let w = raw.trim();
        if w.is_empty() {
            continue;
        }
        if let (Some(prev_ch), Some(next_ch)) = (out.chars().last(), w.chars().next()) {
            let both_cjk = is_cjk(prev_ch) && is_cjk(next_ch);
            let punct_glue = matches!(
                next_ch,
                '，' | '。'
                    | '！'
                    | '？'
                    | '；'
                    | '：'
                    | '、'
                    | '）'
                    | '】'
                    | '》'
                    | '.'
                    | ','
                    | '!'
                    | '?'
                    | ';'
                    | ':'
                    | ')'
            );
            let open_glue = matches!(prev_ch, '（' | '【' | '《' | '(');
            if !both_cjk && !punct_glue && !open_glue {
                out.push(' ');
            }
        }
        out.push_str(w);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_cjk_spaces_while_keeping_english_spaces() {
        let tokens = vec![
            "你".into(),
            "好".into(),
            "世".into(),
            "界".into(),
            "Hello".into(),
            "World".into(),
            "！".into(),
        ];
        assert_eq!(join_ocr_words(&tokens), "你好世界 Hello World！");
    }

    #[test]
    fn merges_overlapping_lines_without_duplicates() {
        let mut acc = vec![OcrLineItem {
            text: "第一行文本".into(),
            rect: OcrRect {
                x: 10.0,
                y: 2450.0,
                w: 120.0,
                h: 24.0,
            },
        }];
        let next = vec![
            OcrLineItem {
                text: "第一行文本".into(),
                rect: OcrRect {
                    x: 11.0,
                    y: 2452.0,
                    w: 120.0,
                    h: 24.0,
                },
            },
            OcrLineItem {
                text: "第二行文本".into(),
                rect: OcrRect {
                    x: 10.0,
                    y: 2490.0,
                    w: 120.0,
                    h: 24.0,
                },
            },
        ];
        merge_chunk_lines(&mut acc, next);
        assert_eq!(acc.len(), 2);
        assert_eq!(acc[1].text, "第二行文本");
    }

    #[test]
    #[ignore = "uses Windows.Media.Ocr WinRT runtime"]
    fn live_windows_ocr_runs() {
        let langs = available_languages();
        println!("Installed OCR langs: {:?}", langs);
        assert!(!langs.is_empty());
        let img = ImageBuf::new_solid(120, 48, 255, 255, 255, 255);
        let out = recognize_image(&img, "auto").expect("OCR failed");
        println!("OCR output: {:?}", out);
    }
}
