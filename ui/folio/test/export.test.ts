import { describe, expect, it, vi } from "vitest";
import { waitFor } from "@testing-library/react";
import { exportHtml, exportHtmlAsync, exportMarkdown, formatDuration, type ExportResult } from "../src/export";
import { mockSessions } from "../src/data/mockSessions";
import { redact } from "../src/redact";
import { screen, renderFolio, user } from "./helpers";

const { refactor, debugging, planning } = mockSessions;

it.each([["chatgpt-export", "ChatGPT export"], ["claude-export", "Claude export"]])(
  "names %s and applies the usual export masks", (agent_id, label) => {
    const text = "Write to example@example.invalid";
    const chat = {
      ...refactor, session: { ...refactor.session, agent_id },
      messages: [{ ...refactor.messages[0], text }], toolCalls: [],
    };
    for (const render of [exportMarkdown, exportHtml]) {
      expect(render(chat)).toContain(label);
      expect(render(chat)).not.toContain("example@example.invalid");
      expect(render(chat, { redact: false })).toContain("example@example.invalid");
    }
  },
);

it.each([[1, "1 turn"], [2, "2 turns"]])("writes %i as %s in the reader and both exports", (turns, label) => {
  const chat = { ...refactor, session: { ...refactor.session, turns } };
  renderFolio(chat);
  for (const text of [screen.getByRole("group", { name: "Session details" }).textContent, exportMarkdown(chat), exportHtml(chat)]) {
    expect(text).toContain(label);
    expect(text).not.toContain("1 turns");
  }
});

const toolOnly = {
  ...refactor,
  messages: [],
  toolCalls: [
    {
      session_id: refactor.session.id,
      seq: 1,
      name: "search_code",
      input_summary: "tool-only-needle",
      result_summary: "finished",
      files: [],
      status: "ok" as const,
    },
  ],
};

describe("session duration", () => {
  it("shows unknown duration for a finished session with no end in the reader and both exports", () => {
    const source = { ...refactor, session: { ...refactor.session, status: "done" as const, ended_at: null } };
    renderFolio(source);
    expect(screen.getByText("duration unknown")).toBeInTheDocument();
    expect(exportHtml(source)).toContain("duration unknown");
    expect(exportMarkdown(source)).toContain("duration unknown");
  });

  it("treats working and waiting sessions as open when the end is missing", () => {
    expect(formatDuration(1000, null, "working")).toBe("still open");
    expect(formatDuration(1000, null, "waiting")).toBe("still open");
    expect(formatDuration(1000, null, "idle")).toBe("duration unknown");
    expect(formatDuration(1000, null, "unknown")).toBe("duration unknown");
    expect(formatDuration(1000, 1000, "done")).toBe("0 min");
    expect(formatDuration(1000, 999, "done")).toBe("duration unknown");
    expect(formatDuration(1000, 61000)).toBe("1 min");
  });
});

