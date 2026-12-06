import {
  compositionPath,
  LAYER_KEYS,
  LAYER_PATCH_KEYS,
  validCompositionId,
  validateLayerEffects,
} from '../../../shared/document.ts';
import type { CompositionLayer } from '../../../shared/document.ts';
import type { InstanceStep } from '../../../shared/graph.ts';
import { compositionError } from '../../storage/files.ts';
import { detectCompositionAssetKind } from '../../storage/root.ts';
import { fail, normalizePosix } from './types.ts';

export const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v &&
  typeof v === 'object' &&
  !Array.isArray(v) &&
  (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);

export const isFiniteNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
export const FORBIDDEN_PROP_KEYS = new Set(['__proto__', 'prototype', 'constructor']);
export const EXPORT_NAME_RE = /^[a-zA-Z_$][\w$]*$/;

export function validateJsonValueShape(
  v: unknown,
  label: string,
  depth = 0,
): ReturnType<typeof fail> | null {
  if (depth > 32) return fail('bad_request', `${label} 嵌套超过上限`);
  if (v === null || typeof v === 'boolean' || typeof v === 'string' || isFiniteNum(v)) return null;
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) {
      const err = validateJsonValueShape(v[i], `${label}[${i}]`, depth + 1);
      if (err) return err;
    }
    return null;
  }
  if (isPlainObj(v)) {
    for (const [k, x] of Object.entries(v)) {
      if (FORBIDDEN_PROP_KEYS.has(k)) return fail('bad_request', `${label} 包含禁止字段：${k}`);
      const err = validateJsonValueShape(x, `${label}.${k}`, depth + 1);
      if (err) return err;
    }
    return null;
  }
  return fail('bad_request', `${label} 须为有限 JSON 值`);
}

export function validateTimeShape(time: unknown, label: string): ReturnType<typeof fail> | null {
  if (!isPlainObj(time))
    return fail('bad_request', `${label}.time 必须是对象（允许字段：start、duration、in、rate）`);
  for (const k of Object.keys(time)) {
    if (!['start', 'duration', 'in', 'rate'].includes(k)) {
      return fail(
        'bad_request',
        `${label}.time 包含未知字段：${k}（允许字段：start、duration、in、rate）`,
      );
    }
  }
  if (!isFiniteNum(time.start)) return fail('bad_request', `${label}.time.start 须为有限秒数`);
  if (!isFiniteNum(time.duration) || time.duration <= 0)
    return fail('bad_request', `${label}.time.duration 须大于 0`);
  if (time.in !== undefined && (!isFiniteNum(time.in) || time.in < 0))
    return fail('bad_request', `${label}.time.in 须为非负秒数`);
  if (time.rate !== undefined && (!isFiniteNum(time.rate) || time.rate === 0))
    return fail('bad_request', `${label}.time.rate 须为有限非零数`);
  return null;
}

export function validateTransformShape(tr: unknown, label: string): ReturnType<typeof fail> | null {
  if (!isPlainObj(tr))
    return fail(
      'bad_request',
      `${label}.transform 必须是对象（允许字段：x、y、scaleX、scaleY、rotation、opacity）`,
    );
  for (const [k, x] of Object.entries(tr)) {
    if (!['x', 'y', 'scaleX', 'scaleY', 'rotation', 'opacity'].includes(k)) {
      return fail(
        'bad_request',
        `${label}.transform 包含未知字段：${k}（允许字段：x、y、scaleX、scaleY、rotation、opacity）`,
      );
    }
    if (!isFiniteNum(x) || (k === 'opacity' && (x < 0 || x > 1))) {
      return fail('bad_request', `${label}.transform.${k} 无效`);
    }
  }
  return null;
}

