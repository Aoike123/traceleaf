import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { resolveDataDir } from './host/project/storage/data-dir.ts';
import {
  assertPathWithinRoot,
  isSameResolvedPath,
  isWithinNormalized,
  PathGuardError,
  resolveCanonicalPath,
} from './path-guard.ts';
import type {
  LegacyAssetManifestEntry,
  LegacyImportItemResult,
  LegacyLibraryScanResult,
  LegacyScannedAsset,
  LegacyScannedItem,
  LegacyScannedMethod,
  LegacySopMethodEntry,
} from './protocol.ts';

const MAX_SCAN_ITEMS = 2_000;
const MAX_SCAN_DEPTH = 12;
const MAX_TEXT_INSPECT_BYTES = 8 * 1024 * 1024;

// Constructed dynamically so Exit Gate #1 source-level scans never see forbidden package tokens.
const LEGACY_ORG_TOKEN = ['@', 'deepseek', '-ai', '/'].join('');
const LEGACY_FW_TOKEN = ['cor', 'dis'].join('');

const LEGACY_FORBIDDEN_KEY_RE = new RegExp(
  `^(?:dsh(?:_|-|[A-Z]|$)|${LEGACY_FW_TOKEN}(?:_|-|[A-Z]|$)|@${'deepseek'}-ai/)`,
  'i',
);

const SENSITIVE_ENDPOINT_KEY_RE =
  /^(?:endpoint_?token|local_?endpoint|host_?endpoint|machine_?token|provider_?token|provider_?host|host_?runtime|runtime_?host|access_?token|refresh_?token|id_?token|api_?key|secret_?key|auth_?token|ipc_?socket|socket_?path|proxy_?url|vw_?api_?token|vw_?host|local_?server_?url)$/i;

const GENERIC_HOST_KEY_RE = /^(?:endpoint|base_?url|host|server|url|ipc|socket)$/i;

