export interface ActionBarObstacle {
  left: number;
  right: number;
  top: number;
  bottom: number;
  height?: number;
}

export interface ActionBarPlacementInput {
  stageRect: { left: number; top: number; width: number; height: number };
  barWidth: number;
  barHeight: number;
  viewport: { x: number; y: number; k: number };
  node: { x: number; y: number; w: number; h: number };
  obstacles: readonly ActionBarObstacle[];
  gap?: number;
}

export interface ActionBarPlacementResult {
  left: number;
  top: number | undefined;
  docked: boolean;
}

export function computeActionBarPlacement({
  stageRect,
  barWidth,
  barHeight,
  viewport,
  node,
  obstacles,
  gap = 8,
}: ActionBarPlacementInput): ActionBarPlacementResult {
  const center = viewport.x + (node.x + node.w / 2) * viewport.k;
  const left = Math.max(gap, Math.min(stageRect.width - barWidth - gap, center - barWidth / 2));
  // Reserve the body as well as its measured handles, including the gaps between them.
  const nodeLeft = stageRect.left + viewport.x + node.x * viewport.k;
  const nodeTop = stageRect.top + viewport.y + node.y * viewport.k;
  const bounds = [...obstacles, {
    left: nodeLeft, right: nodeLeft + node.w * viewport.k,
    top: nodeTop, bottom: nodeTop + node.h * viewport.k,
  }].filter(
    (label) =>
      (label.height ?? label.bottom - label.top) > 0 &&
      label.right > stageRect.left + left - gap &&
      label.left < stageRect.left + left + barWidth + gap,
  );
  const availableHeight = stageRect.height;
  const maxTop = availableHeight - barHeight - gap;
  if (maxTop < gap) {
    return { left, top: undefined, docked: true };
  }
  const preferred = Math.min(maxTop, viewport.y + node.y * viewport.k - barHeight - gap);
  const candidates = [
    preferred,
    ...bounds
      .map((label) => label.top - stageRect.top - barHeight - gap)
      .sort((a, b) => b - a)
      .filter((y) => y < preferred),
    Math.max(gap, viewport.y + (node.y + node.h) * viewport.k + gap),
    gap,
    ...bounds.map((label) => label.bottom - stageRect.top + gap).sort((a, b) => a - b),
  ].filter((y) => y >= gap && y <= maxTop);

  const top = candidates.find((y) =>
    bounds.every(
      (label) =>
        y + barHeight <= label.top - stageRect.top - gap || y >= label.bottom - stageRect.top + gap,
    ),
  );
  return {
    left,
    top,
    docked: top === undefined,
  };
}
