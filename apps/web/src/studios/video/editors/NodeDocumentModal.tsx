/**
 * Floating document and media editor:
 * - `MarkdownEditor`: edit/preview with CAS `expected_hash`
 * - `SubtitleCueEditor`: SRT/VTT cue list editor + serialize
 * - `MediaLightbox`: image / video / audio inspection view
 */
import { forwardRef, useEffect, useImperativeHandle, useRef, useState } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type { CanvasNode, VideoStudioPort } from '../../../contracts/video-studio.ts';
import { FloatingEditor } from '../components/FloatingEditor.tsx';

export interface NodeDocumentModalProps {
  open: boolean;
  node: CanvasNode | null;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  onSaved?: (path: string) => void;
  onClose: () => void;
}

interface SubtitleCue {
  kind: 'cue';
  id: string;
  identifier?: string;
  start: string;
  end: string;
  settings?: string;
  text: string;
}

type SubtitleBlock = SubtitleCue | { kind: 'raw'; text: string };

const CUE_TIMING = /^\s*((?:\d+:)?\d{2}:\d{2}[.,]\d{3})\s+-->\s+((?:\d+:)?\d{2}:\d{2}[.,]\d{3})([ \t].*)?$/;
const VTT_HEADER = /^\uFEFF?WEBVTT(?:[ \t]|\n|$)/;
const VTT_NON_CUE = /^(?:NOTE|STYLE|REGION)(?:[ \t]|\n|$)/;

function parseSubtitle(raw: string, isVtt: boolean): SubtitleBlock[] {
  const blocks = raw.replace(/\r\n?/g, '\n').replace(/\n+$/, '').split(/\n(?:[ \t]*\n)+/);
  return blocks.filter(Boolean).map((block, idx) => {
    if (isVtt && (VTT_HEADER.test(block) || VTT_NON_CUE.test(block))) {
      return { kind: 'raw', text: block };
    }
    const lines = block.split('\n');
    const timingIndex = CUE_TIMING.test(lines[0]) ? 0 : 1;
    const timing = lines[timingIndex]?.match(CUE_TIMING);
    if (!timing) return { kind: 'raw', text: block };
    return {
      kind: 'cue',
      id: `cue_${idx + 1}`,
      identifier: timingIndex === 1 ? lines[0] : undefined,
      start: timing[1],
      end: timing[2],
      settings: timing[3],
      text: lines.slice(timingIndex + 1).join('\n'),
    };
  });
}

function serializeSubtitle(blocks: SubtitleBlock[], isVtt: boolean, newline: string): string {
  let cueNumber = 0;
  const rendered = blocks.map((block) => {
    if (block.kind === 'raw') return block.text;
    const identifier = isVtt ? block.identifier : String(++cueNumber);
    const timing = `${block.start} --> ${block.end}${block.settings ?? ''}`;
    return [identifier, timing, block.text].filter((line) => line !== undefined).join('\n');
  });
  if (isVtt && !VTT_HEADER.test(rendered[0] ?? '')) rendered.unshift('WEBVTT');
  return rendered.length > 0 ? `${rendered.join('\n\n')}\n`.replace(/\n/g, newline) : '';
}

export interface NodeDocumentEditorHandle {
  saveChanges: () => Promise<boolean>;
}

