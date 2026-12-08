/**
 * D65 64/36 floating voice and narration editor.
 * Aligned strictly with `voice.rs` (`version`, `title`, `voice`, `sentences`, `audio`, `updatedAt`).
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { useOptionalWorkbench } from '../../../app/WorkbenchContext.tsx';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CompositionDocument,
  VoiceDocument,
  VoiceSentence,
  VoiceTimbreId,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { VOICE_TIMBRES } from '../../../lib/studio-options.ts';
import { DarkroomSelect } from '../../../shell/DarkroomSelect.tsx';
import {
  AmbiguousMediaAlertCards,
  collectAmbiguousMediaAlerts,
} from '../components/AmbiguousMediaAlerts.tsx';
import { FloatingEditor } from '../components/FloatingEditor.tsx';
import { formatTimecode } from '../components/OpticalCueStrip.tsx';

export interface VoiceStudioEditorProps {
  open: boolean;
  voicePath: string;
  defaultTimbreId?: VoiceTimbreId | null;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  rootCompositionPath: string;
  rootComposition: CompositionDocument | null;
  onSaveComposition: (path: string, doc: CompositionDocument) => Promise<unknown>;
  onClose: () => void;
}

interface VoiceEditSession {
  doc: VoiceDocument;
  revision: string;
  editSequence: number;
  savedSequence: number;
  pending: { doc: VoiceDocument; sequence: number } | null;
  saving: Promise<boolean> | null;
  synthesizing: boolean;
}

export function VoiceStudioEditor({
  open,
  voicePath,
  defaultTimbreId,
  port,
  ctx,
  rootCompositionPath,
  rootComposition,
  onSaveComposition,
  onClose,
}: VoiceStudioEditorProps) {
  const wb = useOptionalWorkbench();
  const [doc, setDoc] = useState<VoiceDocument | null>(null);
  const [activeSentenceId, setActiveSentenceId] = useState<string | null>(null);
  const [deletedUndo, setDeletedUndo] = useState<{ index: number; sentence: VoiceSentence } | null>(null);
  const [busy, setBusy] = useState(false);
  const [synthesizing, setSynthesizing] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  const [playingId, setPlayingId] = useState<string | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const waveCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const cancelSynthRef = useRef(false);
  const editSessionRef = useRef<VoiceEditSession | null>(null);

  useEffect(() => {
    if (!open || !voicePath) return;
    let current = true;
    setDeletedUndo(null);
    setMessage('');
    setError('');
    setDoc(null);
    setBusy(false);
    setSynthesizing(false);
    void port.readVoice(ctx, voicePath).then(({ doc, revision }) => {
      if (!current) return;
      editSessionRef.current = {
        doc,
        revision,
        editSequence: 0,
        savedSequence: 0,
        pending: null,
        saving: null,
        synthesizing: false,
      };
      setDoc(doc);
      setActiveSentenceId(doc.sentences[0]?.id ?? null);
    }).catch((err) => {
      if (current) setError(err instanceof Error ? err.message : String(err));
    });
    return () => {
      current = false;
      editSessionRef.current = null;
      audioRef.current?.pause();
    };
  }, [open, port, ctx.workspace_id, ctx.root_path, voicePath]);

  const timedSentences = useMemo(() => {
    if (!doc) return [];
    let cursor = 0;
    return doc.sentences.map((s, idx) => {
      const dur = s.audio?.duration ?? Math.max(1.2, s.text.length * 0.18);
      const start = cursor;
      const end = cursor + dur;
      cursor = end + (idx < doc.sentences.length - 1 ? s.gapAfter ?? 0 : 0);
      return { ...s, start, end, estDuration: dur };
    });
  }, [doc]);

  const totalDuration = useMemo(() => {
    const last = timedSentences[timedSentences.length - 1];
    return last ? last.end : 0;
  }, [timedSentences]);

  /* Draw waveform canvas */
  useEffect(() => {
    const canvas = waveCanvasRef.current;
    if (!canvas) return;
    const c2d = canvas.getContext('2d');
    if (!c2d) return;
    const w = canvas.width;
    const h = canvas.height;
    const cs = getComputedStyle(canvas);
    const monitorColor = cs.getPropertyValue('--surface-monitor').trim() || 'rgb(10, 11, 14)';
    const activeWaveColor = cs.getPropertyValue('--ok').trim() || 'rgb(56, 163, 157)';
    c2d.clearRect(0, 0, w, h);
    c2d.fillStyle = monitorColor;
    c2d.fillRect(0, 0, w, h);

    const bars = 64;
    const gap = w / bars;
    for (let i = 0; i < bars; i += 1) {
      const seed = (i * 17 + (activeSentenceId?.charCodeAt(0) ?? 31)) % 29;
      const amp = 0.2 + (seed / 29) * 0.72;
      const bh = Math.max(4, amp * (h - 12));
      c2d.fillStyle = i < bars * 0.62 ? activeWaveColor : 'rgba(159, 203, 200, 0.36)';
      c2d.fillRect(i * gap + 1, (h - bh) / 2, Math.max(2, gap - 2), bh);
    }
  }, [activeSentenceId, doc?.sentences]);

  const saveVoice = async (): Promise<boolean> => {
    const session = editSessionRef.current;
    if (!session || session.editSequence === session.savedSequence) return true;
    if (session.pending?.sequence !== session.editSequence) {
      session.pending = { doc: session.doc, sequence: session.editSequence };
    }
    if (session.saving) return session.saving;
    setBusy(true);
    setError('');
    session.saving = Promise.resolve().then(async () => {
      while (session.pending) {
        const { doc: pendingDoc, sequence } = session.pending;
        const res = await port.updateVoice(ctx, {
          path: voicePath,
          revision: session.revision,
          patch: {
            title: pendingDoc.title,
            voice: pendingDoc.voice,
            sentences: pendingDoc.sentences.map(({ id, text, voice, gapAfter }) => ({
              id, text, voice, gapAfter,
            })),
          },
        });
        session.revision = res.revision;
        session.savedSequence = sequence;
        if (session.pending.sequence === sequence) session.pending = null;
        if (editSessionRef.current === session && session.editSequence === sequence) {
          session.doc = res.doc;
          setDoc(res.doc);
        }
      }
      return true;
    }).catch((err) => {
      if (editSessionRef.current === session) setError(err instanceof Error ? err.message : String(err));
      return false;
    }).finally(() => {
      session.saving = null;
      if (editSessionRef.current === session) setBusy(false);
    });
    return session.saving;
  };

  const editVoice = (edit: (current: VoiceDocument) => VoiceDocument, save = false) => {
    const session = editSessionRef.current;
    if (!session || session.synthesizing) return;
    session.doc = edit(session.doc);
    session.editSequence += 1;
    setDoc(session.doc);
    if (save) void saveVoice();
  };

  const close = async () => {
    const session = editSessionRef.current;
    if (await saveVoice() && editSessionRef.current === session &&
        (!session || session.editSequence === session.savedSequence)) onClose();
  };

  const handleSynthesizeAll = async () => {
    const session = editSessionRef.current;
    if (!session || session.synthesizing) return;
    session.synthesizing = true;
    cancelSynthRef.current = false;
    setSynthesizing(true);
    setError('');
    setMessage('');
    try {
      if (!(await saveVoice()) || editSessionRef.current !== session || cancelSynthRef.current) return;
      const res = await port.synthesizeVoice(ctx, voicePath);
      if (res.doc) {
        const updated = await port.readVoice(ctx, voicePath);
        if (editSessionRef.current !== session) return;
        session.doc = updated.doc;
        session.revision = updated.revision;
        setDoc(updated.doc);
      }
      if (editSessionRef.current === session && !cancelSynthRef.current) {
        if (!res.supported) {
          setError(res.message || '当前项目未配置真实语音合成（TTS）驱动，请前往引擎接入完成绑定');
        } else {
          setMessage(res.message);
        }
      }
    } catch (err) {
      if (editSessionRef.current === session) {
        const msg = err instanceof Error ? err.message : String(err);
        const isAmbiguous = msg.includes('ambiguous') || msg.includes('超时');
        if (isAmbiguous) {
          wb?.refreshOperations();
          void port.listRecentMediaJobs?.(ctx.workspace_id).then((jobs) => wb?.setRecentMediaJobs(jobs)).catch(() => {});
        }
        setError(
          isAmbiguous
            ? `待核实（已阻断自动重试）：${msg}`
            : msg,
        );
      }
    } finally {
      session.synthesizing = false;
      if (editSessionRef.current === session) setSynthesizing(false);
    }
  };

  const handleAuditionSentence = async (s: VoiceSentence) => {
    audioRef.current?.pause();
    if (playingId === s.id) {
      setPlayingId(null);
      return;
    }
    setError('');
    if (!s.audio?.file) {
      setError('该句尚未合成真实音频文件，请先点击“批量合成”或在引擎接入配置 TTS 服务');
      return;
    }
    setPlayingId(s.id);
    const urlRes = await port.resolveMediaUrl(ctx, s.audio.file);
    if (!urlRes.ok) {
      setPlayingId(null);
      setError(urlRes.reason || '未能解析配音音频文件，请检查工作区或 TTS 配置');
      return;
    }
    const audio = new Audio(urlRes.url);
    audioRef.current = audio;
    audio.onended = () => setPlayingId(null);
    audio.onerror = () => {
      setPlayingId(null);
      setError('音频播放失败，文件可能已损坏或路径无效');
    };
    void audio.play().catch(() => {
      setPlayingId(null);
      setError('浏览器阻止了音频自动播放或音频流不可读');
    });
  };

  const handleInsertIntoComposition = async () => {
    if (!rootComposition) {
      setError('主成片合成尚未加载');
      return;
    }
    const existingVoiceTrack =
      rootComposition.tracks.find((tr) => tr.kind === 'voice') ?? rootComposition.tracks[0];
    if (!existingVoiceTrack) return;

    const srcEntries = Object.entries(rootComposition.sources);
    const existingSrc = srcEntries.find(
      ([, src]) => src.kind === 'voice' && src.path === voicePath,
    );
    const srcKey = existingSrc?.[0] ?? `src_voice_${Date.now().toString(36)}`;
    const nextSources = {
      ...rootComposition.sources,
      [srcKey]: { kind: 'voice' as const, path: voicePath },
    };

    const existingLayer = rootComposition.layers.find((l) => l.source === srcKey);
    const dur = Math.max(1, Number(totalDuration.toFixed(2)));
    const nextLayers = existingLayer
      ? rootComposition.layers.map((l) =>
          l.id === existingLayer.id
            ? { ...l, time: { ...l.time, duration: dur } }
            : l,
        )
      : [
          ...rootComposition.layers,
          {
            id: `lyr_voice_${Date.now().toString(36)}`,
            name: doc?.title || '旁白配音',
            trackId: existingVoiceTrack.id,
            time: { start: 0.8, duration: dur, in: 0, rate: 1 },
            audio: { volume: 1, muted: false, fadeIn: 0.1, fadeOut: 0.2 },
            source: srcKey,
          },
        ];

    await onSaveComposition(rootCompositionPath, {
      ...rootComposition,
      sources: nextSources,
      layers: nextLayers,
    });
    setMessage('已将旁白音轨同步至主成片时间线');
  };

  const timbreOptions = useMemo(
    () =>
      VOICE_TIMBRES.map((t) => ({
        value: t.id,
        label: t.label,
        hint: t.toneTag,
      })),
    [],
  );

  const selectedTimbre = doc?.voice ?? defaultTimbreId ?? VOICE_TIMBRES[0].id;
  const ambiguousTtsAlerts = collectAmbiguousMediaAlerts({
    pendingItems: wb?.pendingItems,
    resolvedApprovals: wb?.resolvedApprovals,
    recentMediaJobs: wb?.recentMediaJobs,
    workspaceId: ctx.workspace_id,
    packFilter: 'voice',
  });
  const hasAmbiguousTtsAlert = ambiguousTtsAlerts.length > 0;

  if (!open) return null;

  return (
    <FloatingEditor
      title={doc?.title || '逐句配音工作台'}
      subtitle={voicePath}
      busy={busy || synthesizing}
      onClose={() => void close()}
      footer={
        <>
          {message && (
            <span style={{ marginRight: 'auto', fontSize: 12, color: 'var(--vw-ok-soft)' }}>
              {message}
            </span>
          )}
          <button type="button" className="vw-btn" disabled={busy || synthesizing} onClick={() => void close()}>
            关闭
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-primary"
            disabled={!doc || busy || synthesizing}
            onClick={() => void handleInsertIntoComposition()}
          >
            加入成片
          </button>
        </>
      }
    >
      <AmbiguousMediaAlertCards
        alerts={ambiguousTtsAlerts}
        onResolveAttention={wb?.actions.handleResolveApproval}
      />

      {error && (
        <div
          role="alert"
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
            padding: '8px 12px',
            borderRadius: 'var(--vw-r)',
            background: 'var(--vw-err-weak)',
            color: 'var(--vw-err)',
            fontSize: 12,
          }}
        >
          <span>{error}</span>
          {wb && (
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={() => {
                onClose();
                wb.setActiveOverlay('engines');
              }}
            >
              前往引擎接入
            </button>
          )}
        </div>
      )}

      {deletedUndo && (
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            padding: '6px 12px',
            borderRadius: 'var(--vw-r)',
            border: '1px solid var(--vw-line)',
            background: 'var(--vw-raise)',
            fontSize: 12,
          }}
        >
          <span>已移除句「{deletedUndo.sentence.text.slice(0, 20)}…」</span>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            disabled={synthesizing}
            onClick={() => {
              editVoice((current) => {
                const next = [...current.sentences];
                next.splice(deletedUndo.index, 0, deletedUndo.sentence);
                return { ...current, sentences: next };
              }, true);
              setDeletedUndo(null);
            }}
          >
            撤销删除
          </button>
        </div>
      )}

      {doc && (
        <div className="vw-voice-ed" style={{ height: 480, borderRadius: 'var(--vw-r-lg)', overflow: 'hidden' }}>
          <div className="vw-voice-studio">
            {/* Left 64%: Sentence-by-Sentence Editor */}
            <div className="vw-voice-main">
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  padding: '8px 12px',
                  borderBottom: '1px solid var(--vw-line-1)',
                  background: 'var(--vw-panel)',
                }}
              >
                <span style={{ fontSize: 12, fontWeight: 600 }}>
                  台词分句（{doc.sentences.length} 句）
                </span>
                <button
                  type="button"
                  className="vw-btn vw-btn-primary"
                  style={{ height: 24, padding: '0 10px', fontSize: 11 }}
                  disabled={synthesizing}
                  onClick={() => {
                    const id = `s_${Date.now().toString(36)}`;
                    const nextSentence: VoiceSentence = {
                      id,
                      text: '请输入新的一句旁白台词…',
                      gapAfter: 0.25,
                      state: 'empty',
                      audio: null,
                    };
                    setActiveSentenceId(id);
                    editVoice((current) => ({
                      ...current,
                      sentences: [...current.sentences, nextSentence],
                    }), true);
                  }}
                >
                  + 新增句
                </button>
              </div>

              <div style={{ flex: 1, overflowY: 'auto', padding: 12, display: 'flex', flexDirection: 'column', gap: 10 }}>
                {timedSentences.map((s, idx) => {
                  const isActive = s.id === activeSentenceId;
                  const stateLabel =
                    s.state === 'ready'
                      ? '已就绪'
                      : s.state === 'stale'
                        ? '文案已改'
                        : s.state === 'failed'
                          ? '失败'
                          : '待合成';
                  const stateCls =
                    s.state === 'ready'
                      ? 'is-ok'
                      : s.state === 'failed'
                        ? 'is-err'
                        : s.state === 'stale'
                          ? 'is-warn'
                          : '';

                  return (
                    <div
                      key={s.id}
                      className={`vw-voice-row${isActive ? ' is-active' : ''}`}
                      onClick={() => setActiveSentenceId(s.id)}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 6 }}>
                        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                            #{idx + 1} · {formatTimecode(s.start, 30, 'voice')} – {formatTimecode(s.end, 30, 'voice')}
                          </span>
                          <span className={`vw-badge ${stateCls}`}>{stateLabel}</span>
                        </div>

                        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                          <button
                            type="button"
                            className="vw-btn vw-btn-ghost"
                            style={{ minWidth: 26, minHeight: 26, height: 26, fontSize: 11 }}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleAuditionSentence(s);
                            }}
                          >
                            {playingId === s.id ? '停止' : '试听'}
                          </button>
                          <button
                            type="button"
                            className="vw-btn vw-btn-ghost"
                            style={{ minWidth: 26, minHeight: 26, height: 26, fontSize: 11, color: 'var(--vw-err)' }}
                            disabled={synthesizing}
                            onClick={(e) => {
                              e.stopPropagation();
                              setDeletedUndo({ index: idx, sentence: s });
                              editVoice((current) => ({
                                ...current,
                                sentences: current.sentences.filter((row) => row.id !== s.id),
                              }), true);
                            }}
                          >
                            删除
                          </button>
                        </div>
                      </div>

                      <textarea
                        className="vw-textarea"
                        aria-label={`第 ${idx + 1} 句配音台词`}
                        rows={2}
                        value={s.text}
                        readOnly={synthesizing}
                        onChange={(e) => {
                          const val = e.target.value;
                          editVoice((current) => ({
                            ...current,
                            sentences: current.sentences.map((row) =>
                              row.id === s.id
                                ? {
                                    ...row,
                                    text: val,
                                    state: row.state === 'ready' ? 'stale' : row.state,
                                  }
                                : row,
                            ),
                          }));
                        }}
                        onBlur={() => void saveVoice()}
                      />

                      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, flexWrap: 'wrap' }}>
                        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                          <span style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>单句音色</span>
                          <DarkroomSelect
                            ariaLabel={`第 ${idx + 1} 句音色`}
                            value={s.voice ?? selectedTimbre}
                            options={timbreOptions}
                            disabled={busy || synthesizing}
                            onChange={(val) => {
                              editVoice((current) => ({
                                ...current,
                                sentences: current.sentences.map((row) =>
                                  row.id === s.id ? { ...row, voice: val as VoiceTimbreId } : row,
                                ),
                              }), true);
                            }}
                          />
                        </div>

                        <label style={{ display: 'inline-flex', alignItems: 'center', flexWrap: 'wrap', maxWidth: '100%', gap: 6, fontSize: 11, color: 'var(--vw-text-3)' }}>
                          <span>句后停顿</span>
                          <input
                            type="range"
                            min={0}
                            max={3}
                            step={0.05}
                            value={s.gapAfter ?? 0.2}
                            style={{ width: 76 }}
                            disabled={synthesizing}
                            onChange={(e) => {
                              const gap = Number(e.target.value);
                              editVoice((current) => ({
                                ...current,
                                sentences: current.sentences.map((row) =>
                                  row.id === s.id ? { ...row, gapAfter: gap } : row,
                                ),
                              }));
                            }}
                            onMouseUp={() => void saveVoice()}
                            onPointerUp={() => void saveVoice()}
                            onKeyUp={() => void saveVoice()}
                            onBlur={() => void saveVoice()}
                          />
                          <span className="vw-mono" style={{ minWidth: 40, color: 'var(--vw-text-2)' }}>
                            {(s.gapAfter ?? 0.2).toFixed(2)}s
                          </span>
                        </label>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* Right 36%: Default Timbre, Timing Ruler, Waveform & Synthesis */}
            <aside className="vw-voice-aside">
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <span style={{ fontSize: 12, fontWeight: 600 }}>默认旁白音色</span>
                <div style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
                  <DarkroomSelect
                    ariaLabel="默认旁白音色"
                    value={selectedTimbre}
                    options={timbreOptions}
                    disabled={busy || synthesizing}
                    onChange={(val) => {
                      editVoice((current) => ({ ...current, voice: val as VoiceTimbreId }), true);
                    }}
                  />
                  <button
                    type="button"
                    className="vw-btn"
                    onClick={() => {
                      const firstWithAudio = doc?.sentences.find((s) => Boolean(s.audio?.file));
                      if (firstWithAudio) {
                        void handleAuditionSentence(firstWithAudio);
                      } else {
                        setError('当前音色尚无已合成音频，请先输入台词并点击左侧“批量合成”');
                      }
                    }}
                  >
                    试听已合成片段
                  </button>
                </div>
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                  <span style={{ fontSize: 12, fontWeight: 600 }}>句段时长标尺</span>
                  <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-2)' }}>
                    总计 {formatTimecode(totalDuration, 30, 'voice')}
                  </span>
                </div>
                <div className="vw-voice-master-strip">
                  {timedSentences.map((s, idx) => (
                    <button
                      key={s.id}
                      type="button"
                      className={`vw-voice-seg is-${s.state}`}
                      style={{ flexGrow: Math.max(1, Math.round(s.estDuration * 10)) }}
                      onClick={() => setActiveSentenceId(s.id)}
                    >
                      <span>#{idx + 1}</span>
                      <span className="vw-mono">{s.estDuration.toFixed(1)}s</span>
                    </button>
                  ))}
                </div>
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <span style={{ fontSize: 12, fontWeight: 600 }}>语音波形预览</span>
                <canvas
                  ref={waveCanvasRef}
                  width={320}
                  height={76}
                  style={{
                    width: '100%',
                    height: 76,
                    borderRadius: 'var(--vw-r)',
                    border: '1px solid var(--vw-line)',
                  }}
                />
              </div>

              <div style={{ marginTop: 'auto', display: 'flex', flexDirection: 'column', gap: 8 }}>
                {synthesizing ? (
                  <button
                    type="button"
                    className="vw-btn vw-btn-danger"
                    onClick={() => {
                      cancelSynthRef.current = true;
                      setMessage('已请求取消当前批量合成');
                    }}
                  >
                    取消合成
                  </button>
                ) : (
                  <button
                    type="button"
                    className="vw-btn vw-btn-primary"
                    disabled={busy || doc.sentences.length === 0 || hasAmbiguousTtsAlert}
                    title={hasAmbiguousTtsAlert ? '存在待核实的配音请求，已阻断自动重试' : undefined}
                    onClick={() => void handleSynthesizeAll()}
                  >
                    {port.capabilities.ttsSynthesis ? '生成全部配音' : '检查并派发配音合成'}
                  </button>
                )}
                {!port.capabilities.ttsSynthesis && (
                  <span style={{ fontSize: 11, color: 'var(--vw-text-3)', lineHeight: '16px' }}>
                    提示：桌面端未直连本地 TTS 工具时，可通过右侧「助手」一键派发配音合成任务。
                  </span>
                )}
              </div>
            </aside>
          </div>
        </div>
      )}
    </FloatingEditor>
  );
}
