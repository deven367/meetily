import { afterAll, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', '../../src/services/indexedDBService', '../../src/services/storageService', 'sonner'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const old = Date.now() - 60_000;
const entry = (meetingId: string) => ({ meetingId, title: 'Standup', startTime: old, lastUpdated: old, transcriptCount: 1, savedToSQLite: false });
const markMeetingSaved = mock(async (_id: string) => {});
mock.module('@tauri-apps/api/core', () => ({ invoke: async () => false }));
mock.module('sonner', () => ({ toast: { success: () => {}, error: () => {}, warning: () => {} } }));
mock.module('../../src/services/indexedDBService', () => ({
  indexedDBService: { getAllMeetings: async () => [entry('meeting-saved-on-quit'), entry('meeting-unsaved')], markMeetingSaved },
}));
mock.module('../../src/services/storageService', () => ({
  // Saved while quitting, without a recording folder (auto-save off)
  storageService: { getMeetings: async () => [{ id: 'meeting-saved-on-quit', title: 'Standup', folder_path: null }] },
}));
const { useTranscriptRecovery } = await import('../../src/hooks/useTranscriptRecovery');

test('a folderless meeting already saved under its recording id is not offered for recovery', async () => {
  let state!: ReturnType<typeof useTranscriptRecovery>;
  function Probe() { state = useTranscriptRecovery(); return null; }
  await act(async () => { create(<Probe />); });
  await act(async () => { await state.checkForRecoverableTranscripts(); });

  expect(state.recoverableMeetings.map(m => m.meetingId)).toEqual(['meeting-unsaved']);
  expect(markMeetingSaved).toHaveBeenCalledWith('meeting-saved-on-quit');
  expect(markMeetingSaved).toHaveBeenCalledTimes(1);
});
