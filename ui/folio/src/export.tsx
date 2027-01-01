import { renderToStaticMarkup } from "react-dom/server";
import { buildBlocks, type BlockPlan, type FolioBlock, type MarginalNote } from "./blockify";
import { Marginalia } from "./components/Marginalia";
import { EMPTY_FIND } from "./find";
import { escapeHtmlText, renderBlocksStaticHtml } from "./markdown/staticHtml";
import { REDACTED, redact, redactionSummary, type RedactionLabel } from "./redact";
import { FOLIO_CSS } from "./styles/stylesheet";
import type { Message, NormalizedSession, Session, Theme, ToolCall } from "./types";

export type ExportFormat = "markdown" | "html";

export interface ExportResult {
  format: ExportFormat;
  name: string;
  contents: string;
}

export interface ExportSaveAnswer {
  status: "written" | "cancelled";
  name?: string;
}

export interface ExportOptions {
  /** Paths, emails, tokens and keys are masked unless the reader turns this off. */
  redact?: boolean;
  theme?: Theme;
}

function fileSafeAgent(agentId: string): string {
  const safe = agentId.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  return safe || "agent";
}

/** A readable default file name: the agent and the session day, never the title or internal id. */
export function exportFileName(session: Pick<Session, "agent_id" | "started_at" | "ended_at">, format: ExportFormat): string {
  const at = session.started_at ?? session.ended_at ?? Date.now();
  const day = new Date(at);
  const pad = (n: number) => String(n).padStart(2, "0");
  const extension = format === "markdown" ? "md" : "html";
  return `${fileSafeAgent(session.agent_id)}-${day.getFullYear()}-${pad(day.getMonth() + 1)}-${pad(day.getDate())}.${extension}`;
}

/** A missing end alone does not tell us whether the session is still running. */
export function formatDuration(
  startedAt: number | null,
  endedAt: number | null,
  status: Session["status"] = "unknown",
): string {
  if (startedAt === null) return "duration unknown";
  if (endedAt === null) return status === "working" || status === "waiting" ? "still open" : "duration unknown";
  if (endedAt < startedAt) return "duration unknown";
  if (endedAt === startedAt) return "0 min";
  const minutes = Math.round((endedAt - startedAt) / 60_000);
  if (minutes === 0) return "less than 1 min";
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest === 0 ? `${hours} h` : `${hours} h ${rest} min`;
}

/** Unknown stays unknown: a missing title, model or token count is never shown as blank or 0. */
export function titleLabel(session: Pick<Session, "title">): string {
  return session.title === null || session.title.trim() === "" ? "Untitled session" : session.title;
}

export function modelLabel(session: Pick<Session, "model">): string {
  return session.model === null || session.model === "" ? "model unknown" : session.model;
}

export function tokensLabel(session: Pick<Session, "tokens_in" | "tokens_out">): string {
  if (session.tokens_in === null || session.tokens_out === null) return "tokens unknown";
  return `${session.tokens_in.toLocaleString("en-US")} in / ${session.tokens_out.toLocaleString("en-US")} out`;
}

type Redactor = (text: string) => string;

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
  // A session can also run in "/" or "/tmp". Those say nothing, and masking them would spoil the text.
  if (!projectRoot || !/[^/\\][/\\]+[^/\\]/.test(projectRoot)) return redact;
  // With what follows it, so that no part of a longer path is left standing.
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

