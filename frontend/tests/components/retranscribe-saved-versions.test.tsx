import { afterAll, beforeEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestInstance } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', '@tauri-apps/api/event', 'sonner', '../../src/contexts/ConfigContext',
  '../../src/hooks/useTranscriptionModels', '../../src/lib/analytics', '../../src/components/ui/dialog',
  '../../src/components/ui/select', '../../src/components/ui/button'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const version = (id: string, provider: string, model: string, is_active: boolean) => ({
  id, meeting_id: 'm1', provider, model, language: 'auto', segment_count: 3, duration_seconds: 12,
  is_active, created_at: '', updated_at: '',
});
let versions: unknown = [];
let switchResult: unknown = {};
let switchError: string | null = null;
const invoke = mock(async (command: string, _args?: Record<string, unknown>): Promise<unknown> => {
  if (command === 'get_transcript_versions_command') return versions;
  if (command === 'switch_transcript_version_command') {
    if (switchError) throw switchError;
    return switchResult;
  }
  return null;
});
mock.module('@tauri-apps/api/core', () => ({ invoke }));
const handlers = new Map<string, (event: { payload: any }) => void>();
mock.module('@tauri-apps/api/event', () => ({ listen: async (name: string, handler: any) => {
  handlers.set(name, handler);
  return () => { handlers.delete(name); };
} }));
const success = mock((_message: string) => {});
const warning = mock((_message: string, _options?: unknown) => {});
mock.module('sonner', () => ({ toast: { warning, success, info() {} } }));
mock.module('../../src/contexts/ConfigContext', () => ({ useConfig: () => ({ selectedLanguage: 'auto', transcriptModelConfig: {} }) }));
let selectedModelKey = '';
let loadingModels = false;
const availableModels = [
  { provider: 'whisper', name: 'base', displayName: 'Whisper base', size_mb: 0 },
  { provider: 'openai', name: 'gpt-4o-transcribe', displayName: 'OpenAI gpt-4o-transcribe', size_mb: 0 },
];
mock.module('../../src/hooks/useTranscriptionModels', () => ({ useTranscriptionModels: () => ({
  availableModels, selectedModelKey, setSelectedModelKey() {}, loadingModels, fetchModels() {}, resetSelection() {},
}) }));
mock.module('../../src/lib/analytics', () => ({ default: { track: async () => {}, trackError: async () => {} } }));
const Box = ({ children }: any) => <div>{children}</div>;
mock.module('../../src/components/ui/dialog', () => ({
  Dialog: Box, DialogContent: Box, DialogDescription: Box, DialogFooter: Box, DialogHeader: Box, DialogTitle: Box,
}));
mock.module('../../src/components/ui/select', () => ({
  Select: Box, SelectContent: Box, SelectItem: Box, SelectTrigger: Box, SelectValue: () => <span />,
}));
mock.module('../../src/components/ui/button', () => ({
  Button: ({ children, onClick, disabled, 'aria-label': label }: any) => (
    <button onClick={onClick} disabled={disabled} aria-label={label}>{children}</button>
  ),
}));
const { RetranscribeDialog } = await import('../../src/components/MeetingDetails/RetranscribeDialog');

const text = (node: ReactTestInstance | string): string =>
  typeof node === 'string' ? node : node.children.map(text).join('');
const button = (root: ReactTestInstance, label: string) =>
  root.findAll(n => n.type === 'button' && text(n).trim() === label)[0];
const calls = (command: string) => invoke.mock.calls.filter(([c]) => c === command).map(([, args]) => args);

beforeEach(() => {
  invoke.mockClear(); success.mockClear(); warning.mockClear();
  switchError = null; loadingModels = false;
  versions = [version('v-whisper', 'whisper', 'base', false), version('v-openai', 'openai', 'gpt-4o-transcribe', true)];
  switchResult = { version: versions, segments_count: 3, warning: null, warning_details: null };
});

async function render(onComplete = () => {}, onOpenChange = (_open: boolean) => {}) {
  let view: ReturnType<typeof create>;
  await act(async () => {
    view = create(
      <RetranscribeDialog open onOpenChange={onOpenChange} meetingId="m1" meetingFolderPath="/x" onComplete={onComplete} />,
    );
  });
  return view!;
}

