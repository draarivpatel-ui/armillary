/** Redaction pass for exports: paths, emails, tokens and keys are masked by pattern. */

export type RedactionLabel = "path" | "email" | "key" | "token";

export interface RedactionPattern {
  label: RedactionLabel;
  pattern: RegExp;
  /** Groups whose content is kept (the label prefix), everything else is masked. */
  keep?: number[];
}

export const REDACTED: Record<RedactionLabel, string> = {
  path: "[masked path]",
  email: "[masked email]",
  key: "[masked key]",
  token: "[masked token]",
};

const NAMED_KEY = /["']?(?:api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password|passwd|secret|token)["']?\s*[:=]/gi;
const BEARER_WORD = /\bBearer\s+/gi;

interface NamedRedaction {
  text: string;
  keys: number;
  tokens: number;
}

function isWordByte(char: string | undefined): boolean {
  return char !== undefined && /[A-Za-z0-9_]/.test(char);
}

/** Mask assignment values without a backtracking pattern. Quoted values may contain any sign. */
function redactNamedSecrets(input: string): NamedRedaction {
  let text = input;
  let keys = 0;
  let out = "";
  let copied = 0;
  NAMED_KEY.lastIndex = 0;
  for (;;) {
    const match = NAMED_KEY.exec(text);
    if (!match) break;
    const start = match.index;
    if (isWordByte(text[start - 1])) continue;
    let valueStart = start + match[0].length;
    while (valueStart < text.length && /\s/.test(text[valueStart])) valueStart += 1;
    let end = valueStart;
    // A Bearer value is one assignment value even though the key itself follows whitespace.
    // Mask the scheme and the key together; stopping at the space would leave the key behind.
    let bearerEnd = 0;
    if (text.slice(valueStart, valueStart + 6).toLowerCase() === "bearer" && /\s/.test(text[valueStart + 6] ?? "")) {
      let tokenStart = valueStart + 6;
      while (tokenStart < text.length && /\s/.test(text[tokenStart])) tokenStart += 1;
      let tokenEnd = tokenStart;
      while (tokenEnd < text.length && /[A-Za-z0-9._~+/=-]/.test(text[tokenEnd])) tokenEnd += 1;
      if (tokenEnd - tokenStart >= 8) bearerEnd = tokenEnd;
    }
    const quote = text[valueStart];
    if (bearerEnd > 0) {
      end = bearerEnd;
    } else if (quote === "\"" || quote === "'") {
      end = valueStart + 1;
      while (end < text.length) {
        if (text[end] === "\\") {
          end += 2;
        } else if (text[end] === quote) {
          end += 1;
          break;
        } else {
          end += 1;
        }
      }
    } else {
      while (end < text.length && !/[\s,;]/.test(text[end])) end += 1;
    }
    out += text.slice(copied, start) + text.slice(start, valueStart) + REDACTED.key;
    copied = end;
    keys += 1;
    NAMED_KEY.lastIndex = Math.max(end, start + match[0].length);
  }
  out += text.slice(copied);
  text = out;

  let tokens = 0;
  out = "";
  copied = 0;
  BEARER_WORD.lastIndex = 0;
  for (;;) {
    const match = BEARER_WORD.exec(text);
    if (!match) break;
    const start = match.index;
    const tokenStart = start + match[0].length;
    let end = tokenStart;
    while (end < text.length && /[A-Za-z0-9._~+/=-]/.test(text[end])) end += 1;
    if (end - tokenStart < 8) continue;
    out += text.slice(copied, start) + REDACTED.token;
    copied = end;
    tokens += 1;
    BEARER_WORD.lastIndex = end;
  }
  out += text.slice(copied);
  return { text: out, keys, tokens };
}

export const REDACTION_PATTERNS: RedactionPattern[] = [
  { label: "key", pattern: /\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}/g },
  { label: "key", pattern: /\b(AKIA|ASIA|SA)[0-9A-Z]{16,}\b/g },
  { label: "key", pattern: /\bgh[pousr]_[A-Za-z0-9]{20,}\b/g },
  { label: "key", pattern: /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/g },
  // The limit is far above that of a real address. Without one, a long pasted line takes minutes.
  { label: "email", pattern: /[A-Za-z0-9._%+-]{1,320}@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g },
  { label: "path", pattern: /(?:[A-Za-z]:\\(?:[^\\/:*?"<>|\s]+\\?)+)/g },
  { label: "path", pattern: /(?:\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'`,;)]+)/g },
  { label: "path", pattern: /(^|[\s"'`([{<])(\/(?!(?:dev|Users|home|var|opt|private|mnt|Volumes)\/)[^\s"'`,;:)\\/]+(?:\/[^\s"'`,;:)\\/]+)+)/g },
  { label: "path", pattern: /(?:~\/[^\s"'`,;:)]+)/g },
];

const MATCHER = new RegExp(
  REDACTION_PATTERNS.map((entry) => `(${entry.pattern.source.replace(/^(\^|\$)/, "")})`).join("|"),
  "gi",
);

function splitUnixPathPrefix(text: string): [string, string] {
  if (text.length > 1 && text[0] !== "/" && text[0] !== "~" && text[1] === "/" && /^\/(?!dev\/)[^\s"'`,;:)\\/]+(?:\/[^\s"'`,;:)\\/]+)+/.test(text.slice(1))) {
    return [text[0], text.slice(1)];
  }
  return ["", text];
}

function labelFor(input: string): RedactionLabel {
  const [, text] = splitUnixPathPrefix(input);
  if (/@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/.test(text) && !text.startsWith("/")) {
    const atIndex = text.lastIndexOf("@");
    const local = text.slice(0, atIndex);
    if (/^[A-Za-z0-9._%+-]+$/.test(local)) return "email";
  }
  if (/^(?:[A-Za-z]:\\|\/(?!dev\/)[^\s"'`,;:)\\/]+(?:\/[^\s"'`,;:)\\/]+)+|~\/)/.test(text)) return "path";
  if (/^Bearer\b/i.test(text)) return "token";
  if (/\b(api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password)\b/i.test(text)) return "key";
  return "key";
}

/** Mask every path, email, token and key found in the text. */
export function redact(input: string): string {
  if (!input) return input;
  const text = redactNamedSecrets(input).text;
  return text.replace(MATCHER, (found) => {
    const [pathPrefix, matched] = splitUnixPathPrefix(found);
    const label = labelFor(matched);
    if (label === "key") {
      const pair = /^(\s*(?:[A-Za-z0-9_-]+\s*[:=]\s*))(.*)$/s.exec(matched);
      if (pair) return `${pair[1]}${REDACTED.key}`;
    }
    if (label === "token") return REDACTED.token;
    return `${pathPrefix}${REDACTED[label]}`;
  });
}

export interface RedactionSummary {
  counts: Record<RedactionLabel, number>;
  total: number;
}

export function redactionSummary(input: string): RedactionSummary {
  const counts: Record<RedactionLabel, number> = { path: 0, email: 0, key: 0, token: 0 };
  const named = redactNamedSecrets(input);
  counts.key += named.keys;
  counts.token += named.tokens;
  for (const match of named.text.matchAll(MATCHER)) {
    counts[labelFor(match[0])] += 1;
  }
  return { counts, total: counts.path + counts.email + counts.key + counts.token };
}

export function containsSensitive(input: string): boolean {
  const named = redactNamedSecrets(input);
  if (named.keys + named.tokens > 0) return true;
  MATCHER.lastIndex = 0;
  return MATCHER.test(named.text);
}
