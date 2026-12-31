import React, { useState, useEffect, useRef, useMemo } from 'react';
import { RefreshCw, Globe, Loader2, AlertCircle, CheckCircle2, X, Cpu, History } from 'lucide-react';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '../ui/dialog';
import { Button } from '../ui/button';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '../ui/select';
import { invoke } from '@tauri-apps/api/core';
import { listen, UnlistenFn } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { useConfig } from '@/contexts/ConfigContext';
import { LANGUAGES, effectiveLanguageFor, languagesForProvider } from '@/constants/languages';
import { useTranscriptionModels, ModelOption } from '@/hooks/useTranscriptionModels';
import Analytics from '@/lib/analytics';
import {
  TranscriptVersionInfo,
  SwitchTranscriptVersionResult,
  findMatchingVersion,
  formatLanguageLabel,
  formatVersionLabel,
} from '@/lib/transcriptVersions';

interface RetranscribeDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  meetingId: string;
  meetingFolderPath: string | null;
  onComplete?: () => void;
}

interface RetranscriptionProgress {
  meeting_id: string;
  stage: string;
  progress_percentage: number;
  message: string;
}

interface RetranscriptionResult {
  meeting_id: string;
  segments_count: number;
  duration_seconds: number;
  language: string | null;
  /** A saved transcript was loaded instead of transcribing */
  from_cache?: boolean;
}

interface RetranscriptionWarning {
  meeting_id: string;
  warning: string;
  details?: string | null;
}

interface RetranscriptionError {
  meeting_id: string;
  error: string;
}

