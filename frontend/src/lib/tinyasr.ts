// TinyASR language packs (TelegramMessenger/TinyASR): compact INT4 on-device models.
import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

export type TinyAsrModelStatus =
  | 'Available'
  | 'Missing'
  | 'Corrupted'
  | { Downloading: number }
  | { Error: string };

export interface TinyAsrModelInfo {
  name: string;
  display_name: string;
  size_mb: number;
  languages: string[];
  popular: boolean;
  status: TinyAsrModelStatus;
  description: string;
}

export interface TinyAsrDownloadProgressEvent {
  modelName: string;
  progress: number;
  status: 'downloading' | 'cancelled';
}

export type TinyAsrStatusType = 'available' | 'missing' | 'corrupted' | 'downloading' | 'error';

export function getModelStatusType(status: TinyAsrModelStatus): TinyAsrStatusType {
  if (status === 'Available') return 'available';
  if (status === 'Missing') return 'missing';
  if (status === 'Corrupted') return 'corrupted';
  return 'Downloading' in status ? 'downloading' : 'error';
}

/** Download percentage, or null when the pack is not downloading. */
export function getDownloadProgress(status: TinyAsrModelStatus): number | null {
  return typeof status === 'object' && 'Downloading' in status ? status.Downloading : null;
}

export class TinyAsrAPI {
  static init(): Promise<void> {
    return invoke('tinyasr_init');
  }

  static getAvailableModels(): Promise<TinyAsrModelInfo[]> {
    return invoke('tinyasr_get_available_models');
  }

  static loadModel(modelName: string): Promise<void> {
    return invoke('tinyasr_load_model', { modelName });
  }

  static getCurrentModel(): Promise<string | null> {
    return invoke('tinyasr_get_current_model');
  }

  static isModelLoaded(): Promise<boolean> {
    return invoke('tinyasr_is_model_loaded');
  }

  static hasAvailableModels(): Promise<boolean> {
    return invoke('tinyasr_has_available_models');
  }

  static validateModelReady(): Promise<string> {
    return invoke('tinyasr_validate_model_ready');
  }

  static downloadModel(modelName: string): Promise<void> {
    return invoke('tinyasr_download_model', { modelName });
  }

  /** Resolves false when the pack was not downloading. */
  static cancelDownload(modelName: string): Promise<boolean> {
    return invoke('tinyasr_cancel_download', { modelName });
  }

  static deleteModel(modelName: string): Promise<void> {
    return invoke('tinyasr_delete_model', { modelName });
  }

  static getModelsDirectory(): Promise<string> {
    return invoke('tinyasr_get_models_directory');
  }

  static openModelsFolder(): Promise<void> {
    return invoke('tinyasr_open_models_folder');
  }
}

// Packs whose languages differ from their name (mirrors `catalog::PACKS` in Rust)
const PACK_LANGUAGE_OVERRIDES: Record<string, string[]> = {
  uz: ['en', 'uz'],
  'nl-sv-no-da-is-af': ['nl', 'sv', 'no', 'nb', 'nn', 'da', 'is', 'af'],
};

/** Offline fallback for a pack's languages; prefer `TinyAsrModelInfo.languages` from Rust. */
export function tinyAsrPackLanguages(packName: string): string[] {
  return PACK_LANGUAGE_OVERRIDES[packName] ?? packName.split('-').filter(Boolean);
}

/** A pack's languages as Rust reports them, with `tinyAsrPackLanguages` until (or unless) that loads. */
export function useTinyAsrPackLanguages(packName?: string): string[] | undefined {
  const [reported, setReported] = useState<Record<string, string[]>>({});
  useEffect(() => {
    if (!packName) return;
    let active = true;
    TinyAsrAPI.getAvailableModels()
      .then((models) => {
        if (active) setReported(Object.fromEntries(models.map((m) => [m.name, m.languages])));
      })
      .catch((err) => console.error('Failed to read TinyASR pack languages:', err));
    return () => {
      active = false;
    };
  }, [packName]);
  return packName ? (reported[packName] ?? tinyAsrPackLanguages(packName)) : undefined;
}
