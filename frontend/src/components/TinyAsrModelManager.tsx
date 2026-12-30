import React, { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'sonner';
import { ChevronDown, ChevronRight, FolderOpen, Search, Trash2 } from 'lucide-react';
import {
  TinyAsrAPI,
  TinyAsrDownloadProgressEvent,
  TinyAsrModelInfo,
  TinyAsrModelStatus,
  getDownloadProgress,
  getModelStatusType,
} from '../lib/tinyasr';

interface TinyAsrModelManagerProps {
  selectedModel?: string;
  onModelSelect?: (modelName: string) => void;
  className?: string;
  autoSave?: boolean;
}

const errorMessage = (err: unknown) => (err instanceof Error ? err.message : String(err));

export function TinyAsrModelManager({
  selectedModel,
  onModelSelect,
  className = '',
  autoSave = false,
}: TinyAsrModelManagerProps) {
  const [models, setModels] = useState<TinyAsrModelInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState('');
  const [showAll, setShowAll] = useState(false);

  // Download events outlive renders; read the latest props and state through refs
  const onModelSelectRef = useRef(onModelSelect);
  const autoSaveRef = useRef(autoSave);
  const selectedModelRef = useRef(selectedModel);
  const modelsRef = useRef(models);
  // The latest pack the user chose to download; selected when it finishes unless they picked another meanwhile
  const pendingSelectRef = useRef<string | null>(null);
  useEffect(() => {
    onModelSelectRef.current = onModelSelect;
    autoSaveRef.current = autoSave;
    selectedModelRef.current = selectedModel;
    modelsRef.current = models;
  }, [onModelSelect, autoSave, selectedModel, models]);

  const setStatus = (modelName: string, status: TinyAsrModelStatus) =>
    setModels(prev => prev.map(m => (m.name === modelName ? { ...m, status } : m)));
  const clearCancelling = (modelName: string) =>
    setCancelling(prev => {
      const next = new Set(prev);
      next.delete(modelName);
      return next;
    });
  const nameOf = (modelName: string, list: TinyAsrModelInfo[] = models) =>
    list.find(m => m.name === modelName)?.display_name ?? modelName;

  /** Saves (when autoSave) and then applies a selection; false, with an error toast, if saving failed. */
  const applySelection = async (modelName: string): Promise<boolean> => {
    if (autoSaveRef.current) {
      try {
        await invoke('api_save_transcript_config', { provider: 'tinyasr', model: modelName, apiKey: null });
      } catch (err) {
        console.error('Failed to save TinyASR pack selection:', err);
        toast.error(`Couldn't select ${modelName}`, { description: errorMessage(err), duration: 6000 });
        return false;
      }
    }
    onModelSelectRef.current?.(modelName);
    return true;
  };

  // Listen before loading so no progress event is missed, then load the catalog
  useEffect(() => {
    let disposed = false;
    const registrations = Promise.all([
      listen<TinyAsrDownloadProgressEvent>('tinyasr-model-download-progress', ({ payload }) => {
        const { modelName, progress, status } = payload;
        if (status === 'cancelled') {
          clearCancelling(modelName);
          setStatus(modelName, 'Missing');
          toast.info(`${modelName} download cancelled`, { duration: 3000 });
          return;
        }
        setStatus(modelName, { Downloading: progress });
      }),
      listen<{ modelName: string }>('tinyasr-model-download-complete', async ({ payload }) => {
        const { modelName } = payload;
        clearCancelling(modelName);
        setStatus(modelName, 'Available');
        // Never replace a usable selection unless this is the download the user is waiting on
        const current = selectedModelRef.current;
        const hasUsableSelection = !!current && modelsRef.current.some(m => m.name === current && m.status === 'Available');
        const awaited = pendingSelectRef.current === modelName;
        const waitingOnOther = pendingSelectRef.current !== null && !awaited;
        if (awaited) pendingSelectRef.current = null;
        const selected = (awaited || (!hasUsableSelection && !waitingOnOther)) && (await applySelection(modelName));
        toast.success(`${modelName} ready`, {
          description: selected ? 'Language pack downloaded and selected' : 'Language pack downloaded',
          duration: 4000,
        });
      }),
      listen<{ modelName: string; error: string }>('tinyasr-model-download-error', ({ payload }) => {
        const { modelName, error } = payload;
        clearCancelling(modelName);
        setStatus(modelName, { Error: error });
        toast.error(`Failed to download ${modelName}`, { description: error, duration: 6000 });
      }),
    ]);

    (async () => {
      try {
        await registrations;
        await TinyAsrAPI.init();
        const list = await TinyAsrAPI.getAvailableModels();
        if (!disposed) setModels(list);
      } catch (err) {
        console.error('Failed to load TinyASR packs:', err);
        if (!disposed) setError(errorMessage(err));
      } finally {
        if (!disposed) setLoading(false);
      }
    })();

    return () => {
      disposed = true;
      registrations.then(unlisteners => unlisteners.forEach(unlisten => unlisten())).catch(() => {});
    };
  }, []);

  const downloadModel = async (modelName: string) => {
    pendingSelectRef.current = modelName;
    setStatus(modelName, { Downloading: 0 });
    try {
      await TinyAsrAPI.downloadModel(modelName);
    } catch (err) {
      // The error event normally reports this too; keep the card retryable either way
      setStatus(modelName, { Error: errorMessage(err) });
    }
  };

  const cancelDownload = async (modelName: string) => {
    setCancelling(prev => new Set(prev).add(modelName));
    try {
      // false: nothing was downloading (it just finished or failed), so the events already settled it
      if (!(await TinyAsrAPI.cancelDownload(modelName))) clearCancelling(modelName);
    } catch (err) {
      clearCancelling(modelName);
      toast.error('Failed to cancel download', { description: errorMessage(err), duration: 4000 });
    }
  };

  const selectModel = async (modelName: string) => {
    // An explicit choice outranks a download still waiting to be selected
    pendingSelectRef.current = null;
    if (await applySelection(modelName)) toast.success(`Switched to ${nameOf(modelName)}`, { duration: 3000 });
  };

  const deleteModel = async (modelName: string) => {
    try {
      await TinyAsrAPI.deleteModel(modelName);
      setModels(await TinyAsrAPI.getAvailableModels());
      toast.success(`${nameOf(modelName)} deleted`, { duration: 3000 });
    } catch (err) {
      toast.error(`Failed to delete ${nameOf(modelName)}`, { description: errorMessage(err), duration: 4000 });
    }
  };

  const openModelsFolder = async () => {
    try {
      await TinyAsrAPI.openModelsFolder();
    } catch (err) {
      toast.error('Failed to open models folder', { description: errorMessage(err) });
    }
  };

  if (loading) {
    return (
      <div className={`animate-pulse space-y-2 ${className}`}>
        <div className="h-14 bg-gray-100 rounded-lg" />
        <div className="h-14 bg-gray-100 rounded-lg" />
      </div>
    );
  }

  if (error) {
    return (
      <div className={`bg-red-50 border border-red-200 rounded-lg p-4 ${className}`}>
        <p className="text-sm text-red-800">Failed to load TinyASR language packs</p>
        <p className="text-xs text-red-600 mt-1">{error}</p>
      </div>
    );
  }

  const q = query.trim().toLowerCase();
  const matches = (m: TinyAsrModelInfo) =>
    !q ||
    m.name.toLowerCase().includes(q) ||
    m.display_name.toLowerCase().includes(q) ||
    m.languages.some(lang => lang.toLowerCase().startsWith(q));
  const popular = models.filter(m => m.popular && matches(m));
  const others = models.filter(m => !m.popular && matches(m));
  const othersOpen = showAll || q !== '';

  const card = (model: TinyAsrModelInfo) => (
    <PackCard
      key={model.name}
      model={model}
      isSelected={selectedModel === model.name}
      isCancelling={cancelling.has(model.name)}
      onSelect={() => selectModel(model.name)}
      onDownload={() => downloadModel(model.name)}
      onCancel={() => cancelDownload(model.name)}
      onDelete={() => deleteModel(model.name)}
    />
  );

  return (
    <div className={`space-y-3 ${className}`}>
      <div className="flex items-center gap-2">
        <div className="relative flex-1">
          <Search className="absolute left-2.5 top-1/2 -translate-y-1/2 h-4 w-4 text-gray-400" />
          <input
            type="search"
            value={query}
            onChange={e => setQuery(e.target.value)}
            placeholder={`Search all ${models.length} packs by name or language (e.g. ja, hi)`}
            aria-label="Search TinyASR language packs"
            className="w-full pl-8 pr-3 py-1.5 text-sm border border-gray-300 rounded-md focus:outline-none focus:ring-1 focus:ring-blue-500 focus:border-blue-500"
          />
        </div>
        <button
          type="button"
          onClick={openModelsFolder}
          className="flex items-center gap-1 text-xs text-gray-600 hover:text-gray-900 px-2 py-1.5 rounded hover:bg-gray-100"
          title="Open models folder"
        >
          <FolderOpen className="h-4 w-4" /> Folder
        </button>
      </div>

      {popular.length > 0 && (
        <div className="space-y-2">
          <h4 className="text-xs font-semibold uppercase tracking-wide text-gray-500">Popular packs</h4>
          {popular.map(card)}
        </div>
      )}

      {others.length > 0 && (
        <div className="space-y-2">
          <button
            type="button"
            onClick={() => setShowAll(open => !open)}
            disabled={q !== ''}
            aria-expanded={othersOpen}
            className="flex items-center gap-1 text-xs font-semibold uppercase tracking-wide text-gray-500 hover:text-gray-700 disabled:hover:text-gray-500"
          >
            {othersOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
            {q ? 'More packs' : `More language packs (${others.length})`}
          </button>
          {othersOpen && others.map(card)}
        </div>
      )}

      {popular.length === 0 && others.length === 0 && (
        <p className="text-sm text-gray-500 text-center py-4">No language pack matches “{query}”.</p>
      )}

      <p className="text-[11px] text-gray-400 text-center pt-1">
        Model weights by TelegramMessenger/TinyASR (Apache-2.0, trained on YODAS CC BY 3.0).
      </p>
    </div>
  );
}

interface PackCardProps {
  model: TinyAsrModelInfo;
  isSelected: boolean;
  isCancelling: boolean;
  onSelect: () => void;
  onDownload: () => void;
  onCancel: () => void;
  onDelete: () => void;
}

function PackCard({ model, isSelected, isCancelling, onSelect, onDownload, onCancel, onDelete }: PackCardProps) {
  const statusType = getModelStatusType(model.status);
  const progress = getDownloadProgress(model.status);
  const isAvailable = statusType === 'available';
  const button = 'px-3 py-1 rounded-md text-xs font-medium text-white transition-colors';

  return (
    <div
      onClick={isAvailable ? onSelect : undefined}
      className={`group rounded-lg border-2 px-3 py-2 transition-colors ${
        isSelected && isAvailable
          ? 'border-blue-500 bg-blue-50 cursor-pointer'
          : isAvailable
            ? 'border-gray-200 bg-white hover:border-gray-300 cursor-pointer'
            : 'border-gray-200 bg-gray-50'
      }`}
    >
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <span className="text-sm font-semibold text-gray-900 truncate">{model.display_name}</span>
            <span className="text-xs text-gray-500 shrink-0">{model.size_mb} MB</span>
            {isSelected && isAvailable && (
              <span className="bg-blue-600 text-white px-1.5 rounded-full text-xs font-medium">✓</span>
            )}
          </div>
          <div className="flex flex-wrap gap-1 mt-1">
            {model.languages.map(lang => (
              <span key={lang} className="px-1.5 py-0.5 rounded bg-gray-100 text-gray-600 text-[10px] font-medium uppercase">
                {lang}
              </span>
            ))}
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0" onClick={e => e.stopPropagation()}>
          {isAvailable && (
            <>
              <span className="flex items-center gap-1 text-xs font-medium text-green-600">
                <span className="w-2 h-2 bg-green-500 rounded-full" /> Ready
              </span>
              <button
                type="button"
                onClick={onDelete}
                className="p-1 text-gray-400 hover:text-red-600 opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity"
                title="Delete pack to free up space"
                aria-label={`Delete ${model.display_name}`}
              >
                <Trash2 className="h-4 w-4" />
              </button>
            </>
          )}
          {statusType === 'missing' && (
            <button type="button" onClick={onDownload} className={`${button} bg-blue-600 hover:bg-blue-700`}>
              Download
            </button>
          )}
          {statusType === 'error' && (
            <button type="button" onClick={onDownload} className={`${button} bg-red-600 hover:bg-red-700`}>
              Retry
            </button>
          )}
          {statusType === 'corrupted' && (
            <>
              <button type="button" onClick={onDelete} className={`${button} bg-orange-600 hover:bg-orange-700`}>
                Delete
              </button>
              <button type="button" onClick={onDownload} className={`${button} bg-blue-600 hover:bg-blue-700`}>
                Re-download
              </button>
            </>
          )}
          {progress !== null && (
            isCancelling ? (
              <span className="text-xs text-gray-500">Cancelling…</span>
            ) : (
              <button
                type="button"
                onClick={onCancel}
                className="text-xs text-gray-600 hover:text-red-600 px-2 py-1 rounded hover:bg-red-50"
              >
                Cancel
              </button>
            )
          )}
        </div>
      </div>

      {statusType === 'error' && typeof model.status === 'object' && 'Error' in model.status && (
        <p className="text-xs text-red-600 mt-1 truncate" title={model.status.Error}>{model.status.Error}</p>
      )}

      {progress !== null && (
        <div className="mt-2">
          <div className="w-full h-1.5 bg-gray-200 rounded-full overflow-hidden">
            <div className="h-full bg-blue-600 rounded-full transition-all duration-300" style={{ width: `${progress}%` }} />
          </div>
          <p className="text-xs text-gray-500 mt-1">
            {Math.round(progress)}% of {model.size_mb} MB
          </p>
        </div>
      )}
    </div>
  );
}
