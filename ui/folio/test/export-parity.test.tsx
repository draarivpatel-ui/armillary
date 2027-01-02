import { describe, expect, it, vi } from "vitest";
import { version as reactVersion } from "react";
import { version as reactDomVersion } from "react-dom";
import { renderToStaticMarkup } from "react-dom/server";
import { act, render, screen, waitFor } from "@testing-library/react";
import { buildBlocks, type MarginalNote } from "../src/blockify";
import { Marginalia } from "../src/components/Marginalia";
import { Row } from "../src/components/Row";
import { EMPTY_FIND } from "../src/find";
import { exportHtml, exportHtmlAsync, formatDuration, modelLabel, titleLabel, tokensLabel, type ExportOptions } from "../src/export";
import { Folio } from "../src/Folio";
import { REDACTED, redact } from "../src/redact";
import { FOLIO_CSS } from "../src/styles/stylesheet";
import type { Message, MessageRole, NormalizedSession, Session, ToolCall } from "../src/types";
import { mockSessions } from "../src/data/mockSessions";
import { user } from "./helpers";

const CONTENT_SECURITY_POLICY =
  "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'";

type Redactor = (text: string) => string;

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function redactMessage(message: Message, redactText: Redactor): Message {
  return { ...message, text: redactText(message.text) };
}

function redactToolCall(call: ToolCall, redactText: Redactor): ToolCall {
  return {
    ...call,
    name: redactText(call.name),
    input_summary: redactText(call.input_summary),
    result_summary: redactText(call.result_summary),
    resultMarkdown: call.resultMarkdown ? redactText(call.resultMarkdown) : call.resultMarkdown,
    files: call.files.map(redactText),
    error: call.error ? redactText(call.error) : call.error,
    text: call.text ? redactText(call.text) : call.text,
    items: call.items?.map((item) => ({ ...item, text: redactText(item.text) })),
    edits: call.edits?.map((edit) => ({
      ...edit,
      path: redactText(edit.path),
      diff: edit.diff ? redactText(edit.diff) : edit.diff,
      before: edit.before ? redactText(edit.before) : edit.before,
      after: edit.after ? redactText(edit.after) : edit.after,
    })),
  };
}

function exactProjectRootRedactor(projectRoot: string | null): Redactor {
  if (!projectRoot || !/[^/\\][/\\]+[^/\\]/.test(projectRoot)) return redact;
  const root = new RegExp(`${projectRoot.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}[^\\s"'\`,;)]*`, "g");
  return (text) => redact(text.replace(root, REDACTED.path));
}

function redactedSession(session: NormalizedSession): NormalizedSession {
  const redactText = exactProjectRootRedactor(session.session.project_root);
  return {
    session: {
      ...session.session,
      title: session.session.title === null ? null : redactText(session.session.title),
      agent_id: redactText(session.session.agent_id),
      model: session.session.model === null ? null : redactText(session.session.model),
      project_root: session.session.project_root === null ? null : redactText(session.session.project_root),
    },
    messages: session.messages.map((message) => redactMessage(message, redactText)),
    toolCalls: session.toolCalls.map((call) => redactToolCall(call, redactText)),
  };
}

function prepare(session: NormalizedSession, redaction: boolean): NormalizedSession {
  return redaction ? redactedSession(session) : session;
}

function notesByAnchor(plan: ReturnType<typeof buildBlocks>): Map<number, MarginalNote[]> {
  const map = new Map<number, MarginalNote[]>();
  for (const note of plan.marginalia) {
    if (note.anchorIndex === null) continue;
    const bucket = map.get(note.anchorIndex) ?? [];
    bucket.push(note);
    map.set(note.anchorIndex, bucket);
  }
  return map;
}

