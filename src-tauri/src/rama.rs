//! OS-level in-memory screen capture, local Windows OCR, and HTTPS-only cloud client (`Rama`).
//!
//! PRIVACY GUARANTEE:
//! - Screenshots are captured ONLY in memory via GDI BitBlt after valid dwell activation
//!   and explicit user authorization (`screen_capture_authorized == true`).
//! - Screenshots are NEVER written to disk, NEVER logged, and NEVER uploaded to any server.
//! - Local Windows OCR (`Windows.Media.Ocr.OcrEngine`) extracts text in-memory, and the
//!   pixel buffer is immediately zeroed and dropped.
//! - ONLY extracted text (`question_text`, `options`, `ocr_confidence`) is sent over HTTPS.

use std::collections::HashMap;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::jailer::PixelRect;
use crate::kalki::{parse_ocr_question, ExtractedQuestionPayload};

#[derive(Debug, Clone, Serialize)]
pub struct QuestionAnalyzeRequest {
    pub question_text: String,
    pub options: HashMap<String, String>,
    pub ocr_confidence: f64,
    pub request_id: String,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub monitor_dpi: u32,
    pub client_version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuestionCancelRequest {
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChoiceItem {
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzeQuestionResponse {
    pub status: String,
    pub request_id: Option<String>,
    pub question_type: String,
    pub extracted_question: String,
    pub choices: Vec<ChoiceItem>,
    pub answer: String,
    pub directional_choice: Option<String>,
    pub explanation: String,
    pub confidence: f64,
    pub ocr_confidence: f64,
    pub ocr_status: String,
    pub processing_time_ms: f64,
    pub model_used: String,
    pub needs_clarification: bool,
    pub clarification_prompt: Option<String>,
    pub formula: Option<String>,
    pub calculation_steps: Option<String>,
    pub code_snippet: Option<String>,
    pub expected_output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudHealthResponse {
    pub status: String,
    pub service: String,
    pub version: String,
    pub database_ok: bool,
    pub ai_provider: serde_json::Value,
}

/// Validates that a cloud endpoint uses HTTPS (allowing localhost/127.0.0.1 only for local dev).
pub fn validate_cloud_endpoint(endpoint: &str) -> Result<String, String> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if trimmed.starts_with("http://localhost") || trimmed.starts_with("http://127.0.0.1") {
        return Ok(trimmed.to_string());
    }
    Err("MAHARSHI requires an HTTPS cloud endpoint.".to_string())
}

/// Captures the specified monitor rectangle in memory using GDI BitBlt.
/// Returns `(width, height, bgra_pixels)`.
#[cfg(target_os = "windows")]
pub fn capture_monitor_bgra_in_memory(bounds: PixelRect) -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetBitmapBits,
        GetDC, ReleaseDC, SelectObject, SRCCOPY,
    };

    let w = bounds.width();
    let h = bounds.height();
    if w <= 0 || h <= 0 {
        return Err("Invalid monitor dimensions for capture".to_string());
    }

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return Err("GetDC(NULL) failed (secure desktop or restricted session)".to_string());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.0.is_null() {
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, w, h);
        if bitmap.0.is_null() {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }

        let old_obj = SelectObject(mem_dc, bitmap.into());
        let blt_res = BitBlt(
            mem_dc,
            0,
            0,
            w,
            h,
            Some(screen_dc),
            bounds.left,
            bounds.top,
            SRCCOPY,
        );
        SelectObject(mem_dc, old_obj);

        if let Err(e) = blt_res {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err(format!("BitBlt failed (protected/DRM surface or desktop switch): {e}"));
        }

        let width = w as u32;
        let height = h as u32;
        let byte_len = (width * height * 4) as usize;
        let mut pixels = vec![0u8; byte_len];

        let copied = GetBitmapBits(
            bitmap,
            byte_len as i32,
            pixels.as_mut_ptr() as *mut core::ffi::c_void,
        );

        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        if copied == 0 {
            return Err("GetBitmapBits returned 0 bytes".to_string());
        }

        Ok((width, height, pixels))
    }
}

