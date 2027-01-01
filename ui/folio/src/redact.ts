/**
 * Redaction pass for exports: paths, emails, tokens and keys it recognises are masked.
 *
 * Every rule looks at the original text and only says "from here to there". The pieces are joined
 * at the end, so one rule can never uncover what another one hides, and nothing else is changed.
 */

export type RedactionLabel = "path" | "email" | "key" | "token";

export const REDACTED: Record<RedactionLabel, string> = {
  path: "[masked path]",
  email: "[masked email]",
  key: "[masked key]",
  token: "[masked token]",
};

interface Span {
  start: number;
  end: number;
  label: RedactionLabel;
}

interface RedactionPattern {
  label: RedactionLabel;
  /** A first group, where there is one, is text in front of the secret that stays. */
  pattern: RegExp;
  /** A match counts only with a digit in it, so that a long name in code is no key. */
  digit?: boolean;
}

/**
 * Secrets that are known by their own shape, whatever stands in front of them.
 * The new ones repeat no group and have a limit: a line of many megabytes can overflow the stack otherwise.
 */
const REDACTION_PATTERNS: RedactionPattern[] = [
  { label: "key", pattern: /\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}/gi },
  { label: "key", pattern: /\b(?:AKIA|ASIA|SA)[0-9A-Z]{16,}\b/gi },
  { label: "key", pattern: /\bgh[pousr]_[A-Za-z0-9]{20,}\b/gi },
  { label: "key", pattern: /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/gi },
  {
    label: "key",
    pattern: /\b(?:[sr]k_(?:live|test)_|github_pat_|glpat-|sbpat-|shpat_|sgp_|figd_|ntn_|npm_|hf_|xai-|ya29\.|AIza)[A-Za-z0-9_-]{20,10000}/g,
    digit: true,
  },
  // JSON web token: two parts that start like JSON in base64, and a signature
  { label: "token", pattern: /(^|[^A-Za-z0-9_-])eyJ[A-Za-z0-9_-]{10,100000}\.eyJ[A-Za-z0-9_-]{10,100000}\.[A-Za-z0-9_-]{1,10000}/g },
  { label: "token", pattern: /(\bauthorization\\{0,8}["']?\s*[:=]\s*\\{0,8}["']?Basic[ \t]+)[A-Za-z0-9+/=_-]{6,}/gi },
  // the password in scheme://user:password@host
  { label: "key", pattern: /(\b[a-z][a-z0-9+]{1,20}:\/\/[^\s/:@"'`]{0,200}:)[^\s/"'`]{1,200}(?=@)/gi },
  { label: "key", pattern: /(\bhooks\.slack\.com\/(?:services|workflows|triggers)\/)[A-Za-z0-9/_-]+/gi },
  { label: "path", pattern: /(?:\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'`,;)]+)/gi },
  { label: "path", pattern: /(^|[\s"'`([{<])\/(?!(?:dev|Users|home|var|opt|private|mnt|Volumes)\/)[^\s"'`,;:)\\/]+\/+[^\s"'`,;:)\\/][^\s"'`,;:)\\]*/gi },
  { label: "path", pattern: /(?:~\/[^\s"'`,;:)]+)/g },
];

/** The last word of a text shortened with three dots. A key cut there is too short for its own pattern. */
const CUT_KEY =
  /(^|[^A-Za-z0-9_-])(?:sk-|[sr]k_(?:live|test)_|gh[pousr]_|github_pat_|glpat-|sbpat-|shpat_|sgp_|figd_|ntn_|npm_|hf_|xai-|xox[baprs]-|ya29\.|AIza|AKIA|ASIA|eyJ|Bearer[ \t]+|[a-z][a-z0-9+]{1,20}:\/\/[^\s/:@"'`]{0,200}:(?=[^\s/@]*[A-Za-z]))[^\s"'`]*\.\.\.$/;

/** Names whose value is a secret. A word in front is fine (DB_PASSWORD, authToken), a longer word is not (tokens). */
const NAME =
  "(?:api|access|private|secret|account)[_-]?key|access[_-]?token|client[_-]?secret|pgpassword|mysql_pwd|password|passwd|pwd|secret|token";
/**
 * The name, then the end of a quoted or marked name ("name", \"name\", **name**, `name`), then the sign.
 * Or only a blank, which counts for a flag (--password value).
 */
const NAMED = new RegExp(`(${NAME})(?:(\\\\{0,8}["']|\\*\\*|\`)?\\s*(:=(?!=)|=>|={2,3}(?!=)|::|[:=])(?:\\*\\*)?|[ \\t]+(?=\\S))`, "gi");

/**
 * The rules of version 0.1.12, all but the one for addresses. What it hid stays hidden, so its matches are
 * looked up and not guessed: they went from left to right, and none began inside the one before it.
 * Two exceptions stand where a value is taken: the second sign of a comparison, and a quote that closes a string.
 */
const RELEASED = new RegExp(
  [
    /\b(?<bearer>Bearer)\s+[A-Za-z0-9._~+/-]+=*\s*[A-Za-z0-9._~+/=-]{8,}/,
    /\b(?<name>api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password)\b\s*[:=]\s*["']?[A-Za-z0-9._~+/=-]*["']?/,
    /\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}/,
    /\b(?:AKIA|ASIA|SA)[0-9A-Z]{16,}\b/,
    /\bgh[pousr]_[A-Za-z0-9]{20,}\b/,
    /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/,
    /[A-Za-z]:\\[^\\/:*?"<>|\s][^/:*?"<>|\s]*?(?=\\\\|[/:*?"<>|\s]|$)\\?/,
    /\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'`,;)]+/,
    /(?:^|[\s"'`([{<])\/(?!(?:dev|Users|home|var|opt|private|mnt|Volumes)\/)[^\s"'`,;:)\\/]+\/[^\s"'`,;:)\\/][^\s"'`,;:)\\]*?(?=\/(?:[\s"'`,;:)\\/]|$)|[\s"'`,;:)\\]|$)/,
    /~\/[^\s"'`,;:)]+/,
  ]
    .map((rule) => rule.source)
    .join("|"),
  "gi",
);
const WORD = /[A-Za-z0-9._~+/=-]*/y;

const TYPE = "&?str|&?string|bytes|bool|boolean|number|int|integer|any|unknown|object";
/** Words that are code and no secret when they stand alone behind a name. */
const CODE_WORD = new RegExp(
  `^(?:${TYPE}|null|none|nil|undefined|true|false|await|new|read|write|[0-9]{1,3}|\\$\\{\\{|\\$\\{[A-Za-z_][A-Za-z0-9_.]*)$`,
  "i",
);
/** password: str = "value" */
const TYPE_AND_SIGN = new RegExp(`(?:${TYPE})[ \\t]*=(?![=>])[ \\t]*`, "iy");
/** A word that a sentence goes on behind is no secret either: "The secret: start early". */
const PLAIN_WORD = /^[A-Z]?[a-z]{0,15}$/;
const FLAG_WORD = /^(?:[<[(|&-].*|[A-Z]?[a-z]+|[A-Z_]+)[.:]?$/s;
const CLOSERS = "`*()]}>\"':\\";
const QUOTES = "\"'`";

function matchesAt(pattern: RegExp, text: string, at: number): boolean {
  pattern.lastIndex = at;
  return pattern.test(text);
}

/** Reads `pattern` (a sticky one) at `at` and gives the place behind it. */
function past(pattern: RegExp, text: string, at: number): number {
  return matchesAt(pattern, text, at) ? pattern.lastIndex : at;
}

const ANY_BLANKS = /\s*/y;
const BLANKS = /[^\S\r\n]*/y;
const UNQUOTED = /[^\s,;]*/y;
const BLOCK_SIGN = /[|>][+-]?[ \t]*\r?\n[ \t]+/y;
const SENTENCE_GOES_ON = /[ \t]+[A-Za-z(]/y;
const LETTER_OR_DIGIT = /[\p{L}\p{N}]/uy;
/** The apostrophe in "don't" opens no string. */
const SHORT_FORM = /'(?:s|t|d|m|re|ve|ll)(?![A-Za-z0-9])/y;
const OPENING = /(\\{0,15})(["'`])/y;

function isAlnum(char: string | undefined): boolean {
  return char !== undefined && /[A-Za-z0-9]/.test(char);
}

/** Is `at` the start of a word, also inside DB_PASSWORD and authToken, or behind a written \n? */
function startsWord(text: string, at: number): boolean {
  const before = text[at - 1];
  if (!isAlnum(before)) return true;
  if (/[A-Z]/.test(text[at]) && /[a-z]/.test(text[at + 1] ?? "")) return true;
  return text[at - 2] === "\\" && /[nrt]/.test(before);
}

/** --password, --db-password and the like. */
function isFlag(text: string, at: number): boolean {
  let start = at;
  while (start > 0 && at - start < 40 && /[A-Za-z0-9-]/.test(text[start - 1])) start -= 1;
  return text.startsWith("--", start);
}

/** Where 0.1.12 found a name with its value, and a Bearer with its key: the start and the end of each. */
interface Released {
  names: Map<number, number>;
  bearers: Map<number, number>;
}

function released(text: string): Released {
  const found: Released = { names: new Map(), bearers: new Map() };
  const addresses = emails(text);
  let address = 0;
  let at = 0;
  let match: RegExpExecArray | null = null;
  for (;;) {
    if (!match || match.index < at) {
      RELEASED.lastIndex = at;
      match = RELEASED.exec(text);
      if (!match) return found;
    }
    // an address that begins in front of the match came first
    while (address < addresses.length && addresses[address].sign <= at) address += 1;
    const next = addresses[address];
    if (next && Math.max(next.start, at) < match.index) {
      at = next.end;
      continue;
    }
    at = match.index + match[0].length;
    if (match.groups?.name) found.names.set(match.index, at);
    if (match.groups?.bearer) found.bearers.set(match.index, at);
  }
}

/** The values behind names. Reads the text once from left to right. `first` holds the names 0.1.12 found. */
function namedSecrets(text: string, first: Map<number, number>): Span[] {
  const spans: Span[] = [];
  // open quotes of the line so far, by sign and number of backslashes in front
  let counted = 0;
  let quotes = new Map<string, number>();
  const openQuotes = (at: number, sign: string): boolean => {
    for (; counted < at; counted += 1) {
      const char = text[counted];
      if (char === "\n") quotes = new Map();
      else if (QUOTES.includes(char) && !(isAlnum(text[counted - 1]) && matchesAt(SHORT_FORM, text, counted))) {
        let slashes = counted;
        while (slashes > 0 && counted - slashes < 16 && text[slashes - 1] === "\\") slashes -= 1;
        const key = text.slice(slashes, counted + 1);
        quotes.set(key, (quotes.get(key) ?? 0) + 1);
      }
    }
    return (quotes.get(sign) ?? 0) % 2 === 1;
  };
  // ends already found, so that many names inside one long value do not read it again and again
  let line = -1;
  let run = { end: -1, trimmed: -1 };

  const lineEnd = (at: number): number => {
    if (line < at) {
      line = text.indexOf("\n", at);
      if (line < 0) line = text.length;
    }
    return line;
  };
  const unquoted = (at: number): { end: number; trimmed: number } => {
    if (run.end <= at) {
      const end = past(UNQUOTED, text, at);
      let trimmed = end;
      while (trimmed > at && CLOSERS.includes(text[trimmed - 1])) trimmed -= 1;
      run = { end, trimmed };
    }
    return run;
  };
  /** The place behind the quote that closes the one at `at`, on the same line. */
  const closing = (at: number, sign: string, slashes: number): number => {
    const end = lineEnd(at);
    let before = 0;
    for (let i = at; i < end; i += 1) {
      if (text[i] === "\\") before += 1;
      else {
        if (text[i] === sign && (before < slashes || (before - slashes) % (2 * (slashes + 1)) === 0)) return i + 1;
        before = 0;
      }
    }
    return -1;
  };

  /** Start and end of the secret at `at`, or null where there is none. `mark` is the quote that ended the name. */
  const valueAt = (at: number, blank: boolean, flag: boolean, mark?: string): [number, number] | null => {
    if (text.startsWith("[masked ", at)) return null;
    OPENING.lastIndex = at;
    const open = OPENING.exec(text);
    if (open) {
      const body = at + open[0].length;
      if (mark !== open[0] && openQuotes(at + open[1].length, open[0])) {
        // "token=" + value: this quote ends a string. Only a word that touches it is a value.
        // In "token": "value" it never does, also where the line began inside another string.
        if (!matchesAt(LETTER_OR_DIGIT, text, body)) return null;
        at = body;
      } else {
        const end = closing(body, open[2], open[1].length);
        if (end > 0) return end - open[0].length > body ? [at, end] : null;
        // a quote that stays open: no further than its line
        if (open[2] !== "`") return lineEnd(at) > body ? [at, lineEnd(at)] : null;
      }
    }
    const { end, trimmed } = unquoted(at);
    if (trimmed <= at) return null;
    const word = text.slice(at, trimmed);
    if (!/[\p{L}\p{N}]/u.test(word)) return null;
    if (flag) return FLAG_WORD.test(word) ? null : [at, trimmed];
    if (CODE_WORD.test(word) || (blank && word.startsWith("("))) return null;
    if (blank && PLAIN_WORD.test(word) && end === trimmed && past(SENTENCE_GOES_ON, text, end) > end) return null;
    return [at, trimmed];
  };

  NAMED.lastIndex = 0;
  for (let match = NAMED.exec(text); match; match = NAMED.exec(text)) {
    const [whole, name, mark, sign] = match;
    const at = match.index;
    const behind = at + whole.length;
    if (!sign) {
      // no sign: read on right behind the name, the next word can be a name too
      NAMED.lastIndex = at + name.length;
      if (!startsWord(text, at) || !isFlag(text, at)) continue;
      const value = valueAt(behind, true, true);
      if (value) spans.push({ start: value[0], end: value[1], label: "key" });
      continue;
    }
    // further names inside the value are looked at as well
    NAMED.lastIndex = at + name.length + (mark?.length ?? 0);

    const end = first.get(at);
    if (end !== undefined) {
      const signAt = text.indexOf(sign[0], at + name.length);
      const from = past(ANY_BLANKS, text, signAt + 1);
      // password == x compares and password := x assigns. Without both blanks the second sign is part of the value.
      const operator = sign.length > 1 && /\s/.test(text[signAt - 1]) && /\s/.test(text[signAt + sign.length] ?? "");
      const closes = end - from === 1 && QUOTES.includes(text[from]) && openQuotes(from, text[from]);
      if (from < end && !operator && !closes) spans.push({ start: from, end, label: "key" });
    }

    // the value stands on the line of its name, a::b and a == b give none, and the shell's own PWD is a folder
    if (whole.includes("\n") || sign === "::" || sign.startsWith("==") || !startsWord(text, at) || (name === "PWD" && text[at - 1] !== "_")) continue;
    let start = past(BLANKS, text, behind);
    const blank = start > behind;
    if (sign === ":") start = past(BLOCK_SIGN, text, past(TYPE_AND_SIGN, text, start));
    while (text[start] === "*") start += 1;
    if (sign === "=>" && !/["'\\]/.test(text[start] ?? "")) continue;
    const value = valueAt(start, blank, false, mark);
    if (value) spans.push({ start: value[0], end: value[1], label: "key" });
  }
  return spans;
}

const BEARER = /\bBearer\s+/gi;
/** Tells for places given from left to right whether one of the spans covers them. */
function coveredBy(spans: Span[]): (at: number) => boolean {
  const sorted = [...spans].sort((a, b) => a.start - b.start);
  let next = 0;
  let end = 0;
  return (at) => {
    for (; next < sorted.length && sorted[next].start <= at; next += 1) end = Math.max(end, sorted[next].end);
    return at < end;
  };
}

/**
 * Bearer and its key. What 0.1.12 took can go on in the next line. Anywhere else, as in a named value
 * (API_KEY=Bearer abc) or inside the key of the Bearer before it, it is the next word of the line.
 * Outside of those a word counts from eight letters on, because "the bearer of this" is a sentence.
 */
function bearerTokens(text: string, named: Span[], first: Map<number, number>): Span[] {
  const spans: Span[] = [];
  const isNamed = coveredBy(named);
  let taken = 0;
  for (const match of text.matchAll(BEARER)) {
    const start = match.index;
    const from = start + match[0].length;
    const end = first.get(start);
    if (end !== undefined) spans.push({ start, end: (taken = end), label: "token" });
    if (/[\r\n\u2028\u2029]/.test(match[0])) continue;
    const word = past(WORD, text, from);
    if (word - from >= 8 || (word > from && (start < taken || isNamed(start)))) spans.push({ start, end: word, label: "token" });
  }
  return spans;
}

const KEY_BLOCK = /-----BEGIN [A-Z ]{0,30}PRIVATE KEY(?: BLOCK)?-----/g;
const KEY_BLOCK_END = /-----END [A-Z ]{0,30}PRIVATE KEY(?: BLOCK)?-----/y;
const KEY_BLOCK_HEADER = /(?:Proc-Type|DEK-Info|Comment|Version):[^\n\\"]*/y;
const KEY_BLOCK_GAP = /[\s"'`,>|]+|\\+[nrt]?|-(?!----)/y;
const KEY_BLOCK_LINE = /[A-Za-z0-9+/=]+/y;

function pastGaps(text: string, at: number): number {
  for (let next = past(KEY_BLOCK_GAP, text, at); next > at; next = past(KEY_BLOCK_GAP, text, at)) at = next;
  return at;
}

/** Private key blocks, line by line, so that a block without an end never hides the text after it. */
function privateKeys(text: string): Span[] {
  const spans: Span[] = [];
  for (const match of text.matchAll(KEY_BLOCK)) {
    const body = match.index + match[0].length;
    let end = body;
    for (;;) {
      let at = pastGaps(text, end);
      const header = past(KEY_BLOCK_HEADER, text, at);
      const line = header > at ? header : past(KEY_BLOCK_LINE, text, at);
      if (header === at && line - at < 16) {
        // the last line of a key can be short
        at = pastGaps(text, line);
        end = past(KEY_BLOCK_END, text, at) > at ? KEY_BLOCK_END.lastIndex : end;
        break;
      }
      end = line;
    }
    if (end > body) spans.push({ start: match.index, end, label: "key" });
  }
  return spans;
}

const DRIVE_PATH = /[A-Za-z]:\\[^\\/:*?"<>|\s][^/:*?"<>|\s]*/g;

function drivePaths(text: string): Span[] {
  const spans: Span[] = [];
  DRIVE_PATH.lastIndex = 0;
  for (let match = DRIVE_PATH.exec(text); match; match = DRIVE_PATH.exec(text)) {
    const end = match.index + match[0].length;
    spans.push({ start: match.index, end, label: "path" });
    // the last letter can be the drive of a second path: C:\oneD:\two
    if (text[end] === ":") DRIVE_PATH.lastIndex = end - 1;
  }
  return spans;
}

const EMAIL_SIGN = /[A-Za-z0-9._%+-]/;
const EMAIL_HOST = /[A-Za-z0-9.-]+\.[A-Za-z]{2,}/y;

/** Looks for the @ first: trying every letter of a long line as the start of an address takes seconds. */
function emails(text: string): (Span & { sign: number })[] {
  const spans: (Span & { sign: number })[] = [];
  for (let at = text.indexOf("@"); at >= 0; at = text.indexOf("@", at + 1)) {
    let start = at;
    while (start > 0 && at - start < 320 && EMAIL_SIGN.test(text[start - 1])) start -= 1;
    const end = start < at ? past(EMAIL_HOST, text, at + 1) : at;
    if (end > at + 1) spans.push({ start, end, sign: at, label: "email" });
  }
  return spans;
}

function cutKey(text: string): Span[] {
  if (!text.endsWith("...")) return [];
  const from = Math.max(0, text.length - 400);
  const match = CUT_KEY.exec(text.slice(from));
  return match ? [{ start: from + match.index + match[1].length, end: text.length - 3, label: "key" }] : [];
}

/** Everything to mask, in order and without overlaps. `root` is the project folder of the session. */
function findSecrets(text: string, root?: RegExp): Span[] {
  const others = [...drivePaths(text), ...emails(text)];
  for (const { label, pattern, digit } of REDACTION_PATTERNS) {
    for (const match of text.matchAll(pattern)) {
      if (digit && !/[0-9]/.test(match[0])) continue;
      others.push({ start: match.index + (match[1]?.length ?? 0), end: match.index + match[0].length, label });
    }
  }
  if (root) for (const match of text.matchAll(root)) others.push({ start: match.index, end: match.index + match[0].length, label: "path" });
  const { names, bearers } = released(text);
  const named = namedSecrets(text, names);
  const found = [...named, ...bearerTokens(text, named, bearers), ...privateKeys(text), ...cutKey(text), ...others];

  found.sort((a, b) => a.start - b.start);
  const joined: Span[] = [];
  for (const span of found) {
    const last = joined[joined.length - 1];
    if (last && span.start < last.end) last.end = Math.max(last.end, span.end);
    else joined.push(span);
  }
  return joined;
}

function mask(text: string, root?: RegExp): string {
  let out = "";
  let copied = 0;
  for (const { start, end, label } of findSecrets(text, root)) {
    out += text.slice(copied, start) + REDACTED[label];
    copied = end;
  }
  return out + text.slice(copied);
}

/** Mask every path, email, token and key that is recognised in the text. */
export function redact(text: string): string {
  return mask(text);
}

/** `redact` that also masks the project folder. It takes the text alone, so a list can be mapped with it. */
export function redactWithin(root: RegExp): (text: string) => string {
  return (text) => mask(text, root);
}

export interface RedactionSummary {
  counts: Record<RedactionLabel, number>;
  total: number;
}

export function redactionSummary(text: string): RedactionSummary {
  const counts: Record<RedactionLabel, number> = { path: 0, email: 0, key: 0, token: 0 };
  const found = findSecrets(text);
  for (const { label } of found) counts[label] += 1;
  return { counts, total: found.length };
}

export function containsSensitive(text: string): boolean {
  return findSecrets(text).length > 0;
}
