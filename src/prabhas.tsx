import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface PixelRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface MonitorDisplayInfo {
  device_name: string;
  bounds: PixelRect;
  dpi_x: number;
  dpi_y: number;
  scale_factor: number;
  is_primary: boolean;
}

export interface MaharshiSettings {
  centerX: number;
  centerY: number;
  widthCm: number;
  heightCm: number;
  activationDurationSeconds: number;
  selectedMonitorDevice: string;
  cloudEndpoint: string;
  autoStartMonitoring: boolean;
  screenCaptureAuthorized: boolean;
  enableDirectionalCursorMove: boolean;
  requestTimeoutSeconds: number;
  diagnosticLoggingEnabled: boolean;
  encryptedClientToken: string;
  clientToken?: string;
}

export interface StatusSnapshot {
  state:
    | 'INACTIVE'
    | 'DWELLING'
    | 'ACTIVATED'
    | 'PROCESSING'
    | 'RESULT_READY'
    | 'CANCELLED'
    | 'EMERGENCY_STOPPED';
  monitoringEnabled: boolean;
  dwellProgress: number;
  cursorX: number;
  cursorY: number;
  activeMonitor: MonitorDisplayInfo;
  activationBounds: PixelRect;
  lastError: string | null;
}

export interface ChoiceItem {
  label: string;
  text: string;
}

export interface AnalyzeQuestionResponse {
  status: string;
  request_id?: string | null;
  question_type: string;
  extracted_question: string;
  choices: ChoiceItem[];
  answer: string;
  directional_choice?: string | null;
  explanation: string;
  confidence: number;
  ocr_confidence: number;
  ocr_status: string;
  processing_time_ms: number;
  model_used: string;
  needs_clarification: boolean;
  clarification_prompt?: string | null;
}

export interface DashboardSnapshot {
  settings: MaharshiSettings;
  status: StatusSnapshot;
  monitors: MonitorDisplayInfo[];
  lastResult: AnalyzeQuestionResponse | null;
}

export interface CloudHealthResponse {
  status: string;
  service: string;
  version: string;
  database_ok: boolean;
  ai_provider: {
    provider?: string;
    configured?: boolean;
    active_model?: string;
  };
}

type TabKey = 'dashboard' | 'activation' | 'privacy' | 'ai';

