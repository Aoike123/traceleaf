import { createCompositionTools } from './tools/agent-tools.ts';
import { createCompositionPreviewTools } from './tools/preview-tools.ts';
import { createCompositionEditorService } from './render/editor-service.ts';
import { createCompositionExporter } from './render/export.ts';
import { createCompositionExportTools } from './tools/export-tools.ts';
import { registerCompositionRoutes } from './http.ts';
import { parseComposition } from '../shared/document.ts';
import {
  cleanCompositionFrameAnchor,
  cleanCompositionLayerAnchor,
  describeCompositionFrameAnchor,
  describeCompositionLayerAnchor,
} from '../shared/annotations.ts';
import {
  createCompositionReferenceAssetType,
  createCompositionReferenceTools,
} from './tools/reference-assets.ts';
import { readRootComposition } from './storage/root.ts';
import { errorMessage, type CompCoreApi, type CompExecContext, type CompVw } from './types.ts';

export function setup(vw: CompVw) {
  const core: CompCoreApi = {
    bindRequest: vw.workspace.bindRequest,
    withRequestBinding: vw.workspace.withRequestBinding,
    withActiveBinding: vw.workspace.withActiveBinding,
    lookupStateDir: vw.workspace.lookupStateDir,
    resolveStateDir: vw.workspace.resolveStateDir,
    refreshWorkspaceAnchors: vw.workspace.refreshWorkspaceAnchors,
    hasPendingVoiceRevision: vw.workspace.hasPendingVoiceRevision,
    recoverVoiceRevision: vw.workspace.recoverVoiceRevision,
    withVoicePublication: vw.workspace.withVoicePublication,
    spaceOf: vw.workspace.open,
    markHandledFiles: vw.workspace.markHandledFiles,
    canvasOf: vw.workspace.canvasOf,
    updateCanvas: vw.workspace.updateCanvas,
    push: (
      _event: string,
      { dir, files, reason }: { dir?: string; files?: string[]; reason?: string },
    ) => vw.workspace.changed(dir, files, reason),
    recordCompEdit: vw.workspace.recordCompEdit,
    recordCompPreview: vw.workspace.recordCompPreview,
    recordProduct: vw.workspace.recordProduct,
    removeProductRecord: vw.workspace.removeProductRecord,
    syncExportProduct: vw.workspace.syncExportProduct,
    syncReferenceLink: vw.workspace.syncReferenceLink,
    syncPendingRefs: vw.workspace.syncPendingRefs,
  };
  const checkExportGate = vw.workspace.checkExportGate
    ? (dir: string) => vw.workspace.checkExportGate!(dir)
    : undefined;
  const exporter = createCompositionExporter({
    storage: core,
    spaceOf: vw.workspace.open,
    authorize: (dir: string) => (file: string, action: 'read' | 'write') => {
      if (action === 'write') vw.groups.guardAssets(dir, [file]);
    },
    push: (event: string, data: unknown) => {
      if (event === 'export') vw.emit('export', data);
      else {
        const d =
          data && typeof data === 'object'
            ? (data as { dir?: string; files?: string[]; reason?: string })
            : undefined;
        vw.workspace.changed(d?.dir, d?.files, d?.reason);
      }
    },
    log: vw.log,
    listWorkspaceDirs: vw.workspace.listWorkspaceDirs,
    recordProduct: vw.workspace.recordProduct
      ? (_store, dir, input) => {
          const res = vw.workspace.recordProduct!(dir, input);
          if (!res?.record) throw new Error('宿主未返回产物记录');
          return { record: res.record };
        }
      : undefined,
    removeProductRecord: vw.workspace.removeProductRecord
      ? (_store, id) => {
          vw.workspace.removeProductRecord!('', id);
        }
      : undefined,
    checkExportGate,
    onExported: (input) => core.syncExportProduct?.(input),
    onExportRollback: vw.workspace.rollbackExportProductSync
      ? (dir, changes) => vw.workspace.rollbackExportProductSync!(dir, changes)
      : undefined,
  });
  vw.sourceHasher?.((dir, compPath) => exporter.sourceHashes(dir, compPath));

  const holderOf = (exec: CompExecContext) => {
    const rec = vw.agents?.recordOf?.(exec?.agent);
    if (!rec) return null;
    return {
      workerId: String(rec.id || exec?.agent?.id || 'subagent'),
      kind: (rec.kind === 'comment' ? 'comment' : rec.group ? 'dispatch-group' : 'dispatch-node') as
        | 'comment'
        | 'dispatch-group'
        | 'dispatch-node',
      label: String(rec.label || rec.task || rec.id || 'subagent'),
      ...(rec.group ? { groupId: rec.group } : {}),
      ...(rec.commentId ? { commentId: rec.commentId } : {}),
      ...(rec.sessionId ? { sessionId: rec.sessionId } : {}),
    };
  };
  const editorService = createCompositionEditorService({
    storage: core,
    authorize: (dir: string) => (file: string, action: 'read' | 'write') => {
      if (action === 'write') vw.groups.guardAssets(dir, [file]);
    },
    changed: (dir, files) => vw.workspace.changed(dir, files),
  });
  const sharedToolDeps = {
    core,
    scopeOf: vw.agents?.scopeOf,
    writeScopeOf: vw.agents?.writeScopeOf,
    denyScope: vw.agents?.deny,
    isSubagent: vw.agents?.isSubagent,
    recordOf: vw.agents?.recordOf,
    acquireLease: (dir: string, ids: string[], exec: CompExecContext) => {
      const h = holderOf(exec);
      if (h && ids.length) vw.leases?.acquireOrAssert?.(dir, ids, h);
    },
    guardNodes: (dir: string, ids: string[], exec: CompExecContext) => {
      const h = holderOf(exec);
      const hits = vw.leases?.lockedBy
        ? vw.leases.lockedBy(dir, ids, h?.workerId)
        : vw.groups.lockedBy(dir, ids);
      return h ? hits.filter((x) => (x.holder?.workerId || x.group?.id) !== h.workerId) : hits;
    },
    guardAssets: (dir: string, files: string[], exec: CompExecContext) => {
      if (!holderOf(exec)) vw.groups.guardAssets(dir, files);
    },
  };
  const { tool: previewTool, cleanupSessionPreviewTmp } = createCompositionPreviewTools({
    ...sharedToolDeps,
    editorService,
  });
  const offSessionDisposed = vw.onSessionDisposed?.((info) => {
    cleanupSessionPreviewTmp(info?.sessionId, info?.dir);
  });
  for (const tool of [...createCompositionTools(sharedToolDeps), previewTool]) {
    vw.tool({
      ...tool,
      contract: {
        id: vw.pack.name + '.' + tool.name,
        owner: vw.pack.name,
        schemaVersion: 1,
        modes: ['creation'],
        roles: ['main', 'sub'],
        effect:
          tool.name.endsWith('_read') || tool.name === 'vw_composition_preview'
            ? 'read'
            : 'workspace-write',
        resourceAccess: [],
      },
    });
  }
  for (const tool of createCompositionExportTools({
    core,
    exporter,
    checkExportGate,
    block: (exec: CompExecContext) =>
      holderOf(exec) || vw.agents?.isSubagent?.(exec)
        ? 'vw_export 只给主 agent：子 agent 不能导出成片。'
        : '',
    runHost: <T>(exec: CompExecContext, fn: () => T | Promise<T>) =>
      vw.agents?.runHost ? vw.agents.runHost(exec, fn) : Promise.resolve(fn()),
  })) {
    vw.tool({
      ...tool,
      contract: {
        id: vw.pack.name + '.' + tool.name,
        owner: vw.pack.name,
        schemaVersion: 1,
        modes: ['creation'],
        roles: ['main'],
        effect: 'workspace-write',
        resourceAccess: [],
      },
    });
  }
  vw.issues?.((dir: string) => {
    const out: Array<{ id: string; kind: string; title: string; reason: string; at: number }> = [];
    const cleanReasonLine = (raw: unknown) => {
      const lines = String(raw || '')
        .replace(/\r\n/g, '\n')
        .split('\n')
        .map((s) => s.trim())
        .filter(Boolean);
      const picked =
        lines.find((s) => !/^诊断[:：]/.test(s) && !/^\s*at\s+/.test(s)) || lines[0] || '';
      const cleaned = picked
        .replace(/^(?:\s*(?:[A-Za-z]*Error|错误)\s*[:：]\s*)+/i, '')
        .replace(/\s*[：:]\s*[^\s：:]*\.[jt]sx?#[A-Za-z_$][\w$]*/gi, '')
        .replace(/[^\s：:]*\.[jt]sx?#[A-Za-z_$][\w$]*/gi, '')
        .trim();
      return cleaned || '导出渲染失败';
    };
    const titleOfJob = (j: { name?: string; compositionName?: string; customName?: boolean }) => {
      if (j.customName && j.name) return j.name.replace(/\.mp4$/i, '') || '成片';
      if (j.compositionName) return j.compositionName;
      const stripped = String(j.name || '')
        .replace(/\.mp4$/i, '')
        .replace(/_\d{8}-\d{6}(?:-\d+)?$/, '')
        .trim();
      return stripped || '成片';
    };
    for (const j of exporter.state(dir).jobs || []) {
      if (j.status !== 'failed') continue;
      out.push({
        id: `export:${j.id}`,
        kind: 'export',
        title: `导出失败：${titleOfJob(j)}`,
        reason: cleanReasonLine(j.error),
        at: j.finishedAt || j.startedAt,
      });
    }
    return out;
  });
  vw.validator?.({
    types: ['composition'],
    validate(_dir: string, rel: string, text: string) {
      let raw: unknown;
      try {
        raw = JSON.parse(String(text || '').replace(/^\uFEFF/, ''));
      } catch (e: unknown) {
        return `合成文件 ${rel} 不是合法 JSON：${errorMessage(e)}`;
      }
      try {
        parseComposition(raw);
        return null;
      } catch (e: unknown) {
        return `合成文件 ${rel} 结构校验未通过：${errorMessage(e)}`;
      }
    },
  });
  try {
    vw.anchor?.('composition:layer', {
      clean: cleanCompositionLayerAnchor,
      describe: describeCompositionLayerAnchor as (anchor: unknown) => string,
    });
  } catch (e: unknown) {
    if (!/已经注册过了/.test(errorMessage(e))) throw e;
  }
  try {
    vw.anchor?.('composition:frame', {
      clean: cleanCompositionFrameAnchor,
      describe: describeCompositionFrameAnchor as (anchor: unknown) => string,
    });
  } catch (e: unknown) {
    if (!/已经注册过了/.test(errorMessage(e))) throw e;
  }
  let assetsReady = false;
  if (vw.assets?.type) {
    try {
      vw.assets.type(createCompositionReferenceAssetType({ dataDir: vw.dataDir || '' }));
      assetsReady = true;
    } catch (e: unknown) {
      if (!/registerType/.test(errorMessage(e))) throw e;
      vw.log?.(`跳过参考资产注册（宿主未提供 assets.registerType）：${errorMessage(e)}`);
    }
  }
  if (assetsReady) {
    const resolveRefEntry = (dir: string, rawPath?: unknown): string => {
      if (typeof rawPath === 'string' && rawPath.trim()) {
        return rawPath
          .trim()
          .replace(/\\/g, '/')
          .replace(/^(\.\/)+/, '');
      }
      const root = readRootComposition({ dir, core, authorize: () => {} });
      if (!root.bound || root.status !== 'ready' || !root.path) {
        throw Object.assign(new Error(root.diagnostic || '项目尚未绑定作品根合成，请传入 entry'), {
          code: 'unbound_root',
          status: 400,
        });
      }
      return root.path;
    };
    for (const tool of createCompositionReferenceTools({
      vw,
      core,
      resolveEntry: resolveRefEntry,
    })) {
      vw.tool({
        ...tool,
        contract: {
          id: vw.pack.name + '.' + tool.name,
          owner: vw.pack.name,
          schemaVersion: 1,
          modes: ['creation'],
          roles: ['main'],
          effect: tool.name === 'vw_composition_ref_save' ? 'read' : 'workspace-write',
          resourceAccess: [],
        },
      });
    }
  }
  const routes = registerCompositionRoutes(vw, core, exporter, editorService);
  return {
    dispose: async () => {
      if (typeof offSessionDisposed === 'function') offSessionDisposed();
      await routes.dispose();
      await editorService.dispose();
    },
  };
}
