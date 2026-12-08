import { useMemo, useState } from 'react';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import { humanizeNodeKind } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../DarkroomSelect.tsx';

export interface InspectorPaneProps {
  selection: VideoFocusSelection | null;
  projectLabel: string;
  params: Record<string, string>;
  onChangeParam: (key: string, value: string) => void;
  onPatchSelection: (patch: Record<string, string>) => void;
}

const INSPECTOR_FIELD_LABELS: Record<string, string> = {
  label: '显示名称',
  summary: '内容摘要',
  resolution: '分辨率',
  fps: '帧率',
  duration: '时长 (秒)',
  start: '入点时间 (秒)',
  in: '素材入点 (秒)',
  audio: '声道',
  aspect: '画面比例',
  motion: '镜头运镜',
  refWeight: '参考权重',
  wordCount: '文稿字数',
  speechRate: '目标语速',
  voiceTone: '旁白音色',
  voice: '音色编号',
  gapAfter: '句后停顿 (秒)',
  text: '台词文本',
  sampleRate: '采样率',
  loudness: '响度标准',
  x: '横坐标 X',
  y: '纵坐标 Y',
  w: '宽度 W',
  h: '高度 H',
  scaleX: '横向缩放',
  scaleY: '纵向缩放',
  rotation: '旋转角度',
  opacity: '不透明度',
  volume: '音量',
};

const NUMERIC_FIELD_SPECS: Record<
  string,
  { step: number; min?: number; max?: number; decimals?: number }
> = {
  x: { step: 10, decimals: 0 },
  y: { step: 10, decimals: 0 },
  w: { step: 20, min: 1, decimals: 0 },
  h: { step: 20, min: 1, decimals: 0 },
  scaleX: { step: 0.1, min: 0.15, max: 3, decimals: 2 },
  scaleY: { step: 0.1, min: 0.15, max: 3, decimals: 2 },
  start: { step: 0.1, min: 0, decimals: 2 },
  duration: { step: 0.1, min: 0.3, decimals: 2 },
  in: { step: 0.1, min: 0, decimals: 2 },
  opacity: { step: 0.1, min: 0, max: 1, decimals: 2 },
  rotation: { step: 5, decimals: 1 },
  volume: { step: 0.1, min: 0, max: 2, decimals: 2 },
};

const DEFAULT_KEYS_BY_NODE_KIND: Record<VideoFocusSelection['nodeKind'], string[]> = {
  composition: ['resolution', 'fps', 'duration', 'audio'],
  voice: ['voice', 'gapAfter', 'text', 'loudness'],
  ref: ['aspect', 'motion', 'refWeight'],
  script: ['wordCount', 'speechRate'],
  media: ['x', 'y', 'scaleX', 'opacity', 'volume'],
};

const SELECT_FIELD_OPTIONS: Record<string, readonly string[]> = {
  resolution: ['1920×1080', '3840×2160', '1080×1920', '1280×720'],
  fps: ['24', '25', '30', '50', '60'],
  audio: ['立体声', '单声道', '5.1 环绕'],
  aspect: ['16:9', '9:16', '1:1', '4:3'],
  motion: ['静止', '推近', '拉远', '横移', '环绕'],
  voiceTone: ['纪实', '温和', '沉稳', '明亮'],
  loudness: ['-14 LUFS', '-16 LUFS', '-23 LUFS'],
};

function inspectorSelectOptions(
  presets: readonly string[],
  current: string,
): Array<{ value: string; label: string }> {
  const values = current && !presets.includes(current) ? [current, ...presets] : presets;
  return values.map((value) => ({ value, label: value }));
}

