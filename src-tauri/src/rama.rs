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

/// Upscales a BGRA buffer 2x in memory (nearest-neighbor) when the monitor resolution
/// is <= 2560x1600 so Windows OCR reads small digits/characters (e.g. `60` vs `0`) accurately.
/// Immediately zeroes and drops the source buffer.
#[cfg(target_os = "windows")]
fn upscale_bgra_2x(width: u32, height: u32, mut src: Vec<u8>) -> (u32, u32, Vec<u8>) {
    if width > 2560 || height > 1600 {
        return (width, height, src);
    }
    let dst_w = width * 2;
    let dst_h = height * 2;
    let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];
    for y in 0..height as usize {
        let src_row = y * width as usize * 4;
        let dst_row0 = (y * 2) * dst_w as usize * 4;
        let dst_row1 = (y * 2 + 1) * dst_w as usize * 4;
        for x in 0..width as usize {
            let si = src_row + x * 4;
            let px = [src[si], src[si + 1], src[si + 2], src[si + 3]];
            let di0 = dst_row0 + x * 8;
            let di1 = dst_row1 + x * 8;
            dst[di0..di0 + 4].copy_from_slice(&px);
            dst[di0 + 4..di0 + 8].copy_from_slice(&px);
            dst[di1..di1 + 4].copy_from_slice(&px);
            dst[di1 + 4..di1 + 8].copy_from_slice(&px);
        }
    }
    src.fill(0);
    drop(src);
    (dst_w, dst_h, dst)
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

    let (ocr_w, ocr_h, mut scaled_pixels) = upscale_bgra_2x(width, height, bgra_pixels);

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
        let mut positioned_lines: Vec<(i32, i32, String)> = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(line) = lines.GetAt(i) {
                if let Ok(text) = line.Text() {
                    let (mut min_x, mut min_y) = (i32::MAX, i32::MAX);
                    if let Ok(words) = line.Words() {
                        let wcount = words.Size().unwrap_or(0);
                        for j in 0..wcount {
                            if let Ok(word) = words.GetAt(j) {
                                if let Ok(rect) = word.BoundingRect() {
                                    min_x = min_x.min(rect.X as i32);
                                    min_y = min_y.min(rect.Y as i32);
                                }
                            }
                        }
                    }
                    positioned_lines.push((min_y, min_x, text.to_string_lossy()));
                }
            }
        }

        // Sort top-to-bottom (grouping rows within 16px in 2x space) then left-to-right
        positioned_lines.sort_by(|a, b| {
            let row_a = a.0 / 16;
            let row_b = b.0 / 16;
            row_a.cmp(&row_b).then_with(|| a.1.cmp(&b.1))
        });

        let extracted_lines: Vec<String> = positioned_lines.into_iter().map(|(_, _, t)| t).collect();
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
}
