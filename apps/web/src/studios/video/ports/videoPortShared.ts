/**
 * Shared pure helpers for Video Studio port adapters.
 */
import type {
  CompositionDocument,
  VideoCanvasDocument,
  VideoNodeKind,
  VoiceDocument,
  VoiceSentence,
  VoiceTimbreId,
  WorkspaceFileEntry,
} from '../../../contracts/video-studio.ts';

export function inferVideoNodeKind(relPath: string): VideoNodeKind {
  const lower = relPath.toLowerCase();
  if (lower.endsWith('.composition.json')) return 'composition';
  if (lower.endsWith('.voice.json')) return 'voice';
  const ext = lower.split('.').pop() ?? '';
  if (['png', 'jpg', 'jpeg', 'webp', 'gif', 'svg', 'avif'].includes(ext)) return 'image';
  if (['mp4', 'webm', 'mov', 'mkv'].includes(ext)) return 'video';
  if (['wav', 'mp3', 'flac', 'm4a', 'ogg', 'aac'].includes(ext)) return 'audio';
  if (['md', 'markdown'].includes(ext)) return 'md';
  if (['srt', 'vtt', 'ass', 'ssa'].includes(ext)) return 'subtitle';
  if (['txt', 'json', 'yaml', 'yml', 'toml', 'ini', 'log'].includes(ext)) return 'text';
  return 'file';
}

export function normalizeRelPath(p: string): string {
  return p.replace(/\\/g, '/').replace(/^\/+/, '').replace(/\/+/g, '/');
}

export function joinFsPath(root: string, rel: string): string {
  const cleanRel = normalizeRelPath(rel);
  if (root.includes('\\')) {
    return `${root.replace(/[\\\/]+$/, '')}\\${cleanRel.replace(/\//g, '\\')}`;
  }
  return `${root.replace(/\/+$/, '')}/${cleanRel}`;
}

export async function computeHashHex(text: string): Promise<string> {
  if (typeof crypto !== 'undefined' && crypto.subtle && typeof TextEncoder !== 'undefined') {
    const buf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
    return Array.from(new Uint8Array(buf))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }
  let h = 2166136261;
  for (let i = 0; i < text.length; i += 1) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(64, '0');
}

export const DEFAULT_ASPECT_STORAGE_KEY = 'meridian:default-aspect';
export const DEFAULT_FPS_STORAGE_KEY = 'meridian:default-fps';

export interface VideoCreationDefaults {
  aspect: string;
  width: number;
  height: number;
  fps: number;
  resolutionLabel: string;
  fpsLabel: string;
}

export function resolveVideoAspectDimensions(aspect: string): { width: number; height: number } {
  switch (aspect) {
    case '9:16':
      return { width: 1080, height: 1920 };
    case '2.39:1':
      return { width: 2560, height: 1072 };
    case '16:9':
    default:
      return { width: 1920, height: 1080 };
  }
}

export function readVideoCreationDefaults(
  storage?: Pick<Storage, 'getItem'> | null,
): VideoCreationDefaults {
  const store =
    storage !== undefined
      ? storage
      : typeof window !== 'undefined'
        ? window.localStorage
        : null;
  let aspect = '16:9';
  let rawFps = '24';
  try {
    aspect = store?.getItem(DEFAULT_ASPECT_STORAGE_KEY) || '16:9';
    rawFps = store?.getItem(DEFAULT_FPS_STORAGE_KEY) || '24';
  } catch {
    // ignore storage access errors
  }
  const parsedFps = Number(rawFps);
  const fps = Number.isFinite(parsedFps) && parsedFps > 0 ? Math.round(parsedFps) : 24;
  const { width, height } = resolveVideoAspectDimensions(aspect);
  return {
    aspect,
    width,
    height,
    fps,
    resolutionLabel: `${width} × ${height}`,
    fpsLabel: `${fps} fps`,
  };
}

export function createEmptyCanvas(projectId: string, title: string): VideoCanvasDocument {
  return {
    version: 1,
    projectId,
    title,
    rootComposition: 'main.composition.json',
    viewport: { x: 40, y: 40, k: 1 },
    nodes: [],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: new Date().toISOString(),
  };
}

