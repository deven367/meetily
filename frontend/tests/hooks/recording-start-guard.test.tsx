import { afterAll, beforeEach, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const paths = ['sonner', '@tauri-apps/api/core', '../../src/contexts/TranscriptContext',
  '../../src/components/Sidebar/SidebarProvider', '../../src/contexts/ConfigContext',
  '../../src/contexts/RecordingStateContext', '../../src/services/recordingService',
  '../../src/lib/analytics', '../../src/lib/recordingNotification'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

let finishing = true;
const info = mock((_message?: string) => {});
const start = mock(async () => {});
const listeners = new Map<string, () => void>();
const storage = new Map<string, string>();
(globalThis as any).window = {
  addEventListener: (name: string, fn: () => void) => { listeners.set(name, fn); },
  removeEventListener: (name: string) => { listeners.delete(name); },
};
(globalThis as any).sessionStorage = {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => { storage.set(key, value); },
  removeItem: (key: string) => { storage.delete(key); },
};
mock.module('sonner', () => ({ toast: { info, error: () => {} } }));
mock.module('@tauri-apps/api/core', () => ({ invoke: async () => ({ provider: 'parakeet' }) }));
mock.module('../../src/contexts/TranscriptContext', () => ({
  useTranscripts: () => ({ clearTranscripts: () => {}, setMeetingTitle: () => {} }) }));
mock.module('../../src/components/Sidebar/SidebarProvider', () => ({
  useSidebar: () => ({ setIsMeetingActive: () => {} }) }));
mock.module('../../src/contexts/ConfigContext', () => ({ useConfig: () => ({ selectedDevices: null }) }));
mock.module('../../src/contexts/RecordingStateContext', () => ({
  RecordingStatus: {}, notifyStartBlockedWhileSaving: () => info('blocked'),
  useRecordingState: () => ({ setStatus: () => {}, isFinishingRecording: finishing }) }));
mock.module('../../src/services/recordingService', () => ({ recordingService: { startRecordingWithDevices: start } }));
mock.module('../../src/lib/analytics', () => ({ default: { trackButtonClick: () => {} } }));
mock.module('../../src/lib/recordingNotification', () => ({ showRecordingNotification: async () => {} }));
const { useRecordingStart } = await import('../../src/hooks/useRecordingStart');

beforeEach(() => { info.mockClear(); start.mockClear(); storage.clear(); });

async function mount() {
  let hook: ReturnType<typeof useRecordingStart>;
  function Probe() { hook = useRecordingStart(false, () => {}); return null; }
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(<Probe />); });
  return { hook: hook!, unmount: () => act(async () => view.unmount()) };
}

test('every start path refuses with a toast while the previous recording is being saved', async () => {
  finishing = true;
  storage.set('autoStartRecording', 'true');
  const { hook, unmount } = await mount();
  // the auto-start flag (sidebar from another page) was consumed, not started
  expect(storage.has('autoStartRecording')).toBe(false);
  expect(info).toHaveBeenCalledTimes(1);
  await act(async () => { await hook.handleRecordingStart(); });
  await act(async () => { listeners.get('start-recording-from-sidebar')!(); });
  expect(info).toHaveBeenCalledTimes(3);
  expect(start).not.toHaveBeenCalled();
  await unmount();
});

test('a direct start from the sidebar event goes ahead when nothing is being saved', async () => {
  finishing = false;
  const { unmount } = await mount();
  await act(async () => { listeners.get('start-recording-from-sidebar')!(); });
  expect(info).not.toHaveBeenCalled();
  expect(start).toHaveBeenCalledTimes(1);
  await unmount();
});
