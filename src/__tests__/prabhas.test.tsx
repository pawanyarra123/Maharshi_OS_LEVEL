import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MaharshiDashboard } from '../prabhas';

const mockInvoke = vi.fn((..._args: unknown[]): Promise<unknown> => Promise.resolve({}));
const mockListen = vi.fn((..._args: unknown[]) => Promise.resolve(() => {}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
  listen: (...args: unknown[]) => mockListen(...args),
}));

const sampleDashboard = {
  settings: {
    centerX: 500,
    centerY: 465,
    widthCm: 2.0,
    heightCm: 2.0,
    activationDurationSeconds: 2.0,
    selectedMonitorDevice: 'AUTO',
    cloudEndpoint: 'https://maharshi-cloud.up.railway.app',
    autoStartMonitoring: false,
    screenCaptureAuthorized: true,
    enableDirectionalCursorMove: true,
    requestTimeoutSeconds: 30,
    diagnosticLoggingEnabled: false,
    encryptedClientToken: '',
  },
  status: {
    state: 'INACTIVE',
    monitoringEnabled: false,
    dwellProgress: 0,
    cursorX: 100,
    cursorY: 200,
    activeMonitor: {
      device_name: '\\\\.\\DISPLAY1',
      bounds: { left: 0, top: 0, right: 1920, bottom: 1080 },
      dpi_x: 96,
      dpi_y: 96,
      scale_factor: 1.0,
      is_primary: true,
    },
    activationBounds: { left: 462, top: 427, right: 538, bottom: 503 },
    lastError: null,
  },
  monitors: [],
  lastResult: {
    status: 'ok',
    question_type: 'mcq',
    extracted_question: 'What is 2 + 2?',
    choices: [
      { label: 'A', text: '3' },
      { label: 'B', text: '4' },
      { label: 'C', text: '5' },
      { label: 'D', text: '6' },
    ],
    answer: 'B) 4',
    directional_choice: 'B',
    explanation: '2 + 2 equals 4.',
    confidence: 0.99,
    ocr_confidence: 0.96,
    ocr_status: 'local_ocr_ok',
    processing_time_ms: 120,
    model_used: 'gpt-4o-mini',
    needs_clarification: false,
  },
};

describe('MaharshiDashboard', () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === 'get_dashboard_state') {
        return Promise.resolve(sampleDashboard);
      }
      return Promise.resolve({});
    });
  });

  it('renders MAHARSHI dashboard with answer quadrant and emergency stop', async () => {
    render(<MaharshiDashboard />);
    await waitFor(() => {
      expect(screen.getByText('MAHARSHI')).toBeInTheDocument();
    });
    expect(screen.getByText(/What is 2 \+ 2\?/)).toBeInTheDocument();
    expect(screen.getByText(/B — Top-right/)).toBeInTheDocument();

    fireEvent.click(screen.getByText('Emergency Stop'));
    expect(mockInvoke).toHaveBeenCalledWith('emergency_stop');
  });

  it('switches to Activation Settings and shows default coordinates X=500 Y=465', async () => {
    render(<MaharshiDashboard />);
    await waitFor(() => {
      expect(screen.getByText('Activation Settings')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('Activation Settings'));
    expect(screen.getByDisplayValue('500')).toBeInTheDocument();
    expect(screen.getByDisplayValue('465')).toBeInTheDocument();
  });
});
