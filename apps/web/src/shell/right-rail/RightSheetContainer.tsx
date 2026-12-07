import type { ReactNode } from 'react';
import { useEscapeLayer } from '../../app/contexts/ShellNavigationContext.tsx';
import type { VideoRightSheetKind } from '../../app/contexts/VideoWorkspaceContext.tsx';
import type { UnifiedMethod } from '../../contracts/os.ts';
import { DarkroomSelect } from '../DarkroomSelect.tsx';
import { CloseIcon } from '../Icons.tsx';

export interface RightSheetContainerProps {
  activeSheet: VideoRightSheetKind;
  onClose: () => void;
  methods: UnifiedMethod[];
  activeMethodId?: string;
  onSelectMethod?: (methodId: string) => void;
  model: string;
  modelOptions: string[];
  onChangeModel: (model: string) => void;
  renderExportSheet?: () => ReactNode;
  onOpenWorkshop?: () => void;
}

export function RightSheetContainer({
  activeSheet,
  onClose,
  methods,
  activeMethodId,
  onSelectMethod,
  model,
  modelOptions,
  onChangeModel,
  renderExportSheet,
  onOpenWorkshop,
}: RightSheetContainerProps) {
  useEscapeLayer(2, Boolean(activeSheet), () => {
    onClose();
    return true;
  });

  if (!activeSheet) return null;

  const title =
    activeSheet === 'method'
      ? '视频制作做法'
      : activeSheet === 'model'
        ? '默认推理模型'
        : '成片渲染与导出';

  return (
    <div className="vw-right-sheet" role="region" aria-label={title}>
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
        }}
      >
        <span style={{ fontSize: 12, fontWeight: 500, color: 'var(--fg)' }}>{title}</span>
        <button
          type="button"
          className="icon-btn"
          onClick={onClose}
          title="关闭面板"
          aria-label="关闭面板"
        >
          <CloseIcon size={11} />
        </button>
      </div>

      {activeSheet === 'method' && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          {methods.length === 0 ? (
            <div className="dim" style={{ fontSize: 11.5 }}>
              当前暂无可用的视频做法，可在做法库中创建或导入。
            </div>
          ) : (
            <DarkroomSelect
              ariaLabel="选择视频做法"
              value={activeMethodId ?? methods[0]!.id}
              options={methods.map((m) => ({
                value: m.id,
                label: m.title,
                hint: `v${m.active_version} · ${m.versions.length} 版`,
              }))}
              onChange={(id) => onSelectMethod?.(id)}
            />
          )}
          {onOpenWorkshop && (
            <div className="action-row" style={{ justifyContent: 'flex-end' }}>
              <button type="button" className="btn-xs" onClick={onOpenWorkshop}>
                前往做法库编辑
              </button>
            </div>
          )}
        </div>
      )}

      {activeSheet === 'model' && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <DarkroomSelect
            ariaLabel="默认推理模型"
            value={model}
            options={modelOptions.map((m) => ({ value: m, label: m }))}
            onChange={onChangeModel}
          />
          <span className="dim" style={{ fontSize: 11 }}>
            仅影响导演助手对话，不会中断当前画布编辑。
          </span>
        </div>
      )}

      {activeSheet === 'export' && (
        renderExportSheet ? (
          renderExportSheet()
        ) : (
          <div className="dim" style={{ fontSize: 11.5 }}>
            请点击顶部「导出成片」或在时间线/监视器就绪后触发导出队列。
          </div>
        )
      )}
    </div>
  );
}
