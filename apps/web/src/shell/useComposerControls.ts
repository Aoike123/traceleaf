import { useMemo } from 'react';
import {
  resolveComposerTrackSwitch,
  type ComposerTrackModeId,
} from '../app/hooks/trackResolution.ts';
import { inferActiveTrackMode } from './composerMeta.ts';
import type { CliBackend, ExecutionTrack, UsagePriority } from '../contracts/os.ts';
import { formatBridgeError } from '../lib/bridge.ts';
import type { useComposerState } from './useComposerState.ts';
export const TRACK_MODES: Array<{
  id: 'adaptive' | 'native' | 'codex' | 'dsh' | 'gemini' | 'acp';
  label: string;
  labelEn: string;
}> = [
  { id: 'adaptive', label: '自适应轮转', labelEn: 'Adaptive' },
  { id: 'native', label: 'API 接口', labelEn: 'API' },
  { id: 'codex', label: 'Codex', labelEn: 'Codex' },
  { id: 'dsh', label: 'DSH', labelEn: 'DSH' },
  { id: 'gemini', label: 'Gemini', labelEn: 'Gemini' },
  { id: 'acp', label: 'ACP 代理', labelEn: 'ACP Agent' },
];

export function useComposerControls(state: ReturnType<typeof useComposerState>) {
  const {
    wb,
    isEn,
    persistEmployeeDefault,
    setTrackError,
    thread,
    cascade,
    inheritedCascade,
    endpoints,
    modelOptions,
    pillMeta,
    model,
    effort,
    onChangeModel,
    onChangeEffort,
  } = state;
  const activeHub = cascade?.activeHub ?? null;
  const effectiveTrackForMode: ExecutionTrack | undefined =
    thread?.track ??
    (wb?.preferredTrackMode
      ? wb.preferredTrackMode.mode === 'native'
        ? { track: 'native', pool_id: '', model: '', reasoning_effort: null }
        : wb.preferredTrackMode.mode === 'external_cli'
          ? {
              track: 'external_cli',
              backend: wb.preferredTrackMode.backend ?? 'codex',
              pool_id: '',
              model: null,
              reasoning_effort: null,
            }
          : { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null }
      : cascade?.effectiveTrack);
  const activeMode = inferActiveTrackMode(effectiveTrackForMode);
  const activeModeObj = TRACK_MODES.find((m) => m.id === activeMode);
  const activeModeLabel = activeModeObj
    ? isEn
      ? activeModeObj.labelEn
      : activeModeObj.label
    : isEn
      ? 'Adaptive'
      : '自适应轮转';
  const effectiveModelLabel =
    model ||
    cascade?.effectiveTrack.model ||
    modelOptions[0] ||
    (isEn ? 'Auto' : '自动匹配');
  const usagePriority: UsagePriority = cascade?.effectiveUsagePriority ?? { mode: 'matrix' };
  const dialoguePools = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const ep of endpoints) {
      if (ep.endpoint_kind.kind === 'media_driver' || seen.has(ep.pool_id)) continue;
      seen.add(ep.pool_id);
      out.push(ep.pool_id);
    }
    return out;
  }, [endpoints]);

  const handleSelectComboHub = async (
    hubId: string | null,
    nextPriority: UsagePriority = usagePriority,
    pinnedPoolId?: string | null,
  ): Promise<boolean> => {
    setTrackError('');
    const targetThreadId = thread?.id;
    const persistEmpId =
      persistEmployeeDefault && wb?.activeEmployee ? wb.activeEmployee.id : null;
    const prevPendingHub = wb?.pendingComboHubId ?? null;
    const prevPendingUsage = wb?.pendingUsagePriority ?? null;

    if (!targetThreadId && !persistEmpId) {
      wb?.setPendingComboHubId(hubId);
      wb?.setPendingUsagePriority(nextPriority);
      return true;
    }

    try {
      if (targetThreadId && wb?.actions.handleSwitchThreadComboHub) {
        await wb.actions.handleSwitchThreadComboHub(
          targetThreadId,
          hubId,
          persistEmpId,
          nextPriority,
          pinnedPoolId ?? (nextPriority.mode === 'pinned' ? nextPriority.pool_id : null),
        );
      } else if (persistEmpId && wb?.actions.handleSetEmployeeMethodHub) {
        await wb.actions.handleSetEmployeeMethodHub(
          persistEmpId,
          wb.activeEmployee?.method_id ?? null,
          hubId,
        );
      }
      return true;
    } catch (err) {
      wb?.setPendingComboHubId(prevPendingHub);
      wb?.setPendingUsagePriority(prevPendingUsage);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertComboHub = async (): Promise<boolean> => {
    setTrackError('');
    const prevPendingHub = wb?.pendingComboHubId ?? null;
    const prevPendingUsage = wb?.pendingUsagePriority ?? null;
    if (!thread?.id) {
      wb?.setPendingComboHubId(null);
      wb?.setPendingUsagePriority(null);
      return true;
    }
    if (!wb?.actions.handleSwitchThreadComboHub) return false;
    const fallbackEmpPriority =
      wb.activeEmployee?.model_hub?.usage_priority ?? { mode: 'matrix' as const };
    try {
      await wb.actions.handleSwitchThreadComboHub(
        thread.id,
        null,
        null,
        cascade?.context.usage_priority_source === 'thread' ? fallbackEmpPriority : null,
        null,
      );
      return true;
    } catch (err) {
      wb.setPendingComboHubId(prevPendingHub);
      wb.setPendingUsagePriority(prevPendingUsage);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleSwitchTrackMode = async (
    nextMode: ComposerTrackModeId,
    nextModel: string = effectiveModelLabel,
  ): Promise<boolean> => {
    setTrackError('');
    if (!wb) {
      if (nextModel && nextModel !== '自动匹配' && nextModel !== 'Auto') onChangeModel(nextModel);
      return true;
    }
    const prevModel = model;
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

    const roleId =
      thread?.role_id ??
      wb.activeEmployee?.role_id ??
      (wb.space === 'video' ? 'video_director' : 'rust_architect');
    const studioId = thread?.studio_id ?? (wb.space === 'video' ? 'video' : 'code');
    const resolved = resolveComposerTrackSwitch({
      modeId: nextMode,
      endpoints,
      roleRoutes: wb.roleRoutes ?? [],
      roleId,
      studioId,
      requestedModel: nextModel === '自动匹配' || nextModel === 'Auto' ? null : nextModel,
      requestedEffort: effort || null,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      setTrackError(resolved.error);
      return false;
    }

    const chosenModel =
      resolved.resolvedModel && resolved.resolvedModel !== '自动匹配' && resolved.resolvedModel !== 'Auto'
        ? resolved.resolvedModel
        : nextModel && nextModel !== '自动匹配' && nextModel !== 'Auto'
          ? nextModel
          : '';
    if (chosenModel) {
      onChangeModel(chosenModel);
    }
    if (resolved.clampedEffort.clamped && resolved.clampedEffort.clampedTo) {
      onChangeEffort(resolved.clampedEffort.clampedTo);
    }

    wb.setPreferredTrackMode(
      nextMode === 'adaptive'
        ? { mode: 'adaptive', backend: null }
        : nextMode === 'native'
          ? { mode: 'native', backend: null }
          : { mode: 'external_cli', backend: nextMode as CliBackend },
    );

    if (!thread?.id || !wb.actions.handleSwitchTrack) {
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
      return true;
    } catch (err) {
      onChangeModel(prevModel);
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertTrackMode = async (): Promise<boolean> => {
    setTrackError('');
    if (!wb) return false;
    const prevModel = model;
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

    wb.setPreferredTrackMode(null);
    onChangeModel(pillMeta.track.inheritedModel ?? '');
    onChangeEffort(pillMeta.effort.inheritedEffort);

    if (!thread?.id || !wb.actions.handleSwitchTrack || !inheritedCascade) {
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, inheritedCascade.effectiveTrack);
      return true;
    } catch (err) {
      onChangeModel(prevModel);
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleSelectEffort = async (nextEffort: string): Promise<boolean> => {
    setTrackError('');
    if (!wb) {
      onChangeEffort(nextEffort);
      return true;
    }
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

    const roleId =
      thread?.role_id ??
      wb.activeEmployee?.role_id ??
      (wb.space === 'video' ? 'video_director' : 'rust_architect');
    const studioId = thread?.studio_id ?? (wb.space === 'video' ? 'video' : 'code');
    const resolved = resolveComposerTrackSwitch({
      modeId: activeMode,
      endpoints,
      roleRoutes: wb.roleRoutes ?? [],
      roleId,
      studioId,
      requestedModel:
        effectiveModelLabel === '自动匹配' || effectiveModelLabel === 'Auto'
          ? null
          : effectiveModelLabel,
      requestedEffort: nextEffort,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      if (thread?.id) {
        setTrackError(resolved.error);
        return false;
      }
      onChangeEffort(nextEffort);
      return true;
    }

    onChangeEffort(resolved.clampedEffort.effort ?? nextEffort);
    wb.setPreferredTrackMode(
      activeMode === 'adaptive'
        ? { mode: 'adaptive', backend: null }
        : activeMode === 'native'
          ? { mode: 'native', backend: null }
          : { mode: 'external_cli', backend: activeMode as CliBackend },
    );

    if (!thread?.id || !wb.actions.handleSwitchTrack) {
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
      return true;
    } catch (err) {
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertEffort = async (): Promise<boolean> => {
    setTrackError('');
    const targetEffort = pillMeta.effort.inheritedEffort;
    const prevEffort = effort;
    onChangeEffort(targetEffort);
    if (!thread?.id || !wb?.actions.handleSwitchTrack) {
      return true;
    }
    try {
      const nextTrack: ExecutionTrack = {
        ...thread.track,
        reasoning_effort: targetEffort,
      };
      await wb.actions.handleSwitchTrack(thread.id, nextTrack);
      return true;
    } catch (err) {
      onChangeEffort(prevEffort);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  return {
    activeHub,
    activeMode,
    activeModeLabel,
    effectiveModelLabel,
    usagePriority,
    dialoguePools,
    handleSelectComboHub,
    handleRevertComboHub,
    handleSwitchTrackMode,
    handleRevertTrackMode,
    handleSelectEffort,
    handleRevertEffort,
  };
}
