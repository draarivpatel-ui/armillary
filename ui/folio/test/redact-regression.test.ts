import { describe, expect, it } from "vitest";
import { redact } from "../src/redact";
import { exportHtml, exportMarkdown } from "../src/export";
import { mockSessions } from "../src/data/mockSessions";

const OLD_UNIX_PATH = /(?:\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'`,;:)]+)/g;

const OLD_PATTERNS = [
  /\bBearer\s+[A-Za-z0-9._~+/-]+=*\s*[A-Za-z0-9._~+/=-]{8,}/g,
  /\b(?:api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password)\b\s*[:=]\s*["']?[A-Za-z0-9._~+/=-]*["']?/gi,
  /\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}/g,
  /\b(AKIA|ASIA|SA)[0-9A-Z]{16,}\b/g,
  /\bgh[pousr]_[A-Za-z0-9]{20,}\b/g,
  /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/g,
  /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g,
  /(?:[A-Za-z]:\\(?:[^\\/:*?"<>|\s]+\\?)+)/g,
  /(?:\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'`,;:)]+)/g,
  /(?:~\/[^\s"'`,;:)]+)/g,
];
const OLD_MATCHER = new RegExp(OLD_PATTERNS.map((pattern) => `(${pattern.source})`).join("|"), "gi");

function oldLabelFor(text: string): "path" | "email" | "key" | "token" {
  if (/@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/.test(text) && !text.startsWith("/")) {
    const atIndex = text.lastIndexOf("@");
    const local = text.slice(0, atIndex);
    if (/^[A-Za-z0-9._%+-]+$/.test(local)) return "email";
  }
  if (/^(?:[A-Za-z]:\\|\/(?:Users|home|var|opt|private|mnt|Volumes)\/|~\/)/.test(text)) return "path";
  if (/^Bearer\b/i.test(text)) return "token";
  return "key";
}

function oldRedact(text: string): string {
  return text.replace(OLD_MATCHER, (matched) => {
    const label = oldLabelFor(matched);
    if (label === "key") {
      const pair = /^(\s*(?:[A-Za-z0-9_-]+\s*[:=]\s*))(.*)$/s.exec(matched);
      if (pair) return `${pair[1]}[masked key]`;
    }
    if (label === "token") return "[masked token]";
    return label === "path" ? "[masked path]" : "[masked email]";
  });
}

function maskedCount(text: string, label = "[masked path]"): number {
  return text.split(label).length - 1;
}

function madeUpLines(): string[] {
  const lines: string[] = [];
  const roots = ["Users/anna", "home/anna", "var/private-anna", "opt/anna", "private/var-anna", "mnt/anna", "Volumes/anna"];
  for (let i = 0; i < 250; i += 1) {
    const root = roots[i % roots.length];
    const path = `/${root}/work/ledger-${i}.sqlite`;
    const other = `/tmp/other-${i}/file.txt`;
    lines.push(`cwd=${path} cat ledger`);
    lines.push(`PATH=/usr/bin:${path}:/usr/local/bin`);
    lines.push(`run-import 2>${path}`);
    lines.push(`tool --out=${path} --format json`);
    lines.push(`{"file":"${path}","line":${i}}`);
    lines.push(`at readLedger (${path}:42:13)`);
    lines.push(`diff a${path} b${path}`);
    lines.push(`file://${path} and vscode://file${path}`);
    lines.push(`glob *${path}* plus ${other}`);
    lines.push(`see https://example.com${other} on 2026/12/30, not C:\\Users\\anna\\file-${i}.txt`);
  }
  return lines;
}

describe("the original embedded path rule", () => {
  it("still masks old-root paths after punctuation and inside other schemes", () => {
    const lines = [
      "cwd=/Users/anna/work/x",
      "file:///Users/anna/a.txt",
      "PATH=/usr/bin:/Users/anna/bin",
      "2>/Users/anna/log",
      "--out=/Users/anna/x",
      "vscode://file/Users/anna/x",
      "*/Users/anna/x*",
      "diff a/Users/anna/x",
    ];
    for (const line of lines) {
      expect(redact(line), line).not.toContain("/Users/anna");
    }
  });

  it("never leaves visible anything the original redact() masked in generated text", () => {
    const lines = madeUpLines();
    expect(lines.length).toBeGreaterThanOrEqual(2000);
    for (const line of lines) {
      const before = oldRedact(line);
      const after = redact(line);
      expect(maskedCount(after), line).toBeGreaterThanOrEqual(maskedCount(before));
      for (const match of line.matchAll(OLD_UNIX_PATH)) {
        expect(after, `${line}\nstill shows ${match[0]}`).not.toContain(match[0]);
      }
    }
  });

  it("masks the session's own project root exactly before pattern redaction", () => {
    const root = "/Users/anna/My Project";
    const session = {
      ...mockSessions.refactor,
      session: {
        ...mockSessions.refactor.session,
        agent_id: "codex-cli",
        project_root: root,
        title: `Work in ${root}`,
      },
      messages: [
        {
          session_id: mockSessions.refactor.session.id,
          seq: 1,
          role: "assistant" as const,
          text: `Read ${root}/x and then ${root} itself.`,
          at: null,
        },
      ],
      toolCalls: [
        {
          session_id: mockSessions.refactor.session.id,
          seq: 1,
          name: "read_file",
          input_summary: `${root}/src/index.ts`,
          result_summary: "done",
          files: [`${root}/src/index.ts`],
        },
      ],
    };
    for (const out of [exportMarkdown(session, { redact: true }), exportHtml(session, { redact: true })]) {
      expect(out).not.toContain(root);
      expect(out).not.toContain("My Project");
      expect(out).not.toContain(" Project");
      expect(out).not.toContain("Project/x");
    }
  });
});
