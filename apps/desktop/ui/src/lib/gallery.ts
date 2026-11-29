import type { ToolResult } from '../protocol/types';
import type { FeedItem } from '../state/reducer';
import { fileName, splitAttachments } from './attachments';

type Box = { x: number; y: number; width: number; height: number; bad: boolean; on: boolean };
export type Shot = { path: string; caption: string; width: number; height: number; click?: { x: number; y: number } | null; boxes?: Box[] };

export const isImagePath = (path: string) => /\.(png|jpe?g|webp|gif|bmp|avif)$/i.test(path);
const picture = (path: string, width = 0, height = 0): Shot => ({ path, caption: fileName(path), width, height });
const pathKey = (path: string) => path.replaceAll('\\', '/');

/** Saved composer images, excluding files that are still being uploaded. */
export function attachmentShots(files: { path: string | null; name: string }[]): Shot[] {
  return files.flatMap((file) => file.path && isImagePath(file.name) ? [{ ...picture(file.path), caption: file.name }] : []);
}

function resultShots(result: ToolResult): Shot[] {
  switch (result.kind) {
    case 'images': return result.images.map((im) => picture(im.path, im.width, im.height));
    case 'videos': return result.images.map((im) => picture(im.path, im.width, im.height));
    case 'file': return !result.secret && isImagePath(result.path) ? [picture(result.path)] : [];
    case 'browser':
    case 'app_view': return result.frame_path ? [{ ...picture(result.frame_path, result.width, result.height), caption: result.title || result.url, click: result.click }] : [];
    case 'ui_check': return result.shots.flatMap((shot) => shot.frame_path ? [picture(shot.frame_path, shot.width, shot.height)] : []);
    case 'capture': return result.shots.map((shot) => picture(shot.path, shot.width, shot.height));
    case 'simulator': return result.screenshot ? [picture(result.screenshot)] : [];
    case 'visual': return result.screens.flatMap((screen) => [screen.baseline_path, screen.current_path, screen.diff_path]
      .flatMap((path) => path ? [picture(path, screen.target.width, screen.target.height)] : []));
    default: return [];
  }
}

/** Images in conversation order, followed by queued/draft images. A file appears once. */
export function sessionGallery(items: FeedItem[], queued: { text: string }[], extra: Shot[]): Shot[] {
  const shots = new Map<string, Shot>();
  const add = (shot: Shot) => {
    const key = pathKey(shot.path), before = shots.get(key);
    shots.set(key, { ...before, ...shot, width: shot.width || before?.width || 0, height: shot.height || before?.height || 0 });
  };
  const attachments = (text: string) => attachmentShots(splitAttachments(text).files.map((path) => ({ path, name: fileName(path) }))).forEach(add);
  for (const item of items) {
    if (item.type === 'user') attachments(item.text);
    if (item.type === 'tools') for (const call of item.calls) {
      if (call.result && !call.is_error) resultShots(call.result).forEach(add);
    }
  }
  queued.forEach((message) => attachments(message.text));
  extra.forEach(add);
  return [...shots.values()];
}

/** Select by path so new streamed images do not change the image being viewed. */
export function galleryIndex(shots: Shot[], path: string): number {
  return Math.max(0, shots.findIndex((shot) => pathKey(shot.path) === pathKey(path)));
}
