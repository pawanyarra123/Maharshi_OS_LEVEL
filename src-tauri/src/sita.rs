//! Persistent configuration (`%LocalAppData%\MAHARSHI\maharshi_config.json`),
//! Windows DPAPI protection for client auth token, and secret-redacting logs (`Sita`).
//!
//! NEVER stores OpenAI API keys locally.

use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct MaharshiSettings {
    pub center_x: i32,
    pub center_y: i32,
    pub width_cm: f64,
    pub height_cm: f64,
    pub activation_duration_seconds: f64,
    pub selected_monitor_device: String,

    pub cloud_endpoint: String,
    pub auto_start_monitoring: bool,
    pub screen_capture_authorized: bool,
    pub enable_directional_cursor_move: bool,
    pub request_timeout_seconds: u64,
    pub diagnostic_logging_enabled: bool,

    /// DPAPI-encrypted base64 client bearer token for the MAHARSHI cloud backend.
    /// Never stores OpenAI API keys.
    pub encrypted_client_token: String,

    /// Runtime-only decrypted client token (never serialized to disk).
    #[serde(skip_serializing)]
    pub client_token: String,
}

impl Default for MaharshiSettings {
    fn default() -> Self {
        Self {
            center_x: 500,
            center_y: 465,
            width_cm: 2.0,
            height_cm: 2.0,
            activation_duration_seconds: 2.0,
            selected_monitor_device: "AUTO".to_string(),
            cloud_endpoint: "https://maharshi-cloud.up.railway.app".to_string(),
            auto_start_monitoring: false,
            screen_capture_authorized: true,
            enable_directional_cursor_move: true,
            request_timeout_seconds: 30,
            diagnostic_logging_enabled: false,
            encrypted_client_token: String::new(),
            client_token: String::new(),
        }
    }
}

impl MaharshiSettings {
    pub fn normalize(&mut self) {
        self.width_cm = self.width_cm.clamp(0.5, 10.0);
        self.height_cm = self.height_cm.clamp(0.5, 10.0);
        self.activation_duration_seconds = self.activation_duration_seconds.clamp(0.2, 10.0);
        self.request_timeout_seconds = self.request_timeout_seconds.clamp(5, 120);
        if self.selected_monitor_device.trim().is_empty() {
            self.selected_monitor_device = "AUTO".to_string();
        }
        if self.cloud_endpoint.trim().is_empty() {
            self.cloud_endpoint = "https://maharshi-cloud.up.railway.app".to_string();
        }
    }
}

pub fn default_config_path() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    base.join("MAHARSHI").join("maharshi_config.json")
}

pub fn default_outputs_dir() -> PathBuf {
    let workspace_outputs = PathBuf::from(r"d:\Pawan_Project_OS\thukiwin");
    if workspace_outputs.exists() {
        return workspace_outputs.join("outputs");
    }
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    base.join("MAHARSHI").join("outputs")
}

pub fn save_answer_markdown_output(resp: &crate::rama::AnalyzeQuestionResponse) -> Result<PathBuf, String> {
    let dir = default_outputs_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let now = time::OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let date_display = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );

    let slug: String = resp
        .extracted_question
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let short_slug: String = slug.chars().take(48).collect();
    let final_slug = if short_slug.is_empty() {
        "question".to_string()
    } else {
        short_slug
    };

    let filename = format!("{stamp}_{final_slug}.md");
    let path = dir.join(filename);

    let title = resp.extracted_question.lines().next().unwrap_or("Question");
    let mut md = String::new();
    md.push_str(&format!("# {title}\n\n"));
    md.push_str(&format!("- **Date**: {date_display}\n"));
    md.push_str(&format!("- **Model**: {}\n", resp.model_used));
    md.push_str(&format!("- **Question Type**: {}\n", resp.question_type));
    md.push_str(&format!("- **Confidence**: {}%\n", (resp.confidence * 100.0).round() as i32));
    md.push_str(&format!("- **Processing Time**: {:.0} ms\n\n", resp.processing_time_ms));

    if !resp.choices.is_empty() {
        md.push_str("## Choices\n");
        for c in &resp.choices {
            md.push_str(&format!("- **{}**. {}\n", c.label, c.text));
        }
        md.push('\n');
    }

    md.push_str("## Answer\n");
    if resp.answer.trim().is_empty() {
        md.push_str("_No definite answer returned._\n");
    } else {
        md.push_str(&format!("{}\n", resp.answer));
    }
    if let Some(dc) = &resp.directional_choice {
        md.push_str(&format!("- **Directional Choice**: {dc}\n"));
    }
    if resp.needs_clarification {
        if let Some(cp) = &resp.clarification_prompt {
            md.push_str(&format!("- **Clarification Needed**: {cp}\n"));
        }
    }
    md.push('\n');

    if let Some(steps) = &resp.calculation_steps {
        if !steps.trim().is_empty() {
            md.push_str(&format!("## Calculation\n{steps}\n\n"));
        }
    }
    if let Some(code) = &resp.code_snippet {
        if !code.trim().is_empty() {
            md.push_str(&format!("## Code\n```\n{code}\n```\n\n"));
        }
    }
    md.push_str(&format!("## Explanation\n{}\n", resp.explanation));

    std::fs::write(&path, md).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn save_activation_status_markdown(
    screen_text: &str,
    status_label: &str,
    detail: &str,
) -> Result<PathBuf, String> {
    let dir = default_outputs_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let now = time::OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let date_display = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );

    let slug: String = screen_text
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let short_slug: String = slug.chars().take(48).collect();
    let final_slug = if short_slug.is_empty() {
        "no-solution".to_string()
    } else {
        short_slug
    };

    let path = dir.join(format!("{stamp}_{final_slug}.md"));
    let title = screen_text
        .lines()
        .next()
        .filter(|l| !l.trim().is_empty())
        .unwrap_or("No Readable Question / No Solution");

    let mut md = String::new();
    md.push_str(&format!("# {title}\n\n"));
    md.push_str(&format!("- **Date**: {date_display}\n"));
    md.push_str(&format!("- **Status**: {status_label}\n\n"));
    md.push_str("## Extracted Screen Text\n");
    if screen_text.trim().is_empty() {
        md.push_str("_No readable text extracted from screen._\n\n");
    } else {
        md.push_str(&format!("{screen_text}\n\n"));
    }
    md.push_str(&format!("## Details\n{detail}\n"));

    std::fs::write(&path, md).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn redact_secrets(input: &str) -> String {
    let re = Regex::new(r"(?i)(Bearer\s+[A-Za-z0-9\-_\.=]+|sk-[A-Za-z0-9\-_]+|image_base64['\x22]?\s*:\s*['\x22][^'\x22]+)")
        .expect("valid secret regex");
    re.replace_all(input, "[REDACTED]").to_string()
}

