export function wheelZoom(scale: number, deltaY: number, deltaMode = 0): number {
  if (!Number.isFinite(deltaY)) return scale;
  const pixels = deltaY * (deltaMode === 1 ? 16 : deltaMode === 2 ? 800 : 1);
  return Math.min(4, Math.max(0.25, scale * Math.exp(-pixels / 400)));
}
