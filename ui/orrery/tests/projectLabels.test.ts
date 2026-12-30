import { describe, expect, it, vi } from 'vitest';
import { computeLayout, getPlaqueRect } from '../src/layout';
import { rectsOverlap } from '../src/collision';
import { Orrery } from '../src/orrery';
import { hitTest } from '../src/hitTest';
import { renderOrrery } from '../src/renderer';
import { getPalette } from '../src/colors';
import type { OrrerySun } from '../src/types';
import { createRecordingCanvas, PROJECT } from './helpers';

const wide = { ...PROJECT, name: '\u65e5'.repeat(20) };
const narrow = { id: 'p2', name: 'i'.repeat(20), root: '/narrow' };
const emoji = { ...wide, name: '\u{1f680}'.repeat(20) };
const viewport = { width: 1200, height: 800, seed: 42 };

describe('project name plaques', () => {
  it('accounts for CJK and emoji once per displayed character without a canvas', () => {
    const { suns } = computeLayout([wide, narrow], [], viewport);
    const [big, small] = suns.map(getPlaqueRect);
    const emojiLayout = computeLayout([emoji], [], viewport);
    expect(big.width).toBeGreaterThan(260);
    expect(getPlaqueRect(emojiLayout.suns[0]).width).toBe(big.width);
    expect(small.width).toBeLessThan(big.width);
    expect(rectsOverlap(big, small)).toBe(false);
  });

  it('reuses measured widths across frames and refreshes them without moving the suns', () => {
    const { canvas } = createRecordingCanvas();
    const ctx = canvas.getContext('2d')!;
    const fonts = new EventTarget();
    Object.defineProperty(canvas, 'ownerDocument', { value: { fonts } });
    let fontLoaded = false;
    const measureText = vi.fn((text: string) => ({
      width: text === wide.name ? (fontLoaded ? 301 : 270) : 78,
    }));
    const measured = new Proxy(ctx, {
      get(target, key) {
        return key === 'measureText' ? measureText : Reflect.get(target, key);
      },
    });
    vi.spyOn(canvas, 'getContext').mockReturnValue(measured);
    const orrery = new Orrery(canvas, { ...viewport, paused: true });
    const positions = () => orrery.getLayout().suns.map(({ x, y }) => [x, y]);
    const widths = () => orrery.getLayout().suns.map((sun) => getPlaqueRect(sun).width);
    try {
      orrery.setData([wide, narrow], []);
      const initial = positions();
      expect(widths()).toEqual([292, 100]);
      orrery.renderAt(10);
      orrery.renderAt(20);
      expect(measureText.mock.calls.filter(([text]) => text === wide.name)).toHaveLength(1);
      fontLoaded = true;
      fonts.dispatchEvent(new Event('loadingdone'));
      orrery.renderAt(30);
      expect(widths()).toEqual([323, 100]);
      expect(positions()).toEqual(initial);
      expect(measureText.mock.calls.filter(([text]) => text === wide.name)).toHaveLength(2);
    } finally {
      orrery.destroy();
    }
  });
});

const crowdedNames = [
  '中文项目天气观测站超长长长长长长',
  'armillary-observatory-release-candidate-long',
  '日本語プロジェクト観測ダッシュボード超長長長',
  'arm010-copy',
  '한국어프로젝트관측대시보드매우길게길게길게',
  'aurora-docs',
  'skyline-weather',
  'nexus-gateway',
  'vortex-pipeline',
];

function crowdedProjects() {
  return crowdedNames.map((name, index) => ({
    id: `crowded-${index}`,
    name,
    root: `/crowded/${index}`,
  }));
}

function textRecorder() {
  const texts: string[] = [];
  const ctx = new Proxy({} as Record<string, unknown>, {
    get(_target, prop) {
      const name = String(prop);
      if (name === 'measureText') return (text: string) => ({ width: text.length * 6 });
      if (name === 'fillText') return (text: string) => texts.push(text);
      if (name === 'createRadialGradient' || name === 'createLinearGradient') return () => ({ addColorStop: () => {} });
      return () => {};
    },
    set() { return true; },
  }) as unknown as CanvasRenderingContext2D;
  return { ctx, texts };
}