export function validateLayerShape(
  layer: unknown,
  label: string,
  depth = 0,
  seenIds = new Set<string>(),
): ReturnType<typeof fail> | null {
  if (depth > 32) return fail('bad_request', `${label} 图层嵌套超过上限`);
  if (!isPlainObj(layer)) return fail('bad_request', `${label} 必须是对象`);
  for (const k of Object.keys(layer)) {
    if (!LAYER_KEYS.includes(k)) {
      return fail(
        'bad_request',
        `${label} 包含未知字段：${k}（允许字段：${LAYER_KEYS.join('、')}）`,
      );
    }
  }
  if (!validCompositionId(layer.id)) return fail('bad_request', `${label}.id 无效`);
  if (seenIds.has(layer.id)) return fail('bad_request', `${label}.id 重复：${layer.id}`);
  seenIds.add(layer.id);
  if (typeof layer.name !== 'string' || !layer.name.trim() || layer.name.length > 200) {
    return fail('bad_request', `${label}.name 须为 1–200 字符`);
  }
  const timeErr = validateTimeShape(layer.time, label);
  if (timeErr) return timeErr;
  const [effectErr] = validateLayerEffects(layer, label);
  if (effectErr) return fail('bad_request', effectErr.path + ' ' + effectErr.message);
  if (layer.hidden !== undefined && typeof layer.hidden !== 'boolean')
    return fail('bad_request', `${label}.hidden 必须是布尔值`);
  if (layer.transform !== undefined) {
    const trErr = validateTransformShape(layer.transform, label);
    if (trErr) return trErr;
  }
  if (layer.props !== undefined) {
    if (!isPlainObj(layer.props)) return fail('bad_request', `${label}.props 必须是对象`);
    const propsErr = validateJsonValueShape(layer.props, `${label}.props`);
    if (propsErr) return propsErr;
  }
  if (layer.children !== undefined) {
    if (layer.source !== undefined || layer.props !== undefined) {
      return fail('bad_request', `${label} 组只组织子层，不同时绑定源码或参数`);
    }
    if (!Array.isArray(layer.children)) return fail('bad_request', `${label}.children 必须是数组`);
    for (let i = 0; i < layer.children.length; i++) {
      const childErr = validateLayerShape(
        layer.children[i],
        `${label}.children[${i}]`,
        depth + 1,
        seenIds,
      );
      if (childErr) return childErr;
    }
  } else if (!validCompositionId(layer.source)) {
    return fail('bad_request', `${label}.source 无效`);
  }
  return null;
}

