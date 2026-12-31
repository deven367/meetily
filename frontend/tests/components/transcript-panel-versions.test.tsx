import { afterAll, beforeEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestInstance } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', 'sonner', '../../src/components/TranscriptView',
  '../../src/components/VirtualizedTranscriptView', '../../src/components/MeetingDetails/TranscriptButtonGroup'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const version = (id: string, provider: string, model: string, is_active: boolean, meeting_id = 'm1') => ({
  id, meeting_id, provider, model, language: 'auto', segment_count: 3, duration_seconds: 12,
  is_active, created_at: '', updated_at: '',
});
// Per meeting: resolves the versions list when the test says so
const pending = new Map<string, Array<(list: unknown) => void>>();
let store: Record<string, ReturnType<typeof version>[]> = {};
let deferred = false;
const invoke = mock(async (command: string, args?: Record<string, any>): Promise<unknown> => {
  if (command === 'get_transcript_versions_command') {
    const list = store[args!.meetingId] ?? [];
    if (!deferred) return list;
    return new Promise(resolve => pending.set(args!.meetingId, [...(pending.get(args!.meetingId) ?? []), () => resolve(list)]));
  }
  if (command === 'switch_transcript_version_command') {
    const list = store[args!.meetingId];
    for (const v of list) v.is_active = v.id === args!.versionId;
    return { version: list.find(v => v.is_active), segments_count: 3, warning: 'Meeting saved, but some files could not be written', warning_details: 'details' };
  }
  return null;
});
mock.module('@tauri-apps/api/core', () => ({ invoke }));
const success = mock((_m: string, _o?: unknown) => {});
const warning = mock((_m: string, _o?: unknown) => {});
mock.module('sonner', () => ({ toast: { success, warning, error() {} } }));
mock.module('../../src/components/TranscriptView', () => ({ TranscriptView: () => null }));
mock.module('../../src/components/VirtualizedTranscriptView', () => ({ VirtualizedTranscriptView: () => null }));
let buttonGroupRefetch: (() => Promise<void>) | undefined;
mock.module('../../src/components/MeetingDetails/TranscriptButtonGroup', () => ({
  TranscriptButtonGroup: (props: any) => { buttonGroupRefetch = props.onRefetchTranscripts; return null; },
}));
const { TranscriptPanel } = await import('../../src/components/MeetingDetails/TranscriptPanel');

const text = (node: ReactTestInstance | string): string =>
  typeof node === 'string' ? node : node.children.map(text).join('');
const chips = (root: ReactTestInstance) => root.findAll(n => n.type === 'button');

beforeEach(() => {
  invoke.mockClear(); success.mockClear(); warning.mockClear(); pending.clear(); deferred = false;
  store = {
    m1: [version('a', 'original', 'Original transcript', false), version('b', 'openai', 'gpt-4o-transcribe', true)],
    m2: [version('c', 'whisper', 'base', true, 'm2'), version('d', 'parakeet', 'p', false, 'm2')],
  };
});

const panel = (meetingId: string, extra: Record<string, unknown> = {}) => (
  <TranscriptPanel
    transcripts={[]} customPrompt="" onPromptChange={() => {}} onCopyTranscript={() => {}} onSaveTranscript={() => {}}
    onOpenMeetingFolder={async () => {}} isRecording={false} meetingId={meetingId} {...extra}
  />
);

test('switching versions refreshes the transcript and the switcher', async () => {
  const onRefetchTranscripts = mock(async () => {});
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(panel('m1', { onRefetchTranscripts })); });
  expect(chips(view!.root).map(n => text(n))).toEqual(['Original transcript', 'OpenAI: gpt-4o-transcribe']);
  expect(chips(view!.root).map(n => n.props['aria-pressed'])).toEqual([false, true]);

  await act(async () => { chips(view!.root)[0].props.onClick(); });
  expect(invoke.mock.calls.filter(([c]) => c === 'switch_transcript_version_command').map(([, a]) => a))
    .toEqual([{ meetingId: 'm1', versionId: 'a' }]);
  expect(onRefetchTranscripts).toHaveBeenCalledTimes(1);
  expect(warning).toHaveBeenCalledWith('Meeting saved, but some files could not be written', { description: 'details' });
  expect(success).toHaveBeenCalledWith('Switched to Original transcript', {
    description: 'Regenerate the summary if you want it updated for this transcript.',
  });
  expect(chips(view!.root).map(n => n.props['aria-pressed'])).toEqual([true, false]);

  // Clicking the active version does nothing
  invoke.mockClear();
  await act(async () => { chips(view!.root)[0].props.onClick(); });
  expect(invoke).not.toHaveBeenCalled();
});

test('a retranscription through the button group refetches the versions too', async () => {
  const onRefetchTranscripts = mock(async () => {});
  store.m1 = [version('b', 'openai', 'gpt-4o-transcribe', true)];
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(panel('m1', { onRefetchTranscripts })); });
  expect(chips(view!.root)).toHaveLength(0); // one version: no switcher

  store.m1 = [version('b', 'openai', 'gpt-4o-transcribe', false), version('e', 'whisper', 'base', true)];
  await act(async () => { await buttonGroupRefetch!(); });
  expect(onRefetchTranscripts).toHaveBeenCalledTimes(1);
  expect(chips(view!.root)).toHaveLength(2);
});

test('no switcher while recording', async () => {
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(panel('m1', { isRecording: true })); });
  expect(chips(view!.root)).toHaveLength(0);
});

test('a late versions response for the previous meeting is ignored', async () => {
  deferred = true;
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(panel('m1')); });
  await act(async () => { view!.update(panel('m2')); });
  await act(async () => { pending.get('m2')!.forEach(resolve => resolve(null)); });
  await act(async () => { pending.get('m1')!.forEach(resolve => resolve(null)); });
  expect(chips(view!.root).map(n => text(n))).toEqual(['Whisper: base', 'Parakeet: p']);
});

test('an older versions response for the same meeting never replaces a newer one', async () => {
  deferred = true;
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(panel('m1')); });
  // A refetch after a retranscription starts a second load while the first is in flight
  store.m1 = [...store.m1, version('e', 'whisper', 'base', false)];
  await act(async () => { void buttonGroupRefetch!(); });
  const [first, second] = pending.get('m1')!;
  await act(async () => { second(null); });
  await act(async () => { first(null); });
  expect(chips(view!.root).map(n => text(n))).toEqual(['Original transcript', 'OpenAI: gpt-4o-transcribe', 'Whisper: base']);
  // Long labels are truncated, with the full label in the tooltip
  expect(chips(view!.root)[1].props.title).toBe('OpenAI: gpt-4o-transcribe (3 segments)');
  expect(chips(view!.root)[1].props.className).toContain('truncate');
});