describe('crowded project names', () => {
  it.each([1200, 1000, 800])('keeps nine long project names apart at width %i', (width) => {
    const { suns } = computeLayout(crowdedProjects(), [], { width, height: 600, seed: 42 });
    const overlapping: Array<[string, string]> = [];
    for (let a = 0; a < suns.length; a++) {
      for (let b = a + 1; b < suns.length; b++) {
        if (rectsOverlap(getPlaqueRect(suns[a]), getPlaqueRect(suns[b]))) {
          overlapping.push([suns[a].project.name, suns[b].project.name]);
        }
      }
    }
    expect(overlapping).toEqual([]);
  });

  it('shortens a crowded name with an ellipsis without moving its sun', () => {
    const layout = computeLayout(crowdedProjects(), [], { width: 800, height: 600, seed: 42 });
    const fitted = layout.suns as Array<(typeof layout.suns)[number] & { projectNameDisplay?: string }>;
    expect(fitted.some((sun) => sun.projectNameDisplay?.endsWith('...'))).toBe(true);
    expect(layout.suns.map((sun) => [sun.x, sun.y])).toEqual(
      computeLayout(crowdedProjects().map((project) => ({ ...project, name: 'short' })), [], { width: 800, height: 600, seed: 42 }).suns.map((sun) => [sun.x, sun.y])
    );
  });

  it('shortens neighbours before shortening a squeezed name past them', () => {
    const { suns } = computeLayout(crowdedProjects(), [], { width: 700, height: 480, seed: 42 });
    const overlapping: Array<[string, string]> = [];
    for (let a = 0; a < suns.length; a++) {
      for (let b = a + 1; b < suns.length; b++) {
        if (rectsOverlap(getPlaqueRect(suns[a]), getPlaqueRect(suns[b]))) {
          overlapping.push([suns[a].project.name, suns[b].project.name]);
        }
      }
    }
    expect(overlapping).toEqual([]);
    const squeezed = suns[6];
    expect(squeezed.project.name).toBe('skyline-weather');
    expect(squeezed.projectNameDisplay).toBeTruthy();
    expect(squeezed.projectNameDisplay?.endsWith('...')).toBe(true);
    const neighbour = suns[4];
    expect(neighbour.projectNameDisplay).toBeTruthy();
    expect(neighbour.projectNameDisplay).not.toBe(neighbour.project.name.toUpperCase());
  });

  it('finds a sun under its project name', () => {
    const layout = computeLayout(crowdedProjects(), [], { width: 1000, height: 600, seed: 42 });
    const sun = layout.suns[0];
    const plaque = getPlaqueRect(sun);
    const hit = hitTest(plaque.x + plaque.width / 2, plaque.y + plaque.height / 2, layout);
    expect(hit?.type).toBe('sun');
    expect(hit?.sun?.id).toBe(sun.id);
  });

  it('finds the sun itself before a neighbouring name that lies over it', () => {
    const project = (id: string) => ({ id, name: 'a-rather-long-name', root: `/${id}` });
    const named: OrrerySun = { id: 'named', project: project('a'), x: 300, y: 240, radius: 22 };
    const plaque = getPlaqueRect(named);
    const edge = { x: plaque.x + plaque.width - 4, y: plaque.y + plaque.height / 2 };
    const covered: OrrerySun = { id: 'covered', project: project('b'), x: edge.x, y: edge.y, radius: 22 };
    expect(hitTest(edge.x, edge.y, { suns: [named, covered], planets: [] })?.sun?.id).toBe('covered');
  });

  it('draws the fitted name and reveals the full name only while hovered', () => {
    const full = '日本語プロジェクト観測ダッシュボード超長長長';
    const display = '日本語プロジェクト...';
    const sun = {
      id: 'sun-crowded',
      project: { id: 'crowded', name: full, root: '/crowded' },
      x: 300,
      y: 240,
      radius: 22,
      projectNameDisplay: display,
      projectNameWidth: display.length * 6,
      projectNameFullWidth: full.length * 6,
    } as OrrerySun & { projectNameDisplay: string; projectNameWidth: number; projectNameFullWidth: number };
    const render = (hovered: boolean) => {
      const rec = textRecorder();
      renderOrrery({
        ctx: rec.ctx,
        width: 800,
        height: 600,
        dpr: 1,
        theme: 'dark',
        palette: getPalette('dark'),
        layout: { suns: [sun], planets: [] },
        hoveredPlanet: null,
        hoveredSun: hovered ? sun : null,
        focusedPlanet: null,
        timestamp: 0,
      });
      return rec.texts;
    };
    const plain = render(false);
    expect(plain).toContain(display);
    expect(plain).not.toContain(full);
    expect(render(true)).toContain(full);
  });

});
