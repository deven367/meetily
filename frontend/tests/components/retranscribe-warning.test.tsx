import { afterAll, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', '@tauri-apps/api/event', 'sonner', '../../src/contexts/ConfigContext',
  '../../src/hooks/useTranscriptionModels', '../../src/lib/analytics', '../../src/components/ui/dialog',
  '../../src/components/ui/select', '../../src/components/ui/button'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const handlers = new Map<string, (event: { payload: any }) => void>();
mock.module('@tauri-apps/api/core', () => ({ invoke: async () => null }));
mock.module('@tauri-apps/api/event', () => ({ listen: async (name: string, handler: any) => {
  handlers.set(name, handler);
  return () => { handlers.delete(name); };
} }));
const warning = mock(() => {});
mock.module('sonner', () => ({ toast: { warning, success() {}, info() {} } }));
mock.module('../../src/contexts/ConfigContext', () => ({ useConfig: () => ({ selectedLanguage: 'auto', transcriptModelConfig: {} }) }));
mock.module('../../src/hooks/useTranscriptionModels', () => ({ useTranscriptionModels: () => ({
  availableModels: [], selectedModelKey: '', setSelectedModelKey() {}, loadingModels: false, fetchModels() {}, resetSelection() {},
}) }));
mock.module('../../src/lib/analytics', () => ({ default: { track: async () => {}, trackError: async () => {} } }));
const Box = ({ children }: any) => <div>{children}</div>;
mock.module('../../src/components/ui/dialog', () => ({
  Dialog: Box, DialogContent: Box, DialogDescription: Box, DialogFooter: Box, DialogHeader: Box, DialogTitle: Box,
}));
mock.module('../../src/components/ui/select', () => ({
  Select: Box, SelectContent: Box, SelectItem: Box, SelectTrigger: Box, SelectValue: () => <span />,
}));
mock.module('../../src/components/ui/button', () => ({ Button: Box }));
const { RetranscribeDialog } = await import('../../src/components/MeetingDetails/RetranscribeDialog');

test('retranscription-warning toasts for this meeting only and is unlistened on unmount', async () => {
  let view: ReturnType<typeof create>;
  await act(async () => {
    view = create(<RetranscribeDialog open onOpenChange={() => {}} meetingId="m1" meetingFolderPath="/x" />);
  });
  const onWarning = handlers.get('retranscription-warning');
  expect(onWarning).toBeDefined();
  await act(async () => {
    onWarning!({ payload: { meeting_id: 'other', warning: 'ignored', details: 'x' } });
    onWarning!({ payload: { meeting_id: 'm1', warning: 'Meeting saved, but some files could not be written', details: 'Could not write metadata.json' } });
  });
  expect(warning).toHaveBeenCalledTimes(1);
  expect(warning).toHaveBeenCalledWith('Meeting saved, but some files could not be written', { description: 'Could not write metadata.json' });
  await act(async () => { view!.unmount(); });
  expect(handlers.has('retranscription-warning')).toBe(false);
});
