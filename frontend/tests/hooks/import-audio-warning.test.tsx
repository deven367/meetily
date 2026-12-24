import { afterAll, expect, mock, test } from 'bun:test';
import { act, create } from 'react-test-renderer';
const originalEvents = { ...await import('@tauri-apps/api/event') };
const originalToast = { ...await import('sonner') };
const originalAnalytics = { ...await import('../../src/lib/analytics') };
const originalPreferences = { ...await import('../../src/lib/summary-language-preferences') };
afterAll(() => {
  mock.module('@tauri-apps/api/event', () => originalEvents);
  mock.module('sonner', () => originalToast);
  mock.module('../../src/lib/analytics', () => originalAnalytics);
  mock.module('../../src/lib/summary-language-preferences', () => originalPreferences);
});
const handlers = new Map<string, (event: { payload: any }) => void>();
mock.module('@tauri-apps/api/event', () => ({ listen: async (name: string, handler: any) => {
  handlers.set(name, handler);
  return () => { handlers.delete(name); };
} }));
const warning = mock(() => {});
mock.module('sonner', () => ({ toast: { warning } }));
mock.module('../../src/lib/analytics', () => ({ default: {} }));
mock.module('../../src/lib/summary-language-preferences', () => ({}));
const { useImportAudio } = await import('../../src/hooks/useImportAudio');

test('import-warning shows a warning toast and is unlistened on unmount', async () => {
  function Probe() { useImportAudio(); return null; }
  let view: ReturnType<typeof create>;
  await act(async () => { view = create(<Probe />); });
  const onWarning = handlers.get('import-warning');
  expect(onWarning).toBeDefined();
  await act(async () => {
    onWarning!({ payload: { warning: 'No speech detected in audio file', details: 'Try another model' } });
  });
  expect(warning).toHaveBeenCalledWith('No speech detected in audio file', { id: 'import-warning', description: 'Try another model' });
  await act(async () => { view!.unmount(); });
  expect(handlers.has('import-warning')).toBe(false);
});
