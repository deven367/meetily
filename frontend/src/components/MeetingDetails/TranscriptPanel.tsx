"use client";

import { Transcript, TranscriptSegmentData } from '@/types';
import { TranscriptView } from '@/components/TranscriptView';
import { VirtualizedTranscriptView } from '@/components/VirtualizedTranscriptView';
import { TranscriptButtonGroup } from './TranscriptButtonGroup';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'sonner';
import {
  TranscriptVersionInfo,
  SwitchTranscriptVersionResult,
  formatVersionLabel,
} from '@/lib/transcriptVersions';

interface TranscriptPanelProps {
  transcripts: Transcript[];
  customPrompt: string;
  onPromptChange: (value: string) => void;
  onCopyTranscript: () => void;
  onSaveTranscript: () => void;
  onOpenMeetingFolder: () => Promise<void>;
  isRecording: boolean;
  disableAutoScroll?: boolean;

  // Optional pagination props (when using virtualization)
  usePagination?: boolean;
  segments?: TranscriptSegmentData[];
  hasMore?: boolean;
  isLoadingMore?: boolean;
  totalCount?: number;
  loadedCount?: number;
  onLoadMore?: () => void;

  // Retranscription props
  meetingId?: string;
  meetingFolderPath?: string | null;
  onRefetchTranscripts?: () => Promise<void>;
}

export function TranscriptPanel({
  transcripts,
  customPrompt,
  onPromptChange,
  onCopyTranscript,
  onSaveTranscript,
  onOpenMeetingFolder,
  isRecording,
  disableAutoScroll = false,
  usePagination = false,
  segments,
  hasMore,
  isLoadingMore,
  totalCount,
  loadedCount,
  onLoadMore,
  meetingId,
  meetingFolderPath,
  onRefetchTranscripts,
}: TranscriptPanelProps) {
  // Convert transcripts to segments if pagination is not used but we want virtualization
  const convertedSegments = useMemo(() => {
    if (usePagination && segments) {
      return segments;
    }
    // Convert transcripts to segments for virtualization
    return transcripts.map(t => ({
      id: t.id,
      timestamp: t.audio_start_time ?? 0,
      endTime: t.audio_end_time,
      text: t.text,
      confidence: t.confidence,
    }));
  }, [transcripts, usePagination, segments]);

  // Saved transcript versions of this meeting
  const [versions, setVersions] = useState<TranscriptVersionInfo[]>([]);
  const [switchingId, setSwitchingId] = useState<string | null>(null);
  // Each load gets a generation; only the latest one may set the list, so a slow earlier
  // response (same meeting or a previous one) never overwrites a newer one
  const loadGenRef = useRef(0);

  const loadVersions = useCallback(async () => {
    const gen = ++loadGenRef.current;
    if (!meetingId) return;
    try {
      const list = await invoke<TranscriptVersionInfo[]>('get_transcript_versions_command', { meetingId });
      if (gen === loadGenRef.current) setVersions(Array.isArray(list) ? list : []);
    } catch (err) {
      console.error('Failed to load saved transcripts:', err);
    }
  }, [meetingId]);

  useEffect(() => {
    setVersions([]);
    loadVersions();
    // Unmount or meeting change: drop whatever is still in flight
    return () => { loadGenRef.current += 1; };
  }, [loadVersions]);

  // Retranscription (or a switch in its dialog) changes the versions too
  const refetchAfterChange = useCallback(async () => {
    await onRefetchTranscripts?.();
    await loadVersions();
  }, [onRefetchTranscripts, loadVersions]);

  const handleSwitchVersion = async (version: TranscriptVersionInfo) => {
    if (!meetingId || version.is_active || switchingId) return;
    setSwitchingId(version.id);
    try {
      const result = await invoke<SwitchTranscriptVersionResult>('switch_transcript_version_command', {
        meetingId,
        versionId: version.id,
      });
      if (result?.warning) {
        toast.warning(result.warning, { description: result.warning_details ?? undefined });
      }
      await refetchAfterChange();
      toast.success(`Switched to ${formatVersionLabel(version)}`, {
        description: 'Regenerate the summary if you want it updated for this transcript.',
      });
    } catch (err: any) {
      toast.error('Failed to switch transcript', {
        description: typeof err === 'string' ? err : (err?.message || String(err)),
      });
    } finally {
      setSwitchingId(null);
    }
  };

  return (
    <div className="flex h-full min-w-0 w-full bg-white flex-col relative @container">
      {/* Title area */}
      <div className="p-4 border-b border-gray-200">
        <TranscriptButtonGroup
          transcriptCount={usePagination ? (totalCount ?? convertedSegments.length) : (transcripts?.length || 0)}
          onCopyTranscript={onCopyTranscript}
          onSaveTranscript={onSaveTranscript}
          onOpenMeetingFolder={onOpenMeetingFolder}
          meetingId={meetingId}
          meetingFolderPath={meetingFolderPath}
          onRefetchTranscripts={refetchAfterChange}
        />
        {!isRecording && versions.length > 1 && (
          <div className="mt-3 flex items-center gap-2 overflow-x-auto" role="group" aria-label="Saved transcripts">
            <span className="shrink-0 text-xs text-muted-foreground">Transcript:</span>
            {versions.map((version) => (
              <button
                key={version.id}
                type="button"
                aria-pressed={version.is_active}
                disabled={switchingId !== null || version.segment_count === 0}
                onClick={() => handleSwitchVersion(version)}
                title={`${formatVersionLabel(version)} (${version.segment_count} segments)`}
                className={`shrink-0 max-w-[220px] truncate rounded-full border px-2.5 py-1 text-xs transition-colors disabled:opacity-60 ${
                  version.is_active
                    ? 'border-blue-300 bg-blue-50 text-blue-800'
                    : 'border-gray-200 bg-white text-gray-700 hover:bg-gray-50'
                }`}
              >
                {switchingId === version.id ? 'Switching…' : formatVersionLabel(version)}
              </button>
            ))}
          </div>
        )}
      </div>

      {/* Transcript content - use virtualized view for better performance */}
      <div className="flex-1 overflow-hidden pb-4">
        <VirtualizedTranscriptView
          segments={convertedSegments}
          isRecording={isRecording}
          isPaused={false}
          isProcessing={false}
          isStopping={false}
          enableStreaming={false}
          showConfidence={true}
          disableAutoScroll={disableAutoScroll}
          hasMore={hasMore}
          isLoadingMore={isLoadingMore}
          totalCount={totalCount}
          loadedCount={loadedCount}
          onLoadMore={onLoadMore}
        />
      </div>

      {/* Custom prompt input at bottom of transcript section */}
      {!isRecording && convertedSegments.length > 0 && (
        <div className="p-1 border-t border-gray-200">
          <textarea
            placeholder="Add context for AI summary. For example people involved, meeting overview, objective etc..."
            className="w-full px-3 py-2 border border-gray-200 rounded-md text-sm focus:outline-none focus:ring-1 focus:ring-blue-500 focus:border-blue-500 bg-white shadow-sm min-h-[80px] resize-y"
            value={customPrompt}
            onChange={(e) => onPromptChange(e.target.value)}
          />
        </div>
      )}
    </div>
  );
}
