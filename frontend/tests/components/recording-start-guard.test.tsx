import { afterAll, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const originalCore = { ...await import('@tauri-apps/api/core') };
const originalEvents = { ...await import('@tauri-apps/api/event') };
const originalSonner = { ...await import('sonner') };
afterAll(() => {
  mock.module('@tauri-apps/api/core', () => originalCore);
  mock.module('@tauri-apps/api/event', () => originalEvents);
  mock.module('sonner', () => originalSonner);
});
const info = mock(() => {});
mock.module('sonner', () => ({ toast: { info, error: () => {}, success: () => {}, warning: () => {} } }));
mock.module('@tauri-apps/api/core', () => ({ invoke: async () => ({
  is_recording: false, is_paused: false, is_active: false, recording_duration: null, active_duration: null,
}) }));
mock.module('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
(globalThis as any).window = globalThis;
const { RecordingStateProvider, useRecordingState, RecordingStatus, isFinishingRecording } =
  await import('../../src/contexts/RecordingStateContext');

const blocks: Record<string, boolean> = {
  [RecordingStatus.IDLE]: false,
  [RecordingStatus.STARTING]: false,
  [RecordingStatus.RECORDING]: false,
  [RecordingStatus.STOPPING]: true,
  [RecordingStatus.PROCESSING_TRANSCRIPTS]: true,
  [RecordingStatus.SAVING]: true,
  [RecordingStatus.COMPLETED]: false,
  [RecordingStatus.ERROR]: false,
};

test('only the stop-to-save statuses block a new recording', () => {
  expect(Object.keys(blocks).length).toBe(Object.values(RecordingStatus).length);
  for (const [status, blocked] of Object.entries(blocks)) {
    expect(isFinishingRecording(status as any)).toBe(blocked);
  }
});

test('the provider exposes the flag and lets the tray refuse a start, per status', async () => {
  let state: ReturnType<typeof useRecordingState>;
  function Probe() { state = useRecordingState(); return null; }
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(<RecordingStateProvider><Probe /></RecordingStateProvider>); });
  try {
    for (const [status, blocked] of Object.entries(blocks)) {
      await act(async () => { state!.setStatus(status as any); });
      info.mockClear();
      expect(state!.isFinishingRecording).toBe(blocked);
      expect((window as any).startRefusedWhileSaving()).toBe(blocked);
      expect(info).toHaveBeenCalledTimes(blocked ? 1 : 0);
    }
  } finally {
    await act(async () => { view!.unmount(); });
  }
  expect((window as any).startRefusedWhileSaving).toBeUndefined();
});