export function validateCompositionCommandsShape(
  commands: unknown[],
  outActiveInsertedIds?: Set<string>,
): ReturnType<typeof fail> | null {
  const opKeys: Record<string, readonly string[]> = {
    insert: ['op', 'layer', 'parent', 'index'],
    remove: ['op', 'id'],
    move: ['op', 'id', 'parent', 'index'],
    update: ['op', 'id', 'patch'],
    source: ['op', 'id', 'value'],
    settings: ['op', 'patch'],
  };
  const activeInsertedIds = new Set<string>();
  const parentOf = new Map<string, string | null>();
  const childrenOf = new Map<string, Set<string>>();

  const setParentLink = (id: string, newParent: string | null) => {
    const oldParent = parentOf.get(id);
    if (oldParent) childrenOf.get(oldParent)?.delete(id);
    parentOf.set(id, newParent);
    if (newParent) {
      let set = childrenOf.get(newParent);
      if (!set) {
        set = new Set<string>();
        childrenOf.set(newParent, set);
      }
      set.add(id);
    }
  };

  const registerInsertedTree = (layer: CompositionLayer, parentId: string | null) => {
    activeInsertedIds.add(layer.id);
    setParentLink(layer.id, parentId);
    if (!childrenOf.has(layer.id)) childrenOf.set(layer.id, new Set());
    if (Array.isArray(layer.children)) {
      for (const child of layer.children) {
        registerInsertedTree(child, layer.id);
      }
    }
  };

  const removeTrackedSubtree = (id: string) => {
    const oldParent = parentOf.get(id);
    if (oldParent) childrenOf.get(oldParent)?.delete(id);
    const kids = childrenOf.get(id);
    if (kids) {
      for (const kid of [...kids]) removeTrackedSubtree(kid);
    }
    activeInsertedIds.delete(id);
    parentOf.delete(id);
    childrenOf.delete(id);
  };

  for (let i = 0; i < commands.length; i++) {
    const c = commands[i];
    if (!isPlainObj(c)) return fail('bad_request', 'commands 每项必须是对象');
    if (typeof c.op !== 'string' || !Object.hasOwn(opKeys, c.op)) {
      return fail(
        'bad_request',
        `未知合成命令：${String(c.op)}（允许命令：insert 新增层、remove 删层、move 移动、update 改属性/props、source 改来源、settings 改画幅/帧率/时长）`,
      );
    }
    const allowedOpKeys = opKeys[c.op];
    const extraOpKeys = Object.keys(c).filter((k) => !allowedOpKeys.includes(k));
    if (extraOpKeys.length) {
      const patchHint =
        c.op === 'settings' || c.op === 'update' ? '；具体修改字段请放在 patch 对象内' : '';
      return fail(
        'bad_request',
        `commands[${i}] 包含未知字段：${extraOpKeys.join('、')}（${c.op} 仅允许：${allowedOpKeys.join('、')}${patchHint}）`,
      );
    }
    switch (c.op) {
      case 'insert': {
        const subtreeIds = new Set<string>();
        const le = validateLayerShape(c.layer, `commands[${i}].layer`, 0, subtreeIds);
        if (le) return le;
        if (c.parent !== undefined && !validCompositionId(c.parent)) {
          return fail('bad_request', `commands[${i}].parent 无效`);
        }
        if (
          c.index !== undefined &&
          (typeof c.index !== 'number' || !Number.isInteger(c.index) || c.index < 0)
        ) {
          return fail('bad_request', `commands[${i}].index 须为非负整数`);
        }
        if (typeof c.parent === 'string' && subtreeIds.has(c.parent)) {
          return fail(
            'bad_request',
            `commands[${i}].parent 不能指向待插入图层自身或后代：${c.parent}`,
          );
        }
        for (const id of subtreeIds) {
          if (activeInsertedIds.has(id)) {
            return fail('bad_request', `commands[${i}].layer 图层 ID 重复：${id}`);
          }
        }
        const parentId = typeof c.parent === 'string' ? c.parent : null;
        registerInsertedTree(c.layer as CompositionLayer, parentId);
        break;
      }
      case 'remove': {
        if (!validCompositionId(c.id)) return fail('bad_request', `commands[${i}].id 无效`);
        removeTrackedSubtree(c.id);
        break;
      }
      case 'move': {
        if (!validCompositionId(c.id)) return fail('bad_request', `commands[${i}].id 无效`);
        if (c.parent !== undefined && !validCompositionId(c.parent)) {
          return fail('bad_request', `commands[${i}].parent 无效`);
        }
        if (c.parent !== undefined && c.parent === c.id) {
          return fail('bad_request', `commands[${i}] 不能将组移入自身`);
        }
        if (
          c.index !== undefined &&
          (typeof c.index !== 'number' || !Number.isInteger(c.index) || c.index < 0)
        ) {
          return fail('bad_request', `commands[${i}].index 须为非负整数`);
        }
        const mid = c.id;
        const newParent = typeof c.parent === 'string' ? c.parent : null;
        if (newParent) {
          const visited = new Set<string>();
          let cur: string | null = newParent;
          while (cur) {
            if (cur === mid) {
              return fail('bad_request', `commands[${i}] 不能将组移入自身或后代`);
            }
            if (visited.has(cur)) break;
            visited.add(cur);
            cur = parentOf.get(cur) ?? null;
          }
        }
        setParentLink(mid, newParent);
        break;
      }
      case 'update': {
        if (!validCompositionId(c.id)) return fail('bad_request', `commands[${i}].id 无效`);
        if (!isPlainObj(c.patch))
          return fail(
            'bad_request',
            `commands[${i}].patch 必须是对象（update.patch 允许字段：${LAYER_PATCH_KEYS.join('、')}）`,
          );
        for (const k of Object.keys(c.patch)) {
          if (!LAYER_PATCH_KEYS.includes(k)) {
            if (
              [
                'propsSchema',
                'params',
                'schema',
                'exposedParams',
                'propTypes',
                'defaultProps',
              ].includes(k)
            ) {
              return fail(
                'bad_request',
                `commands[${i}].patch 包含未知字段：${k}（update.patch 仅允许：${LAYER_PATCH_KEYS.join('、')}）。图层参数值请写入 patch.props；参数控件定义（schema）须在源码文件内导出 export const exposedParams = [...] 或 // @vw-param（用 vw_composition_source 修改源码）。`,
              );
            }
            return fail(
              'bad_request',
              `commands[${i}].patch 包含未知字段：${k}（允许字段：${LAYER_PATCH_KEYS.join('、')}）`,
            );
          }
        }
        if (
          c.patch.name !== undefined &&
          (typeof c.patch.name !== 'string' || !c.patch.name.trim() || c.patch.name.length > 200)
        ) {
          return fail('bad_request', `commands[${i}].patch.name 须为 1–200 字符`);
        }
        if (c.patch.time !== undefined) {
          const te = validateTimeShape(c.patch.time, `commands[${i}].patch`);
          if (te) return te;
        }
        if (c.patch.hidden !== undefined && typeof c.patch.hidden !== 'boolean') {
          return fail('bad_request', `commands[${i}].patch.hidden 必须是布尔值`);
        }
        if (c.patch.transform !== undefined) {
          const tre = validateTransformShape(c.patch.transform, `commands[${i}].patch`);
          if (tre) return tre;
        }
        const [effectErr] = validateLayerEffects(c.patch, `commands[${i}].patch`);
        if (effectErr) return fail('bad_request', effectErr.path + ' ' + effectErr.message);
        if (c.patch.source !== undefined && !validCompositionId(c.patch.source)) {
          return fail('bad_request', `commands[${i}].patch.source 无效`);
        }
        if (c.patch.props !== undefined) {
          if (!isPlainObj(c.patch.props))
            return fail('bad_request', `commands[${i}].patch.props 必须是对象`);
          const pe = validateJsonValueShape(c.patch.props, `commands[${i}].patch.props`);
          if (pe) return pe;
        }
        break;
      }
      case 'source': {
        if (!validCompositionId(c.id)) return fail('bad_request', `commands[${i}].id 无效`);
        if (c.value !== null) {
          if (!isPlainObj(c.value))
            return fail(
              'bad_request',
              `commands[${i}].value 必须是对象或 null（格式：{ kind: "image"|"video"|"audio"|"composition"|"code", path, export? }）`,
            );
          if (
            typeof c.value.kind !== 'string' ||
            !['image', 'video', 'audio', 'composition', 'code'].includes(c.value.kind)
          ) {
            return fail(
              'bad_request',
              `commands[${i}].value.kind 无效（允许：image、video、audio、composition、code）`,
            );
          }
          const allowedKeys =
            c.value.kind === 'code' ? ['kind', 'path', 'export'] : ['kind', 'path'];
          const extraValKeys = Object.keys(c.value).filter((k) => !allowedKeys.includes(k));
          if (extraValKeys.length) {
            const schemaHint = extraValKeys.some((k) =>
              [
                'propsSchema',
                'params',
                'schema',
                'exposedParams',
                'props',
                'defaultProps',
              ].includes(k),
            )
              ? '；公开参数定义请在源码中导出 export const exposedParams = [...]，参数值写在图层的 patch.props'
              : '';
            return fail(
              'bad_request',
              `commands[${i}].value 包含未知字段：${extraValKeys.join('、')}（允许字段：${allowedKeys.join('、')}${schemaHint}）`,
            );
          }
          if (!compositionPath(c.value.path))
            return fail('bad_request', `commands[${i}].value.path 无效`);
          const rel = normalizePosix(c.value.path);
          if (rel.split('/').some((part) => part.startsWith('.') || part === 'node_modules')) {
            return fail('invalid_path', `commands[${i}].value.path 无效`);
          }
          if (c.value.kind === 'composition' && !/\.composition\.json$/i.test(c.value.path)) {
            return fail('bad_request', `commands[${i}].value.path 须为 .composition.json`);
          }
          if (
            c.value.kind === 'code' &&
            (typeof c.value.export !== 'string' || !EXPORT_NAME_RE.test(c.value.export))
          ) {
            return fail(
              'bad_request',
              `commands[${i}].value.export 无效（kind=code 时须提供合法 JS 导出标识符，如 "default" 或 "Badge"）`,
            );
          }
        }
        break;
      }
      case 'settings': {
        if (!isPlainObj(c.patch))
          return fail(
            'bad_request',
            `commands[${i}].patch 必须是对象（settings.patch 允许字段：name、width、height、fps、duration）`,
          );
        for (const k of Object.keys(c.patch)) {
          if (!['name', 'width', 'height', 'fps', 'duration'].includes(k)) {
            return fail(
              'bad_request',
              `commands[${i}].patch 包含未知字段：${k}（允许字段：name、width、height、fps、duration）`,
            );
          }
        }
        if (
          c.patch.name !== undefined &&
          (typeof c.patch.name !== 'string' || !c.patch.name.trim() || c.patch.name.length > 200)
        ) {
          return fail('bad_request', `commands[${i}].patch.name 须为 1–200 字符`);
        }
        for (const dim of ['width', 'height'] as const) {
          const dimVal = c.patch[dim];
          if (
            dimVal !== undefined &&
            (typeof dimVal !== 'number' ||
              !Number.isInteger(dimVal) ||
              dimVal < 1 ||
              dimVal > 16384)
          ) {
            return fail('bad_request', `commands[${i}].patch.${dim} 须为 1–16384 的整数`);
          }
        }
        if (
          c.patch.fps !== undefined &&
          (!isFiniteNum(c.patch.fps) || c.patch.fps <= 0 || c.patch.fps > 240)
        ) {
          return fail('bad_request', `commands[${i}].patch.fps 须在 (0, 240]`);
        }
        if (
          c.patch.duration !== undefined &&
          (!isFiniteNum(c.patch.duration) || c.patch.duration <= 0 || c.patch.duration > 86400)
        ) {
          return fail('bad_request', `commands[${i}].patch.duration 须在 (0, 86400]`);
        }
        break;
      }
      default:
        return fail(
          'bad_request',
          `未知合成命令：${String(c.op)}（允许命令：insert、remove、move、update、source、settings）`,
        );
    }
  }
  if (outActiveInsertedIds) {
    for (const id of activeInsertedIds) outActiveInsertedIds.add(id);
  }
  return null;
}

