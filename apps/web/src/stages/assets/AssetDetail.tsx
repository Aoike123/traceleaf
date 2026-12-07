import { useRef, useState } from 'react';
import type { VideoProjectEntry } from '../../contracts/os.ts';
import type { GlobalAssetRecord } from '../../lib/bridge/platform.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { ClapperIcon, LibraryIcon, PlayFrameIcon, WorkshopIcon } from '../../shell/Icons.tsx';
import { assetKindLabels, assetPreviewUrl, getAssetKind } from './assetFields.ts';

export function AssetCover({ asset, card = false }: { asset: GlobalAssetRecord; card?: boolean }) {
  const [failedUrl, setFailedUrl] = useState<string | undefined>();
  const kind = getAssetKind(asset);
  const url = assetPreviewUrl(asset.preview_url);
  const visual = url && url !== failedUrl && (kind === 'picture' || kind === 'shot');
  const coverStyle = { width: '100%', height: '100%', objectFit: 'contain' } as const;
  const Icon = kind === 'shot' ? ClapperIcon : kind === 'picture' ? PlayFrameIcon : kind === 'template' ? WorkshopIcon : LibraryIcon;
  return (
    <span className="asset-card-cover" style={{ width: '100%' }}>
      {visual ? (
        kind === 'shot'
          ? <video src={url} muted playsInline preload="metadata" controls={!card} style={coverStyle} onError={() => setFailedUrl(url)} />
          : <img src={url} alt="" loading="lazy" style={coverStyle} onError={() => setFailedUrl(url)} />
      ) : (
        <span className="dim" style={{ display: 'grid', gap: 8, justifyItems: 'center' }}>
          <Icon size={24} />
          <small>{assetKindLabels[kind]}</small>
        </span>
      )}
      {card && <span className="asset-card-actions" aria-hidden="true"><span className="btn-inst">查看详情</span></span>}
    </span>
  );
}

function AudioPreview({ url }: { url?: string }) {
  const audio = useRef<HTMLAudioElement>(null);
  const [playing, setPlaying] = useState(false);
  const [error, setError] = useState('');

  const toggle = () => {
    const player = audio.current;
    if (!player) return;
    if (!player.paused) player.pause();
    else {
      setError('');
      void player.play().catch(() => setError('无法播放此预览音频'));
    }
  };

  return (
    <div>
      <button type="button" className="btn-inst" disabled={!url} onClick={toggle}>
        {playing ? '暂停试听' : '试听'}
      </button>
      {!url && <small className="dim" style={{ marginInlineStart: 8 }}>暂无预览音频</small>}
      {error && <p role="alert">{error}</p>}
      {url && <audio
        ref={audio}
        src={url}
        preload="none"
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onEnded={() => setPlaying(false)}
        onError={() => { setPlaying(false); setError('无法加载此预览音频'); }}
      />}
    </div>
  );
}

interface AssetDetailProps {
  asset: GlobalAssetRecord;
  videoProjects: VideoProjectEntry[];
  busy: boolean;
  onEdit: () => void;
  onChangeTrash: () => void;
  onApply: (workspaceId: string) => void;
}

export function AssetDetail({ asset, videoProjects, busy, onEdit, onChangeTrash, onApply }: AssetDetailProps) {
  const [project, setProject] = useState('');
  const projects = videoProjects.map((item) => ({ value: item.workspaceId || item.id, label: item.label }));
  const selectedProject = projects.some((item) => item.value === project) ? project : '';
  const kind = getAssetKind(asset);
  const preview = assetPreviewUrl(asset.preview_url);
  return (
    <>
      <AssetCover asset={asset} />
      <p className="dim" style={{ margin: 0 }}>
        {assetKindLabels[kind]} · {asset.pack}{asset.duration_sec != null && ` · ${asset.duration_sec} 秒`}
      </p>
      {asset.summary && <p style={{ margin: 0, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{asset.summary}</p>}
      {asset.tags.length > 0 && <p className="dim" style={{ margin: 0, overflowWrap: 'anywhere' }}>{asset.tags.join(' · ')}</p>}
      {(kind === 'voice' || kind === 'audio') && <AudioPreview key={preview} url={preview} />}
      {!asset.trashed && (
        <div style={{ display: 'grid', gap: 8, borderTop: '1px solid var(--line)', paddingTop: 12 }}>
          <DarkroomSelect
            ariaLabel="选择应用项目"
            placeholder={projects.length ? '选择视频项目' : '暂无视频项目'}
            options={projects}
            value={selectedProject}
            onChange={setProject}
            disabled={busy || !projects.length}
          />
          <button type="button" className="btn-ink" disabled={busy || !selectedProject} onClick={() => onApply(selectedProject)}>
            用到项目
          </button>
        </div>
      )}
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
        {!asset.trashed && <button type="button" className="btn-inst" disabled={busy} onClick={onEdit}>编辑资产</button>}
        <button type="button" className={asset.trashed ? 'btn-ink' : 'btn-danger'} disabled={busy} onClick={onChangeTrash}>
          {asset.trashed ? '恢复资产' : '移入回收站'}
        </button>
      </div>
    </>
  );
}
