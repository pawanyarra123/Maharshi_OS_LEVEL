//! MAHARSHI Core Library
//!
//! Cloud-first, mouse-dwell-activated, OS-level AI learning assistant for Windows.
//! Reuses ThukiWin's Tauri v2 + Win32 GDI capture & tray foundation while replacing
//! keyboard hooks, floating overlays, and local Ollama with:
//! - Global mouse-dwell activation (`Leo` + `Jailer`)
//! - In-memory GDI BitBlt capture + local Windows OCR (`Rama` + `Kalki`)
//! - Text-only HTTPS inference via FastAPI + OpenAI (`RamaClient`)
//! - Directional quadrant cursor pointer (`Bheem`)
//! - DPAPI-protected configuration (`Sita`)

pub mod bheem;
pub mod jailer;
pub mod kalki;
pub mod leo;
pub mod rama;
pub mod sita;

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, RunEvent,
};
use tokio_util::sync::CancellationToken;

use crate::jailer::{compute_activation_bounds, MonitorDisplayInfo, PixelRect};
use crate::leo::{ActivationState, DwellTickOutcome, Leo};
use crate::rama::{AnalyzeQuestionResponse, CloudHealthResponse, QuestionAnalyzeRequest, RamaClient};
use crate::sita::MaharshiSettings;

const EVENT_STATUS: &str = "maharshi://status";
const EVENT_RESULT: &str = "maharshi://result";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSnapshot {
    pub state: ActivationState,
    pub monitoring_enabled: bool,
    pub dwell_progress: f64,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub active_monitor: MonitorDisplayInfo,
    pub activation_bounds: PixelRect,
    pub last_error: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    pub settings: MaharshiSettings,
    pub status: StatusSnapshot,
    pub monitors: Vec<MonitorDisplayInfo>,
    pub last_result: Option<AnalyzeQuestionResponse>,
}

pub struct MaharshiState {
    pub settings: RwLock<MaharshiSettings>,
    pub leo: Arc<Leo>,
    pub active_cancel: Mutex<Option<CancellationToken>>,
    pub last_result: RwLock<Option<AnalyzeQuestionResponse>>,
    pub last_error: RwLock<Option<String>>,
}

impl MaharshiState {
    pub fn new(initial: MaharshiSettings) -> Self {
        let leo = Arc::new(Leo::new(initial.activation_duration_seconds));
        Self {
            settings: RwLock::new(initial),
            leo,
            active_cancel: Mutex::new(None),
            last_result: RwLock::new(None),
            last_error: RwLock::new(None),
        }
    }

    pub fn cancel_active_request(&self) {
        if let Some(tok) = self.active_cancel.lock().take() {
            tok.cancel();
        }
    }

    pub fn build_status_snapshot(&self) -> StatusSnapshot {
        let cfg = self.settings.read().clone();
        #[cfg(target_os = "windows")]
        let (cx, cy) = bheem::get_cursor_pos();
        #[cfg(not(target_os = "windows"))]
        let (cx, cy) = (0, 0);

        #[cfg(target_os = "windows")]
        let active_monitor = jailer::resolve_target_monitor(&cfg.selected_monitor_device, cx, cy);
        #[cfg(not(target_os = "windows"))]
        let active_monitor = MonitorDisplayInfo {
            device_name: "PRIMARY".to_string(),
            bounds: PixelRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
            is_primary: true,
        };

        let activation_bounds = compute_activation_bounds(
            cfg.center_x,
            cfg.center_y,
            cfg.width_cm,
            cfg.height_cm,
            active_monitor.dpi_x as f64,
            active_monitor.dpi_y as f64,
        );

        StatusSnapshot {
            state: self.leo.state(),
            monitoring_enabled: self.leo.is_monitoring_enabled(),
            dwell_progress: self.leo.dwell_progress(),
            cursor_x: cx,
            cursor_y: cy,
            active_monitor,
            activation_bounds,
            last_error: self.last_error.read().clone(),
        }
    }
}

