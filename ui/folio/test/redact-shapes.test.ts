import { describe, expect, it } from "vitest";
import type { ContentBlock, Message as ContractMessage, Session as ContractSession } from "@armillary/model";
import { fromContract } from "../src/contract";
import { exportHtml, exportMarkdown } from "../src/export";
import { redact } from "../src/redact";
import { mockSessions } from "../src/data/mockSessions";
import { renderFolio, screen } from "./helpers";

// Invented secrets, put together from pieces so that no scanner takes them for real ones.
const word = ["hunter", "2xyz"].join("");
const long = ["Ab3dE6gH", "9jK2mN5pQ8rS1tU4"].join("");
const dashes = "-----";

function hides(inputs: string[], secret = word): void {
  for (const input of inputs) expect.soft(redact(input), input).not.toContain(secret);
}

describe("what 0.1.12 hid stays hidden", () => {
  it("finds a key inside the value of another name", () => {
    hides([
      `secret:\n  password: ${word}`,
      `token:\npassword: ${word}`,
      `secret: {password: ${word}}`,
      `let token = login(password: "${word}")`,
      `token = make(api_key = "${word}")`,
      `The secret: password: ${word}`,
    ]);
  });

  it("masks behind a letter that touches the quote", () => {
    hides([
      `f"password=${word}"`,
      `u'api_key=${word}'`,
      `curl -d"password=${word}" http://x`,
      `curl -H"api-key: ${word}" http://x`,
      `docker run -e"PASSWORD=${word}" img`,
    ]);
  });

  it("does not take a closing quote for an opening one", () => {
    hides([`url = b + "?token=" + t\npassword = "${word}"`, `q = 'token=' + t\napi_key = '${word}'`]);
    const code = 'const u = base + "token=" + t;\n\nFirst paragraph.\n\nLast paragraph.';
    expect(redact(code)).toBe(code);
  });

  it("keeps the text after a quote that never closes", () => {
    expect(redact("password: 'tis fine\n\nThe next paragraph.")).toMatch(/\n\nThe next paragraph\.$/);
  });

  it("masks a Bearer key behind a short word or broken over two lines", () => {
    hides([`Bearer demo ${long}`, `Bearer ${long}\n${long}`], long);
  });

  it("masks two paths that touch", () => {
    expect(redact("~/a:C:\\oneD:\\two")).toBe("[masked path]:[masked path]");
  });

  it("shows no marked word that the 0.1.12 patterns masked, in generated text", () => {
    const released = new RegExp(
      [
        String.raw`\bBearer\s+[A-Za-z0-9._~+/-]+=*\s*[A-Za-z0-9._~+/=-]{8,}`,
        String.raw`\b(?:api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password)\b\s*[:=]\s*["']?[A-Za-z0-9._~+/=-]*["']?`,
        String.raw`\bsk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}`,
        String.raw`\b(?:AKIA|ASIA|SA)[0-9A-Z]{16,}\b`,
        String.raw`\bgh[pousr]_[A-Za-z0-9]{20,}\b`,
        String.raw`\bxox[baprs]-[A-Za-z0-9-]{10,}\b`,
        String.raw`[A-Za-z0-9._%+-]{1,320}@[A-Za-z0-9.-]+\.[A-Za-z]{2,}`,
        String.raw`(?:[A-Za-z]:\\(?:[^\\/:*?"<>|\s]+\\?)+)`,
        String.raw`(?:\/(?:Users|home|var|opt|private|mnt|Volumes)\/[^\s"'${"`"},;)]+)`,
        String.raw`(?:~\/[^\s"'${"`"},;:)]+)`,
      ].join("|"),
      "gi",
    );
    const marker = "Zq9Zq9Zq9Zq";
    const pieces = [
      "password", "token", "secret", "api_key", "access_token", "DB_PASSWORD", '"password"', "`token`", "**password**", "--token ", "Bearer ", "bearer ",
      "=", ":", ": ", " = ", ":=", " => ", "==", '"', '"', "'", "'", "`", '\\"', "\\", " ", " ", "\n", ",", ";", "{", "}", "(", ")", "|", "...", "/", "-", "@", "x", "f", "the",
      "/Users/a/", "~/", "C:\\", "@x.test", "http://u:", "sk-", "ghp_", dashes + "BEGIN PRIVATE KEY" + dashes, marker, marker, marker, marker,
    ];
    let seed = 20270101;
    const next = (n: number) => {
      seed ^= seed << 13;
      seed ^= seed >>> 17;
      seed ^= seed << 5;
      return (seed >>> 0) % n;
    };
    const shown = (text: string) => text.split(marker).length;
    for (let i = 0; i < 40_000; i += 1) {
      const text = Array.from({ length: 2 + next(12) }, () => pieces[next(pieces.length)]).join("");
      const now = redact(text);
      if (shown(now) > shown(text.replace(released, "#"))) expect(now, JSON.stringify(text)).toBe("");
    }
  });
});

