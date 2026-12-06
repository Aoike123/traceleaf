import type { ProviderRuntime } from '../../../src/shared/provider-runtime.ts';
import { createGeneration, type GenerationDependencies } from './generation.ts';

type GenerationRouteHandler = (req: unknown, res: unknown, ctx: unknown) => unknown;

interface GenerationVwContext {
  config(def: { kind: 'providers'; categories: string[] }): Record<string, GenerationRouteHandler>;
  route(name: string, handler: GenerationRouteHandler): void;
  providers?: { runtime(): ProviderRuntime | undefined };
  log: (message: string) => void;
  workspace: {
    lookupStateDir?: GenerationDependencies['core']['lookupStateDir'];
    resolveStateDir?: GenerationDependencies['core']['resolveStateDir'];
    open: GenerationDependencies['core']['spaceOf'];
    canvasOf: GenerationDependencies['core']['canvasOf'];
    updateCanvas: GenerationDependencies['core']['updateCanvas'];
  };
  agents?: GenerationDependencies['dispatcher'];
  tool(def: Record<string, unknown>): () => void;
}

export function setup(vw: GenerationVwContext) {
  const routes = vw.config({ kind: 'providers', categories: ['image', 'video'] });
  for (const [name, handler] of Object.entries(routes || {})) vw.route(name, handler);
  const providers = vw.providers?.runtime();
  if (!providers) return;
  const generation = createGeneration({
    providers,
    log: vw.log,
    core: {
      lookupStateDir: vw.workspace.lookupStateDir,
      resolveStateDir: vw.workspace.resolveStateDir,
      spaceOf: vw.workspace.open,
      canvasOf: vw.workspace.canvasOf,
      updateCanvas: vw.workspace.updateCanvas,
    },
    dispatcher: vw.agents,
    ctx: {
      tools: {
        register(def) {
          const name = String(def.name);
          return vw.tool({
            ...def,
            role: 'main',
            contract: {
              id: 'generation.' + name,
              owner: 'generation',
              schemaVersion: 1,
              modes: ['creation'],
              roles: ['main'],
              effect: ['browse_media', 'list_media_models', 'list_jobs'].includes(name)
                ? 'read'
                : 'external-job',
              resourceAccess: [],
            },
          });
        },
      },
    },
  });
  return { dispose: generation.start() };
}