/** A backtick fence longer than any backtick run in the body, so content can never close it early. */
function fenceFor(body: string): string {
  let longest = 0;
  for (const run of body.matchAll(/`+/g)) longest = Math.max(longest, run[0].length);
  return "`".repeat(Math.max(3, longest + 1));
}

function blockMarkdown(block: FolioBlock): string {
  if (block.kind === "prompt") {
    // The reader puts the tail of a shortened heading in bodyText. Export the
    // full first line and only the following lines from the original prompt.
    const lines = block.text.split("\n");
    const first = lines.findIndex((line) => line.trim() !== "");
    const heading = `## ${lines[first]?.trim() ?? ""}`;
    const body = lines.slice(first + 1).join("\n").replace(/^\n+/, "");
    return body ? `${heading}\n\n${body}` : heading;
  }
  if (block.kind === "system") return `> ${block.bodyText}`;
  return block.bodyText;
}

function noteMarkdown(note: MarginalNote): string {
  const mark = note.isError ? "[!]" : "[note]";
  const lines: string[] = [];
  const tail = note.result ? ` (${note.result})` : "";
  lines.push(`${mark} ${note.tool}: ${note.input}${tail}`);
  if (note.error && note.error !== note.result) lines.push(`${mark} ${note.tool} stopped: ${note.error}`);
  for (const file of note.files) lines.push(`${mark} file: ${file}`);
  if (note.plan) {
    lines.push("#### Plan");
    for (const item of note.plan.items) {
      lines.push(`- [${item.done ? "x" : " "}] ${item.text}`);
    }
  }
  for (const edit of note.edits) {
    const body = edit.raw.trimEnd();
    const fence = fenceFor(body);
    lines.push(`${fence}diff\n${body}\n${fence}`);
  }
  return lines.join("\n");
}

function usageLine(session: NormalizedSession["session"]): string {
  return [
    `**model** ${modelLabel(session)}`,
    `**agent** ${session.agent_id}`,
    tokensLabel(session),
    `${session.turns} turns`,
    formatDuration(session.started_at, session.ended_at, session.status),
  ].join(" . ");
}

function summaryLine(labels: RedactionLabel[], counts: Record<RedactionLabel, number>): string {
  const parts = labels.filter((label) => counts[label] > 0).map((label) => `${counts[label]} ${label}`);
  return parts.length > 0 ? `Redaction pass: ${parts.join(", ")} masked.` : "Redaction pass: nothing to mask.";
}

/** The session as a Markdown document. Tool calls stay marginal: they follow the block they happened under. */
export function exportMarkdown(session: NormalizedSession, options: ExportOptions = {}): string {
  const redaction = options.redact ?? true;
  const source = prepare(session, redaction);
  const plan = buildBlocks(source.messages, source.toolCalls);
  const notes = notesByAnchor(plan);
  const unanchored = plan.marginalia.filter((note) => note.anchorIndex === null);

  const parts: string[] = [`# ${titleLabel(source.session)}`];
  for (const note of unanchored) parts.push(noteMarkdown(note));
  for (const block of plan.blocks) {
    parts.push(blockMarkdown(block));
    for (const note of notes.get(block.index) ?? []) parts.push(noteMarkdown(note));
  }
  parts.push(`---\n\n${usageLine(source.session)}`);

  if (redaction) {
    const joined = [
      session.session.title ?? "",
      session.session.agent_id,
      session.session.model ?? "",
      session.session.project_root ?? "",
      ...session.messages.map((m) => m.text),
      ...session.toolCalls.map(summaryOf),
    ].join("\n");
    const { counts } = redactionSummary(joined);
    parts.push(summaryLine(["path", "email", "key", "token"], counts));
  }

  return parts.filter((part) => part !== "").join("\n\n") + "\n";
}

function summaryOf(call: ToolCall): string {
  return [
    call.name,
    call.input_summary,
    call.result_summary,
    call.resultMarkdown ?? "",
    call.error ?? "",
    call.text ?? "",
    call.files.join(" "),
    ...(call.items ?? []).map((item) => item.text),
    ...(call.edits ?? []).map((edit) => [edit.path, edit.diff ?? "", edit.before ?? "", edit.after ?? ""].join(" ")),
  ].join(" ");
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

const CONTENT_SECURITY_POLICY =
  "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'";

interface PreparedHtml {
  source: NormalizedSession;
  theme: Theme;
  plan: BlockPlan;
  notes: Map<number, MarginalNote[]>;
  unanchored: MarginalNote[];
}

function prepareHtml(session: NormalizedSession, options: ExportOptions): PreparedHtml {
  const redaction = options.redact ?? true;
  // Theme lands in attributes, so it is narrowed to the closed set whatever the caller passes.
  const theme: Theme = options.theme === "light" ? "light" : "dark";
  const source = prepare(session, redaction);
  const plan = buildBlocks(source.messages, source.toolCalls);
  return {
    source,
    theme,
    plan,
    notes: notesByAnchor(plan),
    unanchored: plan.marginalia.filter((note) => note.anchorIndex === null),
  };
}

function noteHtml(note: MarginalNote): string {
  return renderToStaticMarkup(
    <Marginalia note={note} find={EMPTY_FIND} diffDefaultOpen interactiveDiffs={false} />,
  );
}

function renderUnanchoredHtml(unanchored: MarginalNote[]): string {
  if (unanchored.length === 0) return "";
  const notes = unanchored.map(noteHtml).join("");
  return `<div class="folio-row" id="row-0"><div class="folio-body"></div><div class="folio-margin">${notes}</div></div>`;
}

function blockHtml(block: FolioBlock): string {
  const body = renderBlocksStaticHtml(block.blocks);
  const id = escapeHtmlText(block.id);
  if (block.kind === "prompt") {
    return `<div class="folio-prompt" data-block-kind="prompt" id="${id}"><h2 class="folio-prompt__title">${escapeHtmlText(block.title ?? "")}</h2><div class="folio-prompt__body" data-folio-body="">${body}</div></div>`;
  }
  if (block.kind === "system") {
    return `<div class="folio-system" data-block-kind="system" id="${id}"><div data-folio-body="">${body}</div></div>`;
  }
  return `<div class="folio-reply${block.isError ? " folio-reply--error" : ""}" data-block-kind="reply" data-error="${block.isError ? "true" : "false"}" id="${id}"><div data-folio-body="">${body}</div></div>`;
}

function rowHtml(prepared: PreparedHtml, block: FolioBlock): string {
  const notes = (prepared.notes.get(block.index) ?? []).map(noteHtml).join("");
  return `<div id="row-${block.index}" class="folio-row" data-message-index="${block.index}" data-seq="${block.seq}" data-block-kind="${block.kind}" data-current="false"><div class="folio-body">${blockHtml(block)}</div><div class="folio-margin">${notes}</div></div>`;
}

const EXPORT_ROW_CHUNK = 25;

function renderRowChunk(prepared: PreparedHtml, first: number): string {
  return prepared.plan.blocks
    .slice(first, first + EXPORT_ROW_CHUNK)
    .map((block) => rowHtml(prepared, block))
    .join("");
}

function renderArticleHtml(prepared: PreparedHtml): string {
  const rows: string[] = [];
  for (let first = 0; first < prepared.plan.blocks.length; first += EXPORT_ROW_CHUNK) {
    rows.push(renderRowChunk(prepared, first));
  }
  return renderUnanchoredHtml(prepared.unanchored) + rows.join("");
}

function yieldToMainThread(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof MessageChannel === "undefined") {
      setTimeout(resolve, 0);
      return;
    }
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      channel.port1.close();
      channel.port2.close();
      resolve();
    };
    channel.port2.postMessage(null);
  });
}

