import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', '../../src/lib/analytics', 'sonner'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

let pickedPath: string | null = '/exports/Weekly sync.md';
const invoke = mock(async (command: string, _args?: Record<string, unknown>): Promise<unknown> => {
  if (command === 'api_get_meeting_transcripts') {
    return { transcripts: [{ text: 'Hello team', timestamp: '10:00', audio_start_time: 65 }], total_count: 1, has_more: false };
  }
  if (command === 'plugin:dialog|save') return pickedPath;
  if (command === 'save_transcript') return writeTextFile(_args!.filePath as string, _args!.content as string);
  throw new Error(`Unexpected command: ${command}`);
});
const writeTextFile = mock(async (_path: string, _text: string) => {});
const toastSuccess = mock(() => {});
const toastError = mock(() => {});
mock.module('@tauri-apps/api/core', () => ({ invoke }));
mock.module('../../src/lib/analytics', () => ({ default: { trackCopy: async () => {} } }));
mock.module('sonner', () => ({ toast: { success: toastSuccess, error: toastError } }));
const { useCopyOperations } = await import('../../src/hooks/meeting-details/useCopyOperations');

let state: ReturnType<typeof useCopyOperations>;
let renderer: ReactTestRenderer | undefined;
afterEach(async () => {
  if (renderer) await act(async () => renderer!.unmount());
  renderer = undefined;
  invoke.mockClear(); writeTextFile.mockClear(); toastSuccess.mockClear(); toastError.mockClear();
});
const mount = async () => {
  function Probe() {
    state = useCopyOperations({
      meeting: { id: 'm1', title: 'Old title', created_at: '2026-09-01T00:00:00Z' }, transcripts: [],
      meetingTitle: 'Weekly: sync/plan', aiSummary: null, blockNoteSummaryRef: { current: null },
    });
    return null;
  }
  await act(async () => { renderer = create(<Probe />); });
};

test('Save writes the same text Copy puts on the clipboard to the chosen file', async () => {
  let clipboard = '';
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { clipboard: { writeText: async (text: string) => { clipboard = text; } } } });
  await mount();
  await act(async () => { await state.handleCopyTranscript(); });
  await act(async () => { await state.handleSaveTranscript(); });

  const dialogCall = invoke.mock.calls.find(([command]) => command === 'plugin:dialog|save')!;
  const options = (dialogCall[1] as { options: { defaultPath: string; filters: { extensions: string[] }[] } }).options;
  expect(options.defaultPath).toBe('Weekly- sync-plan.txt');
  expect(options.filters.flatMap(filter => filter.extensions)).toEqual(['txt', 'md']);
  expect(clipboard).toContain('[01:05] Hello team');
  expect(writeTextFile).toHaveBeenCalledWith('/exports/Weekly sync.md', clipboard);
  expect(toastSuccess).toHaveBeenCalledWith('Transcript saved');
});

test('cancelling the dialog writes nothing, and a write failure shows an error toast', async () => {
  await mount();
  pickedPath = null;
  await act(async () => { await state.handleSaveTranscript(); });
  expect(writeTextFile).not.toHaveBeenCalled();
  expect(toastError).not.toHaveBeenCalled();

  pickedPath = '/exports/out.txt';
  writeTextFile.mockImplementationOnce(async () => { throw new Error('denied'); });
  await act(async () => { await state.handleSaveTranscript(); });
  expect(toastError).toHaveBeenCalledTimes(1);
  expect(toastSuccess).not.toHaveBeenCalled();
});
