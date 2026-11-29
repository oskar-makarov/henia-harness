export function browserViewport(width: number, height: number) {
  return {
    width: Math.max(1, Math.min(3840, Math.floor(width) || 1)),
    height: Math.max(1, Math.min(2160, Math.floor(height) || 1)),
  };
}

export function browserPoint(clientX: number, clientY: number, box: { left: number; top: number; width: number; height: number }, width: number, height: number) {
  return {
    x: Math.max(0, Math.min(width - 1, Math.floor((clientX - box.left) * width / box.width))),
    y: Math.max(0, Math.min(height - 1, Math.floor((clientY - box.top) * height / box.height))),
  };
}