#[cfg(target_os = "windows")]
pub fn dpapi_protect(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut data_in = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut data_out = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &mut data_in,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
        .map_err(|e| format!("CryptProtectData failed: {e}"))?;

        let slice = std::slice::from_raw_parts(data_out.pbData, data_out.cbData as usize);
        let encoded = BASE64.encode(slice);
        let _ = LocalFree(Some(HLOCAL(data_out.pbData as *mut core::ffi::c_void)));
        Ok(encoded)
    }
}

#[cfg(target_os = "windows")]
pub fn dpapi_unprotect(encoded: &str) -> Result<String, String> {
    if encoded.trim().is_empty() {
        return Ok(String::new());
    }
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut raw = BASE64
        .decode(encoded.trim())
        .map_err(|e| format!("Base64 decode failed: {e}"))?;
    let mut data_in = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_mut_ptr(),
    };
    let mut data_out = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &mut data_in,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
        .map_err(|e| format!("CryptUnprotectData failed: {e}"))?;

        let slice = std::slice::from_raw_parts(data_out.pbData, data_out.cbData as usize);
        let text = String::from_utf8_lossy(slice).to_string();
        let _ = LocalFree(Some(HLOCAL(data_out.pbData as *mut core::ffi::c_void)));
        Ok(text)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_protect(plaintext: &str) -> Result<String, String> {
    Ok(BASE64.encode(plaintext.as_bytes()))
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_unprotect(encoded: &str) -> Result<String, String> {
    let raw = BASE64.decode(encoded).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&raw).to_string())
}

pub fn load_settings(path: Option<&PathBuf>) -> MaharshiSettings {
    let target = path.cloned().unwrap_or_else(default_config_path);
    if !target.exists() {
        let defaults = MaharshiSettings::default();
        let _ = save_settings(&defaults, Some(&target));
        return defaults;
    }

    match std::fs::read_to_string(&target) {
        Ok(json) => {
            let clean = json.trim_start_matches('\u{feff}');
            let mut settings: MaharshiSettings =
                serde_json::from_str(clean).unwrap_or_default();
            settings.normalize();
            if !settings.encrypted_client_token.is_empty() {
                settings.client_token =
                    dpapi_unprotect(&settings.encrypted_client_token).unwrap_or_default();
            }
            settings
        }
        Err(_) => MaharshiSettings::default(),
    }
}

pub fn save_settings(settings: &MaharshiSettings, path: Option<&PathBuf>) -> Result<(), String> {
    let mut copy = settings.clone();
    copy.normalize();
    if !copy.client_token.is_empty() {
        copy.encrypted_client_token = dpapi_protect(&copy.client_token)?;
    } else if copy.encrypted_client_token.is_empty() {
        copy.encrypted_client_token.clear();
    }

    let target = path.cloned().unwrap_or_else(default_config_path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
    std::fs::write(&target, json).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_maharshi_requirements() {
        let s = MaharshiSettings::default();
        assert_eq!(s.center_x, 500);
        assert_eq!(s.center_y, 465);
        assert_eq!(s.width_cm, 2.0);
        assert_eq!(s.height_cm, 2.0);
        assert_eq!(s.activation_duration_seconds, 2.0);
    }

    #[test]
    fn dpapi_roundtrip_and_persist() {
        let dir = std::env::temp_dir().join(format!("maharshi_cfg_{}", uuid::Uuid::new_v4()));
        let cfg_path = dir.join("maharshi_config.json");

        let mut s = MaharshiSettings::default();
        s.center_x = 640;
        s.client_token = "mhr_secret_client_token_123".to_string();
        save_settings(&s, Some(&cfg_path)).unwrap();

        let disk_json = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(!disk_json.contains("mhr_secret_client_token_123"));

        let loaded = load_settings(Some(&cfg_path));
        assert_eq!(loaded.center_x, 640);
        assert_eq!(loaded.client_token, "mhr_secret_client_token_123");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_secrets_scrubs_keys() {
        let msg = "Authorization: Bearer sk-proj-abc123xyz";
        let scrubbed = redact_secrets(msg);
        assert!(!scrubbed.contains("sk-proj-abc123xyz"));
        assert!(scrubbed.contains("[REDACTED]"));
    }
}
