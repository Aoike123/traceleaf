import { useState } from 'react';
import type { StudioId } from '../contracts/os.ts';
import { useKernelSession, useShellNavigation } from './WorkbenchContext.tsx';

export function WorkspaceRegistration({ studio }: { studio: StudioId }) {
  const { registerWorkspace, jumpToTarget } = useKernelSession();
  const en = useShellNavigation().lang === 'en';
  const [directory, setDirectory] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  return (
    <form className="workspace-registration" onSubmit={async event => {
      event.preventDefault();
      if (busy || !directory.trim()) return;
      setBusy(true);
      setError('');
      try {
        const workspace = await registerWorkspace(studio, directory.trim());
        if (workspace) jumpToTarget({ studioId: studio, workspaceId: workspace.id });
        else setError(en ? 'Registration failed. Check the directory and try again.' : '注册失败，请检查目录并重试。');
      } catch (cause) {
        setError(String(cause));
      } finally {
        setBusy(false);
      }
    }}>
      <h2>{en ? 'Register a workspace' : '注册工作区'}</h2>
      <label>{en ? 'Project directory' : '项目目录'}
        <input required value={directory} onChange={event => setDirectory(event.target.value)}
          placeholder={en ? 'Absolute directory path' : '输入项目目录的绝对路径'} />
      </label>
      {error && <p role="alert">{error}</p>}
      <button className="btn-inst" disabled={busy || !directory.trim()}>
        {en ? 'Open workspace' : '打开工作区'}
      </button>
    </form>
  );
}
