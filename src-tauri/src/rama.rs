//! OS-level in-memory screen capture and HTTPS-only cloud client (`Rama`).
//!
//! Matches `pawan_project`'s vision-based accuracy while keeping client CPU < 1%:
//! - Captures ONLY the target window/monitor in RAM via GDI BitBlt after valid
//!   2-second dwell activation and explicit `screen_capture_authorized == true`.
//! - Encodes a compact in-memory JPEG (fast single-pass BGRA->RGB) and immediately
//!   zeroes and drops all pixel and JPEG buffers after transmission.
//! - NEVER writes screenshots to disk and NEVER logs raw image data.

use std::collections::HashMap;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::jailer::PixelRect;

#[derive(Debug, Clone, Serialize)]
pub struct QuestionAnalyzeRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_base64: Option<String>,
    pub options: HashMap<String, String>,
    pub ocr_confidence: f64,
    pub request_id: String,
    pub cursor_x: i32,
    pub cursor_y: int_or_i32::I32,
    pub monitor_dpi: u32,
    pub client_version: String,
}

mod int_or_i32 {
    pub type I32 = i32;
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

/// Captures the specified rectangle in memory using GDI BitBlt.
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
        return Err("Invalid window/monitor dimensions for capture".to_string());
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

/// Encodes BGRA pixels to a compact in-memory JPEG (base64) with minimal CPU overhead.
/// Zeroes and drops the input pixel buffer immediately.
pub fn encode_bgra_to_jpeg_base64(width: u32, height: u32, mut bgra: Vec<u8>) -> Result<String, String> {
    if width == 0 || height == 0 || bgra.len() < (width * height * 4) as usize {
        return Err("Invalid BGRA buffer for JPEG encoding".to_string());
    }

    let w = width as usize;
    let h = height as usize;
    // Fast 2x integer subsampling only if huge (> 1920px wide) to keep payload & CPU tiny
    let step = if w > 1920 { 2 } else { 1 };
    let out_w = (w / step).max(1);
    let out_h = (h / step).max(1);

    let mut rgb = Vec::with_capacity(out_w * out_h * 3);
    for y in (0..out_h * step).step_by(step) {
        let row = y * w * 4;
        for x in (0..out_w * step).step_by(step) {
            let idx = row + x * 4;
            rgb.push(bgra[idx + 2]);
            rgb.push(bgra[idx + 1]);
            rgb.push(bgra[idx]);
        }
    }

    bgra.fill(0);
    drop(bgra);

    let mut jpeg_bytes = Vec::with_capacity(out_w * out_h / 4);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_bytes, 82);
    encoder
        .encode(&rgb, out_w as u32, out_h as u32, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encoding failed: {e}"))?;

    rgb.fill(0);
    drop(rgb);

    let encoded = BASE64.encode(&jpeg_bytes);
    jpeg_bytes.fill(0);
    drop(jpeg_bytes);

    Ok(encoded)
}

/// Performs authorized in-memory screen capture and returns base64-encoded JPEG.
#[cfg(target_os = "windows")]
pub fn capture_window_jpeg_base64(bounds: PixelRect) -> Result<String, String> {
    let (w, h, bgra) = capture_monitor_bgra_in_memory(bounds)?;
    encode_bgra_to_jpeg_base64(w, h, bgra)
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
        assert!(validate_cloud_endpoint("https://maharshi-os-level.onrender.com").is_ok());
        assert!(validate_cloud_endpoint("http://127.0.0.1:8000").is_ok());
        assert!(validate_cloud_endpoint("http://example.com").is_err());
    }

    #[test]
    fn encode_bgra_to_jpeg_base64_produces_valid_jpeg() {
        let bgra = vec![240u8; 4 * 4 * 4];
        let b64 = encode_bgra_to_jpeg_base64(4, 4, bgra).unwrap();
        assert!(b64.starts_with("/9j/"));
    }
}
