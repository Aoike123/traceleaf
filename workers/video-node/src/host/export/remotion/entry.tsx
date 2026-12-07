import type { CSSProperties } from 'react';
import {
  AbsoluteFill,
  Audio,
  Composition,
  Img,
  OffthreadVideo,
  Sequence,
  getInputProps,
  registerRoot,
  useCurrentFrame,
  useVideoConfig,
} from 'remotion';
import type {
  Composition as Document,
  CompositionLayer,
} from '../../../../nodes/composition/shared/document.ts';
import { compositionFrames } from '../../../../nodes/composition/shared/clock.ts';
import { evaluateLayerTransition } from '../../../../nodes/composition/shared/transitions.ts';
import { documentCompositionId } from '../../../protocol.ts';

type Props = { composition: Document; assets?: Record<string, string> };
const fit: CSSProperties = { width: '100%', height: '100%', objectFit: 'contain' };
const defaultDocument: Document = {
  version: 1,
  id: 'main',
  name: 'Main',
  width: 1920,
  height: 1080,
  fps: 30,
  duration: 1,
  layers: [],
  tracks: [],
  sources: {},
};

function Layer({
  layer,
  composition,
  assets,
  muted,
}: Props & { layer: CompositionLayer; muted: boolean }) {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const source = layer.source && composition.sources[layer.source];
  const tr = layer.transform;
  const fx = evaluateLayerTransition(layer, frame / fps);
  const style: CSSProperties = {
    alignItems: 'center',
    justifyContent: 'center',
    opacity: (tr?.opacity ?? 1) * fx.opacityMultiplier,
    clipPath: fx.clipPath ?? undefined,
    transform: `translate(${tr?.x ?? 0}px, ${tr?.y ?? 0}px) translate(${fx.translateXRatio * 100}%, ${fx.translateYRatio * 100}%) rotate(${tr?.rotation ?? 0}deg) scale(${(tr?.scaleX ?? 1) * fx.scaleMultiplier}, ${(tr?.scaleY ?? 1) * fx.scaleMultiplier})`,
  };
  let content;
  if (layer.children) {
    content = (
      <Layers layers={layer.children} composition={composition} assets={assets} muted={muted} />
    );
  } else if (source) {
    if (source.kind === 'text') {
      content = <span style={source.style}>{source.text}</span>;
    } else if (source.kind === 'composition' || source.kind === 'code') {
      throw new Error(`Source "${source.path}" requires a custom Remotion entry`);
    } else {
      const src = assets?.[source.path];
      if (!src)
        throw new Error(
          `Default Remotion entry cannot render ${source.kind} source "${source.path}"`,
        );
      const media = {
        src,
        muted,
        volume: layer.audio?.volume ?? 1,
        trimBefore: Math.round((layer.time.in ?? 0) * fps),
        playbackRate: layer.time.rate ?? 1,
      };
      if (source.kind === 'image') content = <Img src={src} style={fit} />;
      else if (source.kind === 'video') content = <OffthreadVideo {...media} style={fit} />;
      else if (source.kind === 'audio') content = <Audio {...media} />;
    }
  }
  return (
    <AbsoluteFill style={style}>
      {content}
      {fx.flashOpacity > 0 && (
        <AbsoluteFill style={{ backgroundColor: 'white', opacity: fx.flashOpacity }} />
      )}
    </AbsoluteFill>
  );
}

function Layers({
  layers,
  composition,
  assets,
  muted,
}: Props & { layers: CompositionLayer[]; muted: boolean }) {
  const { fps } = useVideoConfig();
  const tracks = new Map(composition.tracks?.map((track) => [track.id, track]));
  const solo = composition.tracks?.some((track) => track.solo);
  return (
    <>
      {layers.map((layer) => {
        const track = layer.trackId ? tracks.get(layer.trackId) : undefined;
        if (layer.hidden || track?.hidden) return null;
        const from = Math.ceil(layer.time.start * fps);
        const end = Math.ceil((layer.time.start + layer.time.duration) * fps);
        if (end <= from) return null;
        return (
          <Sequence key={layer.id} from={from} durationInFrames={end - from}>
            <Layer
              layer={layer}
              composition={composition}
              assets={assets}
              muted={Boolean(muted || layer.audio?.muted || track?.muted || (solo && !track?.solo))}
            />
          </Sequence>
        );
      })}
    </>
  );
}

function Timeline(props: Props) {
  return (
    <AbsoluteFill style={{ backgroundColor: 'black', color: 'white' }}>
      <Layers {...props} layers={props.composition.layers} muted={false} />
    </AbsoluteFill>
  );
}

function Root() {
  const { composition } = getInputProps<Partial<Props>>();
  return (
    <Composition
      id={documentCompositionId(composition?.name)}
      component={Timeline}
      defaultProps={{ composition: defaultDocument }}
      calculateMetadata={({ props: { composition } }) => ({
        width: composition.width,
        height: composition.height,
        fps: composition.fps,
        durationInFrames: compositionFrames(composition),
      })}
    />
  );
}

registerRoot(Root);
