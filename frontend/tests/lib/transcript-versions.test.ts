import { describe, expect, test } from 'bun:test';
import {
  type TranscriptVersionInfo,
  findMatchingVersion,
  formatVersionLabel,
  normalizeLanguage,
  normalizeProvider,
} from '../../src/lib/transcriptVersions';

const version = (over: Partial<TranscriptVersionInfo>): TranscriptVersionInfo => ({
  id: 'v', meeting_id: 'm', provider: 'whisper', model: 'base', language: 'auto', segment_count: 3,
  duration_seconds: 10, is_active: false, created_at: '', updated_at: '', ...over,
});

describe('transcript version keys match the Rust normalization', () => {
  test('providers', () => {
    expect(normalizeProvider(undefined)).toBe('whisper');
    expect(normalizeProvider(' localWhisper ')).toBe('whisper');
    expect(normalizeProvider('OpenAI')).toBe('openai');
    expect(normalizeProvider('tinyasr')).toBe('tinyasr');
  });

  test('languages', () => {
    expect(normalizeLanguage('parakeet', 'fr')).toBe('auto');
    expect(normalizeLanguage('whisper', null)).toBe('auto');
    expect(normalizeLanguage('whisper', ' AUTO ')).toBe('auto');
    expect(normalizeLanguage('whisper', 'auto-translate')).toBe('auto-translate');
    for (const provider of ['openai', 'openrouter', 'tinyasr']) {
      expect(normalizeLanguage(provider, 'auto-translate')).toBe('auto');
    }
    expect(normalizeLanguage('openai', ' EN ')).toBe('en');
  });
});

test('findMatchingVersion matches provider, model and language, skipping empty versions', () => {
  const versions = [
    version({ id: 'a', provider: 'whisper', model: 'base', language: 'auto' }),
    version({ id: 'b', provider: 'openai', model: 'gpt-4o-transcribe', language: 'en' }),
    version({ id: 'empty', provider: 'parakeet', model: 'p', segment_count: 0 }),
  ];
  expect(findMatchingVersion(versions, 'localWhisper', ' base ', 'auto')?.id).toBe('a');
  expect(findMatchingVersion(versions, 'openai', 'gpt-4o-transcribe', 'en')?.id).toBe('b');
  expect(findMatchingVersion(versions, 'openai', 'gpt-4o-transcribe', 'fr')).toBeUndefined();
  expect(findMatchingVersion(versions, 'parakeet', 'p', 'auto')).toBeUndefined();
  expect(findMatchingVersion(versions, 'whisper', undefined, 'auto')).toBeUndefined();
});

test('formatVersionLabel', () => {
  expect(formatVersionLabel(version({ provider: 'original', model: 'Original transcript' }))).toBe('Original transcript');
  expect(formatVersionLabel(version({ provider: 'original', model: 'Original transcript (2)' }))).toBe('Original transcript (2)');
  expect(formatVersionLabel(version({ provider: 'original', model: '' }))).toBe('Original transcript');
  expect(formatVersionLabel(version({ provider: 'openai', model: 'gpt-4o-transcribe' }))).toBe('OpenAI: gpt-4o-transcribe');
  expect(formatVersionLabel(version({ provider: 'whisper', model: 'large-v3', language: 'fr' }))).toBe('Whisper: large-v3 · French');
  expect(formatVersionLabel(version({ provider: 'whisper', model: 'base', language: 'auto-translate' })))
    .toBe('Whisper: base · English (translated)');
});
