import { describe, expect, it } from 'vitest';
import { browserPoint, browserViewport } from './browserViewport';

describe('координаты встроенного браузера', () => {
  it('переводит координаты уменьшенного кадра в пиксели viewport', () => {
    expect(browserPoint(260, 170, { left: 10, top: 20, width: 500, height: 300 }, 1000, 600)).toEqual({ x: 500, y: 300 });
  });

  it('учитывает прокрутку контейнера и ограничивает края изображения', () => {
    const box = { left: -400, top: -200, width: 1280, height: 800 };
    expect(browserPoint(100, 100, box, 1280, 800)).toEqual({ x: 500, y: 300 });
    expect(browserPoint(880, 600, box, 1280, 800)).toEqual({ x: 1279, y: 799 });
    expect(browserPoint(-500, -300, box, 1280, 800)).toEqual({ x: 0, y: 0 });
  });

  it('использует целые CSS-пиксели и допустимые сервером размеры', () => {
    expect(browserViewport(390.9, 844.7)).toEqual({ width: 390, height: 844 });
    expect(browserViewport(5000, 3000)).toEqual({ width: 3840, height: 2160 });
    expect(browserViewport(0, -1)).toEqual({ width: 1, height: 1 });
  });
});
