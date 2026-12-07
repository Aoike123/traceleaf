import { useState } from 'react';
import type { FormEvent } from 'react';
import type { GlobalAssetRecord, UpsertGlobalAssetRequest } from '../../lib/bridge/platform.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { assetKindOptions, assetRequest, getAssetKind, type AssetKind } from './assetFields.ts';

interface AssetFormProps {
  asset?: GlobalAssetRecord;
  initialKind?: AssetKind;
  busy: boolean;
  onSave: (request: UpsertGlobalAssetRequest) => Promise<void>;
  onCancel: () => void;
}

export function AssetForm({ asset, initialKind = 'picture', busy, onSave, onCancel }: AssetFormProps) {
  const [kind, setKind] = useState(asset ? getAssetKind(asset) : initialKind);
  const [error, setError] = useState('');

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    try {
      const request = assetRequest(new FormData(event.currentTarget), kind, asset);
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
        <legend style={{ padding: '0 0 10px', fontWeight: 600 }}>{asset ? '编辑资产' : '录入资产'}</legend>
        <label style={field}>
          名称
          <input className="dk-input" name="title" required defaultValue={asset?.title} />
        </label>
        <label style={field}>
          所属模块
          <input className="dk-input" name="pack" required defaultValue={asset?.pack} />
        </label>
        <div style={field}>
          <span>类别</span>
          <DarkroomSelect
            ariaLabel="资产类别"
            options={assetKindOptions}
            value={kind}
            onChange={(value) => setKind(value as AssetKind)}
            disabled={busy}
          />
        </div>
        <label style={field}>
          时长（秒）
          <input className="dk-input" name="duration" type="number" min="0" step="any" defaultValue={asset?.duration_sec ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          简介
          <textarea className="dk-input" name="summary" rows={2} defaultValue={asset?.summary} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          素材相对路径
          <input className="dk-input" name="source" defaultValue={asset?.source_rel_path ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          预览地址
          <input className="dk-input" name="preview" defaultValue={asset?.preview_url ?? ''} />
        </label>
        <label style={{ ...field, gridColumn: '1 / -1' }}>
          标签（逗号分隔）
          <input className="dk-input" name="tags" defaultValue={asset?.tags.join('，')} />
        </label>
      </fieldset>
      {error && <p role="alert" style={{ margin: 0, color: 'var(--crit-soft)' }}>{error}</p>}
      <div style={{ display: 'flex', gap: 8 }}>
        <button type="submit" className="btn-ink" disabled={busy}>{busy ? '正在保存…' : '保存资产'}</button>
        <button type="button" className="btn-inst" disabled={busy} onClick={onCancel}>取消</button>
      </div>
    </form>
  );
}
