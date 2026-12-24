import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import type { ModelConfig } from '../../src/components/ModelSettingsModal';
const paths = ['@tauri-apps/api/core', '../../src/contexts/ConfigContext', '../../src/contexts/OllamaDownloadContext',
  '../../src/components/Sidebar/SidebarProvider', '../../src/components/BuiltInModelManager', '../../src/components/ui/select', 'sonner'];
const originals = await Promise.all(paths.map(async path => [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

const invoke = mock(async (command: string): Promise<unknown> => (command === 'get_ollama_models' ? [] : null));
const contextSetter = mock(() => {});
const globalConfig: ModelConfig = { provider: 'ollama', model: 'global-model', whisperModel: 'base', ollamaEndpoint: null };
mock.module('@tauri-apps/api/core', () => ({ invoke }));
mock.module('sonner', () => ({ toast: { info() {}, error() {}, success() {}, warning() {} } }));
mock.module('../../src/contexts/ConfigContext', () => ({
  useConfig: () => ({ modelConfig: globalConfig, setModelConfig: contextSetter, providerApiKeys: null, updateProviderApiKey: contextSetter }),
}));
mock.module('../../src/contexts/OllamaDownloadContext', () => ({ useOllamaDownload: () => ({ isDownloading: () => false, getProgress: () => 0 }) }));
mock.module('../../src/components/Sidebar/SidebarProvider', () => ({ useSidebar: () => ({ serverAddress: null }) }));
mock.module('../../src/components/BuiltInModelManager', () => ({ BuiltInModelManager: () => null }));
const Box = ({ children }: any) => <div>{children}</div>;
mock.module('../../src/components/ui/select', () => ({
  Select: Box, SelectContent: Box, SelectItem: Box, SelectTrigger: Box, SelectValue: () => <span />,
}));
const { ModelSettingsModal } = await import('../../src/components/ModelSettingsModal');
let renderer: ReactTestRenderer | undefined;
afterEach(async () => { if (renderer) await act(async () => renderer!.unmount()); });

test('localOnly edits the passed config and leaves the global config untouched', async () => {
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: { getItem: () => null, setItem() {} } });
  const local = { ...globalConfig, model: 'meeting-model' };
  const setLocal = mock(() => {});
  const onSave = mock(() => {});
  await act(async () => {
    renderer = create(<ModelSettingsModal modelConfig={local} setModelConfig={setLocal} onSave={onSave} skipInitialFetch localOnly />);
  });
  const done = renderer!.root.findAll(node => node.type === 'button' && node.children.includes('Save'))[0];
  await act(async () => { await done.props.onClick(); });

  expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ provider: 'ollama', model: 'meeting-model' }));
  expect(setLocal).toHaveBeenCalled();
  expect(contextSetter).not.toHaveBeenCalled();
  expect(invoke.mock.calls.map(([command]) => command)).not.toContain('api_save_model_config');
});