describe("secrets in the shapes people really have", () => {
  it("masks names with a word in front", () => {
    hides([
      `DB_PASSWORD=${word}`,
      `export GITHUB_TOKEN=${word}`,
      `AWS_SECRET_ACCESS_KEY=${word}`,
      `JWT_SECRET="${word}"`,
      `SSH_PRIVATE_KEY='${word}'`,
      `PGPASSWORD=${word} psql`,
      `MYSQL_PWD=${word}`,
      `"refresh_token": "${word}"`,
      `{"dbPassword": "${word}"}`,
      `const authToken = "${word}"`,
      `Server=a;Uid=b;Pwd=${word};`,
      `AccountKey=${word}==;`,
    ]);
    expect(redact("DB_PASSWORD=swordfish")).toBe("DB_PASSWORD=[masked key]");
  });

  it("masks JSON inside a string, to its own closing quote", () => {
    hides([
      `{"body":"{\\"password\\":\\"${word}\\"}"}`,
      `{\\"password\\":\\"a\\\\\\"${word}\\"}`,
      `{"content":"A=1\\nPASSWORD=${word}"}`,
    ]);
    expect(redact(`{"b":"{\\"token\\":\\"${word}\\",\\"n\\":1}"}`)).toBe('{"b":"{\\"token\\":[masked key],\\"n\\":1}"}');
  });

  it("masks keys known by their own shape", () => {
    const starts = ["sk_" + "live_", "github" + "_pat_", "gl" + "pat-", "np" + "m_", "h" + "f_", "AI" + "za", "sh" + "pat_", "xa" + "i-", "ya" + "29."];
    hides(starts.map((start) => `use ${start}${long} here`), long);
    const jwt = "ey" + "J";
    hides([`${jwt}${long}.${jwt}${long}.${long}`, `Authorization: Basic ${long}`, "https://hooks.slack" + `.com/services/T0/B0/${long}`], long);
  });

  it("masks private key blocks, also without an end, and nothing after them", () => {
    const begin = `${dashes}BEGIN RSA PRIVATE KEY${dashes}`;
    const end = `${dashes}END RSA PRIVATE KEY${dashes}`;
    expect(redact(`a\n${begin}\n${long}\n${long}\nab=\n${end}\nafter`)).toBe("a\n[masked key]\nafter");
    expect(redact(`${begin}\n${long}\n\nThe next paragraph.`)).toBe("[masked key]\n\nThe next paragraph.");
    expect(redact(`{"k":"${begin}\\n${long}\\n${end}\\n"}`)).not.toContain(long);
    expect(redact(`It starts with ${begin} and goes on.`)).toBe(`It starts with ${begin} and goes on.`);
  });

  it("masks the password in an address and behind a flag", () => {
    expect(redact(`postgres://me:${word}@localhost:5432/db`)).toBe("postgres://me:[masked key]@localhost:5432/db");
    expect(redact(`tool --password ${word} --token "${word}" run`)).toBe("tool --password [masked key] --token [masked key] run");
  });

  it("masks assignments of other languages and marked names", () => {
    hides([
      `password := "${word}"`,
      `"password" => "${word}"`,
      `let password: &str = "${word}";`,
      `**Password:** ${word}`,
      `**Password**: ${word}`,
      `\`password\`: \`${word}\``,
      `password: |\n  ${word}`,
    ]);
  });

  it("masks a key that the shortened text cuts", () => {
    hides([`curl,${"gh" + "p_"}${word}...`, `postgres://me:${word}...`]);
  });
});

