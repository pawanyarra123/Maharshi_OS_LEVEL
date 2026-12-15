# MAHARSHI — Architecture, Audit, Security & Deployment Guide

## 1. ThukiWin Source Audit & Transformation Report

| Component | Original ThukiWin Implementation | Decision & MAHARSHI Replacement |
|---|---|---|
| Desktop Screen Capture | `windows_screenshot.rs`, `screenshot.rs` (GDI `BitBlt` + PNG disk save/base64) | **Reused & Modified** in `rama.rs` — `BitBlt` scoped to target monitor, strictly in-memory, `WDA_EXCLUDEFROMCAPTURE` on MAHARSHI window, pixel buffer zeroed after local OCR. |
| Mouse Monitoring & Activation | `windows_activator.rs` (`WH_KEYBOARD_LL` double-tap Ctrl) & `computer_control.rs` (`SendInput`) | **Replaced / Removed** — replaced with `leo.rs` (7-state dwell engine) + `bheem.rs` (`GetCursorPos` + optional directional quadrant cursor pointer `A/B/C/D`); removed all click/key simulation. |
| Monitor & DPI Detection | `lib.rs` (`available_monitors()`) & `context.rs` | **Reused & Extended** in `jailer.rs` — PerMonitorV2 DPI awareness, `GetDpiForMonitor`, `EnumDisplayMonitors`, physical cm-to-px conversion (`2.0 cm × 2.0 cm`, default `X=500, Y=465`). |
| Overlay / Window | `lib.rs` + `windows_focus.rs` + `App.tsx` (always-on-top spotlight/minibar) | **Modified** — converted to a standard MAHARSHI desktop window (`alwaysOnTop: false`, hide-on-close to system tray) with no floating popups/toasts. |
| AI Inference | `commands.rs` (Ollama) + `providers/*` (Ollama/OpenAI/Anthropic) | **Removed & Replaced** — removed Ollama/Anthropic/local models; added `kalki.rs` + `Windows.Media.Ocr` local OCR and `cloud/` FastAPI + PostgreSQL + official OpenAI SDK (`AsyncOpenAI`) backend. |
| Configuration | `config/*` (TOML) + `database.rs` (SQLite) | **Modified** in `sita.rs` — `%LocalAppData%\MAHARSHI\maharshi_config.json` with Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) for optional client bearer token. |
| Packaging | `Cargo.toml` (`thuki`), `tauri.conf.json` (`ThukiWin`) | **Modified** — `maharshi.exe`, product `MAHARSHI`, NSIS Windows x64 installer + portable executable + SHA-256 checksum. |

## 2. Privacy & Security Guarantees

1. **No Screenshot Uploads**: Raw screen captures remain in RAM only for local `Windows.Media.Ocr.OcrEngine` extraction, are immediately zeroed (`bgra_pixels.fill(0)`), and are never written to disk, logged, or transmitted. The cloud endpoint `POST /api/v1/question/analyze` enforces `ConfigDict(extra="forbid")` and rejects any `image_base64` field.
2. **Official OpenAI API Only**: The Windows client never embeds or stores `OPENAI_API_KEY`. All OpenAI calls happen on the FastAPI backend via `OPENAI_API_KEY`, `OPENAI_BASE_URL`, and `OPENAI_MODEL` environment variables.
3. **Explicit Controls**: `Authorize Screen Capture (ON/OFF)`, `Stop Monitoring`, `Emergency Stop`, and `Clear Temporary Session Data`.
4. **HTTPS Enforcement**: `rama.rs` rejects non-HTTPS remote endpoints (`http://localhost` / `http://127.0.0.1` permitted only for local development).

## 3. Cloud Backend Deployment (Railway + PostgreSQL)

1. Deploy `cloud/` using `cloud/Dockerfile` or `cloud/railway.toml`.
2. Set environment variables in Railway:
   - `OPENAI_API_KEY` (required)
   - `OPENAI_BASE_URL=https://api.openai.com/v1`
   - `OPENAI_MODEL=gpt-4o-mini` (switchable remotely without rebuilding `maharshi.exe`)
   - `DATABASE_URL` (Railway PostgreSQL connection string)
   - `MAHARSHI_API_KEYS` (comma-separated client bearer tokens)
   - `REQUIRE_HTTPS=true`
3. Verify health at `GET /api/v1/health`.

## 4. Windows Installation & Runtime Notes

- **Target**: Windows 10 x64 and Windows 11 x64.
- **No Python, Node.js, or Ollama required** on the user's machine.
- **WebView2**: Tauri v2 uses Microsoft Edge WebView2 (pre-installed on Windows 11 and most Windows 10 systems; the NSIS installer automatically bootstraps WebView2 if missing).
- **Configuration**: Stored at `%LocalAppData%\MAHARSHI\maharshi_config.json` and preserved across upgrades/uninstalls.
