import { LANGUAGES } from '@/constants/languages';

/** A saved transcript of a meeting (`transcript_versions` row without its segments). */
export interface TranscriptVersionInfo {
  id: string;
  meeting_id: string;
  provider: string;
  model: string;
  language: string;
  segment_count: number;
  duration_seconds: number | null;
  is_active: boolean;
  created_at: string;
  updated_at: string;
}

export interface SwitchTranscriptVersionResult {
  version: TranscriptVersionInfo;
  segments_count: number;
  warning: string | null;
  warning_details: string | null;
}

/** Mirrors `normalize_provider` in transcript_version.rs. */
export function normalizeProvider(provider?: string | null): string {
  const p = (provider ?? '').trim().toLowerCase();
  return p === '' || p === 'localwhisper' ? 'whisper' : p;
}

/** Mirrors `normalize_language` in transcript_version.rs; `provider` must be normalized. */
export function normalizeLanguage(provider: string, language?: string | null): string {
  if (provider === 'parakeet') return 'auto';
  const l = (language ?? '').trim().toLowerCase();
  if (l === '' || l === 'auto') return 'auto';
  if (l === 'auto-translate' && ['openai', 'openrouter', 'tinyasr'].includes(provider)) return 'auto';
  return l;
}

/** The saved, non-empty version for this provider, model and language, if any. */
export function findMatchingVersion(
  versions: readonly TranscriptVersionInfo[],
  provider?: string | null,
  model?: string | null,
  language?: string | null,
): TranscriptVersionInfo | undefined {
  if (!model) return undefined;
  const p = normalizeProvider(provider);
  const m = model.trim();
  const l = normalizeLanguage(p, language);
  return versions.find(v => v.segment_count > 0 && v.provider === p && v.model === m && v.language === l);
}

const PROVIDER_LABELS: Record<string, string> = {
  whisper: 'Whisper',
  parakeet: 'Parakeet',
  tinyasr: 'TinyASR',
  openai: 'OpenAI',
  openrouter: 'OpenRouter',
};

export function formatLanguageLabel(language: string): string {
  if (language === 'auto') return 'Auto';
  if (language === 'auto-translate') return 'English (translated)';
  return LANGUAGES.find(l => l.code === language)?.name ?? language;
}

/** e.g. "Original transcript (2)", "OpenAI: gpt-4o-transcribe", "Whisper: large-v3 · French". */
export function formatVersionLabel(version: Pick<TranscriptVersionInfo, 'provider' | 'model' | 'language'>): string {
  // Originals carry their own label; a second one is "Original transcript (2)"
  if (version.provider === 'original') return version.model || 'Original transcript';
  const base = `${PROVIDER_LABELS[version.provider] ?? version.provider}: ${version.model}`;
  return version.language === 'auto' ? base : `${base} · ${formatLanguageLabel(version.language)}`;
}