export function createEmptyComposition(
  name = '主成片',
  overrides?: Partial<Pick<CompositionDocument, 'width' | 'height' | 'fps' | 'duration'>>,
): CompositionDocument {
  const defaults = readVideoCreationDefaults();
  return {
    version: 1,
    id: `comp_${Date.now()}`,
    name,
    width: overrides?.width ?? defaults.width,
    height: overrides?.height ?? defaults.height,
    fps: overrides?.fps ?? defaults.fps,
    duration: overrides?.duration ?? 30,
    sources: {},
    tracks: [
      { id: 'trk_v1', label: '主画面 V1', kind: 'video', color: 'var(--muted)', order: 1 },
      { id: 'trk_voice', label: '旁白配音 A1', kind: 'voice', color: 'var(--ok)', order: 2 },
    ],
    layers: [],
  };
}

export function normalizeVoiceDoc(raw: unknown, fallbackTitle: string): VoiceDocument {
  const obj = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const rawSentences = Array.isArray(obj.sentences) ? obj.sentences : [];
  const sentences: VoiceSentence[] = rawSentences.map((s, idx) => {
    const r = s && typeof s === 'object' ? (s as Record<string, unknown>) : {};
    const state =
      r.state === 'ready' || r.state === 'stale' || r.state === 'failed' ? r.state : 'empty';
    return {
      id: typeof r.id === 'string' && r.id ? r.id : `s_${idx + 1}`,
      text: typeof r.text === 'string' ? r.text : '',
      ...(typeof r.voice === 'string' && /^m_[0-9a-f]{32}$/.test(r.voice)
        ? { voice: r.voice as VoiceTimbreId }
        : {}),
      ...(typeof r.gapAfter === 'number' && Number.isFinite(r.gapAfter)
        ? { gapAfter: Math.max(0, Math.min(60, r.gapAfter)) }
        : {}),
      state,
      ...(typeof r.error === 'string' ? { error: r.error } : {}),
      audio: (r.audio as VoiceSentence['audio']) ?? null,
      ...(typeof r.recognized === 'string' ? { recognized: r.recognized } : {}),
      ...(Array.isArray(r.diff) ? { diff: r.diff as VoiceSentence['diff'] } : {}),
      ...(Array.isArray(r.words) ? { words: r.words as VoiceSentence['words'] } : {}),
    };
  });
  return {
    version: 1,
    title: typeof obj.title === 'string' && obj.title.trim() ? obj.title : fallbackTitle,
    voice:
      typeof obj.voice === 'string' && /^m_[0-9a-f]{32}$/.test(obj.voice)
        ? (obj.voice as VoiceTimbreId)
        : null,
    sentences,
    audio: (obj.audio as VoiceDocument['audio']) ?? null,
    updatedAt:
      typeof obj.updatedAt === 'string' && obj.updatedAt ? obj.updatedAt : new Date().toISOString(),
  };
}

export function buildTreeEntriesFromPaths(paths: string[]): WorkspaceFileEntry[] {
  const dirs = new Set<string>();
  const entries: WorkspaceFileEntry[] = [];
  const seenFiles = new Set<string>();
  for (const raw of paths) {
    const rel = normalizeRelPath(raw);
    if (!rel || seenFiles.has(rel)) continue;
    seenFiles.add(rel);
    const parts = rel.split('/');
    for (let i = 1; i < parts.length; i += 1) {
      const dirPath = parts.slice(0, i).join('/');
      if (!dirs.has(dirPath)) {
        dirs.add(dirPath);
        entries.push({
          path: dirPath,
          name: parts[i - 1],
          dir: true,
        });
      }
    }
    entries.push({
      path: rel,
      name: parts[parts.length - 1],
      dir: false,
      kind: inferVideoNodeKind(rel),
    });
  }
  return entries.sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    return a.path.localeCompare(b.path, 'zh-Hans-CN');
  });
}