/** The export exactly as the base wrote it: React server markup with the real row components. */
function baseExportHtml(session: NormalizedSession, options: ExportOptions = {}): string {
  const redaction = options.redact ?? true;
  const theme = options.theme === "light" ? "light" : "dark";
  const source = prepare(session, redaction);
  const plan = buildBlocks(source.messages, source.toolCalls);
  const notes = notesByAnchor(plan);
  const unanchored = plan.marginalia.filter((note) => note.anchorIndex === null);

  const page = renderToStaticMarkup(
    <div className="folio-shell folio-shell--no-rail" data-theme={theme}>
      <header className="folio-head">
        <div>
          <h1 className="folio-head__title" title={titleLabel(source.session)}>{titleLabel(source.session)}</h1>
          <p className="folio-head__meta">{`${source.session.agent_id} . ${modelLabel(source.session)} . ${source.session.turns} turns`}</p>
        </div>
      </header>
      <article className="folio-page folio-page--static" data-surface="parchment" data-type-scale="folio">
        {unanchored.length > 0 && (
          <div className="folio-row" id="row-0">
            <div className="folio-body" />
            <div className="folio-margin">
              {unanchored.map((note) => (
                <Marginalia
                  key={note.id}
                  note={note}
                  find={EMPTY_FIND}
                  diffDefaultOpen
                  interactiveDiffs={false}
                />
              ))}
            </div>
          </div>
        )}
        {plan.blocks.map((block) => (
          <Row
            key={block.id}
            block={block}
            notes={notes.get(block.index) ?? []}
            find={EMPTY_FIND}
            diffDefaultOpen
            interactiveDiffs={false}
          />
        ))}
      </article>
      <footer className="folio-foot" role="contentinfo">
        <span className="folio-foot__model">{modelLabel(source.session)}</span>
        <span className="folio-foot__count">{tokensLabel(source.session)}</span>
        <span className="folio-foot__item">{`${source.session.turns} turns`}</span>
        <span className="folio-foot__item">{formatDuration(source.session.started_at, source.session.ended_at, source.session.status)}</span>
      </footer>
    </div>,
  );

  return [
    "<!DOCTYPE html>",
    '<html lang="en">',
    "<head>",
    `<meta http-equiv="Content-Security-Policy" content="${CONTENT_SECURITY_POLICY}">`,
    '<meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width, initial-scale=1">',
    `<title>${escapeHtml(titleLabel(source.session))}</title>`,
    "<style>",
    FOLIO_CSS,
    "</style>",
    "</head>",
    `<body data-theme="${theme}">`,
    `<div class="folio-export-doc" data-theme="${theme}">`,
    page,
    "</div>",
    "</body>",
    "</html>",
    "",
  ].join("\n");
}

function sessionRecord(id: string): Session {
  return {
    id,
    agent_id: "parity-agent",
    project_root: null,
    title: "Byte parity <fixture> & 'quotes'",
    started_at: 1_700_000_000_000,
    ended_at: 1_700_000_003_000,
    model: "parity-model",
    status: "done",
    turns: 3,
    tokens_in: 12,
    tokens_out: 34,
    parent_id: null,
  };
}

function message(seq: number, role: MessageRole, text: string): Message {
  return { session_id: "parity-session", seq, role, text, at: 1_700_000_000_000 + seq };
}

function sessionFor(messages: Message[], toolCalls: ToolCall[] = [], id = "parity-session"): NormalizedSession {
  return { session: sessionRecord(id), messages, toolCalls };
}

function tool(seq: number, over: Partial<ToolCall>): ToolCall {
  return {
    session_id: "parity-session",
    seq,
    name: "tool",
    input_summary: "",
    result_summary: "",
    files: [],
    ...over,
  };
}

const nul = String.fromCharCode(0);
const loneHigh = String.fromCharCode(0xd800);
const loneLow = String.fromCharCode(0xdc00);