#[cfg(target_os = "windows")]
fn exclude_main_window_from_capture(app_handle: &tauri::AppHandle) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY,
    };
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x00000011;
    if let Some(win) = app_handle.get_webview_window("main") {
        if let Ok(hwnd) = win.hwnd() {
            unsafe {
                let _ = SetWindowDisplayAffinity(hwnd, WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE));
            }
        }
    }
}

fn spawn_dwell_monitor_loop(app_handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        // 100 ms interval keeps idle/monitoring CPU well below 1% while maintaining 0.1s dwell precision
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        let mut last_emitted_progress = -1.0_f64;
        let mut last_emitted_state = ActivationState::Inactive;

        loop {
            interval.tick().await;
            let state = app_handle.state::<Arc<MaharshiState>>();

            // Fast cursor check before doing any monitor/status work when monitoring is off
            if !state.leo.is_monitoring_enabled() {
                if last_emitted_state != state.leo.state() {
                    last_emitted_state = state.leo.state();
                    let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
                }
                continue;
            }

            let status = state.build_status_snapshot();
            let inside = status
                .activation_bounds
                .contains(status.cursor_x, status.cursor_y);

            let outcome = state.leo.evaluate_at(inside, Instant::now());

            match outcome {
                DwellTickOutcome::TriggerActivation { epoch } => {
                    handle_activation_trigger(app_handle.clone(), state.inner().clone(), epoch, status.clone());
                }
                DwellTickOutcome::CancelProcessing { .. } => {
                    state.cancel_active_request();
                }
                DwellTickOutcome::StateChanged(_) | DwellTickOutcome::None => {}
            }

            let cur_state = state.leo.state();
            let cur_prog = state.leo.dwell_progress();
            if cur_state != last_emitted_state || (cur_prog - last_emitted_progress).abs() >= 0.15 {
                last_emitted_state = cur_state;
                last_emitted_progress = cur_prog;
                let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
            }
        }
    });
}

fn handle_activation_trigger(
    app_handle: tauri::AppHandle,
    state: Arc<MaharshiState>,
    epoch: u64,
    snapshot: StatusSnapshot,
) {
    let cfg = state.settings.read().clone();
    if !cfg.screen_capture_authorized {
        *state.last_error.write() =
            Some("Screen capture authorization is OFF. Enable it in Privacy Settings.".to_string());
        let _ = state.leo.mark_cancelled(epoch);
        let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
        return;
    }

    *state.last_error.write() = None;
    state.cancel_active_request();

    let cancel_token = CancellationToken::new();
    *state.active_cancel.lock() = Some(cancel_token.clone());

    if !state.leo.mark_processing(epoch) {
        return;
    }
    let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());

    tauri::async_runtime::spawn(async move {
        #[cfg(target_os = "windows")]
        let self_hwnd_raw: Option<isize> = {
            exclude_main_window_from_capture(&app_handle);
            app_handle
                .get_webview_window("main")
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0 as isize)
        };

        let monitor_bounds = snapshot.active_monitor.bounds;
        let monitor_dpi = snapshot.active_monitor.dpi_x;
        let cursor_x = snapshot.cursor_x;
        let cursor_y = snapshot.cursor_y;

        #[cfg(target_os = "windows")]
        let capture_bounds = jailer::resolve_capture_bounds(
            cursor_x,
            cursor_y,
            monitor_bounds,
            self_hwnd_raw,
        );

        #[cfg(target_os = "windows")]
        let img_res = tokio::task::spawn_blocking(move || rama::capture_window_jpeg_base64(capture_bounds))
            .await
            .map_err(|e| format!("Capture task panicked: {e}"))
            .and_then(|r| r);

        #[cfg(not(target_os = "windows"))]
        let img_res: Result<String, String> =
            Err("Windows OS screen capture is only supported on Windows".to_string());

        if cancel_token.is_cancelled() || state.leo.current_epoch() != epoch {
            return;
        }

        let mut image_b64 = match img_res {
            Ok(data) => data,
            Err(err) => {
                let _ = sita::save_activation_status_markdown("", "capture_error", &err);
                *state.last_error.write() = Some(err);
                let _ = state.leo.mark_cancelled(epoch);
                let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
                return;
            }
        };

        let request_id = uuid::Uuid::new_v4().to_string();
        let req_payload = QuestionAnalyzeRequest {
            question_text: None,
            image_base64: Some(image_b64.clone()),
            options: std::collections::HashMap::new(),
            ocr_confidence: 1.0,
            request_id,
            cursor_x,
            cursor_y,
            monitor_dpi,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
        };

        // Release local copy immediately after building request
        unsafe { image_b64.as_bytes_mut().fill(0); }
        drop(image_b64);

        let client = RamaClient::new(cfg.request_timeout_seconds);
        let analysis = client
            .analyze_question(
                &cfg.cloud_endpoint,
                &cfg.client_token,
                &req_payload,
                cancel_token.clone(),
            )
            .await;

        if cancel_token.is_cancelled() || state.leo.current_epoch() != epoch {
            return;
        }

        match analysis {
            Ok(resp) => {
                if !state.leo.mark_result_ready(epoch) {
                    return;
                }
                *state.last_result.write() = Some(resp.clone());
                *state.last_error.write() = None;
                let _ = sita::save_answer_markdown_output(&resp);
                let _ = app_handle.emit(EVENT_RESULT, &resp);
                let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());

                #[cfg(target_os = "windows")]
                if cfg.enable_directional_cursor_move {
                    let uncertain = resp.needs_clarification
                        || resp.status == "clarification_needed"
                        || resp.answer.trim().is_empty()
                        || resp.confidence < 0.45;
                    if !uncertain {
                        if let Some(choice) = resp.directional_choice.as_deref() {
                            let _ = bheem::move_cursor_smoothly_to_quadrant(
                                Some(choice),
                                monitor_bounds,
                                cancel_token,
                            )
                            .await;
                        } else {
                            bheem::move_cursor_uncertain_loop(cancel_token).await;
                        }
                    } else {
                        bheem::move_cursor_uncertain_loop(cancel_token).await;
                    }
                }
            }
            Err(err) => {
                let _ = sita::save_activation_status_markdown(
                    "",
                    "no_solution_or_error",
                    &err,
                );
                *state.last_error.write() = Some(err);
                let _ = state.leo.mark_cancelled(epoch);
                let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
            }
        }
    });
}

