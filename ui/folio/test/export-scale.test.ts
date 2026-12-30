import { describe, expect, it } from "vitest";
import { exportHtml, exportMarkdown } from "../src/export";
import { mockSessions } from "../src/data/mockSessions";
import type { Message, NormalizedSession } from "../src/types";

function scaleSession(count: number): NormalizedSession {
  const base = mockSessions.refactor.session;
  const messages: Message[] = [];
  for (let seq = 1; seq <= count; seq += 1) {
    messages.push({
      session_id: base.id,
      seq,
      role: seq % 2 ? "user" : "assistant",
      text: `scale message ${seq}: a short but realistic line of transcript text for memory measurement.`,
      at: null,
    });
  }
  return {
    session: { ...base, turns: count },
    messages,
    toolCalls: [],
  };
}

function memoryRss(): number {
  return process.memoryUsage().rss;
}

function collectGarbage() {
  (globalThis as { gc?: () => void }).gc?.();
}

function measure<T>(make: () => T): { ms: number; rssBefore: number; rssAfter: number; value: T } {
  collectGarbage();
  const rssBefore = memoryRss();
  const started = performance.now();
  const value = make();
  const ms = performance.now() - started;
  const rssAfter = memoryRss();
  return { ms, rssBefore, rssAfter, value };
}

const scaleIt = process.env.EXPORT_SCALE === "1" ? it : it.skip;

describe("export scale measurement", () => {
  scaleIt("measures Markdown and HTML generation for 60,000 messages", () => {
    const source = scaleSession(60_000);
    const markdown = measure(() => exportMarkdown(source, { redact: false }));
    expect(markdown.value).toContain("scale message 60000");
    const html = measure(() => exportHtml(source, { redact: false }));
    expect(html.value).toContain("scale message 60000");
    const report = {
      messages: 60_000,
      markdown: {
        ms: Math.round(markdown.ms),
        bytes: markdown.value.length,
        rssBeforeMB: Math.round(markdown.rssBefore / 1024 / 1024),
        rssAfterMB: Math.round(markdown.rssAfter / 1024 / 1024),
      },
      html: {
        ms: Math.round(html.ms),
        bytes: html.value.length,
        rssBeforeMB: Math.round(html.rssBefore / 1024 / 1024),
        rssAfterMB: Math.round(html.rssAfter / 1024 / 1024),
      },
    };
    console.log(`EXPORT_SCALE_MEASUREMENT ${JSON.stringify(report)}`);
  }, 180_000);
});