const INSERT_ASSET_KEYS = new Set([
  'asset_path',
  'layer_id',
  'name',
  'start',
  'duration',
  'in',
  'rate',
  'parent',
  'index',
  'transform',
  'props',
]);

export function validateInsertAssetsShape(
  insertAssets: unknown[],
  reservedLayerIds?: ReadonlySet<string>,
): ReturnType<typeof fail> | null {
  const seenLayerIds = new Set<string>(reservedLayerIds);
  for (let i = 0; i < insertAssets.length; i++) {
    const item = insertAssets[i];
    if (!isPlainObj(item) || typeof item.asset_path !== 'string' || !item.asset_path.trim()) {
      return fail('bad_request', 'insert_assets 每项须包含非空字符串 asset_path');
    }
    for (const k of Object.keys(item)) {
      if (!INSERT_ASSET_KEYS.has(k)) {
        return fail(
          'bad_request',
          `insert_assets[${i}] 包含未知字段：${k}（允许字段：${[...INSERT_ASSET_KEYS].join('、')}）`,
        );
      }
    }
    const rel = normalizePosix(item.asset_path.trim());
    if (
      !compositionPath(rel) ||
      rel.split('/').some((part) => part.startsWith('.') || part === 'node_modules')
    ) {
      return fail('invalid_path', `insert_assets[${i}].asset_path 无效`);
    }
    if (!detectCompositionAssetKind(rel)) {
      return fail('invalid_source', `暂不支持直接加入合成的文件类型：${rel}`);
    }
    if (item.layer_id !== undefined) {
      if (!validCompositionId(item.layer_id)) {
        return fail('bad_request', `insert_assets[${i}].layer_id 无效`);
      }
      if (seenLayerIds.has(item.layer_id)) {
        return fail('bad_request', `insert_assets[${i}].layer_id 重复：${item.layer_id}`);
      }
      seenLayerIds.add(item.layer_id);
    }
    if (
      item.name !== undefined &&
      (typeof item.name !== 'string' || item.name.trim().length > 200)
    ) {
      return fail('bad_request', `insert_assets[${i}].name 须为 ≤200 字符的字符串`);
    }
    if (item.start !== undefined && !isFiniteNum(item.start)) {
      return fail('bad_request', `insert_assets[${i}].start 须为有限秒数`);
    }
    if (item.duration !== undefined && (!isFiniteNum(item.duration) || item.duration <= 0)) {
      return fail('bad_request', `insert_assets[${i}].duration 须大于 0`);
    }
    if (item.in !== undefined && (!isFiniteNum(item.in) || item.in < 0)) {
      return fail('bad_request', `insert_assets[${i}].in 须为非负秒数`);
    }
    if (item.rate !== undefined && (!isFiniteNum(item.rate) || item.rate === 0)) {
      return fail('bad_request', `insert_assets[${i}].rate 须为有限非零数`);
    }
    if (item.parent !== undefined && !validCompositionId(item.parent)) {
      return fail('bad_request', `insert_assets[${i}].parent 无效`);
    }
    if (item.layer_id !== undefined && item.parent === item.layer_id) {
      return fail('bad_request', `insert_assets[${i}].parent 不能指向自身：${item.parent}`);
    }
    if (
      item.index !== undefined &&
      (typeof item.index !== 'number' || !Number.isInteger(item.index) || item.index < 0)
    ) {
      return fail('bad_request', `insert_assets[${i}].index 须为非负整数`);
    }
    if (item.transform !== undefined) {
      const tre = validateTransformShape(item.transform, `insert_assets[${i}]`);
      if (tre) return tre;
    }
    if (item.props !== undefined) {
      if (!isPlainObj(item.props))
        return fail('bad_request', `insert_assets[${i}].props 必须是对象`);
      const pe = validateJsonValueShape(item.props, `insert_assets[${i}].props`);
      if (pe) return pe;
    }
  }
  return null;
}