/// Preprocesses a BGRA buffer in memory for maximum `Windows.Media.Ocr` accuracy:
/// 1. If the captured window is dark-themed (average luminance < 128), inverts RGB
///    so `Windows.Media.Ocr` sees crisp dark text on a light background.
/// 2. Upscales 2x with bilinear interpolation (when <= 2560x1600) so thin brackets
///    and small digits (`[[1, 2], [3, 1]]`, `60`, `2`, `3`) are not pixelated.
/// Immediately zeroes and drops the source buffer.
fn preprocess_bgra_for_ocr(width: u32, height: u32, mut src: Vec<u8>) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 || src.len() < (width * height * 4) as usize {
        return (width, height, src);
    }

    // Sample every 16th pixel to detect dark-mode background
    let mut luma_sum: u64 = 0;
    let mut sample_count: u64 = 0;
    for px in src.chunks_exact(4).step_by(16) {
        let luma = (px[2] as u64 * 299 + px[1] as u64 * 587 + px[0] as u64 * 114) / 1000;
        luma_sum += luma;
        sample_count += 1;
    }
    if sample_count > 0 && (luma_sum / sample_count) < 128 {
        for px in src.chunks_exact_mut(4) {
            px[0] = 255 - px[0];
            px[1] = 255 - px[1];
            px[2] = 255 - px[2];
        }
    }

    if width > 2560 || height > 1600 {
        return (width, height, src);
    }

    let w = width as usize;
    let h = height as usize;
    let dst_w = w * 2;
    let dst_h = h * 2;
    let mut dst = vec![0u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let sy_f = (dy as f32) * 0.5;
        let y0 = (sy_f.floor() as usize).min(h - 1);
        let y1 = (y0 + 1).min(h - 1);
        let wy = sy_f - y0 as f32;

        for dx in 0..dst_w {
            let sx_f = (dx as f32) * 0.5;
            let x0 = (sx_f.floor() as usize).min(w - 1);
            let x1 = (x0 + 1).min(w - 1);
            let wx = sx_f - x0 as f32;

            let i00 = (y0 * w + x0) * 4;
            let i10 = (y0 * w + x1) * 4;
            let i01 = (y1 * w + x0) * 4;
            let i11 = (y1 * w + x1) * 4;
            let di = (dy * dst_w + dx) * 4;

            for c in 0..3 {
                let top = src[i00 + c] as f32 * (1.0 - wx) + src[i10 + c] as f32 * wx;
                let bot = src[i01 + c] as f32 * (1.0 - wx) + src[i11 + c] as f32 * wx;
                dst[di + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
            dst[di + 3] = 255;
        }
    }

    src.fill(0);
    drop(src);
    (dst_w as u32, dst_h as u32, dst)
}

/// Runs local Windows OCR (`Windows.Media.Ocr.OcrEngine`) on an in-memory BGRA buffer,
/// then immediately zeroes and drops the pixel buffer.
#[cfg(target_os = "windows")]
pub fn run_local_windows_ocr(
    width: u32,
    height: u32,
    bgra_pixels: Vec<u8>,
) -> Result<(String, f64), String> {
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    let (ocr_w, ocr_h, mut scaled_pixels) = preprocess_bgra_for_ocr(width, height, bgra_pixels);

    let result = (|| -> Result<(String, f64), String> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|e| format!("Windows OCR engine unavailable: {e}"))?;

        let writer = DataWriter::new().map_err(|e| format!("DataWriter failed: {e}"))?;
        writer
            .WriteBytes(&scaled_pixels)
            .map_err(|e| format!("WriteBytes failed: {e}"))?;
        let ibuffer = writer
            .DetachBuffer()
            .map_err(|e| format!("DetachBuffer failed: {e}"))?;

        let _ = std::mem::size_of::<InMemoryRandomAccessStream>();

        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &ibuffer,
            BitmapPixelFormat::Bgra8,
            ocr_w as i32,
            ocr_h as i32,
            BitmapAlphaMode::Premultiplied,
        )
        .map_err(|e| format!("SoftwareBitmap creation failed: {e}"))?;

        let async_op = engine
            .RecognizeAsync(&bitmap)
            .map_err(|e| format!("OcrEngine::RecognizeAsync failed: {e}"))?;
        let ocr_result = async_op
            .get()
            .map_err(|e| format!("OCR recognition failed: {e}"))?;

        let lines = ocr_result
            .Lines()
            .map_err(|e| format!("OCR Lines() failed: {e}"))?;
        let count = lines.Size().unwrap_or(0);

        // Collect all OcrWords with their bounding boxes so we never suffer from
        // fixed-bucket (y / 16) boundary splits on the same visual line.
        let mut all_words: Vec<(f32, f32, f32, String)> = Vec::new();
        for i in 0..count {
            if let Ok(line) = lines.GetAt(i) {
                if let Ok(words) = line.Words() {
                    let wcount = words.Size().unwrap_or(0);
                    for j in 0..wcount {
                        if let Ok(word) = words.GetAt(j) {
                            if let (Ok(rect), Ok(txt)) = (word.BoundingRect(), word.Text()) {
                                let cy = rect.Y + rect.Height * 0.5;
                                all_words.push((cy, rect.X, rect.Height, txt.to_string_lossy()));
                            }
                        }
                    }
                }
            }
        }

        // Sort all words top-to-bottom by vertical center
        all_words.sort_by(|a, b| a.0.total_cmp(&b.0));

        // Group words into visual rows when vertical centers are within 0.55 * row height
        let mut rows: Vec<(f32, f32, Vec<(f32, String)>)> = Vec::new();
        for (cy, x, h, text) in all_words {
            if let Some(last_row) = rows.last_mut() {
                let threshold = (last_row.1 * 0.55).max(12.0);
                if (cy - last_row.0).abs() <= threshold {
                    last_row.2.push((x, text));
                    continue;
                }
            }
            rows.push((cy, h.max(12.0), vec![(x, text)]));
        }

        let mut extracted_lines: Vec<String> = Vec::with_capacity(rows.len());
        for (_, _, mut row_words) in rows {
            row_words.sort_by(|a, b| a.0.total_cmp(&b.0));
            let line_str = row_words
                .into_iter()
                .map(|(_, t)| t)
                .collect::<Vec<_>>()
                .join(" ");
            if !line_str.trim().is_empty() {
                extracted_lines.push(line_str);
            }
        }
        let joined = extracted_lines.join("\n");
        let confidence = if joined.trim().len() >= 12 {
            0.92
        } else if !joined.trim().is_empty() {
            0.55
        } else {
            0.0
        };
        Ok((joined, confidence))
    })();

    // Immediately zero and release raw screenshot memory
    scaled_pixels.fill(0);
    drop(scaled_pixels);

    result
}