async function renderArticleHtmlProgressively(prepared: PreparedHtml): Promise<string> {
  const rows: string[] = [];
  for (let first = 0; first < prepared.plan.blocks.length; first += EXPORT_ROW_CHUNK) {
    rows.push(renderRowChunk(prepared, first));
    if (first + EXPORT_ROW_CHUNK < prepared.plan.blocks.length) await yieldToMainThread();
  }
  return renderUnanchoredHtml(prepared.unanchored) + rows.join("");
}

function renderPageHtml(prepared: PreparedHtml, articleHtml: string): string {
  const { source, theme } = prepared;
  const meta = `${source.session.agent_id} . ${modelLabel(source.session)} . ${source.session.turns} turns`;
  const duration = formatDuration(source.session.started_at, source.session.ended_at, source.session.status);
  return `<div class="folio-shell folio-shell--no-rail" data-theme="${theme}"><header class="folio-head"><div><h1 class="folio-head__title">${escapeHtmlText(titleLabel(source.session))}</h1><p class="folio-head__meta">${escapeHtmlText(meta)}</p></div></header><article class="folio-page folio-page--static" data-surface="parchment" data-type-scale="folio">${articleHtml}</article><footer class="folio-foot" role="contentinfo"><span class="folio-foot__model">${escapeHtmlText(modelLabel(source.session))}</span><span class="folio-foot__count">${escapeHtmlText(tokensLabel(source.session))}</span><span class="folio-foot__item">${escapeHtmlText(`${source.session.turns} turns`)}</span><span class="folio-foot__item">${escapeHtmlText(duration)}</span></footer></div>`;
}

function htmlDocument(prepared: PreparedHtml, page: string): string {
  const { source, theme } = prepared;
  return [
    "<!DOCTYPE html>",
    '<html lang="en">',
    "<head>",
    // First in <head>: this file is read offline from disk, so it may load nothing and run nothing.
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

/** A single HTML file: the same page markup with the stylesheet inlined and every diff open. */
export function exportHtml(session: NormalizedSession, options: ExportOptions = {}): string {
  const prepared = prepareHtml(session, options);
  return htmlDocument(prepared, renderPageHtml(prepared, renderArticleHtml(prepared)));
}

/** The same HTML export, built in small pieces so the window can answer between them. */
export async function exportHtmlAsync(session: NormalizedSession, options: ExportOptions = {}): Promise<string> {
  const prepared = prepareHtml(session, options);
  const article = await renderArticleHtmlProgressively(prepared);
  return htmlDocument(prepared, renderPageHtml(prepared, article));
}
