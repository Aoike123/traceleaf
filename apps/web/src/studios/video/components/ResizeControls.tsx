import { useCallback, useState } from 'react';
import { PortalDialog } from './OverlayPortal.tsx';

interface ResizeControlsProps<T extends string> {
  label: string;
  directions: ReadonlyArray<readonly [T, string]>;
  onStep: (direction: T, amount: number) => void;
}

export function ResizeControls<T extends string>({ label, directions, onStep }: ResizeControlsProps<T>) {
  const [open, setOpen] = useState(false);
  const close = useCallback(() => setOpen(false), []);
  return <>
    <button type="button" className="vw-btn" aria-label={label} aria-haspopup="dialog"
      onClick={() => setOpen(true)}>尺寸</button>
    <PortalDialog open={open} title={label} onClose={close}>
      {directions.map(([dir, name]) => (
        <div key={dir} style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <span style={{ flex: 1 }}>{name}</span>
          <button type="button" className="vw-btn" aria-label={`缩小${name}`}
            onClick={() => onStep(dir, -16)}>−</button>
          <button type="button" className="vw-btn" aria-label={`增大${name}`}
            onClick={() => onStep(dir, 16)}>+</button>
        </div>
      ))}
    </PortalDialog>
  </>;
}