// ─── Tauri Commands ──────────────────────────────────────────────────────────

#[tauri::command]
fn get_dashboard_state(state: tauri::State<Arc<MaharshiState>>) -> DashboardSnapshot {
    #[cfg(target_os = "windows")]
    let monitors = jailer::get_all_monitors();
    #[cfg(not(target_os = "windows"))]
    let monitors = Vec::new();

    DashboardSnapshot {
        settings: state.settings.read().clone(),
        status: state.build_status_snapshot(),
        monitors,
        last_result: state.last_result.read().clone(),
    }
}

#[tauri::command]
fn save_maharshi_settings(
    app_handle: tauri::AppHandle,
    state: tauri::State<Arc<MaharshiState>>,
    mut new_settings: MaharshiSettings,
) -> Result<MaharshiSettings, String> {
    new_settings.normalize();
    {
        let current = state.settings.read();
        if new_settings.client_token.is_empty() && !current.client_token.is_empty() {
            new_settings.client_token = current.client_token.clone();
        }
    }
    sita::save_settings(&new_settings, None)?;
    state
        .leo
        .update_duration(new_settings.activation_duration_seconds);
    *state.settings.write() = new_settings.clone();
    let _ = app_handle.emit(EVENT_STATUS, state.build_status_snapshot());
    Ok(new_settings)
}

#[tauri::command]
fn start_monitoring(app_handle: tauri::AppHandle, state: tauri::State<Arc<MaharshiState>>) -> StatusSnapshot {
    state.leo.reset_emergency_stop();
    state.leo.start_monitoring();
    *state.last_error.write() = None;
    let snap = state.build_status_snapshot();
    let _ = app_handle.emit(EVENT_STATUS, &snap);
    snap
}

#[tauri::command]
fn stop_monitoring(app_handle: tauri::AppHandle, state: tauri::State<Arc<MaharshiState>>) -> StatusSnapshot {
    state.cancel_active_request();
    let _ = state.leo.stop_monitoring();
    let snap = state.build_status_snapshot();
    let _ = app_handle.emit(EVENT_STATUS, &snap);
    snap
}