export function MaharshiDashboard() {
  const [tab, setTab] = useState<TabKey>('dashboard');
  const [snapshot, setSnapshot] = useState<DashboardSnapshot | null>(null);
  const [form, setForm] = useState<MaharshiSettings | null>(null);
  const [health, setHealth] = useState<CloudHealthResponse | null>(null);
  const [healthError, setHealthError] = useState<string | null>(null);
  const [saveNotice, setSaveNotice] = useState<string | null>(null);

  useEffect(() => {
    invoke<DashboardSnapshot>('get_dashboard_state')
      .then((data) => {
        setSnapshot(data);
        setForm(data.settings);
      })
      .catch(() => {});

    const unlistenStatus = listen<StatusSnapshot>('maharshi://status', (event) => {
      setSnapshot((prev) => (prev ? { ...prev, status: event.payload } : prev));
    });

    const unlistenResult = listen<AnalyzeQuestionResponse>('maharshi://result', (event) => {
      setSnapshot((prev) => (prev ? { ...prev, lastResult: event.payload } : prev));
    });

    return () => {
      unlistenStatus.then((f) => f());
      unlistenResult.then((f) => f());
    };
  }, []);

  const handleSaveSettings = async () => {
    if (!form) return;
    setSaveNotice(null);
    try {
      const updated = await invoke<MaharshiSettings>('save_maharshi_settings', {
        newSettings: form,
      });
      setForm(updated);
      setSnapshot((prev) => (prev ? { ...prev, settings: updated } : prev));
      setSaveNotice('Settings saved to %LocalAppData%\\MAHARSHI\\maharshi_config.json');
    } catch (err) {
      setSaveNotice(`Save failed: ${String(err)}`);
    }
  };

  const handleCheckHealth = async () => {
    setHealthError(null);
    try {
      const res = await invoke<CloudHealthResponse>('check_cloud_health');
      setHealth(res);
    } catch (err) {
      setHealth(null);
      setHealthError(String(err));
    }
  };

  if (!snapshot || !form) {
    return (
      <div className="maharshi-shell">
        <div className="card">Loading MAHARSHI...</div>
      </div>
    );
  }

  const { status, monitors, lastResult } = snapshot;
  const pct = Math.round(status.dwellProgress * 100);

  const optionByLabel = (lbl: string) =>
    lastResult?.choices.find((c) => c.label.toUpperCase() === lbl)?.text ?? '';

  return (
    <div className="maharshi-shell">
      <header className="maharshi-header">
        <div className="maharshi-title">
          <h1>MAHARSHI</h1>
          <p>Cloud-First, Mouse-Dwell-Activated OS-Level AI Learning Assistant (Local OCR • OpenAI Cloud)</p>
        </div>
        <div className="maharshi-actions">
          {status.monitoringEnabled ? (
            <button
              className="btn btn-warning"
              onClick={() => invoke('stop_monitoring')}
            >
              Stop Monitoring
            </button>
          ) : (
            <button
              className="btn btn-primary"
              onClick={() => invoke('start_monitoring')}
            >
              Start Monitoring
            </button>
          )}
          <button
            className="btn btn-danger"
            onClick={() => invoke('emergency_stop')}
          >
            Emergency Stop
          </button>
        </div>
      </header>

      <nav className="tabs">
        <button className={`tab ${tab === 'dashboard' ? 'active' : ''}`} onClick={() => setTab('dashboard')}>
          Dashboard &amp; Answer
        </button>
        <button className={`tab ${tab === 'activation' ? 'active' : ''}`} onClick={() => setTab('activation')}>
          Activation Settings
        </button>
        <button className={`tab ${tab === 'privacy' ? 'active' : ''}`} onClick={() => setTab('privacy')}>
          Privacy Settings
        </button>
        <button className={`tab ${tab === 'ai' ? 'active' : ''}`} onClick={() => setTab('ai')}>
          AI &amp; Cloud Settings
        </button>
      </nav>

      {status.lastError && <div className="error-banner">{status.lastError}</div>}

      {tab === 'dashboard' && (
        <div className="grid-2">
          <section className="card">
            <h2>Live Monitoring Status</h2>
            <div className="stat-row">
              <span>State</span>
              <span className={`badge ${status.state === 'EMERGENCY_STOPPED' ? 'badge-err' : status.monitoringEnabled ? 'badge-ok' : 'badge-idle'}`}>
                {status.state}
              </span>
            </div>
            <div className="stat-row">
              <span>Cursor Position</span>
              <span>({status.cursorX}, {status.cursorY})</span>
            </div>
            <div className="stat-row">
              <span>Active Monitor</span>
              <span>{status.activeMonitor.device_name} ({Math.round(status.activeMonitor.scale_factor * 100)}% DPI {status.activeMonitor.dpi_x})</span>
            </div>
            <div className="stat-row">
              <span>Activation Box (px)</span>
              <span>
                [{status.activationBounds.left}, {status.activationBounds.top}] → [{status.activationBounds.right}, {status.activationBounds.bottom}]
              </span>
            </div>
            <div className="stat-row">
              <span>Screen Capture Auth</span>
              <span className={`badge ${form.screenCaptureAuthorized ? 'badge-ok' : 'badge-warn'}`}>
                {form.screenCaptureAuthorized ? 'AUTHORIZED' : 'DISABLED'}
              </span>
            </div>
            <div className="progress-track">
              <div className="progress-fill" style={{ width: `${pct}%` }} />
            </div>
          </section>

          <section className="card">
            <h2>Answer &amp; Directional Quadrant</h2>
            {lastResult ? (
              <>
                <div className="stat-row">
                  <span>Question ({lastResult.question_type})</span>
                  <span>{lastResult.ocr_status} • {lastResult.processing_time_ms.toFixed(0)} ms</span>
                </div>
                <p style={{ fontSize: 13 }}>{lastResult.extracted_question}</p>
                {lastResult.needs_clarification && lastResult.clarification_prompt && (
                  <div className="error-banner">{lastResult.clarification_prompt}</div>
                )}
                <div className="stat-row">
                  <strong>Correct Answer: {lastResult.answer || 'N/A'}</strong>
                  <span>Confidence: {Math.round(lastResult.confidence * 100)}%</span>
                </div>
                <p style={{ fontSize: 13, color: '#cbd5e1' }}>{lastResult.explanation}</p>
                <div className="quadrant-grid">
                  {(['A', 'B', 'C', 'D'] as const).map((lbl, idx) => {
                    const pos = ['Top-left', 'Top-right', 'Bottom-left', 'Bottom-right'][idx];
                    const selected = lastResult.directional_choice?.toUpperCase() === lbl;
                    return (
                      <div key={lbl} className={`quadrant-cell ${selected ? 'selected' : ''}`}>
                        <strong>{lbl} — {pos}</strong>
                        <div style={{ marginTop: 4, color: '#93a3c7' }}>{optionByLabel(lbl) || '—'}</div>
                      </div>
                    );
                  })}
                </div>
              </>
            ) : (
              <p style={{ fontSize: 13, color: '#93a3c7' }}>
                Hover the cursor inside the configured 2 cm × 2 cm activation square for {form.activationDurationSeconds.toFixed(1)}s to capture locally via Windows OCR and analyze via OpenAI.
              </p>
            )}
          </section>
        </div>
      )}

      {tab === 'activation' && (
        <section className="card">
          <h2>Activation &amp; DPI Calibration</h2>
          <div className="form-grid">
            <div className="field">
              <label>Center X (px)</label>
              <input
                type="number"
                value={form.centerX}
                onChange={(e) => setForm({ ...form, centerX: Number(e.target.value) })}
              />
            </div>
            <div className="field">
              <label>Center Y (px)</label>
              <input
                type="number"
                value={form.centerY}
                onChange={(e) => setForm({ ...form, centerY: Number(e.target.value) })}
              />
            </div>
            <div className="field">
              <label>Activation Width (cm)</label>
              <input
                type="number"
                step="0.1"
                value={form.widthCm}
                onChange={(e) => setForm({ ...form, widthCm: Number(e.target.value) })}
              />
            </div>
            <div className="field">
              <label>Activation Height (cm)</label>
              <input
                type="number"
                step="0.1"
                value={form.heightCm}
                onChange={(e) => setForm({ ...form, heightCm: Number(e.target.value) })}
              />
            </div>
            <div className="field">
              <label>Dwell Duration (seconds)</label>
              <input
                type="number"
                step="0.1"
                value={form.activationDurationSeconds}
                onChange={(e) => setForm({ ...form, activationDurationSeconds: Number(e.target.value) })}
              />
            </div>
            <div className="field">
              <label>Target Monitor</label>
              <select
                value={form.selectedMonitorDevice}
                onChange={(e) => setForm({ ...form, selectedMonitorDevice: e.target.value })}
              >
                <option value="AUTO">AUTO (Follow Cursor Monitor)</option>
                {monitors.map((m) => (
                  <option key={m.device_name} value={m.device_name}>
                    {m.device_name} ({m.bounds.right - m.bounds.left}×{m.bounds.bottom - m.bounds.top} @ {m.dpi_x} DPI)
                  </option>
                ))}
              </select>
            </div>
          </div>
          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={form.autoStartMonitoring}
              onChange={(e) => setForm({ ...form, autoStartMonitoring: e.target.checked })}
            />
            Automatically start mouse-dwell monitoring on launch
          </label>
          <button className="btn btn-primary" onClick={handleSaveSettings}>
            Save Activation Settings
          </button>
          {saveNotice && <p style={{ fontSize: 12, color: '#4ade80' }}>{saveNotice}</p>}
        </section>
      )}

      {tab === 'privacy' && (
        <section className="card">
          <h2>Privacy &amp; OS-Level Capture Controls</h2>
          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={form.screenCaptureAuthorized}
              onChange={(e) => setForm({ ...form, screenCaptureAuthorized: e.target.checked })}
            />
            Authorize Screen Capture (ON/OFF) — local in-memory OCR only; screenshots are NEVER uploaded
          </label>
          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={form.enableDirectionalCursorMove}
              onChange={(e) => setForm({ ...form, enableDirectionalCursorMove: e.target.checked })}
            />
            Enable Directional Quadrant Cursor Pointer (A/B/C/D without clicking or typing)
          </label>
          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={form.diagnosticLoggingEnabled}
              onChange={(e) => setForm({ ...form, diagnosticLoggingEnabled: e.target.checked })}
            />
            Enable Diagnostic Text Logging (raw screenshots are never logged)
          </label>
          <div style={{ display: 'flex', gap: 10, marginTop: 12 }}>
            <button className="btn btn-primary" onClick={handleSaveSettings}>
              Save Privacy Settings
            </button>
            <button className="btn" onClick={() => invoke('clear_session_data')}>
              Clear Temporary Session Data
            </button>
          </div>
          {saveNotice && <p style={{ fontSize: 12, color: '#4ade80' }}>{saveNotice}</p>}
        </section>
      )}

      {tab === 'ai' && (
        <section className="card">
          <h2>Cloud Backend &amp; Official OpenAI Settings</h2>
          <div className="form-grid">
            <div className="field">
              <label>MAHARSHI Cloud Endpoint (HTTPS)</label>
              <input
                type="text"
                value={form.cloudEndpoint}
                onChange={(e) => setForm({ ...form, cloudEndpoint: e.target.value })}
              />
            </div>
            <div className="field">
              <label>Client Auth Token (DPAPI Protected)</label>
              <input
                type="password"
                placeholder="Optional Bearer token"
                value={form.clientToken ?? ''}
                onChange={(e) => setForm({ ...form, clientToken: e.target.value })}
              />
            </div>
            <div className="field">
              <label>Request Timeout (seconds)</label>
              <input
                type="number"
                value={form.requestTimeoutSeconds}
                onChange={(e) => setForm({ ...form, requestTimeoutSeconds: Number(e.target.value) })}
              />
            </div>
          </div>
          <div style={{ display: 'flex', gap: 10, marginTop: 12 }}>
            <button className="btn btn-primary" onClick={handleSaveSettings}>
              Save Cloud Settings
            </button>
            <button className="btn" onClick={handleCheckHealth}>
              Test Cloud Connection
            </button>
          </div>
          {health && (
            <div style={{ marginTop: 12, fontSize: 13 }}>
              Status: <strong>{health.status}</strong> | Provider: <strong>{health.ai_provider.provider ?? 'openai'}</strong> | Remote Model: <strong>{health.ai_provider.active_model ?? 'N/A'}</strong> | DB OK: <strong>{String(health.database_ok)}</strong>
            </div>
          )}
          {healthError && <div className="error-banner" style={{ marginTop: 12 }}>{healthError}</div>}
          {saveNotice && <p style={{ fontSize: 12, color: '#4ade80' }}>{saveNotice}</p>}
        </section>
      )}
    </div>
  );
}
