import { useState, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'sonner';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from './ui/select';
import { Input } from './ui/input';
import { Button } from './ui/button';
import { Label } from './ui/label';
import { Eye, EyeOff, Lock, Unlock } from 'lucide-react';
import { ModelManager } from './WhisperModelManager';
import { ParakeetModelManager } from './ParakeetModelManager';
import { TinyAsrModelManager } from './TinyAsrModelManager';
import { DEFAULT_TINYASR_PACK } from '../constants/modelDefaults';
import { STATIC_CLOUD_MODELS, fetchCloudTranscriptionModels } from '../hooks/useTranscriptionModels';


export interface TranscriptModelProps {
    provider: 'localWhisper' | 'parakeet' | 'tinyasr' | 'deepgram' | 'elevenLabs' | 'groq' | 'openai' | 'openrouter';
    model: string;
    apiKey?: string | null;
}

/** Local providers pick their model in a model manager and need no API key. */
const isLocalProvider = (provider: string) =>
    provider === 'localWhisper' || provider === 'parakeet' || provider === 'tinyasr';

export interface TranscriptSettingsProps {
    transcriptModelConfig: TranscriptModelProps;
    setTranscriptModelConfig: (config: TranscriptModelProps) => void;
    onModelSelect?: () => void;
}

export function TranscriptSettings({ transcriptModelConfig, setTranscriptModelConfig, onModelSelect }: TranscriptSettingsProps) {
    const [apiKey, setApiKey] = useState<string | null>(transcriptModelConfig.apiKey || null);
    const [showApiKey, setShowApiKey] = useState<boolean>(false);
    const [isApiKeyLocked, setIsApiKeyLocked] = useState<boolean>(true);
    const [isLockButtonVibrating, setIsLockButtonVibrating] = useState<boolean>(false);
    const [uiProvider, setUiProvider] = useState<TranscriptModelProps['provider']>(transcriptModelConfig.provider);
    const [isSaving, setIsSaving] = useState<boolean>(false);
    // Provider the key field's content belongs to: a key must only be sent to its own provider's host.
    const [keyProvider, setKeyProvider] = useState<TranscriptModelProps['provider']>(transcriptModelConfig.provider);
    const [fetchedModels, setFetchedModels] = useState<{ provider: string; ids: string[] }>({ provider: '', ids: [] });
    const [modelsLoading, setModelsLoading] = useState<boolean>(false);
    const [modelsError, setModelsError] = useState<string | null>(null);

    // Sync uiProvider when backend config changes (e.g., after model selection or initial load)
    useEffect(() => {
        setUiProvider(transcriptModelConfig.provider);
    }, [transcriptModelConfig.provider]);

    useEffect(() => {
        if (isLocalProvider(transcriptModelConfig.provider)) {
            setApiKey(null);
        }
    }, [transcriptModelConfig.provider]);

    // Load the stored key for the active provider. The field's local state is
    // initialized before the async config load resolves, so this also runs
    // when the provider becomes known after load.
    useEffect(() => {
        const provider = transcriptModelConfig.provider;
        if (['deepgram', 'elevenLabs', 'groq', 'openai', 'openrouter'].includes(provider)) {
            fetchApiKey(provider);
        }
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [transcriptModelConfig.provider]);

    const fetchApiKey = async (provider: string) => {
        try {

            const data = await invoke('api_get_transcript_api_key', { provider }) as string;

            setApiKey(data || '');
        } catch (err) {
            console.error('Error fetching API key:', err);
            setApiKey(null);
        }
        setKeyProvider(provider as TranscriptModelProps['provider']);
    };

    // Auto-load the cloud model list: on provider change, once the stored key has
    // loaded, and shortly after the key field stops changing.
    useEffect(() => {
        setModelsError(null);
        if ((uiProvider !== 'openai' && uiProvider !== 'openrouter') || keyProvider !== uiProvider) {
            setModelsLoading(false);
            return;
        }
        const key = apiKey?.trim() || null;
        if (uiProvider === 'openai' && !key) {
            setModelsLoading(false);
            return;
        }
        let cancelled = false;
        const timer = setTimeout(async () => {
            setModelsLoading(true);
            try {
                const ids = await fetchCloudTranscriptionModels(uiProvider, key);
                if (!cancelled) setFetchedModels({ provider: uiProvider, ids });
            } catch (err) {
                if (!cancelled) {
                    setFetchedModels({ provider: '', ids: [] });
                    setModelsError(err instanceof Error ? err.message : String(err));
                }
            } finally {
                if (!cancelled) setModelsLoading(false);
            }
        }, 600);
        return () => {
            cancelled = true;
            clearTimeout(timer);
        };
    }, [uiProvider, apiKey, keyProvider]);

    const modelOptions = {
        localWhisper: [], // Model selection handled by ModelManager component
        parakeet: [], // Model selection handled by ParakeetModelManager component
        tinyasr: [], // Pack selection handled by TinyAsrModelManager component
        deepgram: ['nova-2-phonecall'],
        elevenLabs: ['eleven_multilingual_v2'],
        groq: ['llama-3.3-70b-versatile'],
        ...STATIC_CLOUD_MODELS,
    };
    // Fetched list when available, else the static one; the configured model always stays selectable.
    const fetchedIds = fetchedModels.provider === uiProvider ? fetchedModels.ids : [];
    let shownModels: string[] = fetchedIds.length > 0 ? fetchedIds : modelOptions[uiProvider];
    if (transcriptModelConfig.provider === uiProvider && transcriptModelConfig.model && !shownModels.includes(transcriptModelConfig.model)) {
        shownModels = [...shownModels, transcriptModelConfig.model];
    }
    const requiresApiKey = ['deepgram', 'elevenLabs', 'groq', 'openai', 'openrouter'].includes(uiProvider);

    // Persist the currently shown selection (provider + model + API key) to the backend.
    // Mirrors the Save flow of the summary model settings.
    const handleSave = async () => {
        setIsSaving(true);
        try {
            const providerNeedsKey = ['deepgram', 'elevenLabs', 'groq', 'openai', 'openrouter'].includes(uiProvider);
            // Empty string (field unlocked and cleared) deletes the stored key; null leaves it untouched.
            const keyToSave = providerNeedsKey ? (apiKey && apiKey.trim() ? apiKey.trim() : '') : null;

            await invoke('api_save_transcript_config', {
                provider: uiProvider,
                model: transcriptModelConfig.model,
                apiKey: keyToSave,
            });

            // Sync in-app state so readiness checks pick the new config immediately
            setTranscriptModelConfig({
                provider: uiProvider,
                model: transcriptModelConfig.model,
                apiKey: keyToSave ?? transcriptModelConfig.apiKey ?? null,
            });

            toast.success('Transcription settings saved');
        } catch (err) {
            console.error('Failed to save transcription settings:', err);
            toast.error('Failed to save transcription settings', {
                description: err instanceof Error ? err.message : String(err),
            });
        } finally {
            setIsSaving(false);
        }
    };

    const handleInputClick = () => {
        if (isApiKeyLocked) {
            setIsLockButtonVibrating(true);
            setTimeout(() => setIsLockButtonVibrating(false), 500);
        }
    };

    const handleWhisperModelSelect = (modelName: string) => {
        // Always update config when model is selected, regardless of current provider
        // This ensures the model is set when user switches back
        setTranscriptModelConfig({
            ...transcriptModelConfig,
            provider: 'localWhisper', // Ensure provider is set correctly
            model: modelName
        });
        // Close modal after selection
        if (onModelSelect) {
            onModelSelect();
        }
    };

    const handleTinyAsrModelSelect = (modelName: string) => {
        setTranscriptModelConfig({
            ...transcriptModelConfig,
            provider: 'tinyasr',
            model: modelName
        });
        if (onModelSelect) {
            onModelSelect();
        }
    };

    const handleParakeetModelSelect = (modelName: string) => {
        // Always update config when model is selected, regardless of current provider
        // This ensures the model is set when user switches back
        setTranscriptModelConfig({
            ...transcriptModelConfig,
            provider: 'parakeet', // Ensure provider is set correctly
            model: modelName
        });
        // Close modal after selection
        if (onModelSelect) {
            onModelSelect();
        }
    };

    return (
        <div>
            <div>
                {/* <div className="flex justify-between items-center mb-4">
                    <h3 className="text-lg font-semibold text-gray-900">Transcript Settings</h3>
                </div> */}
                <div className="space-y-4 pb-6">
                    <div>
                        <Label className="block text-sm font-medium text-gray-700 mb-1">
                            Transcript Model
                        </Label>
                        <div className="flex space-x-2 mx-1">
                            <Select
                                value={uiProvider}
                                onValueChange={(value) => {
                                    const provider = value as TranscriptModelProps['provider'];
                                    setUiProvider(provider);
                                    if (provider === 'tinyasr' && transcriptModelConfig.provider !== 'tinyasr') {
                                        // Start from the default pack so another provider's model name
                                        // is never saved as a TinyASR pack.
                                        setTranscriptModelConfig({ ...transcriptModelConfig, provider, model: DEFAULT_TINYASR_PACK });
                                    } else if (!isLocalProvider(provider)) {
                                        // Reset the model to this provider's default so a stale
                                        // model from another provider (e.g. parakeet-*) is never
                                        // shown or saved alongside it.
                                        setTranscriptModelConfig({
                                            ...transcriptModelConfig,
                                            provider,
                                            model: modelOptions[provider][0],
                                        });
                                    }
                                }}
                            >
                                <SelectTrigger className='focus:ring-1 focus:ring-blue-500 focus:border-blue-500'>
                                    <SelectValue placeholder="Select provider" />
                                </SelectTrigger>
                                <SelectContent>
                                    <SelectItem value="parakeet">⚡ Parakeet (Recommended - Real-time / Accurate)</SelectItem>
                                    <SelectItem value="localWhisper">🏠 Local Whisper (High Accuracy)</SelectItem>
                                    <SelectItem value="tinyasr">🪶 TinyASR (Local • ~35MB language packs)</SelectItem>
                                    <SelectItem value="openai">☁️ OpenAI (Cloud)</SelectItem>
                                    <SelectItem value="openrouter">☁️ OpenRouter (Cloud)</SelectItem>
                                </SelectContent>
                            </Select>

                            {!isLocalProvider(uiProvider) && (
                                <Select
                                    value={transcriptModelConfig.model}
                                    onValueChange={(value) => {
                                        const model = value as TranscriptModelProps['model'];
                                        setTranscriptModelConfig({ ...transcriptModelConfig, provider: uiProvider, model });
                                    }}
                                >
                                    <SelectTrigger className='focus:ring-1 focus:ring-blue-500 focus:border-blue-500'>
                                        <SelectValue placeholder="Select model" />
                                    </SelectTrigger>
                                    <SelectContent>
                                        {shownModels.map((model) => (
                                            <SelectItem key={model} value={model}>{model}</SelectItem>
                                        ))}
                                    </SelectContent>
                                </Select>
                            )}

                        </div>
                        {(uiProvider === 'openai' || uiProvider === 'openrouter') && (modelsLoading || modelsError) && (
                            <p className="text-xs text-gray-500 mt-2 mx-1">
                                {modelsLoading ? 'Loading models…' : `Could not load models: ${modelsError}. Showing the default list.`}
                            </p>
                        )}
                        {(uiProvider === 'openai' || uiProvider === 'openrouter') && (
                            <p className="text-xs text-gray-500 mt-2 mx-1">
                                Cloud transcription uploads audio in chunks over your connection while recording; results depend on network latency.
                            </p>
                        )}
                    </div>

                    {uiProvider === 'localWhisper' && (
                        <div className="mt-6">
                            <ModelManager
                                selectedModel={transcriptModelConfig.provider === 'localWhisper' ? transcriptModelConfig.model : undefined}
                                onModelSelect={handleWhisperModelSelect}
                                autoSave={true}
                            />
                        </div>
                    )}

                    {uiProvider === 'parakeet' && (
                        <div className="mt-6">
                            <ParakeetModelManager
                                selectedModel={transcriptModelConfig.provider === 'parakeet' ? transcriptModelConfig.model : undefined}
                                onModelSelect={handleParakeetModelSelect}
                                autoSave={true}
                            />
                        </div>
                    )}

                    {uiProvider === 'tinyasr' && (
                        <div className="mt-6">
                            <TinyAsrModelManager
                                selectedModel={transcriptModelConfig.provider === 'tinyasr' ? transcriptModelConfig.model : undefined}
                                onModelSelect={handleTinyAsrModelSelect}
                                autoSave={true}
                            />
                        </div>
                    )}


                    {requiresApiKey && (
                        <div>
                            <Label className="block text-sm font-medium text-gray-700 mb-1">
                                API Key
                            </Label>
                            <div className="relative mx-1">
                                <Input
                                    type={showApiKey ? "text" : "password"}
                                    className={`pr-24 focus:ring-1 focus:ring-blue-500 focus:border-blue-500 ${isApiKeyLocked ? 'bg-gray-100 cursor-not-allowed' : ''
                                        }`}
                                    value={apiKey || ''}
                                    onChange={(e) => {
                                        setApiKey(e.target.value);
                                        setKeyProvider(uiProvider);
                                    }}
                                    disabled={isApiKeyLocked}
                                    onClick={handleInputClick}
                                    placeholder="Enter your API key"
                                />
                                {isApiKeyLocked && (
                                    <div
                                        onClick={handleInputClick}
                                        className="absolute inset-0 flex items-center justify-center bg-gray-100 bg-opacity-50 rounded-md cursor-not-allowed"
                                    />
                                )}
                                <div className="absolute inset-y-0 right-0 pr-1 flex items-center">
                                    <Button
                                        type="button"
                                        variant="ghost"
                                        size="icon"
                                        onClick={() => setIsApiKeyLocked(!isApiKeyLocked)}
                                        className={`transition-colors duration-200 ${isLockButtonVibrating ? 'animate-vibrate text-red-500' : ''
                                            }`}
                                        title={isApiKeyLocked ? "Unlock to edit" : "Lock to prevent editing"}
                                    >
                                        {isApiKeyLocked ? <Lock className="h-4 w-4" /> : <Unlock className="h-4 w-4" />}
                                    </Button>
                                    <Button
                                        type="button"
                                        variant="ghost"
                                        size="icon"
                                        onClick={() => setShowApiKey(!showApiKey)}
                                    >
                                        {showApiKey ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                                    </Button>
                                </div>
                            </div>
                        </div>
                    )}

                    <div className="flex justify-end pt-2">
                        <Button
                            onClick={handleSave}
                            disabled={isSaving}
                            className="min-w-[80px]"
                        >
                            {isSaving ? 'Saving…' : 'Save'}
                        </Button>
                    </div>
                </div>
            </div>
        </div >
    )
}








