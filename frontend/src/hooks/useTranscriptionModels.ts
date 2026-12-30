import { useState, useCallback, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { TinyAsrAPI } from '@/lib/tinyasr';

export interface RawModelInfo {
  name: string;
  size_mb: number;
  status: 'Available' | 'Missing' | { Downloading: { progress: number } } | { Error: string };
}

export interface ModelOption {
  provider: 'whisper' | 'parakeet' | 'tinyasr' | 'openai' | 'openrouter';
  name: string;
  displayName: string;
  size_mb: number;
  /** Languages a TinyASR pack supports; undefined for other providers. */
  languages?: string[];
}

interface TranscriptModelConfig {
  provider?: string;
  model?: string;
}

/** Fallback cloud transcription models, used when the live list cannot be fetched. */
export const STATIC_CLOUD_MODELS: Record<'openai' | 'openrouter', string[]> = {
  openai: ['gpt-4o-transcribe', 'gpt-4o-mini-transcribe', 'whisper-1'],
  openrouter: ['openai/whisper-1', 'openai/whisper-large-v3', 'openai/gpt-4o-transcribe'],
};

/** Fetch a cloud provider's transcription models. A null key makes the backend use the saved key. */
export function fetchCloudTranscriptionModels(
  provider: 'openai' | 'openrouter',
  apiKey: string | null
): Promise<string[]> {
  return invoke<string[]>('api_get_cloud_transcription_models', { provider, apiKey });
}

const LOCAL_PROVIDERS = ['localWhisper', 'parakeet', 'tinyasr'];
const isLocalModel = (m: ModelOption) => m.provider === 'whisper' || m.provider === 'parakeet' || m.provider === 'tinyasr';

/**
 * Default when the configured model isn't available. A local configuration falls back
 * only to another downloaded local model, never silently to a cloud provider.
 */
export function fallbackModel(models: ModelOption[], configuredProvider: string): ModelOption | undefined {
  return LOCAL_PROVIDERS.includes(configuredProvider) ? models.find(isLocalModel) : models[0];
}

/**
 * Custom hook for fetching and managing transcription models (Whisper, Parakeet, TinyASR, and cloud).
 *
 * This hook centralizes the model fetching logic that was previously duplicated
 * in ImportAudioDialog and RetranscribeDialog components.
 *
 * @param transcriptModelConfig - User's saved model configuration from context
 * @returns Object containing available models, selected model key, loading state, and fetch function
 */
export function useTranscriptionModels(transcriptModelConfig: TranscriptModelConfig | undefined) {
  const [availableModels, setAvailableModels] = useState<ModelOption[]>([]);
  const [selectedModelKey, setSelectedModelKey] = useState<string>('');
  const [loadingModels, setLoadingModels] = useState(false);
  // Track whether the user has manually changed the model selection
  const userSelectedRef = useRef(false);

  // Wrap setSelectedModelKey to track user-initiated changes
  const setSelectedModelKeyWithTracking = useCallback((key: string) => {
    userSelectedRef.current = true;
    setSelectedModelKey(key);
  }, []);

  const fetchModels = useCallback(async () => {
    setLoadingModels(true);
    const allModels: ModelOption[] = [];

    // Fetch Whisper models
    try {
      const whisperModels = await invoke<RawModelInfo[]>('whisper_get_available_models');
      const availableWhisper = whisperModels
        .filter((m) => m.status === 'Available')
        .map((m) => ({
          provider: 'whisper' as const,
          name: m.name,
          displayName: `🏠 Whisper: ${m.name}`,
          size_mb: m.size_mb,
        }));
      allModels.push(...availableWhisper);
    } catch (err) {
      console.error('Failed to fetch Whisper models:', err);
    }

    // Fetch Parakeet models
    try {
      const parakeetModels = await invoke<RawModelInfo[]>('parakeet_get_available_models');
      const availableParakeet = parakeetModels
        .filter((m) => m.status === 'Available')
        .map((m) => ({
          provider: 'parakeet' as const,
          name: m.name,
          displayName: `⚡ Parakeet: ${m.name}`,
          size_mb: m.size_mb,
        }));
      allModels.push(...availableParakeet);
    } catch (err) {
      console.error('Failed to fetch Parakeet models:', err);
    }

    // Fetch downloaded TinyASR language packs
    try {
      await TinyAsrAPI.init();
      const tinyAsrModels = await TinyAsrAPI.getAvailableModels();
      allModels.push(
        ...tinyAsrModels
          .filter((m) => m.status === 'Available')
          .map((m) => ({
            provider: 'tinyasr' as const,
            name: m.name,
            displayName: `🪶 ${m.display_name}`,
            size_mb: m.size_mb,
            languages: m.languages,
          }))
      );
    } catch (err) {
      console.error('Failed to fetch TinyASR models:', err);
    }
    // Cloud models (OpenAI / OpenRouter): fetched live, static list as fallback
    const cloudLabels = { openai: 'OpenAI', openrouter: 'OpenRouter' } as const;
    const cloudProviders = ['openai', 'openrouter'] as const;
    const cloudModels = await Promise.all(
      cloudProviders.map(async (provider): Promise<ModelOption[]> => {
        let names: string[] = [];
        try {
          names = await fetchCloudTranscriptionModels(provider, null);
        } catch (err) {
          console.error(`Failed to fetch ${cloudLabels[provider]} transcription models:`, err);
        }
        if (names.length === 0) names = STATIC_CLOUD_MODELS[provider];
        const configured = transcriptModelConfig?.model;
        if (transcriptModelConfig?.provider === provider && configured && !names.includes(configured)) {
          names = [...names, configured];
        }
        return names.map((name) => ({
          provider,
          name,
          displayName: `☁️ ${cloudLabels[provider]}: ${name}`,
          size_mb: 0,
        }));
      })
    );
    allModels.push(...cloudModels.flat());

    setAvailableModels(allModels);

    // Set default model based on user's saved configuration
    const configuredProvider = transcriptModelConfig?.provider || '';
    const configuredModel = transcriptModelConfig?.model || '';

    // Try to match the configured model
    // Note: 'localWhisper' in config maps to 'whisper' provider in model list
    const configuredMatch = allModels.find(
      (m) =>
        (configuredProvider === 'localWhisper' && m.provider === 'whisper' && m.name === configuredModel) ||
        (configuredProvider === 'parakeet' && m.provider === 'parakeet' && m.name === configuredModel) ||
        (configuredProvider === 'tinyasr' && m.provider === 'tinyasr' && m.name === configuredModel) ||
        (configuredProvider === 'openai' && m.provider === 'openai' && m.name === configuredModel) ||
        (configuredProvider === 'openrouter' && m.provider === 'openrouter' && m.name === configuredModel)
    );

    // Only set default model if user hasn't manually selected one
    if (!userSelectedRef.current) {
      const fallback = configuredMatch ?? fallbackModel(allModels, configuredProvider);
      setSelectedModelKey(fallback ? `${fallback.provider}:${fallback.name}` : '');
    }

    setLoadingModels(false);
  }, [transcriptModelConfig]);

  // Reset user selection tracking (call when dialog opens fresh)
  const resetSelection = useCallback(() => {
    userSelectedRef.current = false;
    setSelectedModelKey('');
  }, []);

  return {
    availableModels,
    selectedModelKey,
    setSelectedModelKey: setSelectedModelKeyWithTracking,
    loadingModels,
    fetchModels,
    resetSelection,
  };
}
