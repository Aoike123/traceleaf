import { useUiCopy } from '../../lib/useUiCopy.ts';
import { useRef, useState } from 'react';
import type { VideoProjectEntry } from '../../contracts/os.ts';
import type { GlobalAssetRecord } from '../../lib/bridge/platform.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { ClapperIcon, LibraryIcon, PlayFrameIcon, WorkshopIcon } from '../../shell/Icons.tsx';
import { assetKindKeys, assetPreviewUrl, getAssetKind } from './assetFields.ts';

export function AssetCover({ asset, card = false }: { asset: GlobalAssetRecord; card?: boolean }) {
  const copy = useUiCopy();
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
          <small>{copy(assetKindKeys[kind])}</small>
        </span>
      )}
      {card && <span className="asset-card-actions" aria-hidden="true"><span className="btn-inst">{copy('asset.ViewDetails')}</span></span>}
    </span>
  );
}

function AudioPreview({ url, durationSec }: { url?: string; durationSec?: number | null }) {
  const copy = useUiCopy();
  const audio = useRef<HTMLAudioElement>(null);
  const [playing, setPlaying] = useState(false);
  const [loadedSec, setLoadedSec] = useState<number | null>(durationSec ?? null);
  const [error, setError] = useState('');

  const toggle = () => {
    const player = audio.current;
    if (!player) return;
    if (!player.paused) player.pause();
    else {
      setError('');
      void player.play().catch(() => setError(copy('asset.UnableToPlayAudioPreview')));
    }
  };

  return (
    <div style={{ display: 'grid', gap: 8 }}>
      <div className="vw-wave" aria-hidden="true">
        {[0.38, 0.72, 0.56, 0.88, 0.45, 0.65, 0.92, 0.52, 0.76, 0.4, 0.68, 0.84].map((v, i) => (
          <i key={i} className={playing || i < 7 ? 'is-played' : ''} style={{ height: `${Math.round(v * 100)}%` }} />
        ))}
      </div>
      <div className="action-row">
        <button type="button" className="btn-inst" disabled={!url} onClick={toggle}>
          {playing ? copy('asset.PausePreview') : copy('asset.PlayPreview')}
        </button>
        {loadedSec != null && Number.isFinite(loadedSec) && (
          <span className="dim num" style={{ fontSize: 11.5 }}>{loadedSec.toFixed(1)} {copy('asset.seconds')}</span>
        )}
        {!url && <small className="dim">{copy('asset.NoAudioPreview')}</small>}
      </div>
      {error && <p role="alert" style={{ margin: 0, color: 'var(--crit-soft)' }}>{error}</p>}
      {url && (
        <audio
          ref={audio}
          src={url}
          preload="metadata"
          onLoadedMetadata={() => {
            if (audio.current && Number.isFinite(audio.current.duration)) {
              setLoadedSec(audio.current.duration);
            }
          }}
          onPlay={() => setPlaying(true)}
          onPause={() => setPlaying(false)}
          onEnded={() => setPlaying(false)}
          onError={() => {
            setPlaying(false);
            setError(copy('asset.UnableToLoadAudioPreview'));
          }}
        />
      )}
    </div>
  );
}

interface AssetDetailProps {
  asset: GlobalAssetRecord;
  videoProjects: VideoProjectEntry[];
  busy: boolean;
  onEdit: () => void;
  onChangeTrash: () => void;
  onPermanentDelete?: () => void;
  onApply: (workspaceId: string) => void;
}

export function AssetDetail({
  asset,
  videoProjects,
  busy,
  onEdit,
  onChangeTrash,
  onPermanentDelete,
  onApply,
}: AssetDetailProps) {
  const copy = useUiCopy();
  const [project, setProject] = useState('');
  const projects = videoProjects.map((item) => ({ value: item.workspaceId || item.id, label: item.label }));
  const selectedProject = projects.some((item) => item.value === project) ? project : '';
  const kind = getAssetKind(asset);
  const preview = assetPreviewUrl(asset.preview_url);
  return (
    <>
      <AssetCover asset={asset} />
      <p className="dim" style={{ margin: 0 }}>
        {copy(assetKindKeys[kind])} · {asset.pack}{asset.duration_sec != null && copy('asset.0S', asset.duration_sec)}
      </p>
      {asset.summary && <p style={{ margin: 0, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{asset.summary}</p>}
      {asset.tags.length > 0 && <p className="dim" style={{ margin: 0, overflowWrap: 'anywhere' }}>{asset.tags.join(' · ')}</p>}
      {(kind === 'voice' || kind === 'audio') && (
        <AudioPreview key={preview} url={preview} durationSec={asset.duration_sec} />
      )}
      {!asset.trashed && (
        <div style={{ display: 'grid', gap: 8, borderTop: '1px solid var(--line)', paddingTop: 12 }}>
          <DarkroomSelect
            ariaLabel={copy('asset.SelectDestinationProject')}
            placeholder={projects.length ? copy('asset.SelectVideoProject') : copy('asset.NoVideoProjects')}
            options={projects}
            value={selectedProject}
            onChange={setProject}
            disabled={busy || !projects.length}
          />
          <button type="button" className="btn-ink" disabled={busy || !selectedProject} onClick={() => onApply(selectedProject)}>
            {copy('asset.ApplyToProject')}
          </button>
        </div>
      )}
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
        {!asset.trashed && <button type="button" className="btn-inst" disabled={busy} onClick={onEdit}>{copy('asset.EditAsset')}</button>}
        <button type="button" className={asset.trashed ? 'btn-ink' : 'btn-danger'} disabled={busy} onClick={onChangeTrash}>
          {asset.trashed ? copy('asset.RestoreAsset') : copy('asset.MoveToTrash')}
        </button>
        {asset.trashed && onPermanentDelete && (
          <button type="button" className="btn-danger" disabled={busy} onClick={onPermanentDelete}>
            {copy('asset.PermanentlyDelete')}
          </button>
        )}
      </div>
    </>
  );
}
