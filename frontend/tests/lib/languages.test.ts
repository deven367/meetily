import { describe, expect, test } from 'bun:test';

import { LANGUAGES, effectiveLanguageFor, languagesForProvider } from '../../src/constants/languages';

const codes = (provider?: string, pack?: string[]) =>
  languagesForProvider(LANGUAGES, provider, pack).map((lang) => lang.code);

describe('transcription languages per provider', () => {
  test('only local Whisper offers translation', () => {
    expect(codes('localWhisper')).toContain('auto-translate');
    expect(codes('openai')).not.toContain('auto-translate');
    expect(codes('tinyasr')).not.toContain('auto-translate');
  });

  test('TinyASR lists Auto Detect plus only the pack languages', () => {
    expect(codes('tinyasr', ['en', 'es', 'it', 'pt'])).toEqual(['auto', 'en', 'es', 'pt', 'it']);
  });

  test('TinyASR pack languages missing from the list stay selectable', () => {
    const langs = languagesForProvider(LANGUAGES, 'tinyasr', ['yue']);
    expect(langs).toEqual([LANGUAGES[0], { code: 'yue', name: 'Cantonese' }]);
  });

  test('an unsupported saved choice runs as Auto Detect without changing it for Whisper', () => {
    const pack = ['en', 'es', 'it', 'pt'];
    expect(effectiveLanguageFor('de', 'tinyasr', pack)).toBe('auto');
    expect(effectiveLanguageFor('auto-translate', 'tinyasr', pack)).toBe('auto');
    expect(effectiveLanguageFor('pt-BR', 'tinyasr', pack)).toBe('pt-BR');
    expect(effectiveLanguageFor('ES', 'tinyasr', pack)).toBe('ES');
    expect(effectiveLanguageFor('de', 'localWhisper', pack)).toBe('de');
    expect(effectiveLanguageFor('auto-translate', 'localWhisper')).toBe('auto-translate');
  });
});

describe('TinyASR pack languages and model fallback', () => {
  test('packs whose languages differ from their name use the real header languages', async () => {
    const { tinyAsrPackLanguages } = await import('../../src/lib/tinyasr');
    expect(tinyAsrPackLanguages('uz')).toEqual(['en', 'uz']);
    expect(tinyAsrPackLanguages('nl-sv-no-da-is-af')).toEqual(['nl', 'sv', 'no', 'nb', 'nn', 'da', 'is', 'af']);
    expect(tinyAsrPackLanguages('en-es-it-pt')).toEqual(['en', 'es', 'it', 'pt']);
    // Bokmål stays selectable even though the static list has no 'nb' entry
    expect(codes('tinyasr', tinyAsrPackLanguages('nl-sv-no-da-is-af'))).toContain('nb');
    expect(effectiveLanguageFor('nn', 'tinyasr', tinyAsrPackLanguages('nl-sv-no-da-is-af'))).toBe('nn');
  });

  test('a missing local model never falls back to a cloud provider', async () => {
    const { fallbackModel } = await import('../../src/hooks/useTranscriptionModels');
    const cloud = { provider: 'openai' as const, name: 'whisper-1', displayName: 'OpenAI', size_mb: 0 };
    const local = { provider: 'tinyasr' as const, name: 'ja', displayName: 'TinyASR JA', size_mb: 37 };
    expect(fallbackModel([cloud, local], 'tinyasr')).toEqual(local);
    expect(fallbackModel([cloud, local], 'parakeet')).toEqual(local);
    expect(fallbackModel([cloud], 'localWhisper')).toBeUndefined();
    expect(fallbackModel([cloud, local], 'openai')).toEqual(cloud);
  });
});
