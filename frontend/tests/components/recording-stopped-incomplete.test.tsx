import { afterAll, beforeEach, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const originalCore = { ...await import('@tauri-apps/api/core') };
const originalEvents = { ...await import('@tauri-apps/api/event') };
const originalSonner = { ...await import('sonner') };
afterAll(() => {
  mock.module('@tauri-apps/api/core', () => originalCore);
  mock.module('@tauri-apps/api/event', () => originalEvents);
  mock.module('sonner', () => originalSonner);
});
const handlers = new Map<string, (event: { payload: any }) => void>();
const warning = mock((_message: string, _options?: unknown) => {});
const error = mock((_message: string, _options?: unknown) => {});
mock.module('sonner', () => ({ toast: { warning, error, info: () => {}, success: () => {} } }));
mock.module('@tauri-apps/api/core', () => ({ invoke: async () => ({
  is_recording: false, is_paused: false, is_active: false, recording_duration: null, active_duration: null,
}) }));
mock.module('@tauri-apps/api/event', () => ({ listen: async (name: string, handler: any) => {
  handlers.set(name, handler);
  return () => { handlers.delete(name); };
} }));
const { RecordingStateProvider } = await import('../../src/contexts/RecordingStateContext');
beforeEach(() => { warning.mockClear(); error.mockClear(); });

async function stopWith(payload: Record<string, unknown>) {
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(<RecordingStateProvider>{null}</RecordingStateProvider>); });
  await act(async () => { handlers.get('recording-stopped')!({ payload: { message: 'stopped', ...payload } }); });
  await act(async () => { view!.unmount(); });
}

test('a stop that lost the end of the transcript tells the user to retranscribe', async () => {
  await stopWith({ transcript_incomplete: true });
  expect(warning).toHaveBeenCalledTimes(1);
  expect(JSON.stringify(warning.mock.calls[0])).toContain('retranscribe');
  expect(error).not.toHaveBeenCalled();
});

test('a clean stop, with or without the field, shows no warning', async () => {
  await stopWith({ transcript_incomplete: false });
  await stopWith({});
  expect(warning).not.toHaveBeenCalled();
});
