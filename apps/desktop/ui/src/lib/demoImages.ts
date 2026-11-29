// Pictures the demo registers by path, so the screenshots need no files on disk. Kept apart
// from files.ts, which imports the transport, so the demo can register them while loading.
export const demoImages = new Map<string, string>();

export function demoImage(path: string, url: string) {
  demoImages.set(path, url);
}
