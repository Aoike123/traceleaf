/**
 * Floating document and media editor:
 * - `MarkdownEditor`: edit/preview with CAS `expected_hash`
 * - `SubtitleCueEditor`: SRT/VTT cue list editor + serialize
 * - `MediaLightbox`: image / video / audio inspection view
 */
import { forwardRef, useEffect, useImperativeHandle, useRef, useState } from 'react';
import { useOptionalShellNavigation } from '../../../app/contexts/ShellNavigationContext.tsx';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type { CanvasNode, VideoStudioPort } from '../../../contracts/video-studio.ts';
import { CloseIcon } from '../../../shell/Icons.tsx';
import { FloatingEditor } from '../components/FloatingEditor.tsx';
import { isCasConflictError } from '../state/workspaceSaveQueue.ts';

interface DocConflictState {
  message: string;
  failedHash?: string;
  failedPayload: string;
  diskText?: string;
  diskHash?: string;
  comparing?: boolean;
}

export function buildDocConflictCopyPath(assetPath: string, stamp = Date.now().toString(36)): string {
  const dot = assetPath.lastIndexOf('.');
  if (dot > 0) {
    return `${assetPath.slice(0, dot)}.conflict-${stamp}${assetPath.slice(dot)}`;
  }
  return `${assetPath}.conflict-${stamp}`;
}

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
  const isEn = useOptionalShellNavigation()?.lang === 'en';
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
  const [conflict, setConflict] = useState<DocConflictState | null>(null);
  const [discardIntent, setDiscardIntent] = useState<'close' | 'discard' | 'reload' | null>(null);
  const savedText = useRef('');
  const saving = useRef(false);
  const draftVersionRef = useRef(0);

  const isMedia = node?.kind === 'image' || node?.kind === 'video' || node?.kind === 'audio';
  const isVtt = /\.vtt$/i.test(node?.asset ?? '');
  const isCueSubtitle = node?.kind === 'subtitle' && /\.(srt|vtt)$/i.test(node.asset);
  const newline = text.includes('\r\n') ? '\r\n' : text.includes('\r') ? '\r' : '\n';
  const cues = subtitleBlocks.filter((block): block is SubtitleCue => block.kind === 'cue');
  const updateCue = (id: string, patch: Partial<Pick<SubtitleCue, 'start' | 'end' | 'text'>>) => {
    draftVersionRef.current += 1;
    setSubtitleBlocks((prev) =>
      prev.map((block) => block.kind === 'cue' && block.id === id ? { ...block, ...patch } : block),
    );
  };

  useEffect(() => {
    if (!open || !node) return;
    let current = true;
    setError('');
    setSavedMsg('');
    setDiscardIntent(null);
    setConflict(null);
    setMediaUrl(null);
    setMediaHint('');
    draftVersionRef.current = 0;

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
      setConflict(null);
      setSavedMsg('已保存并更新版本校验');
      onSaved?.(node.asset);
      return true;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setError(msg);
      if (isCasConflictError(err)) {
        setConflict((prev) => ({
          ...(prev ?? {}),
          message: msg,
          failedHash: hash,
          failedPayload: payload,
        }));
      }
      return false;
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };

  const handleCompareDisk = async () => {
    if (!node || busy) return;
    setConflict((prev) => (prev ? { ...prev, comparing: true } : prev));
    try {
      const diskRes = await port.readFile(ctx, node.asset);
      setConflict((prev) =>
        prev
          ? {
              ...prev,
              comparing: false,
              diskText: diskRes.text,
              diskHash: diskRes.hash,
            }
          : prev,
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setConflict((prev) => (prev ? { ...prev, comparing: false } : prev));
    }
  };

  const handleReloadDisk = async () => {
    if (!node || busy) return;
    const versionBeforeRead = draftVersionRef.current;
    setBusy(true);
    setError('');
    try {
      const diskRes = await port.readFile(ctx, node.asset);
      const parsed = isCueSubtitle ? parseSubtitle(diskRes.text, isVtt) : [];
      const sourceNewline = diskRes.text.includes('\r\n') ? '\r\n' : diskRes.text.includes('\r') ? '\r' : '\n';
      const normalizedDisk = isCueSubtitle ? serializeSubtitle(parsed, isVtt, sourceNewline) : diskRes.text;
      savedText.current = normalizedDisk;
      setHash(diskRes.hash);
      setConflict(null);
      if (draftVersionRef.current !== versionBeforeRead) {
        setSavedMsg(
          isEn
            ? 'Synced disk hash while keeping your newer edits'
            : '已同步磁盘版本校验并保留加载期间的本地新增修改',
        );
      } else {
        setText(diskRes.text);
        setSubtitleBlocks(parsed);
        setSavedMsg(isEn ? 'Reloaded latest version from disk' : '已重新加载磁盘最新版本');
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleSaveCopy = async () => {
    if (!node || busy) return;
    const payload = isCueSubtitle ? serializeSubtitle(subtitleBlocks, isVtt, newline) : text;
    const copyPath = buildDocConflictCopyPath(node.asset);
    setBusy(true);
    setError('');
    try {
      const res = await port.writeFile(ctx, {
        path: copyPath,
        text: payload,
        create_if_missing: true,
      });
      if (!res?.hash) {
        throw new Error(isEn ? 'Copy write succeeded without verification hash' : '冲突副本未能获得持久化校验摘要');
      }
      setSavedMsg(isEn ? `Saved conflict copy: ${copyPath}` : `已另存副本：${copyPath}`);
      onSaved?.(copyPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDiscardChanges = (closeAfter: boolean) => {
    draftVersionRef.current += 1;
    const restored = savedText.current;
    setText(restored);
    if (isCueSubtitle) {
      setSubtitleBlocks(parseSubtitle(restored, isVtt));
    }
    setConflict(null);
    setError('');
    setSavedMsg(isEn ? 'Discarded unsaved local edits' : '已放弃未保存的本地修改');
    if (closeAfter) {
      onClose();
    }
  };

  useImperativeHandle(ref, () => ({ saveChanges: handleSave }));

  const hasUnsavedChanges =
    !isMedia &&
    editable &&
    (isCueSubtitle ? serializeSubtitle(subtitleBlocks, isVtt, newline) : text) !== savedText.current;

  const close = async () => {
    if (conflict) {
      setDiscardIntent('close');
      return;
    }
    if (!hasUnsavedChanges) {
      onClose();
      return;
    }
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
          {conflict ? (
            <button
              type="button"
              className="vw-btn"
              disabled={busy}
              onClick={() => setDiscardIntent('close')}
            >
              {isEn ? 'Discard & Close' : '放弃修改并关闭'}
            </button>
          ) : (
            <button type="button" className="vw-btn" disabled={busy} onClick={() => void close()}>
              {isEn ? 'Close' : '关闭'}
            </button>
          )}
          {!isMedia && editable && (
            <button
              type="button"
              className="vw-btn vw-btn-primary"
              disabled={busy}
              onClick={() => void handleSave()}
            >
              {busy ? (isEn ? 'Saving…' : '保存中…') : isEn ? 'Save Changes' : '保存更改'}
            </button>
          )}
        </>
      }
    >
      {conflict && (
        <div
          role="alert"
          data-testid="doc-conflict-banner"
          style={{
            padding: '10px 12px',
            borderRadius: 'var(--vw-r)',
            background: 'var(--vw-err-weak)',
            color: 'var(--vw-err)',
            fontSize: 12,
            display: 'flex',
            flexDirection: 'column',
            gap: 8,
            marginBottom: 8,
          }}
        >
          <strong>
            {isEn ? `Document version conflict: ${conflict.message}` : `文档版本冲突：${conflict.message}`}
          </strong>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
            <button
              type="button"
              className="vw-btn"
              disabled={busy || conflict.comparing}
              onClick={() => void handleCompareDisk()}
            >
              {conflict.comparing
                ? isEn
                  ? 'Reading disk…'
                  : '读取磁盘中…'
                : isEn
                  ? 'Compare with Disk'
                  : '对比磁盘版本'}
            </button>
            <button
              type="button"
              className="vw-btn"
              disabled={busy}
              onClick={() => setDiscardIntent('reload')}
            >
              {isEn ? 'Reload Disk' : '重新加载磁盘'}
            </button>
            <button
              type="button"
              className="vw-btn"
              disabled={busy}
              onClick={() => void handleSaveCopy()}
            >
              {isEn ? 'Save Copy' : '另存副本'}
            </button>
            <button
              type="button"
              className="vw-btn"
              disabled={busy}
              onClick={() => setDiscardIntent('discard')}
            >
              {isEn ? 'Discard Local Edits' : '放弃本地修改'}
            </button>
          </div>
          {discardIntent && (
            <div role="group" aria-label={isEn ? 'Discard unsaved draft?' : '放弃未保存的草稿？'}>
              <button type="button" className="vw-btn" onClick={() => setDiscardIntent(null)}>
                {isEn ? 'Keep editing' : '继续编辑'}
              </button>
              <button type="button" className="vw-btn vw-btn-danger" disabled={busy} onClick={() => {
                setDiscardIntent(null);
                if (discardIntent === 'reload') void handleReloadDisk();
                else handleDiscardChanges(discardIntent === 'close');
              }}>
                {isEn ? 'Confirm discard' : '确认放弃草稿'}
              </button>
            </div>
          )}
          {conflict.diskText !== undefined && (
            <div
              data-testid="doc-conflict-diff"
              style={{
                display: 'grid',
                gridTemplateColumns: '1fr 1fr',
                gap: 8,
                color: 'var(--vw-text-1)',
              }}
            >
              <div>
                <div style={{ fontSize: 11, color: 'var(--vw-text-3)', marginBottom: 4 }}>
                  {isEn ? 'Local Unsaved Draft' : '本地未保存版本'}
                </div>
                <pre style={{ margin: 0, maxHeight: 120, overflow: 'auto', fontSize: 11, whiteSpace: 'pre-wrap' }}>
                  {conflict.failedPayload}
                </pre>
              </div>
              <div>
                <div style={{ fontSize: 11, color: 'var(--vw-text-3)', marginBottom: 4 }}>
                  {isEn ? 'Latest Disk Version' : '磁盘最新版本'} ({conflict.diskHash?.slice(0, 8) || 'latest'})
                </div>
                <pre style={{ margin: 0, maxHeight: 120, overflow: 'auto', fontSize: 11, whiteSpace: 'pre-wrap' }}>
                  {conflict.diskText}
                </pre>
              </div>
            </div>
          )}
        </div>
      )}

      {error && !conflict && (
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
              <p style={{ margin: '0 0 6px' }}>
                {mediaHint || (isEn ? 'Unable to preview this binary media directly' : '暂无法直接预览该二进制媒体')}
              </p>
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
              {isEn ? `${cues.length} timeline subtitle cues` : `共 ${cues.length} 条时间轴字幕`}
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
                    text: isEn ? 'New subtitle cue' : '新增字幕内容',
                  },
                ])
              }
            >
              {isEn ? '+ Add Cue' : '+ 新增字幕条'}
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
                aria-label={isEn ? `Cue ${idx + 1} start time` : `第 ${idx + 1} 条字幕开始时间`}
                readOnly={!editable || busy}
                style={{ fontSize: 11 }}
                value={cue.start}
                onChange={(e) => updateCue(cue.id, { start: e.target.value })}
              />
              <input
                type="text"
                className="vw-input vw-mono"
                aria-label={isEn ? `Cue ${idx + 1} end time` : `第 ${idx + 1} 条字幕结束时间`}
                readOnly={!editable || busy}
                style={{ fontSize: 11 }}
                value={cue.end}
                onChange={(e) => updateCue(cue.id, { end: e.target.value })}
              />
              <textarea
                className="vw-textarea"
                aria-label={isEn ? `Cue ${idx + 1} text` : `第 ${idx + 1} 条字幕正文`}
                rows={cue.text.includes('\n') ? 2 : 1}
                readOnly={!editable || busy}
                style={{ fontSize: 12 }}
                value={cue.text}
                onChange={(e) => updateCue(cue.id, { text: e.target.value })}
              />
              <button
                type="button"
                className="vw-btn vw-btn-ghost"
                aria-label={isEn ? `Delete cue ${idx + 1}` : `删除第 ${idx + 1} 条字幕`}
                title={isEn ? `Delete cue ${idx + 1}` : `删除第 ${idx + 1} 条字幕`}
                disabled={!editable || busy}
                style={{ minWidth: 24, minHeight: 24, color: 'var(--vw-err)' }}
                onClick={() => {
                  draftVersionRef.current += 1;
                  setSubtitleBlocks((prev) => prev.filter((block) => block.kind !== 'cue' || block.id !== cue.id));
                }}
              >
                <CloseIcon />
              </button>
            </div>
          ))}
        </div>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <div className="seg is-2col" role="tablist" aria-label={isEn ? 'Document view' : '文档视图'}>
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'edit'}
                className="seg-btn"
                onClick={() => setTab('edit')}
              >
                {isEn ? 'Edit Source' : '编辑原文'}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={tab === 'preview'}
                className="seg-btn"
                onClick={() => setTab('preview')}
              >
                {isEn ? 'Preview' : '阅读预览'}
              </button>
            </div>
            {hash && (
              <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                {isEn ? `Version hash ${hash.slice(0, 8)}` : `版本校验 ${hash.slice(0, 8)}`}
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
              onChange={(e) => {
                draftVersionRef.current += 1;
                setText(e.target.value);
              }}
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
