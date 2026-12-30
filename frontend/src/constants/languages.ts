export interface Language {
  code: string;
  name: string;
}

// ISO 639-1 language codes supported by Whisper
export const LANGUAGES: Language[] = [
  { code: 'auto', name: 'Auto Detect (Original Language)' },
  { code: 'auto-translate', name: 'Auto Detect (Translate to English)' },
  { code: 'en', name: 'English' },
  { code: 'zh', name: 'Chinese' },
  { code: 'de', name: 'German' },
  { code: 'es', name: 'Spanish' },
  { code: 'ru', name: 'Russian' },
  { code: 'ko', name: 'Korean' },
  { code: 'fr', name: 'French' },
  { code: 'ja', name: 'Japanese' },
  { code: 'pt', name: 'Portuguese' },
  { code: 'tr', name: 'Turkish' },
  { code: 'pl', name: 'Polish' },
  { code: 'ca', name: 'Catalan' },
  { code: 'nl', name: 'Dutch' },
  { code: 'ar', name: 'Arabic' },
  { code: 'sv', name: 'Swedish' },
  { code: 'it', name: 'Italian' },
  { code: 'id', name: 'Indonesian' },
  { code: 'hi', name: 'Hindi' },
  { code: 'fi', name: 'Finnish' },
  { code: 'vi', name: 'Vietnamese' },
  { code: 'he', name: 'Hebrew' },
  { code: 'uk', name: 'Ukrainian' },
  { code: 'el', name: 'Greek' },
  { code: 'ms', name: 'Malay' },
  { code: 'cs', name: 'Czech' },
  { code: 'ro', name: 'Romanian' },
  { code: 'da', name: 'Danish' },
  { code: 'hu', name: 'Hungarian' },
  { code: 'ta', name: 'Tamil' },
  { code: 'no', name: 'Norwegian' },
  { code: 'th', name: 'Thai' },
  { code: 'ur', name: 'Urdu' },
  { code: 'hr', name: 'Croatian' },
  { code: 'bg', name: 'Bulgarian' },
  { code: 'lt', name: 'Lithuanian' },
];

export function isCloudTranscriptionProvider(provider?: string): boolean {
  return provider === 'openai' || provider === 'openrouter';
}

/** Only local Whisper translates; cloud providers and TinyASR transcribe only. */
function canTranslate(provider?: string): boolean {
  return !isCloudTranscriptionProvider(provider) && provider !== 'tinyasr';
}

function languageName(code: string): string {
  try {
    return new Intl.DisplayNames(['en'], { type: 'language' }).of(code) ?? code;
  } catch {
    return code;
  }
}

const baseCode = (code: string) => code.split(/[-_]/)[0].toLowerCase();

/** Whether `code` is a language `packLanguages` covers (base code, case-insensitive). */
function inPack(code: string, packLanguages: readonly string[]): boolean {
  return packLanguages.some((lang) => baseCode(lang) === baseCode(code));
}

/**
 * Languages selectable for a provider. For TinyASR with a known pack, only
 * Auto Detect plus the pack's languages; pack codes missing from `languages`
 * are appended with their English name so every pack language stays selectable.
 */
export function languagesForProvider(
  languages: readonly Language[],
  provider?: string,
  packLanguages?: readonly string[],
): Language[] {
  const shown = canTranslate(provider)
    ? [...languages]
    : languages.filter((lang) => lang.code !== 'auto-translate');
  if (provider !== 'tinyasr' || !packLanguages?.length) return shown;
  const inList = shown.filter((lang) => lang.code === 'auto' || inPack(lang.code, packLanguages));
  const extra = packLanguages
    .filter((code) => !inList.some((lang) => baseCode(lang.code) === baseCode(code)))
    .map((code) => ({ code, name: languageName(code) }));
  return [...inList, ...extra];
}

/**
 * The language a provider actually runs with: a saved choice it can't honour
 * (translation, or a language outside the TinyASR pack) falls back to 'auto'.
 * The saved preference itself is left untouched for providers that support it.
 */
export function effectiveLanguageFor(
  selected: string,
  provider?: string,
  packLanguages?: readonly string[],
): string {
  if (selected === 'auto-translate' && !canTranslate(provider)) return 'auto';
  if (provider === 'tinyasr' && packLanguages?.length && selected !== 'auto' && !inPack(selected, packLanguages)) {
    return 'auto';
  }
  return selected;
}