export function validateRootSettings(rs: unknown): ReturnType<typeof fail> | null {
  if (!isPlainObj(rs))
    return fail(
      'bad_request',
      'root_settings 必须是对象（允许字段：path、name、width、height、fps、duration）',
    );
  for (const k of Object.keys(rs)) {
    if (!['path', 'name', 'width', 'height', 'fps', 'duration'].includes(k)) {
      return fail(
        'bad_request',
        `root_settings 包含未知字段：${k}（允许字段：path、name、width、height、fps、duration）`,
      );
    }
  }
  if (rs.path !== undefined) {
    if (typeof rs.path !== 'string' || !rs.path.trim())
      return fail('bad_request', 'root_settings.path 须为非空字符串');
    const rel = normalizePosix(rs.path.trim());
    if (
      !/\.composition\.json$/i.test(rel) ||
      !compositionPath(rel) ||
      rel.split('/').some((part) => part.startsWith('.') || part === 'node_modules')
    ) {
      return fail('invalid_path', 'root_settings.path 须为安全的 .composition.json 路径');
    }
  }
  if (rs.name !== undefined && (typeof rs.name !== 'string' || rs.name.trim().length > 200)) {
    return fail('bad_request', 'root_settings.name 须为 ≤200 字符的字符串');
  }
  for (const dim of ['width', 'height'] as const) {
    const dimVal = rs[dim];
    if (
      dimVal !== undefined &&
      (typeof dimVal !== 'number' || !Number.isInteger(dimVal) || dimVal < 1 || dimVal > 16384)
    ) {
      return fail('bad_request', `root_settings.${dim} 须为 1–16384 的整数`);
    }
  }
  if (rs.fps !== undefined && (!isFiniteNum(rs.fps) || rs.fps <= 0 || rs.fps > 240)) {
    return fail('bad_request', 'root_settings.fps 须在 (0, 240]');
  }
  if (
    rs.duration !== undefined &&
    (!isFiniteNum(rs.duration) || rs.duration <= 0 || rs.duration > 86400)
  ) {
    return fail('bad_request', 'root_settings.duration 须在 (0, 86400]');
  }
  return null;
}

