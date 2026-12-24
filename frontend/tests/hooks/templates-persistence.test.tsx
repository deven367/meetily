import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
const paths = ['@tauri-apps/api/core', '../../src/lib/analytics', 'sonner'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const templates = [
  { id: 'standard_meeting', name: 'Standard', description: '' },
  { id: 'daily_standup', name: 'Standup', description: '' },
];
mock.module('@tauri-apps/api/core', () => ({ invoke: mock(async () => templates) }));
mock.module('../../src/lib/analytics', () => ({ default: { trackFeatureUsed() {} } }));
mock.module('sonner', () => ({ toast: { success() {} } }));
const { useTemplates } = await import('../../src/hooks/meeting-details/useTemplates');

const store = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => store.set(key, value) },
});
let state: ReturnType<typeof useTemplates>;
let renderer: ReactTestRenderer | undefined;
const mount = async () => {
  function Probe() { state = useTemplates(); return null; }
  await act(async () => { renderer = create(<Probe />); });
};
afterEach(async () => { store.clear(); if (renderer) await act(async () => renderer!.unmount()); });

test('the selected template survives a remount', async () => {
  await mount();
  expect(state.selectedTemplate).toBe('standard_meeting');
  await act(async () => state.handleTemplateSelection('daily_standup', 'Standup'));
  await act(async () => renderer!.unmount());
  await mount();
  expect(state.selectedTemplate).toBe('daily_standup');
});

test('a remembered template that no longer exists falls back to the default', async () => {
  store.set('selectedSummaryTemplate', 'deleted_template');
  await mount();
  expect(state.selectedTemplate).toBe('standard_meeting');
});
