import { type ReactNode } from 'react';
import { type ComposerSendIntent } from './composerMeta.ts';
import type { StudioId } from '../contracts/os.ts';
export interface ComposerQueueItem {
  id: string;
  text: string;
  status?: 'queued' | 'dispatching' | 'failed';
  error?: string;
  turnId?: string;
  threadId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  studioId?: StudioId;
  roleId?: string | null;
  isolationRef?: string | null;
}

export type ComposerSendResult = void | boolean | { ok: boolean; error?: string; threadId?: string; draftKey?: string; retry?: (text: string) => Promise<boolean> };

export interface ComposerProps {
  placeholder: string;
  draftKey?: string;
  targetLabel?: string;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  modelOptions?: string[];
  effortOptions?: string[];
  onSend: (text: string) => ComposerSendResult | Promise<ComposerSendResult>;
  sendIntent?: ComposerSendIntent;
  sendDisabled?: boolean;
  boundRouteLabel?: string;
  browserTrigger?: ReactNode;
  writeToolLocked?: boolean;
  threadId?: string | null;
  narrowRail?: boolean;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onDispatchQueueHead?: () => void;
  onChangeModel: (value: string) => void;
  onChangeEffort: (value: string) => void;
}

export type QuickPopoverId = 'hub' | 'track' | 'effort' | null;