#[tauri::command]
fn emergency_stop(app_handle: tauri::AppHandle, state: tauri::State<Arc<MaharshiState>>) -> StatusSnapshot {
    state.cancel_active_request();
    let _ = state.leo.emergency_stop();
    *state.last_error.write() = Some("Emergency Stop activated. All monitoring halted.".to_string());
    let snap = state.build_status_snapshot();
    let _ = app_handle.emit(EVENT_STATUS, &snap);
    snap
}

#[tauri::command]
fn clear_session_data(app_handle: tauri::AppHandle, state: tauri::State<Arc<MaharshiState>>) -> StatusSnapshot {
    *state.last_result.write() = None;
    *state.last_error.write() = None;
    let snap = state.build_status_snapshot();
    let _ = app_handle.emit(EVENT_STATUS, &snap);
    snap
}

#[tauri::command]
async fn check_cloud_health(state: tauri::State<'_, Arc<MaharshiState>>) -> Result<CloudHealthResponse, String> {
    let (endpoint, timeout) = {
        let cfg = state.settings.read();
        (cfg.cloud_endpoint.clone(), cfg.request_timeout_seconds)
    };
    let client = RamaClient::new(timeout);
    client.check_health(&endpoint).await
}

pub fn run() {
    #[cfg(target_os = "windows")]
    jailer::enable_per_monitor_v2_dpi_awareness();

    let initial_settings = sita::load_settings(None);
    let auto_start = initial_settings.auto_start_monitoring;
    let state = Arc::new(MaharshiState::new(initial_settings));

    if auto_start {
        state.leo.start_monitoring();
    }

    tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            #[cfg(target_os = "windows")]
            exclude_main_window_from_capture(app.handle());

            if auto_start {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_skip_taskbar(true);
                    let _ = w.hide();
                }
            }
            let show_item = MenuItem::with_id(app, "show", "Open MAHARSHI", true, None::<&str>)?;
            let toggle_item =
                MenuItem::with_id(app, "toggle", "Start / Stop Monitoring", true, None::<&str>)?;
            let estop_item =
                MenuItem::with_id(app, "estop", "Emergency Stop", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let tray_menu =
                Menu::with_items(app, &[&show_item, &toggle_item, &estop_item, &quit_item])?;

            let tray_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))
                .expect("Failed to load tray icon");

            let _tray = TrayIconBuilder::new()
                .icon(tray_icon)
                .tooltip("MAHARSHI — AI Learning Assistant")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.set_skip_taskbar(false);
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "toggle" => {
                        let st = app.state::<Arc<MaharshiState>>();
                        if st.leo.is_monitoring_enabled() {
                            st.cancel_active_request();
                            st.leo.stop_monitoring();
                        } else {
                            st.leo.reset_emergency_stop();
                            st.leo.start_monitoring();
                        }
                        let _ = app.emit(EVENT_STATUS, st.build_status_snapshot());
                    }
                    "estop" => {
                        let st = app.state::<Arc<MaharshiState>>();
                        st.cancel_active_request();
                        st.leo.emergency_stop();
                        let _ = app.emit(EVENT_STATUS, st.build_status_snapshot());
                    }
                    "quit" => {
                        let st = app.state::<Arc<MaharshiState>>();
                        st.cancel_active_request();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            let _ = w.set_skip_taskbar(false);
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;

            spawn_dwell_monitor_loop(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard_state,
            save_maharshi_settings,
            start_monitoring,
            stop_monitoring,
            emergency_stop,
            clear_session_data,
            check_cloud_health,
        ])
        .build(tauri::generate_context!())
        .expect("error while building MAHARSHI application")
        .run(|app_handle, event| {
            if let RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } = event
            {
                if label == "main" {
                    // Hide to system tray instead of exiting so background dwell monitoring continues
                    api.prevent_close();
                    if let Some(win) = app_handle.get_webview_window("main") {
                        let _ = win.set_skip_taskbar(true);
                        let _ = win.hide();
                    }
                }
            }
        });
}
