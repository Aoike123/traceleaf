export interface VoiceAudio {
  file: string;
  duration: number;
  sha256: string;
  sampleRate?: number;
}
export interface VoiceWord {
  text: string;
  start: number;
  end: number;
}
export interface VoiceDiff {
  op: 'equal' | 'insert' | 'delete' | 'replace';
  text: string;
  spoken?: string;
}
export interface VoiceSentence {
  id: string;
  text: string;
  voice?: string;
  gapAfter?: number;
  state: 'empty' | 'ready' | 'stale' | 'failed';
  error?: string;
  audio?: VoiceAudio;
  recognized?: string;
  diff?: VoiceDiff[];
  words?: VoiceWord[];
}
export interface VoiceDocument {
  version: 1;
  title: string;
  voice: string | null;
  sentences: VoiceSentence[];
  audio?: VoiceAudio;
  updatedAt: string;
}
function fail(message: string): never {
  throw Object.assign(new Error(message), { status: 400 });
}
function assertObject(v: unknown, keys: string[]): asserts v is Record<string, unknown> {
  if (
    !v ||
    typeof v !== 'object' ||
    Array.isArray(v) ||
    Object.keys(v).some((k) => !keys.includes(k))
  )
    fail('声音文件含不支持的字段');
}
const text = (v: unknown, max: number): v is string =>
  typeof v === 'string' && v.length <= max && !v.includes('\0');
const number = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0;
const voiceId = (v: unknown): v is string => typeof v === 'string' && /^m_[a-f0-9]{32}$/.test(v);
export function validateVoice(value: unknown): VoiceDocument {
  assertObject(value, ['version', 'title', 'voice', 'sentences', 'audio', 'updatedAt']);
  if (
    value.version !== 1 ||
    !text(value.title, 200) ||
    (value.voice !== null && !voiceId(value.voice)) ||
    !text(value.updatedAt, 40) ||
    !Number.isFinite(Date.parse(value.updatedAt))
  )
    fail('声音文件版本、标题、音色或时间无效');
  if (
    !Array.isArray(value.sentences) ||
    value.sentences.length > 500 ||
    JSON.stringify(value).length > 1024 * 1024
  )
    fail('声音文件最多 500 句、1 MiB');
  const audioFiles = new Set<string>();
  const audio = (a: unknown) => {
    assertObject(a, ['file', 'duration', 'sha256', 'sampleRate']);
    if (
      !text(a.file, 500) ||
      !a.file ||
      /[\\:\x00]/.test(a.file) ||
      a.file.startsWith('/') ||
      a.file.split('/').some((p) => !p || p === '.' || p === '..') ||
      !number(a.duration) ||
      !a.duration ||
      a.duration > 36000 ||
      typeof a.sha256 !== 'string' ||
      !/^[a-f0-9]{64}$/.test(a.sha256) ||
      (a.sampleRate !== undefined &&
        (typeof a.sampleRate !== 'number' || !Number.isInteger(a.sampleRate) || a.sampleRate <= 0))
    )
      fail('音频元数据或相对路径无效');
    if (audioFiles.has(a.file)) fail('音频文件不能由多句或整段重复占用');
    audioFiles.add(a.file);
  };
  const ids = new Set<string>();
  for (const sentence of value.sentences) {
    assertObject(sentence, [
      'id',
      'text',
      'voice',
      'gapAfter',
      'state',
      'error',
      'audio',
      'recognized',
      'diff',
      'words',
    ]);
    if (
      typeof sentence.id !== 'string' ||
      !/^[a-zA-Z0-9_-]{1,80}$/.test(sentence.id) ||
      ids.has(sentence.id) ||
      !text(sentence.text, 20000) ||
      typeof sentence.state !== 'string' ||
      !['empty', 'ready', 'stale', 'failed'].includes(sentence.state)
    )
      fail('句子 ID、文稿或状态无效');
    ids.add(sentence.id);
    if (sentence.voice !== undefined && !voiceId(sentence.voice)) fail('单句音色必须是音色库 ID');
    if (sentence.gapAfter !== undefined && (!number(sentence.gapAfter) || sentence.gapAfter > 60))
      fail('句间停顿应为 0–60 秒');
    if (sentence.error !== undefined && !text(sentence.error, 2000)) fail('句子错误信息无效');
    if (sentence.audio) audio(sentence.audio);
    if (sentence.state === 'ready' && !sentence.audio) fail('ready 句子缺少音频');
    if (sentence.recognized !== undefined && !text(sentence.recognized, 40000))
      fail('识别文字无效');
    if (
      sentence.diff !== undefined &&
      (!Array.isArray(sentence.diff) ||
        sentence.diff.length > 40000 ||
        sentence.diff.some((d: unknown) => {
          if (!d || typeof d !== 'object') return true;
          const diffPart = d as Record<string, unknown>;
          return (
            typeof diffPart.op !== 'string' ||
            !['equal', 'insert', 'delete', 'replace'].includes(diffPart.op) ||
            !text(diffPart.text, 40000) ||
            (diffPart.spoken !== undefined && !text(diffPart.spoken, 40000))
          );
        }))
    )
      fail('差异无效');
    if (sentence.words !== undefined) {
      if (!Array.isArray(sentence.words) || sentence.words.length > 20000 || !sentence.audio)
        fail('词时间无效');
      const sentenceAudio = sentence.audio as { duration: number };
      let at = 0;
      for (const word of sentence.words) {
        assertObject(word, ['text', 'start', 'end']);
        if (
          !text(word.text, 2000) ||
          !number(word.start) ||
          !number(word.end) ||
          word.start < at ||
          word.end < word.start ||
          word.end > sentenceAudio.duration + 0.05
        )
          fail('词时间越界或倒序');
        at = word.start;
      }
    }
  }
  if (value.audio) audio(value.audio);
  return structuredClone(value) as unknown as VoiceDocument;
}
export function timing(doc: VoiceDocument) {
  let time = 0;
  let lastReadyIdx = -1;
  for (let i = 0; i < doc.sentences.length; i++) {
    if ((doc.sentences[i]?.audio?.duration || 0) > 0) lastReadyIdx = i;
  }
  const sentences = doc.sentences.map((sentence, idx) => {
    const start = time;
    const dur = sentence.audio?.duration || 0;
    const end = start + dur;
    time = end + (dur > 0 && idx < lastReadyIdx ? sentence.gapAfter || 0 : 0);
    return { ...sentence, start, end };
  });
  return { sentences, duration: time };
}
/** Locate a point on the partial preview timeline, including silence between ready clips. */
export function partialVoicePosition(
  ready: ReadonlyArray<{ start: number; end: number }>,
  at: number,
  duration: number,
):
  | { kind: 'sentence'; index: number; offset: number }
  | { kind: 'gap'; until: number }
  | { kind: 'end' } {
  const index = ready.findIndex((row) => row.end > at);
  const next = ready[index];
  if (next && at >= next.start) return { kind: 'sentence', index, offset: at - next.start };
  const until = next?.start ?? duration;
  return at < until ? { kind: 'gap', until } : { kind: 'end' };
}

