import type { ProtocolDriver } from './shared/types.ts';
import { openaiCompatibleDriver } from './generic/openai-compatible.ts';
import { openrouterDriver } from './generic/openrouter.ts';
import { falDriver } from './generic/fal.ts';
import { replicateDriver } from './generic/replicate.ts';
import { customKind, customDriver } from './commercial/custom.ts';
import { dashscopeKind, dashscopeDriver } from './commercial/dashscope.ts';
import { arkKind, arkDriver } from './commercial/ark.ts';
import { minimaxKind, minimaxDriver } from './commercial/minimax.ts';

export const BUILTIN_DRIVERS: ProtocolDriver[] = [
  customDriver,
  openaiCompatibleDriver,
  openrouterDriver,
  falDriver,
  replicateDriver,
  dashscopeDriver,
  arkDriver,
  minimaxDriver,
];

export const BUILTIN_KINDS = BUILTIN_DRIVERS;

export {
  openaiCompatibleDriver,
  openrouterDriver,
  falDriver,
  replicateDriver,
  customKind,
  customDriver,
  dashscopeKind,
  dashscopeDriver,
  arkKind,
  arkDriver,
  minimaxKind,
  minimaxDriver,
};