function canonicalSession(): NormalizedSession {
  const everything = [
    "# Heading with *italic* and **bold**",
    "",
    "Paragraph with **bold &** *italic <em>* `code \"quotes\"` [safe](https://example.com/a?x=1&y=2) [unsafe](javascript:alert(1)) ![picture <&>](https://example.com/pic.png) עברית و العربية",
    "",
    "- [ ] unchecked & <task>",
    "- [x] checked \"task\"",
    "",
    "1. ordered one",
    "2. ordered two",
    "  continuation with `code`",
    "",
    "- unordered one",
    "- unordered two",
    "",
    "- parent unordered",
    "  1. child ordered in unordered",
    "  2. second child ordered in unordered",
    "- after unordered",
    "",
    "1. parent ordered",
    "   - child unordered in ordered",
    "   - second child unordered in ordered",
    "2. after ordered",
    "",
    "> quoted **bold**",
    "> - [x] quoted task",
    "",
    "---",
    "",
    "```c++",
    "int main() { return 0; } // c++ fence",
    "```",
    "",
    "```not a language",
    "this is paragraph text because the fence is odd",
    "```",
    "",
    "| looks | like-a-table |",
    "| --- | --- |",
    "| a | b |",
    "",
    "Trailing paragraph ' apostrophe \" quote & amp <tag>",
  ].join("\n");
  return sessionFor(
    [
      message(1, "user", "Fix **the** exporter\n\nPrompt body with `code` and a [link](https://example.com)."),
      message(2, "assistant", everything),
      message(3, "assistant", "error: the compiler failed\n\n```rust\nfn main() { panic!(\"boom\"); }\n```"),
      message(4, "system", "System note with **bold** and a checklist:\n\n- [ ] system open\n- [x] system done"),
      message(5, "assistant", ""),
      message(6, "assistant", `NUL${nul} high${loneHigh} low${loneLow} redacted [masked path] [masked email] [masked key] [masked token]`),
      message(7, "user", ""),
    ],
    [
      tool(2, {
        name: "read_file",
        input_summary: "input & <summary>",
        result_summary: "read 10 lines",
        files: ["src/a.ts", "src/b.ts"],
        status: "ok",
      }),
      tool(2, {
        name: "empty_result",
        input_summary: "no result",
        result_summary: "",
        status: "ok",
      }),
      tool(3, {
        name: "run_tests",
        input_summary: "npm test",
        result_summary: "FAIL: one test failed",
        status: "error",
        error: "error in test <here>",
      }),
      tool(3, {
        name: "plan_items",
        input_summary: "plan",
        result_summary: "planned",
        status: "ok",
        items: [
          { text: "pending plan", done: false },
          { text: "done plan", done: true },
        ],
      }),
      tool(3, {
        name: "plan_markdown",
        input_summary: "markdown plan",
        result_summary: "planned",
        status: "ok",
        text: "- [ ] markdown pending\n- [x] markdown done",
      }),
      tool(3, {
        name: "edit_file",
        input_summary: "edit src/a.ts",
        result_summary: "edited",
        status: "ok",
        files: ["src/a.ts"],
        edits: [
          {
            path: "src/a.ts",
            diff: "--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,2 @@\n-old & <line>\n+new \"line\"",
          },
        ],
      }),
    ],
  );
}

function toolOnlySession(): NormalizedSession {
  return sessionFor(
    [],
    [
      tool(1, {
        name: "unanchored_tool",
        input_summary: "no message row",
        result_summary: "finished",
        status: "ok",
      }),
    ],
    "tool-only-session",
  );
}

