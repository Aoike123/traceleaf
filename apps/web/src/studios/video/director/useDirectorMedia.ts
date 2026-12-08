import { useEffect, useState } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type { CompositionDocument, VideoStudioPort } from '../../../contracts/video-studio.ts';
import { parseSrtCues, type DirectorStageProps } from './directorStageModel.ts';
import type { SubtitleCuePreview } from './MonitorLayers.tsx';

interface DirectorMedia {
  resolvedMedia: Record<string, string>;
  subtitleCues: Record<string, SubtitleCuePreview[]>;
}
const emptyMedia: DirectorMedia = { resolvedMedia: {}, subtitleCues: {} };

export function useDirectorMedia(
  sources: CompositionDocument['sources'] | undefined,
  port: VideoStudioPort,
  ctx: StudioSessionCtx,
  loadComposition: DirectorStageProps['onLoadComposition'],
) {
  const scope = JSON.stringify([ctx.workspace_id, ctx.root_path]);
  const [media, setMedia] = useState({ scope, ...emptyMedia });
  useEffect(() => {
    if (!sources) return;
    let current = true;
    async function resolve(source: CompositionDocument['sources'][string]) {
      if (source.kind === 'composition') {
        await loadComposition(source.path);
      } else if (source.kind === 'subtitle') {
        const file = await port.readFile(ctx, source.path);
        const cues = parseSrtCues(file.text);
        if (current) setMedia(prev => {
          const scoped = prev.scope === scope ? prev : emptyMedia;
          return { ...scoped, scope, subtitleCues: { ...scoped.subtitleCues, [source.path]: cues } };
        });
      } else if (['image', 'video', 'audio', 'voice'].includes(source.kind) && 'path' in source) {
        let file = source.path;
        if (source.kind === 'voice') {
          const { doc } = await port.readVoice(ctx, file);
          const audio = doc.audio ?? doc.sentences.find(sentence => sentence.audio?.file)?.audio;
          if (!audio?.file || !current) return;
          file = audio.file;
        }
        const result = await port.resolveMediaUrl(ctx, file);
        if (current && result.ok) setMedia(prev => {
          const scoped = prev.scope === scope ? prev : emptyMedia;
          return { ...scoped, scope, resolvedMedia: { ...scoped.resolvedMedia, [source.path]: result.url } };
        });
      }
    }
    for (const source of Object.values(sources)) void resolve(source).catch(() => {});
    return () => { current = false; };
  }, [sources, scope, port, loadComposition]);
  return media.scope === scope ? media : emptyMedia;
}
