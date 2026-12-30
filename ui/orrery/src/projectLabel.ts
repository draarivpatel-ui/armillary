import type { OrrerySun } from './types';

export const PROJECT_NAME_FONT = '600 13px "Cormorant Garamond", Cormorant, Georgia, serif';
export const PROJECT_NAME_SPACING = 1.6;

const wideGlyph = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Extended_Pictographic}\p{Regional_Indicator}\u3000-\u303f\uff01-\uff60\uffe0-\uffe6]/u;
const graphemes = typeof Intl.Segmenter === 'function' ? new Intl.Segmenter() : undefined;

function projectNameGraphemes(text: string): string[] {
  return graphemes
    ? Array.from(graphemes.segment(text), ({ segment }) => segment)
    : Array.from(text);
}

export function estimateProjectNameWidth(text: string): number {
  return projectNameGraphemes(text).reduce((width, glyph) => width + (wideGlyph.test(glyph) ? 13 + PROJECT_NAME_SPACING : 8.2), 0);
}

export function getProjectNameDisplay(sun: OrrerySun): string {
  return sun.projectNameDisplay ?? sun.project.name.toUpperCase();
}

export function getProjectNameWidth(sun: OrrerySun): number {
  const display = getProjectNameDisplay(sun);
  if (display.length === 0) return 0;
  return sun.projectNameWidth ?? estimateProjectNameWidth(display);
}

export function getProjectNameFullWidth(sun: OrrerySun): number {
  return sun.projectNameFullWidth ?? estimateProjectNameWidth(sun.project.name.toUpperCase());
}

export function truncateProjectName(
  text: string,
  targetWidth: number,
  measure: (text: string) => number,
): { text: string; width: number } {
  const fullWidth = measure(text);
  if (fullWidth <= targetWidth) return { text, width: fullWidth };
  if (targetWidth <= 0) return { text: '', width: 0 };

  const glyphs = projectNameGraphemes(text);
  let low = 0;
  let high = glyphs.length;
  let best = '';
  let bestWidth = 0;
  while (low <= high) {
    const mid = Math.floor((low + high) / 2);
    const candidate = glyphs.slice(0, mid).join('') + '...';
    const width = measure(candidate);
    if (width <= targetWidth) {
      best = candidate;
      bestWidth = width;
      low = mid + 1;
    } else {
      high = mid - 1;
    }
  }
  return best ? { text: best, width: bestWidth } : { text: '', width: 0 };
}

/** One canvas measurement for each displayed name until the font set changes. */
export function projectNameMeasurements(ctx: CanvasRenderingContext2D) {
  const widths = new Map<string, number>();
  return {
    measure(text: string): number {
      const cached = widths.get(text);
      if (cached !== undefined) return cached;
      ctx.save();
      ctx.font = PROJECT_NAME_FONT;
      if ('letterSpacing' in ctx) ctx.letterSpacing = `${PROJECT_NAME_SPACING}px`;
      const measured = ctx.measureText?.(text)?.width;
      ctx.restore();
      const width = Number.isFinite(measured) && measured >= 0 ? measured : estimateProjectNameWidth(text);
      widths.set(text, width);
      return width;
    },
    clear: () => widths.clear(),
  };
}
