import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../src/', import.meta.url));
const related: Record<string, string[]> = {
  'design/video-canvas.css': ['video-studio-frame.css', 'video-canvas-nodes.css', 'video-canvas-controls.css'],
  'design/telemetry.css': ['telemetry-panes.css', 'telemetry-history.css'],
  'design/video-director.css': ['video-monitor.css'],
  'studios/video/director/MultiTrackTimeline.tsx': ['useTimelineGestures.ts', 'TimelineShortClips.tsx', 'TimelineTrackHeader.tsx'],
  'design/shell.css': ['shell-inspectors.css', 'composer.css', 'shell-overlays.css'],
  'design/stages.css': ['stage-preferences.css', 'stage-forms.css'],
  'shell/Composer.tsx': ['ComposerPopover.tsx', 'useComposerControls.ts', 'useComposerState.ts', 'composerTypes.ts'],
  'app/contexts/ShellNavigationContext.tsx': ['useShellNavigationState.ts', 'shellNavigationTypes.tsx'],
  'studios/code/CodeStudioStage.tsx': ['CodeBranchRail.tsx'],
  'studios/video/VideoStudioStage.tsx': ['VideoSaveConflict.tsx'],
  'stages/assets/AssetHubStage.tsx': ['useAssetCatalog.ts'],
};

export function readWorkbenchSource(file: string) {
  const members = [file, ...(related[file] ?? []).map(name => path.join(path.dirname(file), name))];
  return members.map(member => fs.readFileSync(path.join(root, member), 'utf8')).join('\n');
}
