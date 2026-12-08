import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App.tsx';
import './design/tokens.css';
import './design/base.css';
import './design/shell.css';
import './design/shell-inspectors.css';
import './design/composer.css';
import './design/shell-overlays.css';
import './design/stages.css';
import './design/stage-preferences.css';
import './design/stage-forms.css';
import './design/studios.css';
import './design/telemetry.css';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