export const NodeDocumentModal = forwardRef<NodeDocumentEditorHandle, NodeDocumentModalProps>(function NodeDocumentModal({
  open,
  node,
  port,
  ctx,
  onSaved,
  onClose,
}, ref) {
  const [text, setText] = useState('');
  const [hash, setHash] = useState<string | undefined>(undefined);
  const [editable, setEditable] = useState(false);
  const [tab, setTab] = useState<'edit' | 'preview'>('edit');
  const [subtitleBlocks, setSubtitleBlocks] = useState<SubtitleBlock[]>([]);
  const [mediaUrl, setMediaUrl] = useState<string | null>(null);
  const [mediaHint, setMediaHint] = useState<string>('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [savedMsg, setSavedMsg] = useState('');
  const savedText = useRef('');
  const saving = useRef(false);

  const isMedia = node?.kind === 'image' || node?.kind === 'video' || node?.kind === 'audio';
  const isVtt = /\.vtt$/i.test(node?.asset ?? '');
  const isCueSubtitle = node?.kind === 'subtitle' && /\.(srt|vtt)$/i.test(node.asset);
  const newline = text.includes('\r\n') ? '\r\n' : text.includes('\r') ? '\r' : '\n';
  const cues = subtitleBlocks.filter((block): block is SubtitleCue => block.kind === 'cue');
  const updateCue = (id: string, patch: Partial<Pick<SubtitleCue, 'start' | 'end' | 'text'>>) => {
    setSubtitleBlocks((prev) =>
      prev.map((block) => block.kind === 'cue' && block.id === id ? { ...block, ...patch } : block),
    );
  };

  useEffect(() => {
    if (!open || !node) return;
    let current = true;
    setError('');
    setSavedMsg('');
    setMediaUrl(null);
    setMediaHint('');

    const load = async () => {
      if (isMedia) {
        const res = await port.resolveMediaUrl(ctx, node.asset);
        if (!current) return;
        if (res.ok) setMediaUrl(res.url);
        else setMediaHint(res.message);
        return;
      }
      const res = await port.readFile(ctx, node.asset);
      if (!current) return;
      const parsed = isCueSubtitle ? parseSubtitle(res.text, isVtt) : [];
      const sourceNewline = res.text.includes('\r\n') ? '\r\n' : res.text.includes('\r') ? '\r' : '\n';
      savedText.current = isCueSubtitle ? serializeSubtitle(parsed, isVtt, sourceNewline) : res.text;
      setText(res.text);
      setSubtitleBlocks(parsed);
      setHash(res.hash);
      setEditable(res.editable);
    };
    void load().catch((err) => {
      if (current) setError(err instanceof Error ? err.message : String(err));
    });
    return () => { current = false; };
  }, [open, node, port, ctx, isMedia, isCueSubtitle, isVtt]);

  const handleSave = async () => {
    if (saving.current) return false;
    if (!node || !editable) return true;
    const payload = isCueSubtitle ? serializeSubtitle(subtitleBlocks, isVtt, newline) : text;
    if (payload === savedText.current) return true;
    saving.current = true;
    setBusy(true);
    setError('');
    setSavedMsg('');
    try {
      const res = await port.writeFile(ctx, {
        path: node.asset,
        text: payload,
        expected_hash: hash,
      });
      savedText.current = payload;
      setHash(res.hash);
      setSavedMsg('已保存并更新版本校验');
      onSaved?.(node.asset);
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  useImperativeHandle(ref, () => ({ saveChanges: handleSave }));

  const close = async () => {
    if (await handleSave()) onClose();
  };

  if (!open || !node) return null;

  return (
    <FloatingEditor
      title={node.label}
      subtitle={node.asset}
      busy={busy}
      onClose={() => void close()}
      footer={
        <>
          {savedMsg && (
            <span style={{ marginRight: 'auto', fontSize: 12, color: 'var(--vw-ok-soft)' }}>
              {savedMsg}
            </span>
          )}
          <button type="button" className="vw-btn" disabled={busy} onClick={() => void close()}>
            关闭
          </button>
          {!isMedia && editable && (
            <button
              type="button"
              className="vw-btn vw-btn-primary"
              disabled={busy}
              onClick={() => void handleSave()}
            >
              {busy ? '保存中…' : '保存更改'}
            </button>
          )}
        </>
      }
    >
      {error && (
        <div
          role="alert"
          style={{
            padding: '8px 12px',
            borderRadius: 'var(--vw-r)',
            background: 'var(--vw-err-weak)',
            color: 'var(--vw-err)',
            fontSize: 12,
          }}
        >
          {error}
        </div>
      )}

      {isMedia ? (
        <div
          style={{
            minHeight: 320,
            borderRadius: 'var(--vw-r-lg)',
            background: 'var(--vw-monitor)',
            border: '1px solid var(--vw-line)',
            display: 'flex',
            flexDirection: 'column',
            alignItems: 'center',
            justifyContent: 'center',
            padding: 16,
            gap: 12,
          }}
        >
          {mediaUrl ? (
            node.kind === 'audio' ? (
              <audio controls src={mediaUrl} style={{ width: '80%' }} />
            ) : node.kind === 'video' && !mediaUrl.startsWith('data:image/svg+xml') ? (
              <video controls src={mediaUrl} style={{ maxWidth: '100%', maxHeight: 380 }} />
            ) : (
              <img
                src={mediaUrl}
                alt={node.label}
                style={{ maxWidth: '100%', maxHeight: 380, objectFit: 'contain' }}
              />
            )
          ) : (
            <div style={{ textAlign: 'center', color: 'var(--vw-text-2)', fontSize: 13 }}>
              <p style={{ margin: '0 0 6px' }}>{mediaHint || '暂无法直接预览该二进制媒体'}</p>
              <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                {node.summary || node.asset}
              </span>
            </div>
          )}
        </div>
      ) : isCueSubtitle ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <span style={{ fontSize: 12, color: 'var(--vw-text-2)' }}>
              共 {cues.length} 条时间轴字幕
            </span>
            <button
              type="button"
              className="vw-btn vw-btn-primary"
              style={{ height: 24, fontSize: 11 }}
              disabled={!editable || busy}
              onClick={() =>
                setSubtitleBlocks((prev) => [
                  ...prev,
                  {
                    kind: 'cue',
                    id: `cue_${Date.now().toString(36)}`,
                    start: isVtt ? '00:00:20.000' : '00:00:20,000',
                    end: isVtt ? '00:00:24.000' : '00:00:24,000',
                    text: '新增字幕内容',
                  },
                ])
              }
            >
              + 新增字幕条
            </button>
          </div>
          {cues.map((cue, idx) => (
            <div
              key={cue.id}
              style={{
                padding: 10,
                borderRadius: 'var(--vw-r)',
                border: '1px solid var(--vw-line)',
                background: 'var(--vw-card)',
                display: 'grid',
                gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 104px), 1fr))',
                gap: 8,
                alignItems: 'center',
              }}
            >
              <input
                type="text"
                className="vw-input vw-mono"
                aria-label={`第 ${idx + 1} 条字幕开始时间`}
                readOnly={!editable || busy}
                style={{ fontSize: 11 }}
                value={cue.start}
                onChange={(e) => updateCue(cue.id, { start: e.target.value })}
              />
              <input
                type="text"
                className="vw-input vw-mono"
                aria-label={`第 ${idx + 1} 条字幕结束时间`}
                readOnly={!editable || busy}
                style={{ fontSize: 11 }}
                value={cue.end}
                onChange={(e) => updateCue(cue.id, { end: e.target.value })}
              />
              <textarea
                className="vw-textarea"
                aria-label={`第 ${idx + 1} 条字幕正文`}
                rows={cue.text.includes('\n') ? 2 : 1}
                readOnly={!editable || busy}
                style={{ fontSize: 12 }}
                value={cue.text}
                onChange={(e) => updateCue(cue.id, { text: e.target.value })}
              />
              <button
                type="button"
                className="vw-btn vw-btn-ghost"
                aria-label={`删除第 ${idx + 1} 条字幕`}
                disabled={!editable || busy}
                style={{ color: 'var(--vw-err)' }}
                onClick={() => setSubtitleBlocks((prev) => prev.filter((block) => block.kind !== 'cue' || block.id !== cue.id))}
              >
                删
              </button>
            </div>
          ))}
        </div>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <div className="seg is-2col" role="tablist" aria-label="文档视图">
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'edit'}
                className="seg-btn"
                onClick={() => setTab('edit')}
              >
                编辑原文
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'preview'}
                className="seg-btn"
                onClick={() => setTab('preview')}
              >
                阅读预览
              </button>
            </div>
            {hash && (
              <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                版本校验 {hash.slice(0, 8)}
              </span>
            )}
          </div>

          {tab === 'edit' ? (
            <textarea
              className="vw-textarea vw-mono"
              aria-label={`${node.label} 文档正文`}
              rows={15}
              readOnly={!editable || busy}
              value={text}
              onChange={(e) => setText(e.target.value)}
            />
          ) : (
            <div
              style={{
                padding: '12px 16px',
                minHeight: 300,
                borderRadius: 'var(--vw-r)',
                background: 'var(--surface-panel)',
                whiteSpace: 'pre-wrap',
                lineHeight: '22px',
              }}
            >
              {text}
            </div>
          )}
        </div>
      )}
    </FloatingEditor>
  );
});
