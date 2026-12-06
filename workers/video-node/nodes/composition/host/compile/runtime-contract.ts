export const ALLOWED_RUNTIME_PACKAGES = [
  'react',
  'react/jsx-runtime',
  'remotion',
  '@remotion/motion-blur',
] as const;

export const ALLOWED_RUNTIME_PACKAGE_SET: ReadonlySet<string> = new Set(ALLOWED_RUNTIME_PACKAGES);

export const ALLOWED_REMOTION_APIS = [
  'AbsoluteFill',
  'Sequence',
  'useCurrentFrame',
  'useVideoConfig',
  'interpolate',
  'spring',
  'Easing',
  'Img',
  'Video',
  'Audio',
  'Loop',
  'random',
] as const;

export const ALLOWED_MOTION_BLUR_APIS = ['CameraMotionBlur'] as const;

export const MISSING_RUNTIME_HINT = `仅允许导入 ${ALLOWED_RUNTIME_PACKAGES.join('、')}（@remotion/motion-blur 仅导出 CameraMotionBlur）及项目相对路径（./*、../*）；禁止 staticFile()、fetch() 与第三方 npm 包。详情请先调用 vw_composition_read({ view: 'runtime' })。`;

export const RUNTIME_TEMPLATE_TSX = `import React from 'react';
import { AbsoluteFill, interpolate, spring, useCurrentFrame, useVideoConfig } from 'remotion';
import { CameraMotionBlur } from '@remotion/motion-blur';

export const exposedParams = [
  {key:'title',label:'主标题',type:'string',defaultValue:'开场标题'},
  {key:'accentColor',label:'强调色',type:'color',defaultValue:'#38bdf8'},
  {key:'lift',label:'位移',type:'number',defaultValue:40,min:0,max:160,step:4},
];

function AnimatedTitle(props: Record<string, unknown>) {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const title = typeof props.title === 'string' ? props.title : '开场标题';
  const color = typeof props.accentColor === 'string' ? props.accentColor : '#38bdf8';
  const lift = typeof props.lift === 'number' ? props.lift : 40;
  const p = spring({ frame, fps, config: { damping: 16, stiffness: 140 } });
  const opacity = interpolate(frame, [0, 12], [0, 1], { extrapolateRight: 'clamp' });
  const y = interpolate(p, [0, 1], [lift, 0]);
  return (
    <AbsoluteFill style={{ justifyContent: 'center', alignItems: 'center' }}>
      <div style={{ opacity, transform: \`translateY(\${y}px)\`, maxWidth: '78%', color, fontSize: 56, textAlign: 'center' }}>{title}</div>
    </AbsoluteFill>
  );
}

export default function TitleCard(props: Record<string, unknown>) {
  return (
    <CameraMotionBlur shutterAngle={120} samples={4}>
      <AnimatedTitle {...props} />
    </CameraMotionBlur>
  );
}`;

export function buildRuntimeContractText(): string {
  return [
    '# TSX 沙盒运行时契约',
    `- 允许包: ${ALLOWED_RUNTIME_PACKAGES.join(', ')}`,
    `- remotion: ${ALLOWED_REMOTION_APIS.join(', ')}`,
    `- @remotion/motion-blur: ${ALLOWED_MOTION_BLUR_APIS.join(', ')} (samples 1..64, shutterAngle 0..360)`,
    '- 相对导入 (./*, ../*): .ts/.tsx/.js/.jsx/.mjs/.json/.glsl/.vert/.frag/.wgsl 与媒体/字体 (data:/blob:)',
    '- 禁区 (connect-src none): 禁用 staticFile(), fetch(), Worker, 外部 URL, 第三方 npm, Node 模块, 动态 import/require',
    '- 组件/时钟: export default (props) => ReactNode; 在 <Remotion.Freeze> 运行, useCurrentFrame()=局部帧, useVideoConfig()={width,height,fps,durationInFrames}',
    '- 公开参数: export const exposedParams=[...] 或 // @vw-param <key> <label> <type> [default] [min] [max] [step]',
    '- 建议 <=3KB (约80-100行) 拆分模块; 改既有代码先 view="source" 再用 files[].edits',
    '```tsx',
    RUNTIME_TEMPLATE_TSX.trimEnd(),
    '```',
  ].join('\n');
}