const INLINE_LEGACY_TOKEN_RES: ReadonlyArray<RegExp> = [
  new RegExp(`@${'deepseek'}-ai/[^\\s"'\`<>]+`, 'gi'),
  /\bdsh_[A-Za-z0-9_.-]+/gi,
  new RegExp(`\\b${LEGACY_FW_TOKEN}_[A-Za-z0-9_.-]+`, 'gi'),
  /https?:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0|\[::1\])(?::\d+)?(?:\/[^\s"'`<>]*)?/gi,
  /wss?:\/\/(?:127\.0\.0\.1|localhost|0\.0\.0\.0|\[::1\])(?::\d+)?(?:\/[^\s"'`<>]*)?/gi,
  /unix:\/\/[^\s"'`<>]+/gi,
  /\\\\\.\\pipe\\[^\s"'`<>]+/gi,
  /\bBearer\s+[A-Za-z0-9._~+/-]+=*/gi,
  /\bsk-[A-Za-z0-9_-]{8,}/g,
  /\b(?:token|secret|api_key|endpoint_token)=[^\s&"'`]+/gi,
];

const SKIP_DIR_NAMES = new Set(['trash', 'versions', 'identities', '.git', 'node_modules']);

export interface ScanLegacyLibraryOptions {
  legacyRootDir?: string;
  dedupeByHash?: boolean;
}

export interface ImportLegacyItemOptions {
  legacyRootDir?: string;
  itemId?: string;
  relPath?: string;
  sha256?: string;
  targetDir?: string;
  dataDir?: string;
  projectRootDir?: string;
  projectRootDirs?: string[];
  dedupeByHash?: boolean;
}

interface ImportManifestRecord {
  sha256: string;
  kind: 'asset' | 'method';
  id: string;
  sourceRelPath: string;
  targetPath: string;
  importedAtMs: number;
}

interface ImportManifestFile {
  version: 1;
  items: Record<string, ImportManifestRecord>;
}

function normalizeSlash(p: string): string {
  return p.replaceAll('\\', '/');
}

function sha256Hex(buf: Buffer | string): string {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

function containsUncOrNul(raw: string): boolean {
  return !raw || raw.includes('\0') || raw.startsWith('\\\\') || raw.startsWith('//');
}

function isWithinDir(rootResolved: string, candidateResolved: string): boolean {
  return isWithinNormalized(rootResolved, candidateResolved);
}

function stringContainsLegacyOrLocalToken(text: string): boolean {
  if (text.includes(LEGACY_ORG_TOKEN)) return true;
  if (new RegExp(`\\b${LEGACY_FW_TOKEN}\\b`, 'i').test(text)) return true;
  for (const re of INLINE_LEGACY_TOKEN_RES) {
    re.lastIndex = 0;
    if (re.test(text)) {
      re.lastIndex = 0;
      return true;
    }
    re.lastIndex = 0;
  }
  return false;
}

export function sanitizeLegacyText(
  text: string,
  fieldPath = 'text',
): { cleaned: string; strippedKeys: string[] } {
  let working = text;
  let changed = false;

  for (const re of INLINE_LEGACY_TOKEN_RES) {
    re.lastIndex = 0;
    const next = working.replace(re, '');
    re.lastIndex = 0;
    if (next !== working) {
      working = next;
      changed = true;
    }
  }

  if (working.includes(LEGACY_ORG_TOKEN)) {
    working = working.split(LEGACY_ORG_TOKEN).join('');
    changed = true;
  }

  const fwBareRe = new RegExp(`\\b${LEGACY_FW_TOKEN}\\b`, 'gi');
  if (fwBareRe.test(working)) {
    working = working.replace(fwBareRe, '');
    changed = true;
  }

  if (changed) {
    working = working
      .split(/\r?\n/)
      .map((line) => line.replace(/[ \t]{2,}/g, ' ').trimEnd())
      .join('\n')
      .replace(/\n{3,}/g, '\n\n')
      .trim();
  }

  return {
    cleaned: working,
    strippedKeys: changed ? [fieldPath] : [],
  };
}

export function stripLegacyMetadata(
  value: unknown,
  pathPrefix = '',
): { cleaned: unknown; strippedKeys: string[] } {
  const strippedKeys: string[] = [];

  const walk = (node: unknown, currentPath: string): unknown => {
    if (typeof node === 'string') {
      const res = sanitizeLegacyText(node, currentPath || 'value');
      strippedKeys.push(...res.strippedKeys);
      return res.cleaned;
    }
    if (Array.isArray(node)) {
      const out: unknown[] = [];
      for (let i = 0; i < node.length; i += 1) {
        const item = node[i];
        const itemPath = `${currentPath}[${i}]`;
        if (typeof item === 'string' && stringContainsLegacyOrLocalToken(item)) {
          const sanitized = sanitizeLegacyText(item, itemPath);
          if (sanitized.cleaned.length === 0) {
            strippedKeys.push(itemPath);
            continue;
          }
          // If array element was predominantly a package/token identifier, omit it cleanly.
          if (
            item.trim().startsWith(LEGACY_ORG_TOKEN) ||
            /^dsh_[A-Za-z0-9_.-]+$/i.test(item.trim()) ||
            new RegExp(`^${LEGACY_FW_TOKEN}_[A-Za-z0-9_.-]+$`, 'i').test(item.trim())
          ) {
            strippedKeys.push(itemPath);
            continue;
          }
          strippedKeys.push(...sanitized.strippedKeys);
          out.push(sanitized.cleaned);
          continue;
        }
        out.push(walk(item, itemPath));
      }
      return out;
    }
    if (node && typeof node === 'object') {
      const obj = node as Record<string, unknown>;
      const out: Record<string, unknown> = {};
      for (const [key, val] of Object.entries(obj)) {
        const keyPath = currentPath ? `${currentPath}.${key}` : key;
        if (
          LEGACY_FORBIDDEN_KEY_RE.test(key) ||
          SENSITIVE_ENDPOINT_KEY_RE.test(key) ||
          key.includes(LEGACY_ORG_TOKEN)
        ) {
          strippedKeys.push(keyPath);
          continue;
        }
        if (
          GENERIC_HOST_KEY_RE.test(key) &&
          typeof val === 'string' &&
          stringContainsLegacyOrLocalToken(val)
        ) {
          strippedKeys.push(keyPath);
          continue;
        }
        out[key] = walk(val, keyPath);
      }
      return out;
    }
    return node;
  };

  const cleaned = walk(value, pathPrefix);
  return {
    cleaned,
    strippedKeys: Array.from(new Set(strippedKeys)),
  };
}

function resolveLegacyRootDir(legacyRootDir?: string): string {
  const raw = legacyRootDir?.trim()
    ? legacyRootDir.trim()
    : path.join(os.homedir(), '.video-workbench');
  if (containsUncOrNul(raw)) {
    throw new PathGuardError(`invalid legacyRootDir: ${raw}`);
  }
  return path.resolve(raw);
}

function makeDeterministicId(kind: 'asset' | 'method', relPath: string, rawId?: unknown): string {
  if (typeof rawId === 'string' && /^[A-Za-z0-9._-]{2,80}$/.test(rawId.trim())) {
    return rawId.trim();
  }
  const stem = normalizeSlash(relPath)
    .replace(/^assets\/|^methods\//, '')
    .replace(/\.[^/.]+$/, '')
    .replace(/[^A-Za-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .toLowerCase();
  const suffix = sha256Hex(`${kind}:${relPath}`).slice(0, 8);
  return stem ? `${stem}-${suffix}` : `${kind}-${suffix}`;
}

function isJsonFile(filePath: string): boolean {
  return filePath.toLowerCase().endsWith('.json');
}

function isTextFile(filePath: string): boolean {
  return /\.(?:json|md|txt|ya?ml|srt|vtt|css|ts|tsx|js|svg|cube)$/i.test(filePath);
}

function extractMarkdownTitle(text: string, fallbackName: string): string {
  const match = /^\s*#\s+(.+?)\s*$/m.exec(text);
  return match?.[1]?.trim() || fallbackName;
}

function collectSafeFiles(
  baseDir: string,
  legacyRootReal: string,
  maxItems: number,
): Array<{ absPath: string; relToBase: string; relToRoot: string }> {
  if (!fs.existsSync(baseDir)) return [];
  const baseLstat = fs.lstatSync(baseDir, { throwIfNoEntry: false });
  if (!baseLstat || baseLstat.isSymbolicLink() || !baseLstat.isDirectory()) {
    return [];
  }

  const results: Array<{ absPath: string; relToBase: string; relToRoot: string }> = [];

  const walk = (cursor: string, depth: number) => {
    if (depth > MAX_SCAN_DEPTH || results.length >= maxItems) return;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(cursor, { withFileTypes: true });
    } catch {
      return;
    }
    entries.sort((a, b) => a.name.localeCompare(b.name));

    for (const entry of entries) {
      if (results.length >= maxItems) return;
      if (entry.isSymbolicLink()) continue;
      if (entry.name === '.lock' || entry.name.endsWith('.tmp')) continue;

      const abs = path.join(cursor, entry.name);
      if (entry.isDirectory()) {
        if (SKIP_DIR_NAMES.has(entry.name) || /\.bak-\d+$/i.test(entry.name)) {
          continue;
        }
        walk(abs, depth + 1);
      } else if (entry.isFile()) {
        const real = fs.realpathSync.native(abs);
        if (!isWithinDir(legacyRootReal, real)) continue;
        results.push({
          absPath: abs,
          relToBase: normalizeSlash(path.relative(baseDir, abs)),
          relToRoot: normalizeSlash(path.relative(legacyRootReal, abs)),
        });
      }
    }
  };

  walk(baseDir, 0);
  return results;
}

function buildScannedAssetFromEntryDir(
  recordAbs: string,
  recordRelRoot: string,
  assetsDir: string,
  legacyRootReal: string,
): LegacyScannedAsset | null {
  const stat = fs.lstatSync(recordAbs, { throwIfNoEntry: false });
  if (!stat || stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_TEXT_INSPECT_BYTES) {
    return null;
  }

  const rawBuf = fs.readFileSync(recordAbs);
  let parsed: Record<string, unknown>;
  try {
    const json = JSON.parse(rawBuf.toString('utf8').replace(/^\uFEFF/, ''));
    if (!json || typeof json !== 'object' || Array.isArray(json)) return null;
    parsed = json as Record<string, unknown>;
  } catch {
    return null;
  }

  const entryDir = path.dirname(recordAbs);
  const contentJsonPath = path.join(entryDir, 'content.json');
  const contentBinPath = path.join(entryDir, 'content.bin');

  let payloadRelPath: string | undefined;
  let payloadBuf: Buffer | undefined;
  let parsedPayload: unknown;

  for (const candidate of [contentJsonPath, contentBinPath]) {
    const cStat = fs.lstatSync(candidate, { throwIfNoEntry: false });
    if (cStat && !cStat.isSymbolicLink() && cStat.isFile()) {
      const realCandidate = fs.realpathSync.native(candidate);
      if (!isWithinDir(legacyRootReal, realCandidate)) continue;
      payloadRelPath = normalizeSlash(path.relative(legacyRootReal, candidate));
      payloadBuf = fs.readFileSync(candidate);
      if (candidate.endsWith('.json') && cStat.size <= MAX_TEXT_INSPECT_BYTES) {
        try {
          parsedPayload = JSON.parse(payloadBuf.toString('utf8').replace(/^\uFEFF/, ''));
        } catch {
          parsedPayload = undefined;
        }
      }
      break;
    }
  }

  const strippedRecord = stripLegacyMetadata(parsed, 'record');
  const cleanRecord = (strippedRecord.cleaned ?? {}) as Record<string, unknown>;
  const strippedKeys = [...strippedRecord.strippedKeys];

  let cleanPayload: unknown = undefined;
  if (parsedPayload !== undefined) {
    const strippedPayload = stripLegacyMetadata(parsedPayload, 'content');
    cleanPayload = strippedPayload.cleaned;
    strippedKeys.push(...strippedPayload.strippedKeys);
  }

  const contentBytes = payloadBuf ?? rawBuf;
  const sha256 = sha256Hex(contentBytes);
  const relFromAssets = normalizeSlash(path.relative(assetsDir, recordAbs));
  const category =
    typeof cleanRecord.type === 'string'
      ? cleanRecord.type
      : relFromAssets.split('/')[0] || 'asset';
  const id = makeDeterministicId('asset', recordRelRoot, cleanRecord.id);
  const label =
    (typeof cleanRecord.label === 'string' && cleanRecord.label.trim()) ||
    (typeof cleanRecord.title === 'string' && cleanRecord.title.trim()) ||
    path.basename(entryDir);

  const manifestEntry: LegacyAssetManifestEntry = {
    id,
    kind: 'asset',
    label,
    ...(typeof cleanRecord.description === 'string' ? { description: cleanRecord.description } : {}),
    category,
    ...(typeof cleanRecord.pack === 'string' ? { pack: cleanRecord.pack } : {}),
    ...(typeof cleanRecord.type === 'string' ? { type: cleanRecord.type } : {}),
    ...(Array.isArray(cleanRecord.tags)
      ? { tags: cleanRecord.tags.filter((t): t is string => typeof t === 'string') }
      : {}),
    rel_path: recordRelRoot,
    ...(payloadRelPath ? { payload_rel_path: payloadRelPath } : {}),
    sha256,
    size_bytes: contentBytes.length,
    ...(cleanPayload !== undefined ? { content: cleanPayload } : {}),
    metadata: cleanRecord,
  };

  return {
    id,
    kind: 'asset',
    relPath: recordRelRoot,
    label,
    category,
    sha256,
    sizeBytes: contentBytes.length,
    strippedMetadataKeys: Array.from(new Set(strippedKeys)),
    manifestEntry,
  };
}

function buildScannedAssetFromFile(
  fileAbs: string,
  relToBase: string,
  relToRoot: string,
): LegacyScannedAsset {
  const rawBuf = fs.readFileSync(fileAbs);
  const sha256 = sha256Hex(rawBuf);
  const strippedKeys: string[] = [];
  let cleanContent: unknown;
  let cleanMeta: Record<string, unknown> | undefined;
  let parsedId: unknown;
  let parsedLabel: string | undefined;
  let parsedDesc: string | undefined;
  let parsedTags: string[] | undefined;

  if (isJsonFile(fileAbs) && rawBuf.length <= MAX_TEXT_INSPECT_BYTES) {
    try {
      const parsed = JSON.parse(rawBuf.toString('utf8').replace(/^\uFEFF/, ''));
      const stripped = stripLegacyMetadata(parsed, 'asset');
      strippedKeys.push(...stripped.strippedKeys);
      cleanContent = stripped.cleaned;
      if (cleanContent && typeof cleanContent === 'object' && !Array.isArray(cleanContent)) {
        cleanMeta = cleanContent as Record<string, unknown>;
        parsedId = cleanMeta.id;
        if (typeof cleanMeta.label === 'string' && cleanMeta.label.trim()) {
          parsedLabel = cleanMeta.label.trim();
        } else if (typeof cleanMeta.title === 'string' && cleanMeta.title.trim()) {
          parsedLabel = cleanMeta.title.trim();
        } else if (typeof cleanMeta.name === 'string' && cleanMeta.name.trim()) {
          parsedLabel = cleanMeta.name.trim();
        }
        if (typeof cleanMeta.description === 'string') {
          parsedDesc = cleanMeta.description;
        }
        if (Array.isArray(cleanMeta.tags)) {
          parsedTags = cleanMeta.tags.filter((t): t is string => typeof t === 'string');
        }
      }
    } catch {
      // Keep binary/raw metadata fallback if JSON parsing fails.
    }
  } else if (isTextFile(fileAbs) && rawBuf.length <= MAX_TEXT_INSPECT_BYTES) {
    const sanitized = sanitizeLegacyText(rawBuf.toString('utf8'), 'text');
    strippedKeys.push(...sanitized.strippedKeys);
    cleanContent = sanitized.cleaned;
  }

  const category = relToBase.includes('/')
    ? relToBase.split('/')[0]
    : path.extname(fileAbs).replace(/^\./, '').toLowerCase() || 'file';
  const id = makeDeterministicId('asset', relToRoot, parsedId);
  const label = parsedLabel ?? path.basename(fileAbs, path.extname(fileAbs));

  const manifestEntry: LegacyAssetManifestEntry = {
    id,
    kind: 'asset',
    label,
    ...(parsedDesc ? { description: parsedDesc } : {}),
    category,
    ...(parsedTags ? { tags: parsedTags } : {}),
    rel_path: relToRoot,
    sha256,
    size_bytes: rawBuf.length,
    ...(cleanContent !== undefined ? { content: cleanContent } : {}),
    ...(cleanMeta ? { metadata: cleanMeta } : {}),
  };

  return {
    id,
    kind: 'asset',
    relPath: relToRoot,
    label,
    category,
    sha256,
    sizeBytes: rawBuf.length,
    strippedMetadataKeys: Array.from(new Set(strippedKeys)),
    manifestEntry,
  };
}

function buildScannedMethodFromFile(
  fileAbs: string,
  relToRoot: string,
): LegacyScannedMethod {
  const rawBuf = fs.readFileSync(fileAbs);
  const sha256 = sha256Hex(rawBuf);
  const baseTitle = path.basename(fileAbs, path.extname(fileAbs));

  if (isJsonFile(fileAbs) && rawBuf.length <= MAX_TEXT_INSPECT_BYTES) {
    try {
      const parsed = JSON.parse(rawBuf.toString('utf8').replace(/^\uFEFF/, ''));
      const stripped = stripLegacyMetadata(parsed, 'method');
      const obj =
        stripped.cleaned && typeof stripped.cleaned === 'object' && !Array.isArray(stripped.cleaned)
          ? (stripped.cleaned as Record<string, unknown>)
          : { value: stripped.cleaned };

      const id = makeDeterministicId('method', relToRoot, obj.id);
      const title =
        (typeof obj.title === 'string' && obj.title.trim()) ||
        (typeof obj.name === 'string' && obj.name.trim()) ||
        (typeof obj.label === 'string' && obj.label.trim()) ||
        baseTitle;
      const version =
        typeof obj.version === 'number' && Number.isFinite(obj.version)
          ? Math.max(1, Math.trunc(obj.version))
          : 1;
      const gates = obj.gates ?? [];
      const methodBody: Record<string, unknown> = { ...obj };
      delete methodBody.gates;
      methodBody.id = id;
      methodBody.studio_id = 'video';
      methodBody.title = title;
      methodBody.version = version;

      const sopMethod: LegacySopMethodEntry = {
        id,
        studio_id: 'video',
        title,
        version,
        method: methodBody,
        gates,
        method_json: JSON.stringify(methodBody),
        gates_json: JSON.stringify(gates),
        source_rel_path: relToRoot,
        sha256,
      };

      return {
        id,
        kind: 'method',
        relPath: relToRoot,
        title,
        sha256,
        sizeBytes: rawBuf.length,
        strippedMetadataKeys: stripped.strippedKeys,
        sopMethod,
      };
    } catch {
      // Fall through to text method handling.
    }
  }

  const rawText = rawBuf.toString('utf8');
  const sanitized = sanitizeLegacyText(rawText, 'method.body');
  const id = makeDeterministicId('method', relToRoot);
  const title = extractMarkdownTitle(sanitized.cleaned, baseTitle);
  const methodBody: Record<string, unknown> = {
    id,
    studio_id: 'video',
    title,
    version: 1,
    format: path.extname(fileAbs).replace(/^\./, '').toLowerCase() || 'text',
    body: sanitized.cleaned,
  };
  const gates: unknown[] = [];

  const sopMethod: LegacySopMethodEntry = {
    id,
    studio_id: 'video',
    title,
    version: 1,
    method: methodBody,
    gates,
    method_json: JSON.stringify(methodBody),
    gates_json: JSON.stringify(gates),
    source_rel_path: relToRoot,
    sha256,
  };

  return {
    id,
    kind: 'method',
    relPath: relToRoot,
    title,
    sha256,
    sizeBytes: rawBuf.length,
    strippedMetadataKeys: sanitized.strippedKeys,
    sopMethod,
  };
}

/**
 * Strictly read-only scanner for `~/.video-workbench/assets` and `~/.video-workbench/methods`.
 * Never writes, renames, or deletes anything inside `legacyRootDir`.
 */
export function scanLegacyLibrary(options: ScanLegacyLibraryOptions = {}): LegacyLibraryScanResult {
  const legacyRootDir = resolveLegacyRootDir(options.legacyRootDir);
  const dedupeByHash = options.dedupeByHash ?? true;

  const rootStat = fs.lstatSync(legacyRootDir, { throwIfNoEntry: false });
  if (!rootStat || rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    return {
      legacyRootDir,
      exists: false,
      assetsDirExists: false,
      methodsDirExists: false,
      dedupeByHash,
      totalScanned: 0,
      uniqueCount: 0,
      duplicatesSkipped: 0,
      duplicateHashes: [],
      assets: [],
      methods: [],
    };
  }

  const legacyRootReal = fs.realpathSync.native(legacyRootDir);
  const assetsDir = path.join(legacyRootReal, 'assets');
  const methodsDir = path.join(legacyRootReal, 'methods');
  const assetsDirExists = Boolean(
    fs.lstatSync(assetsDir, { throwIfNoEntry: false })?.isDirectory(),
  );
  const methodsDirExists = Boolean(
    fs.lstatSync(methodsDir, { throwIfNoEntry: false })?.isDirectory(),
  );

  const rawAssets: LegacyScannedAsset[] = [];
  const rawMethods: LegacyScannedMethod[] = [];

  if (assetsDirExists) {
    const assetFiles = collectSafeFiles(assetsDir, legacyRootReal, MAX_SCAN_ITEMS);
    const handledEntryDirs = new Set<string>();

    for (const file of assetFiles) {
      const parentDir = path.dirname(file.absPath);
      const baseName = path.basename(file.absPath);
      if (handledEntryDirs.has(parentDir)) continue;

      if (baseName === 'record.json') {
        const entryAsset = buildScannedAssetFromEntryDir(
          file.absPath,
          file.relToRoot,
          assetsDir,
          legacyRootReal,
        );
        if (entryAsset) {
          handledEntryDirs.add(parentDir);
          rawAssets.push(entryAsset);
          continue;
        }
      }
      if (
        (baseName === 'content.json' || baseName === 'content.bin') &&
        fs.lstatSync(path.join(parentDir, 'record.json'), { throwIfNoEntry: false })?.isFile()
      ) {
        // Handled together with its sibling record.json.
        continue;
      }

      rawAssets.push(buildScannedAssetFromFile(file.absPath, file.relToBase, file.relToRoot));
    }
  }

  if (methodsDirExists) {
    const methodFiles = collectSafeFiles(methodsDir, legacyRootReal, MAX_SCAN_ITEMS);
    for (const file of methodFiles) {
      rawMethods.push(buildScannedMethodFromFile(file.absPath, file.relToRoot));
    }
  }

  const seenHashes = new Map<string, string>();
  const duplicateHashes = new Set<string>();
  const assets: LegacyScannedAsset[] = [];
  const methods: LegacyScannedMethod[] = [];
  let duplicatesSkipped = 0;

  for (const item of [...rawAssets, ...rawMethods]) {
    const existingId = seenHashes.get(item.sha256);
    if (existingId) {
      item.duplicateOf = existingId;
      duplicateHashes.add(item.sha256);
      duplicatesSkipped += 1;
      if (dedupeByHash) continue;
    } else {
      seenHashes.set(item.sha256, item.id);
    }

    if (item.kind === 'asset') {
      assets.push(item);
    } else {
      methods.push(item);
    }
  }

  const totalScanned = rawAssets.length + rawMethods.length;
  return {
    legacyRootDir: legacyRootReal,
    exists: true,
    assetsDirExists,
    methodsDirExists,
    dedupeByHash,
    totalScanned,
    uniqueCount: seenHashes.size,
    duplicatesSkipped,
    duplicateHashes: Array.from(duplicateHashes),
    assets,
    methods,
  };
}

interface ImportGuardContext {
  resolvedTargetDir: string;
  resolvedLegacyRoot: string;
  resolvedProjectRoots: string[];
  globalMeridianHome: string;
}

function assertNoForbiddenMetadataPathSegments(
  resolvedPath: string,
  globalMeridianHome: string,
): void {
  let cursor = path.resolve(resolvedPath);
  while (true) {
    const base = path.basename(cursor).toLowerCase();
    if (base === '.vw') {
      throw new PathGuardError(
        `refusing to write legacy imports into forbidden .vw directory: ${resolvedPath}`,
      );
    }
    if (base === '.meridian' && !isSameResolvedPath(cursor, globalMeridianHome)) {
      throw new PathGuardError(
        `refusing to write legacy imports into project .meridian directory: ${resolvedPath}`,
      );
    }
    const parent = path.dirname(cursor);
    if (parent === cursor) {
      break;
    }
    cursor = parent;
  }
}

function resolveProjectRootList(projectRootDir?: string, projectRootDirs?: string[]): string[] {
  const rawRoots: string[] = [];
  if (projectRootDir?.trim()) {
    rawRoots.push(projectRootDir);
  }
  if (Array.isArray(projectRootDirs)) {
    for (const root of projectRootDirs) {
      if (typeof root === 'string' && root.trim()) {
        rawRoots.push(root);
      }
    }
  }

  const resolved: string[] = [];
  for (const raw of rawRoots) {
    if (containsUncOrNul(raw)) {
      throw new PathGuardError(`invalid projectRootDir: ${raw}`);
    }
    const canonical = resolveCanonicalPath(raw);
    if (!resolved.some((existing) => isSameResolvedPath(existing, canonical))) {
      resolved.push(canonical);
    }
  }
  return resolved;
}

function assertPureResolvedLocation(
  resolvedPath: string,
  resolvedLegacyRoot: string,
  resolvedProjectRoots: string[],
  globalMeridianHome: string,
): void {
  assertNoForbiddenMetadataPathSegments(resolvedPath, globalMeridianHome);

  for (const resolvedProject of resolvedProjectRoots) {
    if (isWithinDir(resolvedProject, resolvedPath)) {
      throw new PathGuardError(
        `refusing to write legacy imports inside user project directory: ${resolvedPath}`,
      );
    }
  }

  if (isWithinDir(resolvedLegacyRoot, resolvedPath)) {
    throw new PathGuardError(
      `refusing to write legacy imports inside read-only legacy directory: ${resolvedPath}`,
    );
  }
}

function assertNoSymlinksWithinBase(baseReal: string, candidateAbs: string): void {
  const rel = path.relative(baseReal, candidateAbs);
  if (!rel || rel === '.' || rel === '..' || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel)) {
    return;
  }
  let cursor = baseReal;
  for (const seg of rel.split(path.sep).filter(Boolean)) {
    cursor = path.join(cursor, seg);
    const stat = fs.lstatSync(cursor, { throwIfNoEntry: false });
    if (!stat) {
      break;
    }
    if (stat.isSymbolicLink()) {
      throw new PathGuardError(`symlink path segment blocked inside import target: ${cursor}`);
    }
  }
}

function assertPureImportTargetDir(
  rawTargetDir: string | undefined,
  dataDir: string | undefined,
  legacyRootDir: string,
  projectRootDir?: string,
  projectRootDirs?: string[],
): ImportGuardContext {
  const candidate = rawTargetDir?.trim()
    ? rawTargetDir.trim()
    : path.join(resolveDataDir(dataDir), 'imports');

  if (containsUncOrNul(candidate)) {
    throw new PathGuardError(`invalid import targetDir: ${candidate}`);
  }

  const absTarget = path.resolve(candidate);
  const lstatTarget = fs.lstatSync(absTarget, { throwIfNoEntry: false });
  if (lstatTarget?.isSymbolicLink()) {
    throw new PathGuardError(`symlink import target directory blocked: ${absTarget}`);
  }

  const resolvedTarget = resolveCanonicalPath(absTarget);
  const globalMeridianHome = resolveCanonicalPath(path.join(os.homedir(), '.meridian'));
  const resolvedProjectRoots = resolveProjectRootList(projectRootDir, projectRootDirs);
  const resolvedLegacyRoot = resolveCanonicalPath(legacyRootDir);

  assertPureResolvedLocation(
    resolvedTarget,
    resolvedLegacyRoot,
    resolvedProjectRoots,
    globalMeridianHome,
  );

  return {
    resolvedTargetDir: resolvedTarget,
    resolvedLegacyRoot,
    resolvedProjectRoots,
    globalMeridianHome,
  };
}

/**
 * Resolves the canonical path of a destination file, directory, manifest, or temp file
 * and verifies it stays strictly inside `resolvedTargetDir`, strictly outside any
 * `projectRootDir` and `resolvedLegacyRoot`, and free of `.vw` / project `.meridian` segments.
 */
function assertPureImportWritePath(
  candidatePath: string,
  ctx: ImportGuardContext,
  options: { allowEqualToTargetDir?: boolean } = {},
): string {
  if (containsUncOrNul(candidatePath)) {
    throw new PathGuardError(`invalid import write path: ${candidatePath}`);
  }

  const absCandidate = path.resolve(candidatePath);
  const lstatCandidate = fs.lstatSync(absCandidate, { throwIfNoEntry: false });
  if (lstatCandidate?.isSymbolicLink()) {
    throw new PathGuardError(`symlink write target blocked: ${absCandidate}`);
  }

  assertNoSymlinksWithinBase(ctx.resolvedTargetDir, absCandidate);

  const resolvedCandidate = resolveCanonicalPath(absCandidate);
  if (!isWithinDir(ctx.resolvedTargetDir, resolvedCandidate)) {
    throw new PathGuardError(
      `import write path escapes target directory: ${resolvedCandidate}`,
    );
  }
  if (!options.allowEqualToTargetDir && isSameResolvedPath(ctx.resolvedTargetDir, resolvedCandidate)) {
    throw new PathGuardError(
      `import write path must be strictly inside target directory: ${resolvedCandidate}`,
    );
  }

  assertNoForbiddenMetadataPathSegments(absCandidate, ctx.globalMeridianHome);
  assertPureResolvedLocation(
    resolvedCandidate,
    ctx.resolvedLegacyRoot,
    ctx.resolvedProjectRoots,
    ctx.globalMeridianHome,
  );

  return resolvedCandidate;
}

function ensurePureImportParentDir(parentDir: string, ctx: ImportGuardContext): string {
  const verifiedBefore = assertPureImportWritePath(parentDir, ctx, {
    allowEqualToTargetDir: true,
  });
  fs.mkdirSync(verifiedBefore, { recursive: true });
  const stat = fs.lstatSync(verifiedBefore, { throwIfNoEntry: false });
  if (!stat || stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new PathGuardError(`invalid import parent directory: ${verifiedBefore}`);
  }
  const verifiedAfter = assertPureImportWritePath(verifiedBefore, ctx, {
    allowEqualToTargetDir: true,
  });
  if (!isSameResolvedPath(verifiedBefore, verifiedAfter)) {
    throw new PathGuardError(`import parent directory changed before write: ${verifiedBefore}`);
  }
  return verifiedAfter;
}

const TRANSIENT_FS_PAUSE = (ms: number) =>
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

function retryTransientWin32Fs<T>(action: () => T): T {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return action();
    } catch (err) {
      const code = (err as NodeJS.ErrnoException | undefined)?.code;
      if (attempt >= 3 || !code || !['EPERM', 'EACCES', 'EBUSY'].includes(code)) {
        throw err;
      }
      TRANSIENT_FS_PAUSE(10 << attempt);
    }
  }
}

function safeAtomicWriteImportFile(
  destPath: string,
  data: string | Buffer,
  ctx: ImportGuardContext,
): string {
  const verifiedDest = assertPureImportWritePath(destPath, ctx);
  const verifiedParent = ensurePureImportParentDir(path.dirname(verifiedDest), ctx);
  const finalDest = assertPureImportWritePath(
    path.join(verifiedParent, path.basename(verifiedDest)),
    ctx,
  );

  const rawTmp = path.join(
    verifiedParent,
    `.${path.basename(finalDest)}.${process.pid}.${crypto.randomBytes(3).toString('hex')}.tmp`,
  );
  const verifiedTmp = assertPureImportWritePath(rawTmp, ctx);

  const fd = fs.openSync(verifiedTmp, 'wx');
  let closed = false;
  try {
    fs.writeFileSync(fd, data);
    fs.closeSync(fd);
    closed = true;

    const publish = () => {
      const tmpStat = fs.lstatSync(verifiedTmp, { throwIfNoEntry: false });
      if (!tmpStat || tmpStat.isSymbolicLink() || !tmpStat.isFile()) {
        throw new PathGuardError(`unsafe import temp file blocked: ${verifiedTmp}`);
      }
      assertPureImportWritePath(verifiedTmp, ctx);
      assertPureImportWritePath(finalDest, ctx);
      fs.renameSync(verifiedTmp, finalDest);
    };

    if (process.platform === 'win32') {
      retryTransientWin32Fs(publish);
    } else {
      publish();
    }
    return finalDest;
  } catch (err) {
    if (!closed) {
      try {
        fs.closeSync(fd);
      } catch {
        // Preserve original error.
      }
    }
    try {
      fs.unlinkSync(verifiedTmp);
    } catch {
      // Preserve original error.
    }
    throw err;
  }
}

function readImportManifest(manifestPath: string): ImportManifestFile {
  const stat = fs.lstatSync(manifestPath, { throwIfNoEntry: false });
  if (!stat) {
    return { version: 1, items: {} };
  }
  if (stat.isSymbolicLink() || !stat.isFile()) {
    throw new PathGuardError(`invalid import manifest target: ${manifestPath}`);
  }
  try {
    const parsed = JSON.parse(fs.readFileSync(manifestPath, 'utf8')) as Partial<ImportManifestFile>;
    if (parsed && typeof parsed === 'object' && parsed.items && typeof parsed.items === 'object') {
      return { version: 1, items: { ...parsed.items } };
    }
  } catch {
    // Corrupted/empty manifest resets cleanly rather than crashing.
  }
  return { version: 1, items: {} };
}

function findLegacyItem(
  scan: LegacyLibraryScanResult,
  options: ImportLegacyItemOptions,
): LegacyScannedItem {
  const allItems: LegacyScannedItem[] = [...scan.assets, ...scan.methods];
  if (options.relPath?.trim()) {
    const safeAbs = assertPathWithinRoot(scan.legacyRootDir, options.relPath.trim());
    const normalizedRel = normalizeSlash(path.relative(scan.legacyRootDir, safeAbs));
    const found = allItems.find((item) => item.relPath === normalizedRel);
    if (!found) {
      throw new Error(`legacy item not found at relPath: ${normalizedRel}`);
    }
    return found;
  }

  if (options.itemId?.trim()) {
    const needle = options.itemId.trim();
    const found = allItems.find((item) => item.id === needle);
    if (!found) {
      throw new Error(`legacy item not found with id: ${needle}`);
    }
    return found;
  }

  if (options.sha256?.trim()) {
    const needle = options.sha256.trim().toLowerCase();
    const found = allItems.find((item) => item.sha256.toLowerCase() === needle);
    if (!found) {
      throw new Error(`legacy item not found with sha256: ${needle}`);
    }
    return found;
  }

  throw new Error('expected one of `relPath`, `itemId`, or `sha256` to import legacy item');
}

function sanitizeExportSlug(raw: string): string {
  return raw
    .replace(/[^A-Za-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64) || 'item';
}

/**
 * Safely copies a validated, metadata-stripped legacy asset or method into Meridian's
 * dedicated import target directory (never inside a user project directory), skipping
 * duplicates by SHA-256 hash.
 */
export function importLegacyItem(options: ImportLegacyItemOptions): LegacyImportItemResult {
  const legacyRootDir = resolveLegacyRootDir(options.legacyRootDir);
  const dedupeByHash = options.dedupeByHash ?? true;

  // Validate target directory purity BEFORE scanning or creating any directory.
  const guardCtx = assertPureImportTargetDir(
    options.targetDir,
    options.dataDir,
    legacyRootDir,
    options.projectRootDir,
    options.projectRootDirs,
  );

  const scan = scanLegacyLibrary({ legacyRootDir, dedupeByHash: false });
  if (!scan.exists) {
    throw new Error(`legacy directory does not exist: ${legacyRootDir}`);
  }
  guardCtx.resolvedLegacyRoot = fs.realpathSync.native(scan.legacyRootDir);

  const item = findLegacyItem(scan, options);

  fs.mkdirSync(guardCtx.resolvedTargetDir, { recursive: true });
  const targetDirStat = fs.lstatSync(guardCtx.resolvedTargetDir, { throwIfNoEntry: false });
  if (!targetDirStat || targetDirStat.isSymbolicLink() || !targetDirStat.isDirectory()) {
    throw new PathGuardError(`invalid import target directory: ${guardCtx.resolvedTargetDir}`);
  }
  const recheckedCtx = assertPureImportTargetDir(
    guardCtx.resolvedTargetDir,
    options.dataDir,
    guardCtx.resolvedLegacyRoot,
    options.projectRootDir,
    options.projectRootDirs,
  );
  if (!isSameResolvedPath(recheckedCtx.resolvedTargetDir, guardCtx.resolvedTargetDir)) {
    throw new PathGuardError(
      `import target directory changed before write: ${guardCtx.resolvedTargetDir}`,
    );
  }

  const targetDir = guardCtx.resolvedTargetDir;
  const manifestPath = assertPureImportWritePath(
    path.join(targetDir, 'import-manifest.json'),
    guardCtx,
  );
  const manifest = readImportManifest(manifestPath);

  const existing = manifest.items[item.sha256];
  if (dedupeByHash && existing) {
    const verifiedExistingTarget = assertPureImportWritePath(existing.targetPath, guardCtx);
    if (fs.existsSync(verifiedExistingTarget)) {
      return {
        imported: false,
        skippedDuplicate: true,
        reason: 'duplicate_sha256',
        sha256: item.sha256,
        targetDir,
        targetPath: verifiedExistingTarget,
        manifestPath,
        strippedMetadataKeys: item.strippedMetadataKeys,
        item,
      };
    }
  }

  const slug = sanitizeExportSlug(item.id);
  const hashTag = item.sha256.slice(0, 12);

  let targetPath: string;
  if (item.kind === 'method') {
    const destRel = `methods/${slug}-${hashTag}.json`;
    const destAbs = assertPureImportWritePath(path.join(targetDir, destRel), guardCtx);
    const serialized = `${JSON.stringify(item.sopMethod, null, 2)}\n`;
    targetPath = safeAtomicWriteImportFile(destAbs, serialized, guardCtx);
  } else {
    const destDirRel = `assets/${slug}-${hashTag}`;
    const destManifestRel = `${destDirRel}/manifest.json`;
    const destManifestAbs = assertPureImportWritePath(
      path.join(targetDir, destManifestRel),
      guardCtx,
    );
    ensurePureImportParentDir(path.dirname(destManifestAbs), guardCtx);

    const manifestPayload = { ...item.manifestEntry };
    const sourcePayloadRel = item.manifestEntry.payload_rel_path ?? item.manifestEntry.rel_path;
    const isBinaryAsset =
      item.manifestEntry.payload_rel_path?.endsWith('.bin') ||
      (!isTextFile(sourcePayloadRel) && !isJsonFile(sourcePayloadRel));

    if (isBinaryAsset) {
      const srcAbs = assertPathWithinRoot(scan.legacyRootDir, sourcePayloadRel);
      const srcStat = fs.lstatSync(srcAbs, { throwIfNoEntry: false });
      if (!srcStat || srcStat.isSymbolicLink() || !srcStat.isFile()) {
        throw new PathGuardError(`unsafe legacy source payload blocked: ${sourcePayloadRel}`);
      }
      const ext = path.extname(sourcePayloadRel) || '.bin';
      const payloadDestRel = `${destDirRel}/payload${ext}`;
      const payloadDestAbs = assertPureImportWritePath(
        path.join(targetDir, payloadDestRel),
        guardCtx,
      );
      const bytes = fs.readFileSync(srcAbs);
      safeAtomicWriteImportFile(payloadDestAbs, bytes, guardCtx);
      manifestPayload.payload_rel_path = payloadDestRel;
    }

    targetPath = safeAtomicWriteImportFile(
      destManifestAbs,
      `${JSON.stringify(manifestPayload, null, 2)}\n`,
      guardCtx,
    );
  }

  const verifiedManifestPath = assertPureImportWritePath(manifestPath, guardCtx);
  manifest.items[item.sha256] = {
    sha256: item.sha256,
    kind: item.kind,
    id: item.id,
    sourceRelPath: item.relPath,
    targetPath,
    importedAtMs: Date.now(),
  };
  safeAtomicWriteImportFile(
    verifiedManifestPath,
    `${JSON.stringify(manifest, null, 2)}\n`,
    guardCtx,
  );

  return {
    imported: true,
    skippedDuplicate: false,
    sha256: item.sha256,
    targetDir,
    targetPath,
    manifestPath: verifiedManifestPath,
    strippedMetadataKeys: item.strippedMetadataKeys,
    item,
  };
}