export function InspectorPane({
  selection,
  projectLabel,
  params,
  onChangeParam,
  onPatchSelection,
}: InspectorPaneProps) {
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const fieldKeys = useMemo(() => {
    if (!selection) {
      return ['resolution', 'fps', 'duration', 'audio'];
    }
    const keys = new Set<string>(['label', 'summary']);
    if (selection.x != null) keys.add('x');
    if (selection.y != null) keys.add('y');
    if (selection.w != null) keys.add('w');
    if (selection.h != null) keys.add('h');
    for (const k of Object.keys(selection.params)) {
      keys.add(k);
    }
    if (selection.kind !== 'layer') {
      for (const k of DEFAULT_KEYS_BY_NODE_KIND[selection.nodeKind]) {
        if (k in selection.params || k in params) keys.add(k);
      }
    }
    return Array.from(keys);
  }, [selection, params]);

  const readValue = (key: string): string => {
    if (!selection) return params[key] ?? '';
    if (key === 'label') return selection.label;
    if (key === 'summary') return selection.summary;
    if (key === 'x' && selection.x != null) return String(selection.x);
    if (key === 'y' && selection.y != null) return String(selection.y);
    if (key === 'w' && selection.w != null) return String(selection.w);
    if (key === 'h' && selection.h != null) return String(selection.h);
    return selection.params[key] ?? params[key] ?? '';
  };

  const applyField = (key: string, value: string) => {
    onChangeParam(key, value);
    onPatchSelection({ [key]: value });
  };

  const stepNumericField = (key: string, deltaSign: -1 | 1) => {
    const spec = NUMERIC_FIELD_SPECS[key];
    if (!spec) return;
    const raw = readValue(key);
    const current = Number(raw);
    const base = Number.isFinite(current) ? current : 0;
    let next = base + deltaSign * spec.step;
    if (spec.min !== undefined) next = Math.max(spec.min, next);
    if (spec.max !== undefined) next = Math.min(spec.max, next);
    const decimals = spec.decimals ?? 2;
    const rounded = Number(next.toFixed(decimals));
    const draftKey = `${selection?.id ?? 'global'}:${key}`;
    setDrafts((prev) => {
      if (!(draftKey in prev)) return prev;
      const copy = { ...prev };
      delete copy[draftKey];
      return copy;
    });
    applyField(key, String(rounded));
  };

  const selectionKindLabel =
    selection?.kind === 'layer'
      ? '时间线图层'
      : selection?.kind === 'voice_sentence'
        ? '旁白句子'
        : selection
          ? humanizeNodeKind(selection.nodeKind)
          : '工程全局';

  return (
    <section className="lens-sec is-first">
      <div className="lens-h2">
        <span>属性检查 · {selection ? selection.label : projectLabel}</span>
        <span>{selectionKindLabel}</span>
      </div>
      <div>
        {fieldKeys.map((key) => {
          const label = INSPECTOR_FIELD_LABELS[key] ?? key;
          const value = readValue(key);
          const selectOptions = SELECT_FIELD_OPTIONS[key];
          if (selectOptions) {
            return (
              <div className="insp-field" key={key}>
                <span className="lbl">{label}</span>
                <DarkroomSelect
                  className="insp-select"
                  value={value}
                  options={inspectorSelectOptions(selectOptions, value)}
                  onChange={(next) => applyField(key, next)}
                  ariaLabel={label}
                />
              </div>
            );
          }
          const numericSpec = NUMERIC_FIELD_SPECS[key];
          if (numericSpec) {
            const draftKey = `${selection?.id ?? 'global'}:${key}`;
            const displayValue = draftKey in drafts ? drafts[draftKey]! : value;
            return (
              <div className="insp-field" key={key}>
                <label className="lbl" htmlFor={`insp-num-${key}`}>
                  {label}
                </label>
                <div className="insp-num-group">
                  <button
                    type="button"
                    className="btn-ghost is-compact insp-step-btn"
                    aria-label={`减小${label}`}
                    onClick={() => stepNumericField(key, -1)}
                  >
                    <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                      <path d="M2.5 6h7" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
                    </svg>
                  </button>
                  <input
                    id={`insp-num-${key}`}
                    type="number"
                    className="insp-input dk-input"
                    aria-label={label}
                    step={numericSpec.step}
                    min={numericSpec.min}
                    max={numericSpec.max}
                    value={displayValue}
                    onChange={(e) => {
                      const raw = e.target.value;
                      setDrafts((prev) => ({ ...prev, [draftKey]: raw }));
                      if (raw.trim() !== '' && Number.isFinite(Number(raw))) {
                        applyField(key, raw);
                      }
                    }}
                    onBlur={() => {
                      setDrafts((prev) => {
                        if (!(draftKey in prev)) return prev;
                        const copy = { ...prev };
                        delete copy[draftKey];
                        return copy;
                      });
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        const raw = e.currentTarget.value;
                        if (raw.trim() !== '' && Number.isFinite(Number(raw))) {
                          applyField(key, raw);
                        }
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="btn-ghost is-compact insp-step-btn"
                    aria-label={`增大${label}`}
                    onClick={() => stepNumericField(key, 1)}
                  >
                    <svg width="12" height="12" viewBox="0 0 12 12" fill="none" aria-hidden="true">
                      <path d="M6 2.5v7M2.5 6h7" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
                    </svg>
                  </button>
                </div>
              </div>
            );
          }
          return (
            <label className="insp-field" key={key}>
              <span className="lbl">{label}</span>
              <input
                className="insp-input dk-input"
                aria-label={label}
                value={value}
                onChange={(e) => applyField(key, e.target.value)}
              />
            </label>
          );
        })}
      </div>
      {selection && (selection.x != null || selection.w != null) && (
        <div className="wbudget-val num" style={{ marginTop: 8 }}>
          <span>
            画布坐标 · ({selection.x ?? 0}, {selection.y ?? 0})
          </span>
          <span>
            {selection.w ?? 0}×{selection.h ?? 0} 尺寸
          </span>
        </div>
      )}
    </section>
  );
}