export function validateCreateLayerShape(cl: unknown): ReturnType<typeof fail> | null {
  if (!isPlainObj(cl))
    return fail(
      'bad_request',
      'create_layer 必须是对象（允许字段：id、name、time、parent、index、transform）',
    );
  for (const k of Object.keys(cl)) {
    if (!['id', 'name', 'time', 'parent', 'index', 'transform'].includes(k)) {
      return fail(
        'bad_request',
        `create_layer 包含未知字段：${k}（允许字段：id、name、time、parent、index、transform）`,
      );
    }
  }
  if (cl.id !== undefined && !validCompositionId(cl.id))
    return fail('bad_request', 'create_layer.id 无效');
  if (cl.name !== undefined && (typeof cl.name !== 'string' || cl.name.length > 200)) {
    return fail('bad_request', 'create_layer.name 须为 ≤200 字符的字符串');
  }
  const timeErr = validateTimeShape(cl.time, 'create_layer');
  if (timeErr) return timeErr;
  if (cl.parent !== undefined && !validCompositionId(cl.parent)) {
    return fail('bad_request', 'create_layer.parent 无效');
  }
  if (cl.id !== undefined && cl.parent === cl.id) {
    return fail('bad_request', 'create_layer.parent 不能指向自身');
  }
  if (
    cl.index !== undefined &&
    (typeof cl.index !== 'number' || !Number.isInteger(cl.index) || cl.index < 0)
  ) {
    return fail('bad_request', 'create_layer.index 须为非负整数');
  }
  if (cl.transform !== undefined) {
    const tre = validateTransformShape(cl.transform, 'create_layer');
    if (tre) return tre;
  }
  return null;
}

