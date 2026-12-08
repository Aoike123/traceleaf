import { useOptionalShellNavigation } from '../../app/contexts/ShellNavigationContext.tsx';
import { useUiCopy } from '../../lib/useUiCopy.ts';
import { useState } from 'react';
import type { FormEvent } from 'react';
import type { GlobalAssetRecord, UpsertGlobalAssetRequest } from '../../lib/bridge/platform.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import {
  assetKindOptions,
  assetKindKeys,
  assetRequest,
  getAssetKind,
  type AssetKind,
} from './assetFields.ts';

interface AssetFormProps {
  asset?: GlobalAssetRecord;
  initialKind?: AssetKind;
  busy: boolean;
  onSave: (request: UpsertGlobalAssetRequest) => Promise<void>;
  onCancel: () => void;
}

export function AssetForm({ asset, initialKind = 'picture', busy, onSave, onCancel }: AssetFormProps) {
  const lang = useOptionalShellNavigation()?.lang ?? 'zh';
  const copy = useUiCopy();
  const [kind, setKind] = useState(asset ? getAssetKind(asset) : initialKind);
  const [error, setError] = useState('');

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    try {
      const request = assetRequest(new FormData(event.currentTarget), kind, asset, lang);
      setError('');
      await onSave(request);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  const field = { display: 'grid', gap: 4, minWidth: 0 };
  return (
    <form onSubmit={(event) => void submit(event)} style={{ display: 'grid', gap: 12 }}>
      <fieldset
        disabled={busy}
        style={{
          minWidth: 0, margin: 0, border: 0, padding: 0,
          display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 170px), 1fr))', gap: 10,
        }}
      >
        <legend style={{ padding: '0 0 10px', fontWeight: 600 }}>{asset ? copy('asset.EditAsset') : copy('asset.AddAssetFiltered')}</legend>
        <label style={field}>
          {copy('asset.Name')}
          <input className="dk-input" name="title" required defaultValue={asset?.title} />
        </label>
        <label style={field}>
          {copy('asset.Module')}
          <input className="dk-input" name="pack" required defaultValue={asset?.pack} />
        </label>
        <div style={field}>
          <span>{copy('asset.Category')}</span>
          <DarkroomSelect
            ariaLabel={copy('asset.AssetCategory')}
            options={assetKindOptions.map(({ value }) => ({ value, label: copy(assetKindKeys[value as AssetKind]) }))}
            value={kind}
            onChange={(value) => setKind(value as AssetKind)}
            disabled={busy}
          />
        </div>
        <label style={field}>
          {copy('asset.DurationSeconds')}
          <input className="dk-input" name="duration" type="number" min="0" step="any" defaultValue={asset?.duration_sec ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          {copy('asset.Description')}
          <textarea className="dk-input" name="summary" rows={2} defaultValue={asset?.summary} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          {copy('asset.RelativeAssetPath')}
          <input className="dk-input" name="source" defaultValue={asset?.source_rel_path ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          {copy('asset.PreviewURL')}
          <input className="dk-input" name="preview" defaultValue={asset?.preview_url ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          {copy('asset.TagsCommaseparated')}
          <input className="dk-input" name="tags" defaultValue={asset?.tags.join('，')} />
        </label>
      </fieldset>
      {error && <p role="alert" style={{ margin: 0, color: 'var(--crit-soft)' }}>{error}</p>}
      <div style={{ display: 'flex', gap: 8 }}>
        <button type="submit" className="btn-ink" disabled={busy}>{busy ? copy('asset.Saving') : copy('asset.SaveAsset')}</button>
        <button type="button" className="btn-inst" disabled={busy} onClick={onCancel}>{copy('asset.Cancel')}</button>
      </div>
    </form>
  );
}