function mulberry32(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let value = state;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

function pick<T>(random: () => number, values: T[]): T {
  return values[Math.floor(random() * values.length)];
}

const TEXT_BITS = [
  "plain words",
  "ampersand & less < greater >",
  "double \" quote and single ' quote",
  "עברית و العربية",
  "[masked path] and [masked email]",
  "error: generated failure",
  "FAIL: generated failure",
  "emoji 😀 and combining é",
];

function generatedMarkdown(random: () => number): string {
  const parts: string[] = [];
  const count = 3 + Math.floor(random() * 5);
  for (let index = 0; index < count; index++) {
    const kind = pick(random, ["paragraph", "heading", "list", "tasks", "quote", "rule", "code", "table", "empty"]);
    const text = pick(random, TEXT_BITS);
    if (kind === "paragraph") {
      parts.push(`${text} with **bold ${text}** and *italic* plus \`code ${text}\` [link](https://example.com/${index}) [bad](javascript:alert(${index})) ![alt ${text}](https://example.com/i.png)`);
    } else if (kind === "heading") {
      parts.push(`${"#".repeat(1 + Math.floor(random() * 6))} heading ${text}`);
    } else if (kind === "list") {
      parts.push(`${random() < 0.5 ? "-" : `${index + 1}.`} item ${text}\n${random() < 0.5 ? "-" : `${index + 2}.`} second **item**\n  continuation ${text}`);
    } else if (kind === "tasks") {
      parts.push(`- [${random() < 0.5 ? " " : "x"}] task ${text}\n- [${random() < 0.5 ? " " : "X"}] second task`);
    } else if (kind === "quote") {
      parts.push(`> quote ${text}\n> - [${random() < 0.5 ? " " : "x"}] quoted task`);
    } else if (kind === "rule") {
      parts.push(pick(random, ["---", "***", "___"]));
    } else if (kind === "code") {
      const lang = pick(random, ["ts", "rust", "python", "json", "c++", "odd-lang_1", ""]);
      parts.push(`\`\`\`${lang}\nconst value${index} = "${text}"; // comment & <tag>\nif (value${index}) { console.log(value${index}); }\n\`\`\``);
    } else if (kind === "table") {
      parts.push(`| h${index} | h2 |\n| --- | --- |\n| ${text} | cell |`);
    } else {
      parts.push("");
    }
  }
  if (random() < 0.08) parts.push(`control${nul}high${loneHigh}low${loneLow}`);
  return parts.join("\n\n");
}

function rowsSession(count: number, id = `rows-${count}`): NormalizedSession {
  const messages: Message[] = [];
  for (let seq = 1; seq <= count; seq += 1) {
    messages.push({ ...message(seq, "assistant", `chunk border row ${seq} with **bold**`), session_id: id });
  }
  return sessionFor(messages, [], id);
}

function generatedSessions(): NormalizedSession[] {
  const random = mulberry32(0x5eed1234);
  const sessions: NormalizedSession[] = [];
  let seq = 1;
  for (let batch = 0; batch < 25; batch++) {
    const messages: Message[] = [];
    for (let index = 0; index < 100; index++) {
      const role: MessageRole = random() < 0.88 ? "assistant" : "system";
      messages.push(message(seq, role, generatedMarkdown(random)));
      seq += 1;
    }
    sessions.push(sessionFor(messages, [], `generated-${batch}`));
  }
  return sessions;
}

describe("HTML export byte parity", () => {
  it("matches the base React row renderer byte for byte across canonical, chunk-border and seeded inputs", async () => {
    console.log(`FOLIO_TEST_REACT_VERSION react=${reactVersion} react-dom=${reactDomVersion}`);
    const fixed: [NormalizedSession, ExportOptions][] = [
      [canonicalSession(), { redact: false, theme: "dark" }],
      [canonicalSession(), { redact: true, theme: "light" }],
      [toolOnlySession(), { redact: false, theme: "dark" }],
    ];
    for (const count of [24, 25, 26, 49, 50, 51, 74, 75, 76]) {
      fixed.push([rowsSession(count), { redact: false, theme: "dark" }]);
    }
    for (const session of generatedSessions()) fixed.push([session, { redact: false, theme: "dark" }]);
    for (const [session, options] of fixed) {
      const expected = baseExportHtml(session, options);
      expect(exportHtml(session, options)).toBe(expected);
      await expect(exportHtmlAsync(session, options)).resolves.toBe(expected);
    }
  });

  it("cancels the save when the reader has moved to another chat before the export is ready", async () => {
    let releaseSource: (value: NormalizedSession) => void = () => {};
    const sourceHeld = new Promise<NormalizedSession>((resolve) => {
      releaseSource = resolve;
    });
    const exportSource = vi.fn(() => sourceHeld);
    const onExport = vi.fn(async () => ({ status: "written" as const, name: "old.html" }));
    const props = {
      theme: "dark" as const,
      virtualize: "auto" as const,
      height: 900,
      showContents: true,
      marginalia: true,
      itemEstimateHeight: 120,
      overscan: 5,
      defaultViewportHeight: 800,
      exportEnabled: true,
      onExport,
      exportSource,
    };
    const first = mockSessions.refactor;
    const second = mockSessions.debugging;
    const view = render(
      <Folio session={first.session} messages={first.messages} toolCalls={first.toolCalls} {...props} />,
    );

    await user.click(screen.getByRole("button", { name: /export html/i }));
    await screen.findByText("Loading export...");
    expect(exportSource).toHaveBeenCalledTimes(1);

    view.rerender(<Folio session={second.session} messages={second.messages} toolCalls={second.toolCalls} {...props} />);
    await act(async () => {
      releaseSource(first);
      await sourceHeld;
      await Promise.resolve();
    });

    await screen.findByText("nothing exported yet");
    expect(onExport).not.toHaveBeenCalled();
  });

  it("cancels the save when the reader moves to another chat while the rows render", async () => {
    let deliverYield: (() => void) | null = null;
    class HeldMessageChannel {
      port1: { onmessage: ((event: MessageEvent) => void) | null; close: () => void };
      port2: { close: () => void; postMessage: () => void };
      constructor() {
        this.port1 = { onmessage: null, close: () => {} };
        this.port2 = {
          close: () => {},
          postMessage: () => {
            deliverYield = () => this.port1.onmessage?.({} as MessageEvent);
          },
        };
      }
    }
    vi.stubGlobal("MessageChannel", HeldMessageChannel);
    try {
      const first = mockSessions.refactor;
      const second = mockSessions.debugging;
      const exportRows = rowsSession(30, first.session.id);
      const exportSource = vi.fn(async () => exportRows);
      const onExport = vi.fn(async () => ({ status: "written" as const, name: "old.html" }));
      const props = {
        theme: "dark" as const,
        virtualize: "auto" as const,
        height: 900,
        showContents: true,
        marginalia: true,
        itemEstimateHeight: 120,
        overscan: 5,
        defaultViewportHeight: 800,
        exportEnabled: true,
        onExport,
        exportSource,
      };
      const view = render(
        <Folio session={first.session} messages={first.messages} toolCalls={first.toolCalls} {...props} />,
      );

      await user.click(screen.getByRole("button", { name: /export html/i }));
      await waitFor(() => {
        if (deliverYield === null) throw new Error("the export has not reached its row yield");
      });
      expect(exportSource).toHaveBeenCalledTimes(1);

      view.rerender(<Folio session={second.session} messages={second.messages} toolCalls={second.toolCalls} {...props} />);
      await act(async () => {
        deliverYield?.();
        await Promise.resolve();
        await Promise.resolve();
      });

      await screen.findByText("nothing exported yet");
      expect(onExport).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("does not write the old save result into another chat", async () => {
    let finishSave: (value: { status: "written"; name: string }) => void = () => {};
    const saveHeld = new Promise<{ status: "written"; name: string }>((resolve) => {
      finishSave = resolve;
    });
    const first = mockSessions.refactor;
    const second = mockSessions.debugging;
    const exportRows = rowsSession(3, first.session.id);
    const exportSource = vi.fn(async () => exportRows);
    const onExport = vi.fn(() => saveHeld);
    const props = {
      theme: "dark" as const,
      virtualize: "auto" as const,
      height: 900,
      showContents: true,
      marginalia: true,
      itemEstimateHeight: 120,
      overscan: 5,
      defaultViewportHeight: 800,
      exportEnabled: true,
      onExport,
      exportSource,
    };
    const view = render(
      <Folio session={first.session} messages={first.messages} toolCalls={first.toolCalls} {...props} />,
    );

    await user.click(screen.getByRole("button", { name: /export html/i }));
    await waitFor(() => expect(onExport).toHaveBeenCalledTimes(1));

    view.rerender(<Folio session={second.session} messages={second.messages} toolCalls={second.toolCalls} {...props} />);
    await act(async () => {
      finishSave({ status: "written", name: "old.html" });
      await saveHeld;
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.queryByText(/old\.html written as html/)).toBeNull();
    expect(screen.queryByText(/written as html/)).toBeNull();
  });
});