/// Performs authorized in-memory screen capture + local OCR, releasing screenshot memory immediately.
#[cfg(target_os = "windows")]
pub fn capture_and_ocr_locally(bounds: PixelRect) -> Result<ExtractedQuestionPayload, String> {
    let (w, h, bgra) = capture_monitor_bgra_in_memory(bounds)?;
    let (raw_text, engine_conf) = run_local_windows_ocr(w, h, bgra)?;
    Ok(parse_ocr_question(&raw_text, engine_conf))
}

pub struct RamaClient {
    http: Client,
}

impl RamaClient {
    pub fn new(timeout_seconds: u64) -> Self {
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_seconds.clamp(5, 120)))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { http }
    }

    pub async fn check_health(&self, endpoint: &str) -> Result<CloudHealthResponse, String> {
        let base = validate_cloud_endpoint(endpoint)?;
        let url = format!("{base}/api/v1/health");
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("Backend unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Backend health returned HTTP {}", resp.status()));
        }
        resp.json::<CloudHealthResponse>()
            .await
            .map_err(|e| format!("Invalid health JSON: {e}"))
    }

    pub async fn analyze_question(
        &self,
        endpoint: &str,
        client_token: &str,
        payload: &QuestionAnalyzeRequest,
        cancel_token: CancellationToken,
    ) -> Result<AnalyzeQuestionResponse, String> {
        let base = validate_cloud_endpoint(endpoint)?;
        let url = format!("{base}/api/v1/question/analyze");

        let mut req = self.http.post(&url).json(payload);
        if !client_token.trim().is_empty() {
            req = req.bearer_auth(client_token.trim());
        } else {
            req = req.bearer_auth("maharshi-dev-key-change-me");
        }

        let send_fut = req.send();
        let resp = tokio::select! {
            _ = cancel_token.cancelled() => {
                let _ = self.cancel_remote(endpoint, client_token, &payload.request_id).await;
                return Err("Request cancelled".to_string());
            }
            res = send_fut => res.map_err(|e| format!("Cloud request failed: {e}"))?,
        };

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("Cloud backend error (HTTP {status}): {body}"));
        }

        resp.json::<AnalyzeQuestionResponse>()
            .await
            .map_err(|e| format!("Failed to parse cloud response: {e}"))
    }

    pub async fn cancel_remote(
        &self,
        endpoint: &str,
        client_token: &str,
        request_id: &str,
    ) -> Result<(), String> {
        let base = validate_cloud_endpoint(endpoint)?;
        let url = format!("{base}/api/v1/question/cancel");
        let mut req = self.http.post(&url).json(&QuestionCancelRequest {
            request_id: request_id.to_string(),
        });
        if !client_token.trim().is_empty() {
            req = req.bearer_auth(client_token.trim());
        }
        let _ = req.send().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_https_for_non_local_endpoints() {
        assert!(validate_cloud_endpoint("https://maharshi-cloud.up.railway.app").is_ok());
        assert!(validate_cloud_endpoint("http://127.0.0.1:8000").is_ok());
        assert!(validate_cloud_endpoint("http://example.com").is_err());
    }

    #[test]
    fn request_payload_contains_no_screenshot_fields() {
        let req = QuestionAnalyzeRequest {
            question_text: "What is 2+2?".to_string(),
            options: HashMap::new(),
            ocr_confidence: 0.95,
            request_id: "req-1".to_string(),
            cursor_x: 500,
            cursor_y: 465,
            monitor_dpi: 96,
            client_version: "1.0.0".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(!json.contains("image_base64"));
        assert!(!json.contains("screenshot"));
    }

    #[test]
    fn preprocess_inverts_dark_background_and_upscales_2x() {
        // Dark background (10,10,10) -> inverted to (245,245,245) and upscaled 2x2 -> 4x4
        let src = vec![10, 10, 10, 255, 10, 10, 10, 255, 10, 10, 10, 255, 10, 10, 10, 255];
        let (w, h, out) = preprocess_bgra_for_ocr(2, 2, src);
        assert_eq!((w, h), (4, 4));
        assert_eq!(out[0], 245);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ocr_reads_real_rendered_matrix_and_mcq_dark_mode() {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject,
            DrawTextW, FillRect, GetBitmapBits, GetDC, GetStockObject, ReleaseDC, SelectObject,
            SetBkMode, SetTextColor, DEFAULT_GUI_FONT, DT_LEFT, DT_WORDBREAK, TRANSPARENT,
        };

        let text = "For x = [2, 3] and W = [[1, 2], [3, 1]], what is Wx?\nA. [8, 9]    B. [7, 6]\nC. [5, 9]    D. [6, 8]";
        let w = 900i32;
        let h = 260i32;

        let pixels = unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old_bmp = SelectObject(mem_dc, bmp.into());

            // Dark background (#1e1e1e)
            let bg = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x001E1E1E));
            let mut rc = RECT { left: 20, top: 20, right: w - 20, bottom: h - 20 };
            let full_rc = RECT { left: 0, top: 0, right: w, bottom: h };
            FillRect(mem_dc, &full_rc, bg);
            let _ = DeleteObject(bg.into());

            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old_font = SelectObject(mem_dc, font);
            SetBkMode(mem_dc, TRANSPARENT);
            SetTextColor(mem_dc, windows::Win32::Foundation::COLORREF(0x00EAEAEA));

            let mut wide: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(mem_dc, &mut wide, &mut rc, DT_LEFT | DT_WORDBREAK);

            SelectObject(mem_dc, old_font);
            SelectObject(mem_dc, old_bmp);

            let mut buf = vec![0u8; (w * h * 4) as usize];
            GetBitmapBits(bmp, buf.len() as i32, buf.as_mut_ptr() as *mut core::ffi::c_void);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            buf
        };

        let (ocr_text, conf) = run_local_windows_ocr(w as u32, h as u32, pixels).expect("OCR should succeed");
        eprintln!("--- REAL RENDERED DARK-MODE OCR OUTPUT (conf={conf}) ---\n{ocr_text}\n---");
        assert!(ocr_text.to_ascii_lowercase().contains("wx"));
        assert!(ocr_text.contains("A."));
        assert!(ocr_text.contains("B."));
    }
}