describe("ordinary text and code stay as they are", () => {
  it("leaves types, comparisons, references and sentences alone", () => {
    for (const text of [
      "def f(token: str, n: int):",
      "interface A { token: string; }",
      "const token = await next();",
      "if (token === null || password == null) return;",
      "items.map(token => token.text)",
      "Token::new(secret::Key)",
      "max_tokens: 4096",
      "secret santa: bring a gift",
      "The secret: start early.",
      "- `token`: The bearer token to use",
      "id-token: write",
      "token: ${{ secrets.GITHUB_TOKEN }}",
      '"token": {\n  "type": "string"\n}',
      "use --token to sign in, or --password-stdin",
      "export PWD=`pwd`",
      "hf_hub_download_from_the_model_repository",
      "Basic authentication",
      "see http://localhost:3000/@me",
    ]) {
      expect.soft(redact(text)).toBe(text);
    }
  });
});

describe("redaction in the exported files", () => {
  const session = {
    id: "s1", agent_id: "claude-code", title: "A chat", project_root: "/Users/demo/work/app", status: "done", turns: 1,
  } as unknown as ContractSession;
  const chat = (blocks: unknown[], title = "A chat") =>
    fromContract({ ...session, title }, [{ session_id: "s1", seq: 1, role: "assistant", blocks: blocks as ContentBlock[] } as ContractMessage]);
  const call = (name: string, input: unknown) => ({ type: "tool_call", call_id: "c", name, input, files: [] });
  const nested = `secret:\n  password: ${word}`;

  it("masks the secret in every kind of field", () => {
    const cases: Record<string, ReturnType<typeof chat>> = {
      title: chat([{ type: "text", text: "a" }], `secret: password: ${word}`),
      message: chat([{ type: "text", text: nested }]),
      "message, f-string": chat([{ type: "text", text: `f"password=${word}"` }]),
      "message, two strings": chat([{ type: "text", text: `u = "?token=" + t\npassword = "${word}"` }]),
      code: chat([{ type: "code", language: "yaml", code: nested }]),
      checklist: chat([{ type: "checklist", items: [{ text: `DB_PASSWORD=${word}`, checked: false }] }]),
      "tool input": chat([call("Bash", { command: `docker run -e"PASSWORD=${word}" img` })]),
      "tool input, object": chat([call("Custom", { env: { password: word } })]),
      "tool input, JSON in a string": chat([call("Custom", { a: 1, body: JSON.stringify({ password: word }) })]),
      "tool result": chat([call("Custom", "a"), { type: "tool_result", call_id: "c", output: nested }]),
      "subagent result": chat([call("Task", { prompt: "a" }), { type: "tool_result", call_id: "c", output: `# Done\n\n${nested}` }]),
      edit: chat([{ type: "edit", path: "a.yml", before: "x", after: nested }]),
      error: chat([{ type: "error", message: `bad token: password: ${word}` }]),
      attachment: chat([{ type: "attachment", label: `secret: password: ${word}`, reference: "a.png" }]),
    };
    for (const [name, source] of Object.entries(cases)) {
      expect.soft(exportMarkdown(source), name).not.toContain(word);
      const html = exportHtml(source);
      expect.soft(html, name).not.toContain(word);
      expect.soft(html.replace(/<[^>]+>/g, ""), name).not.toContain(word);
    }
  });

  it("says in the last line what was masked in the file", () => {
    const source = chat([{ type: "text", text: 'const u = base + "token=" + t;' }, { type: "text", text: `a@demo.test, b@demo.test\nDB_PASSWORD=${word}` }]);
    expect(exportMarkdown(source).trimEnd().split("\n").pop()).toBe("Redaction pass: 2 email, 1 key masked.");
    expect(exportMarkdown(chat([{ type: "text", text: "Hello." }]))).toContain("Redaction pass: nothing recognised.");
  });

  it("promises in the window only what it recognises", () => {
    renderFolio(mockSessions.refactor);
    expect(screen.getByTitle(/it recognises/)).toBeInTheDocument();
  });
});

describe("time", () => {
  it("does not hold up the export on two megabytes in one line", () => {
    const size = 2 * 1024 * 1024;
    const fill = (piece: string) => piece.repeat(Math.ceil(size / piece.length));
    for (const text of [fill("a"), `${"a".repeat(320)}@${fill("b")}`, fill("password="), fill('password="'), fill("token=\\"), fill("Bearer "), fill("x://a:")]) {
      const start = performance.now();
      redact(text);
      expect.soft(performance.now() - start, text.slice(0, 12)).toBeLessThan(1500);
    }
  });
});