export function editVoice(old: VoiceDocument, patch: unknown): VoiceDocument {
  assertObject(patch, ['title', 'voice', 'sentences']);
  const voice = patch.voice === undefined ? old.voice : patch.voice;
  const rows =
    patch.sentences === undefined
      ? old.sentences.map(({ id, text: sText, voice: sVoice, gapAfter }) => ({
          id,
          text: sText,
          voice: sVoice,
          gapAfter,
        }))
      : patch.sentences;
  if (!Array.isArray(rows)) fail('sentences 必须是数组');
  const sentences = rows.map((row: unknown) => {
    assertObject(row, ['id', 'text', 'voice', 'gapAfter']);
    const previous = old.sentences.find((s) => s.id === row.id);
    const next = { ...(previous || { state: 'empty' as const }), ...row } as VoiceSentence;
    if (row.voice === undefined) delete next.voice;
    if (row.gapAfter === undefined) delete next.gapAfter;
    if (
      previous &&
      (previous.text !== row.text || (previous.voice || old.voice) !== (row.voice || voice))
    ) {
      next.state = 'stale';
      delete next.error;
      delete next.recognized;
      delete next.diff;
    }
    return next;
  });
  const result = validateVoice({
    version: 1,
    title: patch.title ?? old.title,
    voice,
    sentences,
    updatedAt: new Date().toISOString(),
  });
  if (JSON.stringify(sentences) === JSON.stringify(old.sentences) && old.audio)
    result.audio = old.audio;
  return result;
}
export function compareSpeech(script: string, spoken: string): VoiceDiff[] | undefined {
  // NFKC 统一全半角，去标点与空白、折叠大小写；只忽略书写差异，不改写读出的字词。
  const normalize = (s: string) => [
    ...s
      .normalize('NFKC')
      .toLowerCase()
      .replace(/[\p{P}\p{Z}\s]/gu, ''),
  ];
  const a = normalize(script),
    b = normalize(spoken);
  if (a.join('') === b.join('')) return undefined;
  if (a.length * b.length > 1000000)
    return [{ op: 'replace', text: a.join(''), spoken: b.join('') }];
  const matrix = Array.from({ length: a.length + 1 }, () => new Uint16Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      matrix[i][j] =
        a[i] === b[j] ? matrix[i + 1][j + 1] + 1 : Math.max(matrix[i + 1][j], matrix[i][j + 1]);
  const rows: VoiceDiff[] = [];
  const add = (op: VoiceDiff['op'], text: string) => {
    const last = rows.at(-1);
    if (last?.op === op) last.text += text;
    else rows.push({ op, text });
  };
  let i = 0,
    j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      add('equal', a[i++]);
      j++;
    } else if (j < b.length && (i === a.length || matrix[i][j + 1] > matrix[i + 1][j]))
      add('insert', b[j++]);
    else add('delete', a[i++]);
  }
  return rows.flatMap((r, n) => {
    if (r.op === 'insert' && rows[n - 1]?.op === 'delete') return [];
    if (r.op === 'delete' && rows[n + 1]?.op === 'insert')
      return [{ op: 'replace' as const, text: r.text, spoken: rows[n + 1].text }];
    return [r];
  });
}