describe("export to Markdown", () => {
  it("exports a long first line once even when the reader shortens its heading", () => {
    const first = "Please review " + "the next section ".repeat(6) + "before publishing";
    const text = first + "\n\nKeep the examples.";
    const out = exportMarkdown({ ...refactor, messages: [{ ...refactor.messages[0], text }], toolCalls: [] });
    expect(out).toContain(`## ${first}\n\nKeep the examples.`);
    expect(out.match(/before publishing/g)).toHaveLength(1);
  });

  it("writes prompts as headings and replies as body text", () => {
    const out = exportMarkdown(refactor);
    expect(out).toContain("## Split `src/payments.ts` into an adapter");
    expect(out).toMatch(/#{2,4} Plan\b/);
    expect(out).toContain("I will do this in three steps.");
  });

  it("keeps code fences with their language", () => {
    expect(exportMarkdown(refactor)).toContain("```ts\nexport function createPendingStore");
    expect(exportMarkdown(debugging)).toContain("```py");
  });

  it("writes plans as task lists and tools as marginal notes", () => {
    const out = exportMarkdown(planning);
    expect(out).toContain("- [x] Reproduce their file locally");
    expect(out).toContain("- [ ] Build the mapping screen");
    expect(out).toContain("[note] search_code:");
    expect(out).toContain("6 items, 2 done");
  });

  it("includes diffs as fenced diff blocks", () => {
    const out = exportMarkdown(refactor);
    expect(out).toContain("```diff\n--- /dev/null");
    expect(out).toContain("+export function createAdapter(gateway: Gateway)");
  });

  it("marks errors and closes with the usage footer", () => {
    const out = exportMarkdown(debugging);
    expect(out).toContain("[!] run_command:");
    expect(out).toContain("address already in use");
    expect(out).toContain("**model** gpt-5.2-codex");
    expect(exportMarkdown(refactor)).toContain("41,230 in / 9,860 out");
  });
});

describe("export to a self contained HTML file", () => {
  it("produces a complete document with inlined styles and no external references", () => {
    const out = exportHtml(refactor);
    expect(out.startsWith("<!DOCTYPE html>")).toBe(true);
    expect(out).toContain("<style>");
    expect(out).toContain("</html>");
    expect(out).not.toMatch(/<link\b/i);
    expect(out).not.toMatch(/<script\b/i);
    expect(out).not.toMatch(/@import/i);
    expect(out).not.toMatch(/url\(["']?https?:/i);
  });

  it("carries the palette tokens for the chosen theme", () => {
    const dark = exportHtml(refactor, { theme: "dark" });
    expect(dark).toContain("#0B1220");
    expect(dark).toContain("#F1E8D5");
    const light = exportHtml(refactor, { theme: "light" });
    expect(light).toContain("#F3EBDA");
  });

  it("renders every block type into HTML", () => {
    const plan = exportHtml(planning);
    expect(plan).toContain("<h2");
    expect(plan).toContain('class="folio-checklist"');
    expect(plan).toContain("data-marginalia");
    expect(plan).toContain("gemini-3.8-flash");

    const code = exportHtml(refactor);
    expect(code).toContain("<pre");
    expect(code).toContain('class="tok-');
    expect(code).toContain('class="diff-line diff-line--add"');
  });

  it("escapes markup coming from message text", () => {
    const out = exportHtml({
      ...refactor,
      messages: [
        { ...refactor.messages[0], text: "danger <script>alert(1)</script> & friends" },
      ],
    });
    expect(out).toContain("&lt;script&gt;");
    expect(out).not.toContain("<script>alert(1)</script>");
  });

  it("exports a chat with a failed turn, a machine row and a title given by the person", async () => {
    const mixed = {
      ...debugging,
      session: {
        ...debugging.session,
        title: "Title given by the person",
        turns: 2,
      },
      messages: [
        {
          session_id: debugging.session.id,
          seq: 1,
          role: "user" as const,
          text: "Run the migration and tell me what stopped.",
          at: 1700000001000,
        },
        {
          session_id: debugging.session.id,
          seq: 2,
          role: "system" as const,
          text: "Machine context kept with the chat.",
          at: 1700000001001,
        },
        {
          session_id: debugging.session.id,
          seq: 3,
          role: "assistant" as const,
          text: "error: migration failed while the ledger was locked",
          at: 1700000001002,
        },
      ],
      toolCalls: [
        {
          session_id: debugging.session.id,
          seq: 3,
          name: "run_migration",
          input_summary: "run the ledger migration",
          result_summary: "migration failed",
          files: [],
          status: "error" as const,
          error: "ledger lock is held",
        },
      ],
    };
    const html = exportHtml(mixed, { redact: false });
    await expect(exportHtmlAsync(mixed, { redact: false })).resolves.toBe(html);
    expect(html).toContain("Title given by the person");
    expect(html).toContain("Machine context kept with the chat.");
    expect(html).toContain('data-block-kind="system"');
    expect(html).toContain('data-error="true"');
    expect(html).toContain('data-note-kind="error"');
    expect(html).toContain("ledger lock is held");
    const markdown = exportMarkdown(mixed, { redact: false });
    expect(markdown).toContain("# Title given by the person");
    expect(markdown).toContain("> Machine context kept with the chat.");
    expect(markdown).toContain("[!] run_migration");
  });

  it("builds the progressive HTML export byte for byte as the synchronous one", async () => {
    const rich = {
      ...debugging,
      messages: [
        ...debugging.messages,
        {
          session_id: debugging.session.id,
          seq: 991,
          role: "assistant" as const,
          text: [
            "עברית و العربية ![picture <&>](https://example.com/pic.png)",
            "",
            "```ts",
            "const quoted = \"double\"; // it's here",
            "if (a < b && c > d) return `<tag>&`;",
            "```",
          ].join("\n"),
          at: 1700000000991,
        },
      ],
    };
    for (const redact of [true, false]) {
      for (const theme of ["dark", "light"] as const) {
        const options = { redact, theme };
        await expect(exportHtmlAsync(rich, options)).resolves.toBe(exportHtml(rich, options));
      }
    }
  });
});

describe("tool-only sessions", () => {
  it("keeps tool notes in the Markdown export", () => {
    const out = exportMarkdown(toolOnly);
    expect(out).toContain("[note] search_code: tool-only-needle (finished)");
  });

  it("keeps tool notes in the HTML export", () => {
    const out = exportHtml(toolOnly);
    expect(out).toContain("tool-only-needle");
    expect(out).toContain("data-marginalia");
  });
});

describe("redaction pass", () => {
  it("masks paths, emails, tokens and keys in the Markdown export", () => {
    const out = exportMarkdown(debugging, { redact: true });
    expect(out).not.toContain("sk-live-9fd2c7a41b7e4a0c");
    expect(out).not.toContain("mailer@beacon.dev");
    expect(out).not.toContain("/Users/harper/");
    expect(out).toContain("[masked path]");
    expect(out).toContain("[masked email]");
    expect(out).toContain("[masked key]");
  });

  it("masks the same patterns in the HTML export", () => {
    const out = exportHtml(debugging, { redact: true });
    expect(out).not.toContain("sk-live-9fd2c7a41b7e4a0c");
    expect(out).not.toContain("mailer@beacon.dev");
    expect(out).not.toContain("/Users/harper/");
  });

  it("leaves the text alone when redaction is off", () => {
    const out = exportMarkdown(debugging, { redact: false });
    expect(out).toContain("sk-live-9fd2c7a41b7e4a0c");
    expect(out).toContain("mailer@beacon.dev");
    expect(out).toContain("/Users/harper/.local/state/beacon/collector.log");
  });

  it("masks sensitive text in every field the export writes", () => {
    const path = "/Users/harper";
    const key = "sk-live-9fd2c7a41b7e4a0c";
    const session = {
      ...debugging,
      session: {
        ...debugging.session,
        title: `Log in ${path}`,
        agent_id: `agent ${path}`,
        model: `model ${key}`,
        project_root: `${path}/project`,
      },
      toolCalls: [
        {
          session_id: debugging.session.id,
          seq: 2,
          name: `tool ${path}`,
          input_summary: `input ${path}`,
          result_summary: `result ${key}`,
          resultMarkdown: `full result ${path} ${key}`,
          files: [`${path}/notes.txt`],
          status: "error" as const,
          error: `error ${path}`,
          items: [{ text: `plan ${path}`, done: false }],
          edits: [
            {
              path: `${path}/src/a.ts`,
              diff: `--- a/x\n+++ b/x\n@@\n-old ${path}\n+new ${key}`,
            },
          ],
        },
      ],
    };
    for (const out of [exportMarkdown(session, { redact: true }), exportHtml(session, { redact: true })]) {
      expect(out).not.toContain(path);
      expect(out).not.toContain(key);
      expect(out).toContain("[masked path]");
      expect(out).toContain("[masked key]");
    }
  });

  it("masks bearer tokens, AWS keys and api_key pairs", async () => {
    const { redact } = await import("../src/redact");
    expect(redact("Authorization: Bearer abcdef123456")).toBe("Authorization: [masked token]");
    expect(redact("key AKIAIOSFODNN7EXAMPLE done")).toBe("key [masked key] done");
    expect(redact('api_key = "sk-proj-aabbccddeeff0011"')).toBe("api_key = [masked key]");
    expect(redact("mailto: somebody@example.org")).toBe("mailto: [masked email]");
    expect(redact("C:\\Users\\harper\\work\\ledger")).toBe("[masked path]");
    expect(redact("~/work/ledger/src/payments.ts")).toBe("[masked path]");
    expect(redact("/tmp/redaction-check/ledger.sqlite")).toBe("[masked path]");
    expect(redact("cat /Library/secret/ledger.sqlite")).toBe("cat [masked path]");
    expect(redact("see https://example.com/tmp/redaction-check and 2026/12/30")).toBe("see https://example.com/tmp/redaction-check and 2026/12/30");
    expect(redact("diff --git /dev/null b/src/new.ts")).toBe("diff --git /dev/null b/src/new.ts");
    expect(redact("/tmp/dev/null-check/file")).toBe("[masked path]");
    expect(redact("nothing sensitive here")).toBe("nothing sensitive here");
  });

  it("keeps project roots out of exports but shows redaction in the page only when asked", () => {
    const out = exportMarkdown(refactor, { redact: true });
    expect(out).not.toContain("/Users/harper/work/ledger");
    renderFolio(refactor);
    // the reader page itself is not redacted
    expect(screen.getByRole("textbox", { name: /find/i })).toBeInTheDocument();
    expect(screen.getAllByText(/read_file/).length).toBeGreaterThan(0);
  });

  it("reports a written file only after the saver answers and uses a readable date name", async () => {
    let answer: (value: { status: "written"; name: string }) => void = () => {};
    const pending = new Promise<{ status: "written"; name: string }>((resolve) => {
      answer = resolve;
    });
    const onExport = vi.fn((_result: unknown) => pending);
    renderFolio(refactor, { onExport });

    await user.click(screen.getByRole("button", { name: /export markdown/i }));
    expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("Loading export...");
    const started = new Date(refactor.session.started_at ?? Date.now());
    const pad = (n: number) => String(n).padStart(2, "0");
    const expectedName = `claude-code-${started.getFullYear()}-${pad(started.getMonth() + 1)}-${pad(started.getDate())}.md`;
    expect(onExport).toHaveBeenCalledWith(
      expect.objectContaining({ format: "markdown", name: expectedName }),
    );
    const result = onExport.mock.calls[0][0] as Record<string, unknown>;
    expect(result.name).not.toContain(refactor.session.id);
    expect(result.name).not.toContain("Split");
    expect(result).not.toHaveProperty("redacted");

    answer({ status: "written", name: "chosen.md" });
    await waitFor(() => {
      expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("chosen.md written as markdown, redacted");
    });
  });

  it("says nothing when the saver reports a cancelled dialog", async () => {
    let answer: (value: { status: "cancelled" }) => void = () => {};
    const pending = new Promise<{ status: "cancelled" }>((resolve) => {
      answer = resolve;
    });
    const onExport = vi.fn((_result: unknown) => pending);
    renderFolio(refactor, { onExport });

    await user.click(screen.getByRole("button", { name: /export markdown/i }));
    await waitFor(() => expect(onExport).toHaveBeenCalled());
    expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("Loading export...");
    answer({ status: "cancelled" });
    await waitFor(() => {
      expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("nothing exported yet");
    });
    expect(screen.getByRole("status", { name: /export/i })).not.toHaveTextContent(/cancel|written/i);
  });

  it("does not start a second export while one is reading or saving", async () => {
    let releaseSource: (value: typeof refactor) => void = () => {};
    let releaseSave: (value: { status: "written"; name: string }) => void = () => {};
    const sourceHeld = new Promise<typeof refactor>((resolve) => {
      releaseSource = resolve;
    });
    const saveHeld = new Promise<{ status: "written"; name: string }>((resolve) => {
      releaseSave = resolve;
    });
    const exportSource = vi.fn(() => sourceHeld);
    const onExport = vi.fn((_result: unknown) => saveHeld);
    renderFolio(refactor, { onExport, exportSource });

    const markdown = screen.getByRole("button", { name: /export markdown/i });
    const html = screen.getByRole("button", { name: /export html/i });
    await user.click(markdown);
    await waitFor(() => expect(exportSource).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("Loading export...");
    expect(markdown).toBeDisabled();
    expect(html).toBeDisabled();
    await user.click(html);
    expect(exportSource).toHaveBeenCalledTimes(1);

    releaseSource(refactor);
    await waitFor(() => expect(onExport).toHaveBeenCalledTimes(1));
    expect(markdown).toBeDisabled();
    expect(html).toBeDisabled();
    await user.click(markdown);
    await user.click(html);
    expect(onExport).toHaveBeenCalledTimes(1);

    releaseSave({ status: "written", name: "once.md" });
    await waitFor(() => {
      expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("once.md written as markdown, redacted");
    });
    expect(onExport).toHaveBeenCalledTimes(1);
    expect(exportSource).toHaveBeenCalledTimes(1);
    expect(markdown).not.toBeDisabled();
    expect(html).not.toBeDisabled();
  });

  it("shows a write failure in the window", async () => {
    const onExport = vi.fn(async () => {
      throw new Error("disk full");
    });
    renderFolio(refactor, { onExport });

    await user.click(screen.getByRole("button", { name: /export markdown/i }));
    await waitFor(() => {
      expect(screen.getByRole("status", { name: /export/i })).toHaveTextContent("Export failed: disk full");
    });
  });

  it("exports the complete source the app supplies, not the part on screen", async () => {
    const complete = {
      ...refactor,
      messages: [
        {
          session_id: refactor.session.id,
          seq: 1,
          role: "assistant" as const,
          text: "complete-export-needle",
          at: null,
        },
      ],
      toolCalls: [],
    };
    const onExport = vi.fn(async (_result: ExportResult) => ({ status: "written" as const, name: "complete.md" }));
    renderFolio(refactor, { onExport, exportSource: async () => complete });

    await user.click(screen.getByRole("button", { name: /export markdown/i }));
    await waitFor(() => expect(onExport).toHaveBeenCalled());
    const result = onExport.mock.calls[0][0];
    expect(result.contents).toContain("complete-export-needle");
    expect(result.contents).not.toContain("I will do this in three steps.");
  });

  it("keeps Redact on unless the reader turns it off", async () => {
    renderFolio(refactor, { onExport: async () => ({ status: "cancelled" as const }) });
    const toggle = screen.getByRole("checkbox", { name: /redact/i });
    expect(toggle).toBeChecked();
    await user.click(toggle);
    expect(toggle).not.toBeChecked();
  });
});

describe("redaction of awkward sessions", () => {
  it("a session that ran in / or /tmp keeps its slashes", () => {
    for (const project_root of ["/", "/tmp"]) {
      const session = {
        ...mockSessions.refactor,
        session: { ...mockSessions.refactor.session, project_root },
        messages: [
          { session_id: mockSessions.refactor.session.id, seq: 1, role: "assistant" as const, text: "either/or, see /tmp now", at: null },
        ],
        toolCalls: [],
      };
      expect(exportMarkdown(session, { redact: true })).toContain("either/or, see /tmp now");
    }
  });

  it("no part of a path in the project folder is left", () => {
    for (const root of ["/Users/anna/project", "/Users/anna/My (new) Project"]) {
      const text = `Read ${root}/src/secrets.env, then "${root}-old/keys.json" and ${root}.`;
      const session = {
        ...mockSessions.refactor,
        session: { ...mockSessions.refactor.session, project_root: root },
        messages: [{ session_id: mockSessions.refactor.session.id, seq: 1, role: "assistant" as const, text, at: null }],
        toolCalls: [],
      };
      expect(exportMarkdown(session, { redact: true })).toContain(
        'Read [masked path], then "[masked path]" and [masked path]',
      );
    }
  });

  it("one very long pasted line does not hold up the export", () => {
    const pasted = "A1b2".repeat(100_000);
    const started = Date.now();
    expect(redact(`${pasted} anna@example.com`)).toBe(`${pasted} [masked email]`);
    expect(Date.now() - started).toBeLessThan(5_000);
  });
});