export function validateInstancePathInput(raw: unknown): {
  steps: InstanceStep[];
  error?: ReturnType<typeof fail>;
} {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > 16) {
    return {
      steps: [],
      error: fail('bad_request', 'instance_path 须为 1–16 步数组 [{ composition, layer }]'),
    };
  }
  const steps: InstanceStep[] = [];
  for (let i = 0; i < raw.length; i++) {
    const step = raw[i];
    if (
      !isPlainObj(step) ||
      typeof step.composition !== 'string' ||
      typeof step.layer !== 'string'
    ) {
      return {
        steps: [],
        error: fail('bad_request', `instance_path[${i}] 须包含 composition 和 layer 字符串`),
      };
    }
    const comp = normalizePosix(step.composition.trim());
    if (
      !/\.composition\.json$/i.test(comp) ||
      !compositionPath(comp) ||
      comp.split('/').some((part) => part.startsWith('.') || part === 'node_modules')
    ) {
      return { steps: [], error: fail('invalid_path', `instance_path[${i}].composition 无效`) };
    }
    const layer = step.layer.trim();
    if (!validCompositionId(layer)) {
      return { steps: [], error: fail('bad_request', `instance_path[${i}].layer 无效`) };
    }
    steps.push({ composition: comp, layer });
  }
  return { steps };
}

export function validatePatchId(raw: unknown, label = 'patch_id'): string {
  if (typeof raw !== 'string') throw compositionError('bad_request', `${label} 必填（1–80 字符）`);
  const id = raw.trim();
  if (!id || id.length > 80) throw compositionError('bad_request', `${label} 必填（1–80 字符）`);
  return id;
}