export function RetranscribeDialog({
  open,
  onOpenChange,
  meetingId,
  meetingFolderPath,
  onComplete,
}: RetranscribeDialogProps) {
  const { selectedLanguage, transcriptModelConfig } = useConfig();
  const [isProcessing, setIsProcessing] = useState(false);
  const [progress, setProgress] = useState<RetranscriptionProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Which action failed, so a failed switch is not reported as a failed retranscription
  const [errorSource, setErrorSource] = useState<'retranscribe' | 'switch' | null>(null);
  const [selectedLang, setSelectedLang] = useState(selectedLanguage || 'auto');
  const [versions, setVersions] = useState<TranscriptVersionInfo[]>([]);
  const [isSwitching, setIsSwitching] = useState(false);

  // Use centralized model fetching hook
  const {
    availableModels,
    selectedModelKey,
    setSelectedModelKey,
    loadingModels,
    fetchModels,
    resetSelection,
  } = useTranscriptionModels(transcriptModelConfig);

  // Stable refs for callbacks to avoid listener re-registration
  const onCompleteRef = useRef(onComplete);
  const onOpenChangeRef = useRef(onOpenChange);
  useEffect(() => { onCompleteRef.current = onComplete; }, [onComplete]);
  useEffect(() => { onOpenChangeRef.current = onOpenChange; }, [onOpenChange]);

  // Track previous open state to only reset on closed→open transition
  const prevOpenRef = useRef(false);
  // Bumped on every open, so a switch started in an earlier session cannot close this one
  const openSessionRef = useRef(0);

  // Helper to get selected model details (memoized)
  const selectedModelDetails = useMemo((): ModelOption | undefined => {
    if (!selectedModelKey) return undefined;
    const colonIndex = selectedModelKey.indexOf(':');
    if (colonIndex === -1) return undefined;
    const provider = selectedModelKey.slice(0, colonIndex);
    const name = selectedModelKey.slice(colonIndex + 1);
    return availableModels.find(m => m.provider === provider && m.name === name);
  }, [selectedModelKey, availableModels]);
  const isParakeetModel = selectedModelDetails?.provider === 'parakeet';
  const isTinyAsrModel = selectedModelDetails?.provider === 'tinyasr';
  const packLanguages = selectedModelDetails?.languages;
  const availableLanguages = useMemo(
    () => languagesForProvider(LANGUAGES, selectedModelDetails?.provider, packLanguages),
    [selectedModelDetails?.provider, packLanguages],
  );
  // Derived, so the saved preference survives switching back to a model that supports it
  const effectiveLang = effectiveLanguageFor(selectedLang, selectedModelDetails?.provider, packLanguages);
  // A saved transcript for the selected model and language: switching to it is instant and free
  const matchedVersion = findMatchingVersion(versions, selectedModelDetails?.provider, selectedModelDetails?.name, effectiveLang);
  const savedFor = (model: ModelOption) =>
    findMatchingVersion(versions, model.provider, model.name, effectiveLanguageFor(selectedLang, model.provider, model.languages));

  useEffect(() => {
    if (isParakeetModel && selectedLang !== 'auto') {
      setSelectedLang('auto');
    }
  }, [isParakeetModel, selectedLang]);

  // Reset state only when dialog transitions from closed to open
  // This prevents re-initialization when config changes while dialog is already open
  useEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;

    if (open && !wasOpen) {
      openSessionRef.current += 1;
      resetSelection();
      setIsProcessing(false);
      setIsSwitching(false);
      setProgress(null);
      setError(null);
      setErrorSource(null);
      setSelectedLang(selectedLanguage || 'auto');

      // Fetch available models using centralized hook
      fetchModels();
    }
  }, [open, selectedLanguage, transcriptModelConfig, fetchModels]);

  // Saved transcripts of this meeting; the dialog works without them
  useEffect(() => {
    if (!open) return;
    let stale = false;
    setVersions([]);
    invoke<TranscriptVersionInfo[]>('get_transcript_versions_command', { meetingId })
      .then((list) => { if (!stale) setVersions(Array.isArray(list) ? list : []); })
      .catch((err) => console.error('Failed to load saved transcripts:', err));
    return () => { stale = true; };
  }, [open, meetingId]);

  // Listen for retranscription events
  useEffect(() => {
    if (!open) return;

    const unlisteners: UnlistenFn[] = [];
    const cleanedUpRef = { current: false };

    const setupListeners = async () => {
      // Progress events
      const unlistenProgress = await listen<RetranscriptionProgress>(
        'retranscription-progress',
        (event) => {
          if (event.payload.meeting_id === meetingId) {
            setProgress(event.payload);
          }
        }
      );
      if (cleanedUpRef.current) {
        unlistenProgress();
        return;
      }
      unlisteners.push(unlistenProgress);

      // Completion event
      const unlistenComplete = await listen<RetranscriptionResult>(
        'retranscription-complete',
        async (event) => {
          if (event.payload.meeting_id === meetingId) {
            // A saved transcript is not a fresh transcription: keep it out of those metrics
            await Analytics.track(event.payload.from_cache ? 'switch_saved_transcript' : 'enhance_transcript_completed', {
              success: 'true',
              duration_seconds: event.payload.duration_seconds.toString(),
              segments_count: event.payload.segments_count.toString(),
              from_cache: event.payload.from_cache ? 'true' : 'false',
            });

            setIsProcessing(false);
            toast.success(
              event.payload.from_cache
                ? `Loaded saved transcript! ${event.payload.segments_count} segments.`
                : `Retranscription complete! ${event.payload.segments_count} segments created.`
            );
            onCompleteRef.current?.();
            onOpenChangeRef.current(false);
          }
        }
      );
      if (cleanedUpRef.current) {
        unlistenComplete();
        unlisteners.forEach(u => u());
        return;
      }
      unlisteners.push(unlistenComplete);

      // Non-fatal warnings (e.g. transcript files on disk could not be updated)
      const unlistenWarning = await listen<RetranscriptionWarning>(
        'retranscription-warning',
        (event) => {
          if (event.payload.meeting_id === meetingId) {
            toast.warning(event.payload.warning, {
              description: event.payload.details ?? undefined,
            });
          }
        }
      );
      if (cleanedUpRef.current) {
        unlistenWarning();
        unlisteners.forEach(u => u());
        return;
      }
      unlisteners.push(unlistenWarning);

      // Error event
      const unlistenError = await listen<RetranscriptionError>(
        'retranscription-error',
        async (event) => {
          if (event.payload.meeting_id === meetingId) {
            await Analytics.trackError('enhance_transcript_failed', event.payload.error);

            setIsProcessing(false);
            setError(event.payload.error);
            setErrorSource('retranscribe');
          }
        }
      );
      if (cleanedUpRef.current) {
        unlistenError();
        unlisteners.forEach(u => u());
        return;
      }
      unlisteners.push(unlistenError);
    };

    setupListeners();

    return () => {
      cleanedUpRef.current = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [open, meetingId]);

  const handleUseSavedVersion = async (versionId: string) => {
    const session = openSessionRef.current;
    setIsSwitching(true);
    setError(null);
    setErrorSource(null);
    try {
      const result = await invoke<SwitchTranscriptVersionResult>('switch_transcript_version_command', {
        meetingId,
        versionId,
      });
      if (result?.warning) {
        toast.warning(result.warning, { description: result.warning_details ?? undefined });
      }
      toast.success(`Loaded saved transcript! ${result?.segments_count ?? 0} segments.`);
      // The transcript changed either way; only the session that started the switch closes
      onCompleteRef.current?.();
      if (session === openSessionRef.current) onOpenChangeRef.current(false);
    } catch (err: any) {
      if (session !== openSessionRef.current) return;
      setError(typeof err === 'string' ? err : (err?.message || String(err)));
      setErrorSource('switch');
    } finally {
      if (session === openSessionRef.current) setIsSwitching(false);
    }
  };

  const handleStartRetranscription = async (force = false) => {
    if (!meetingFolderPath) {
      setError('Meeting folder path not available');
      return;
    }

    setIsProcessing(true);
    setError(null);
    setErrorSource(null);
    setProgress(null);

    try {
      const languageToSend = isParakeetModel ? null : effectiveLang === 'auto' ? null : effectiveLang;
      await Analytics.track('enhance_transcript_started', {
        language: isParakeetModel ? 'auto' : (effectiveLang === 'auto' ? 'auto' : effectiveLang),
        model_provider: selectedModelDetails?.provider || '',
        model_name: selectedModelDetails?.name || ''
      });

      await invoke('start_retranscription_command', {
        meetingId,
        meetingFolderPath,
        language: languageToSend,
        model: selectedModelDetails?.name || null,
        provider: selectedModelDetails?.provider || null,
        force,
      });
    } catch (err: any) {
      setIsProcessing(false);
      const errorMsg = typeof err === 'string' ? err : (err?.message || String(err));
      setError(errorMsg);
      setErrorSource('retranscribe');

      await Analytics.trackError('enhance_transcript_failed', errorMsg);
    }
  };

  const handleCancel = async () => {
    if (isProcessing) {
      try {
        await invoke('cancel_retranscription_command');
        setIsProcessing(false);
        setProgress(null);
        toast.info('Retranscription cancelled');
      } catch (err) {
        console.error('Failed to cancel retranscription:', err);
      }
    }
    onOpenChange(false);
  };

  // Prevent closing during processing or a switch
  const isBusy = isProcessing || isSwitching;
  const handleOpenChange = (newOpen: boolean) => {
    if (!newOpen && isBusy) {
      return;
    }
    onOpenChange(newOpen);
  };

  const handleEscapeKeyDown = (event: KeyboardEvent) => {
    if (isBusy) {
      event.preventDefault();
    }
  };

  const handleInteractOutside = (event: Event) => {
    if (isBusy) {
      event.preventDefault();
    }
  };
  const isSwitchError = errorSource === 'switch';

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        className="sm:max-w-[450px]"
        onEscapeKeyDown={handleEscapeKeyDown}
        onInteractOutside={handleInteractOutside}
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            {isProcessing ? (
              <>
                <Loader2 className="h-5 w-5 animate-spin text-blue-600" />
                Retranscribing...
              </>
            ) : error ? (
              <>
                <AlertCircle className="h-5 w-5 text-red-600" />
                {isSwitchError ? 'Failed to Switch Transcript' : 'Retranscription Failed'}
              </>
            ) : (
              <>
                <RefreshCw className="h-5 w-5 text-blue-600" />
                Retranscribe Meeting
              </>
            )}
          </DialogTitle>
          <DialogDescription>
            {isProcessing
              ? progress?.message || 'Processing audio...'
              : error
                ? (isSwitchError ? 'Could not switch to the saved transcript' : 'An error occurred during retranscription')
                : 'Re-process the audio with different language settings'}
          </DialogDescription>
        </DialogHeader>

        <div className="min-w-0 space-y-4 py-4">
          {!isProcessing && !error && (
            !isParakeetModel ? (
              <div className="space-y-3">
                <div className="flex items-center gap-2">
                  <Globe className="h-4 w-4 text-muted-foreground" />
                  <span className="text-sm font-medium">Language</span>
                </div>
                <Select value={effectiveLang} onValueChange={setSelectedLang}>
                  <SelectTrigger className="w-full">
                    <SelectValue placeholder="Select language" />
                  </SelectTrigger>
                  <SelectContent className="max-h-60">
                    {availableLanguages.map((lang) => (
                      <SelectItem key={lang.code} value={lang.code}>
                        {lang.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p className="text-xs text-muted-foreground">
                  Select a specific language to improve accuracy, or use auto-detect
                </p>
                {isTinyAsrModel && (
                  <p className="text-xs text-muted-foreground">
                    TinyASR transcribes only this pack's languages{packLanguages?.length ? ` (${packLanguages.join(', ')})` : ''} and doesn't translate; other choices use Auto Detect.
                  </p>
                )}
              </div>
            ) : (
              <div className="space-y-3">
                <div className="flex items-center gap-2">
                  <Globe className="h-4 w-4 text-muted-foreground" />
                  <span className="text-sm font-medium">Language</span>
                </div>
                <p className="text-xs text-muted-foreground">
                  Language selection isn't supported for Parakeet. It always uses automatic detection.
                </p>
              </div>
            )
          )}

          {!isProcessing && !error && availableModels.length > 0 && (
            <div className="space-y-3">
              <div className="flex items-center gap-2">
                <Cpu className="h-4 w-4 text-muted-foreground" />
                <span className="text-sm font-medium">Model</span>
              </div>
              <Select value={selectedModelKey} onValueChange={setSelectedModelKey} disabled={loadingModels}>
                <SelectTrigger className="w-full">
                  <SelectValue placeholder={loadingModels ? "Loading models..." : "Select model"} />
                </SelectTrigger>
                <SelectContent>
                  {availableModels.map((model) => (
                    <SelectItem key={`${model.provider}:${model.name}`} value={`${model.provider}:${model.name}`}>
                      {model.displayName}{model.size_mb > 0 ? ` (${Math.round(model.size_mb)} MB)` : ''}{savedFor(model) ? ' • Saved' : ''}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <p className="text-xs text-muted-foreground">
                Choose a transcription model
              </p>
            </div>
          )}

          {!isProcessing && !error && versions.length > 0 && (
            <div className="space-y-2">
              <div className="flex items-center gap-2">
                <History className="h-4 w-4 text-muted-foreground" />
                <span className="text-sm font-medium">Saved Transcripts</span>
              </div>
              <ul className="max-h-40 overflow-y-auto divide-y rounded-md border text-sm">
                {versions.map((version) => (
                  <li key={version.id} className="flex items-center justify-between gap-2 px-3 py-2">
                    <div className="min-w-0">
                      <p className="truncate">{formatVersionLabel(version)}</p>
                      <p className="text-xs text-muted-foreground">
                        {version.segment_count} segments{version.provider !== 'original' ? ` · ${formatLanguageLabel(version.language)}` : ''}
                      </p>
                    </div>
                    {version.is_active ? (
                      <span className="shrink-0 rounded-full bg-green-100 px-2 py-0.5 text-xs text-green-800">Active</span>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={isSwitching || version.segment_count === 0}
                        onClick={() => handleUseSavedVersion(version.id)}
                        aria-label={`Use ${formatVersionLabel(version)}`}
                      >
                        Use
                      </Button>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {!isProcessing && !error && matchedVersion && (
            matchedVersion.is_active ? (
              <p className="text-xs text-muted-foreground">
                This model and language is already the active transcript.
              </p>
            ) : (
              <div className="flex items-start gap-2 rounded-lg border border-green-200 bg-green-50 p-3">
                <CheckCircle2 className="h-4 w-4 mt-0.5 shrink-0 text-green-700" />
                <p className="text-sm text-green-800">Saved transcript available — switching is instant and free.</p>
              </div>
            )
          )}

          {isProcessing && progress && (
            <div className="space-y-2">
              <div className="relative">
                <div className="w-full bg-gray-200 rounded-full h-3">
                  <div
                    className="bg-blue-600 h-3 rounded-full transition-all duration-300 ease-out"
                    style={{ width: `${Math.min(progress.progress_percentage, 100)}%` }}
                  />
                </div>
                <div className="flex justify-between text-xs text-gray-600 mt-1">
                  <span>{progress.stage}</span>
                  <span>{Math.round(progress.progress_percentage)}%</span>
                </div>
              </div>
              <p className="text-sm text-muted-foreground text-center">
                {progress.message}
              </p>
            </div>
          )}

          {error && (
            <div className="bg-red-50 border border-red-200 rounded-lg p-3">
              <p className="text-sm text-red-800">{error}</p>
            </div>
          )}
        </div>

        <DialogFooter>
          {!isProcessing && !error && (
            <>
              <Button variant="outline" onClick={() => onOpenChange(false)} disabled={isSwitching}>
                Cancel
              </Button>
              {matchedVersion && !matchedVersion.is_active ? (
                <>
                  <Button
                    variant="outline"
                    onClick={() => handleStartRetranscription(true)}
                    disabled={!meetingFolderPath || isSwitching || loadingModels}
                  >
                    <RefreshCw className="h-4 w-4 mr-2" />
                    Retranscribe Fresh
                  </Button>
                  <Button
                    onClick={() => handleUseSavedVersion(matchedVersion.id)}
                    className="bg-blue-600 hover:bg-blue-700"
                    disabled={isSwitching}
                  >
                    {isSwitching ? <Loader2 className="h-4 w-4 mr-2 animate-spin" /> : <History className="h-4 w-4 mr-2" />}
                    Use Saved Transcript
                  </Button>
                </>
              ) : (
                <Button
                  onClick={() => handleStartRetranscription(Boolean(matchedVersion))}
                  className="bg-blue-600 hover:bg-blue-700"
                  disabled={!meetingFolderPath || isSwitching || loadingModels}
                >
                  <RefreshCw className="h-4 w-4 mr-2" />
                  {matchedVersion ? 'Retranscribe Fresh' : 'Start Retranscription'}
                </Button>
              )}
            </>
          )}
          {isProcessing && (
            <Button variant="outline" onClick={handleCancel}>
              <X className="h-4 w-4 mr-2" />
              Cancel
            </Button>
          )}
          {error && (
            <>
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                Close
              </Button>
              <Button
                onClick={() => {
                  setError(null);
                  setErrorSource(null);
                  setProgress(null);
                }}
                variant="outline"
              >
                Try Again
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