test('a saved transcript for the selected model is used instead of retranscribing', async () => {
  selectedModelKey = 'whisper:base';
  switchResult = { segments_count: 3, warning: 'Meeting saved, but some files could not be written', warning_details: 'Could not write transcripts.json' };
  const onComplete = mock(() => {});
  const onOpenChange = mock((_open: boolean) => {});
  const view = await render(onComplete, onOpenChange);
  const content = text(view.root);
  expect(calls('get_transcript_versions_command')).toEqual([{ meetingId: 'm1' }]);
  expect(content).toContain('Saved transcript available');
  expect(content).toContain('Whisper base • Saved');
  expect(content).toContain('Saved Transcripts');
  expect(content).toContain('Active');

  await act(async () => { button(view.root, 'Use Saved Transcript').props.onClick(); });
  expect(calls('switch_transcript_version_command')).toEqual([{ meetingId: 'm1', versionId: 'v-whisper' }]);
  expect(calls('start_retranscription_command')).toEqual([]);
  expect(warning).toHaveBeenCalledWith('Meeting saved, but some files could not be written', { description: 'Could not write transcripts.json' });
  expect(success).toHaveBeenCalledWith('Loaded saved transcript! 3 segments.');
  expect(onComplete).toHaveBeenCalledTimes(1);
  expect(onOpenChange).toHaveBeenCalledWith(false);
});

test('Retranscribe Fresh forces a new transcription when a saved one exists', async () => {
  selectedModelKey = 'whisper:base';
  const view = await render();
  await act(async () => { button(view.root, 'Retranscribe Fresh').props.onClick(); });
  expect(calls('start_retranscription_command')).toEqual([
    { meetingId: 'm1', meetingFolderPath: '/x', language: null, model: 'base', provider: 'whisper', force: true },
  ]);
});

test('the active model and language offers only a forced re-run', async () => {
  selectedModelKey = 'openai:gpt-4o-transcribe';
  const view = await render();
  expect(text(view.root)).toContain('already the active transcript');
  expect(button(view.root, 'Use Saved Transcript')).toBeUndefined();
  await act(async () => { button(view.root, 'Retranscribe Fresh').props.onClick(); });
  expect(calls('start_retranscription_command')[0]).toMatchObject({ provider: 'openai', force: true });
});

test('without a saved transcript the dialog retranscribes normally, also when versions fail to load', async () => {
  selectedModelKey = 'whisper:base';
  versions = null;
  const view = await render();
  expect(text(view.root)).not.toContain('Saved Transcripts');
  await act(async () => { button(view.root, 'Start Retranscription').props.onClick(); });
  expect(calls('start_retranscription_command')[0]).toMatchObject({ provider: 'whisper', force: false });
});

test('the Use button of a saved version switches to it', async () => {
  selectedModelKey = 'openai:gpt-4o-transcribe';
  const view = await render();
  const use = button(view.root, 'Use');
  expect(use.props['aria-label']).toBe('Use Whisper: base');
  await act(async () => { use.props.onClick(); });
  expect(calls('switch_transcript_version_command')).toEqual([{ meetingId: 'm1', versionId: 'v-whisper' }]);
});

test('starting is disabled until the models have loaded', async () => {
  selectedModelKey = 'whisper:base';
  versions = [];
  loadingModels = true;
  const view = await render();
  expect(button(view.root, 'Start Retranscription').props.disabled).toBe(true);
});

test('a failed switch is reported as a switch failure, not a failed retranscription', async () => {
  selectedModelKey = 'whisper:base';
  switchError = 'The saved transcript is unreadable';
  const onOpenChange = mock((_open: boolean) => {});
  const view = await render(() => {}, onOpenChange);
  await act(async () => { button(view.root, 'Use Saved Transcript').props.onClick(); });
  const content = text(view.root);
  expect(content).toContain('Failed to Switch Transcript');
  expect(content).toContain('Could not switch to the saved transcript');
  expect(content).toContain('The saved transcript is unreadable');
  expect(content).not.toContain('Retranscription Failed');
  expect(onOpenChange).not.toHaveBeenCalledWith(false);
});

test('a cache-hit completion says the saved transcript was loaded', async () => {
  selectedModelKey = 'whisper:base';
  await render();
  await act(async () => {
    await handlers.get('retranscription-complete')!({
      payload: { meeting_id: 'm1', segments_count: 4, duration_seconds: 12, language: null, from_cache: true },
    });
  });
  expect(success).toHaveBeenCalledWith('Loaded saved transcript! 4 segments.');
  await act(async () => {
    await handlers.get('retranscription-complete')!({
      payload: { meeting_id: 'm1', segments_count: 5, duration_seconds: 12, language: null },
    });
  });
  expect(success).toHaveBeenCalledWith('Retranscription complete! 5 segments created.');
});
