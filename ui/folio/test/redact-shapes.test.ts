import { describe, expect, it } from "vitest";
import type { ContentBlock, Message as ContractMessage, Session as ContractSession } from "@armillary/model";
import { fromContract } from "../src/contract";
import { exportHtml, exportMarkdown } from "../src/export";
import { redact, redactWithin } from "../src/redact";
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

  it("writes what 0.1.12 wrote, sign for sign", () => {
    // The right side is the real output of 0.1.12.
    const same: [string, string][] = [
      // signs only
      ["password: ===", "password: [masked key]"],
      ["password:===", "password:[masked key]"],
      ["password: == # old", "password: [masked key] # old"],
      ["password = ===", "password = [masked key]"],
      ['password: ""', "password: [masked key]"],
      ["api_key=''", "api_key=[masked key]"],
      ["secret-key: --/+.~_", "secret-key: [masked key]"],
      // a sign that belongs to the value
      ["PASSWORD==Blossom73\nLANG=en", "PASSWORD=[masked key]\nLANG=en"],
      ["https://demo.test/?password==Blossom73&lang=en", "https://demo.test/?password=[masked key]&lang=en"],
      ["PASSWORD==", "PASSWORD=[masked key]"],
      ["PASSWORD===\r\nLANG=en", "PASSWORD=[masked key]\r\nLANG=en"],
      ["api_key:=Blossom73", "api_key:[masked key]"],
      ["password ==Blossom73", "password =[masked key]"],
      ["password== Blossom", "password=[masked key] Blossom"],
      ["if(password==submitted) save();", "if(password=[masked key]) save();"],
      // the value ends where it ended
      [`password=${word}; next`, "password=[masked key]; next"],
      [`(password: ${word}) and on`, "(password: [masked key]) and on"],
      [`Access-Token : '${word}', x`, "Access-Token : [masked key], x"],
      // over the end of a line
      [`password:\n  ${word}\nuser: me`, "password:\n  [masked key]\nuser: me"],
      ["if not password:\n    continue", "if not password:\n    [masked key]"],
      // the other rules
      [`Authorization: Bearer ${long}.`, "Authorization: [masked token]"],
      ["mail a.b+c@demo.test, or <d@demo.test>", "mail [masked email], or <[masked email]>"],
      ["see (/tmp/a/b.txt) and ~/c/d:12", "see ([masked path]) and [masked path]:12"],
      ["open C:\\one\\two.txt now", "open [masked path] now"],
      // ordinary code
      ["def f(password: str, n: int):", "def f(password: [masked key], n: int):"],
      ["const password = getPassword();", "const password = [masked key]();"],
      ["const tokens = a / b; // 50% of 3/4", "const tokens = a / b; // 50% of 3/4"],
      ["if (secret !== null && password) { run(); }", "if (secret !== null && password) { run(); }"],
      ["The password is wrong, isn't it?", "The password is wrong, isn't it?"],
    ];
    for (const [input, output] of same) expect.soft(redact(input), input).toBe(output);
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
  it("looks for the value of a new name on the line of the name only", () => {
    for (const text of [
      "if not token:\n    continue",
      "if not token:\r\n    continue",
      'The secret:\n\n"Take a long walk and then start again."\n\nThe next step.',
      "Secret\n======\n\nText.",
    ]) {
      expect.soft(redact(text)).toBe(text);
    }
    expect(redact(`auth:\n  token: |\n    ${word}\n  secret:\n    client: ${word}x\n    db_password: ${word}`)).toBe(
      `auth:\n  token: |\n    [masked key]\n  secret:\n    client: ${word}x\n    db_password: [masked key]`,
    );
    expect(redact(`token: >-\r\n  ${word}\r\nb: 1`)).toBe("token: >-\r\n  [masked key]\r\nb: 1");
  });

  it("leads from a YAML block sign to an indented line only", () => {
    for (const text of ['The secret: >\n\n"This is a paragraph, not a value."\n\nContinue.', "token: |\nNext line."]) expect.soft(redact(text)).toBe(text);
  });

  it("takes a quote that closes a string for no value", () => {
    for (const text of ['echo "token="$name --format json', "echo 'token='\"$name\" --format json", 'echo "password: "$name', 'echo "token="/$name b']) {
      expect.soft(redact(text)).toBe(text);
    }
    expect(redact(`echo "token="${word} --format json`)).toBe('echo "token="[masked key] --format json');
    expect(redact(`r#"{"password": "a b ${word}"}"#`)).toBe('r#"{"password": [masked key]}"#');
    expect(redact(`don't use token='a b ${word}' now`)).toBe("don't use token=[masked key] now");
  });

  it("keeps the sign of a comparison", () => {
    for (const text of ["password === x", "password == x", 'if (password === "") return;', "token==x"]) expect.soft(redact(text)).toBe(text);
  });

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

  it("masks system rows and both fields of an error in HTML and Markdown", () => {
    const keys = ["a", "b", "c"].map((letter) => ["gh", "p_", letter.repeat(36)].join(""));
    const source = fromContract(session, [
      { id: "m1", session_id: "s1", seq: 1, role: "system", blocks: [{ type: "text", text: `Context ${keys[0]}` }] },
      { id: "m2", session_id: "s1", seq: 2, role: "assistant", blocks: [
        { type: "text", text: "Stopped" },
        { type: "error", code: keys[1], message: `Failure ${keys[2]}` },
      ] },
    ]);
    for (const render of [exportHtml, exportMarkdown]) {
      const plain = render(source, { redact: false });
      const masked = render(source, { redact: true });
      for (const key of keys) {
        expect(plain).toContain(key);
        expect(masked).not.toContain(key);
      }
      expect(masked).toContain("Context");
      expect(masked).toContain("Failure");
    }
  });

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

  it("takes one word behind a Bearer inside a named value and nothing of the next line", () => {
    const shown = (text: string) => {
      const source = chat([{ type: "code", language: "text", code: text }]);
      const page = new DOMParser().parseFromString(exportHtml(source), "text/html");
      const markdown = exportMarkdown(source);
      return [/```text\n([^]*?)\n```/.exec(markdown)?.[1], page.querySelector("article pre")?.textContent?.trimEnd()].map((body) => body?.replace(/\r\n/g, "\n"));
    };
    const cases: [string, string][] = [
      [`API_KEY=Bearer ${long}\nNODE_ENV=production\nPORT=3000`, "API_KEY=[masked key]\nNODE_ENV=production\nPORT=3000"],
      [`API_KEY=Bearer ${long}\nPORT=3000`, "API_KEY=[masked key]\nPORT=3000"],
      [`API_KEY=Bearer abc\nNODE_ENV=production`, "API_KEY=[masked key]\nNODE_ENV=production"],
      [`API_KEY="Bearer ${long}"\nNODE_ENV=production`, "API_KEY=[masked key]\nNODE_ENV=production"],
      [`api_key: Bearer ${long}\n\nCompleted\n\nThe end.`, "api_key: [masked key]\n\nCompleted\n\nThe end."],
      [`curl -d "password=Bearer ${long}" x`, 'curl -d "password=[masked key]" x'],
      [`{"env":"API_KEY=Bearer ${long}\\nPORT=3000"}`, '{"env":"API_KEY=[masked key]\\nPORT=3000"}'],
      // on its own, also over two lines: the output of 0.1.12
      [`Authorization: Bearer ${long}\n${long}\nnext`, "Authorization: [masked token]\nnext"],
      [`PASSWORD=\nsecret_key: Bearer ${long}\n${long}`, "PASSWORD=\n[masked key]: [masked token]"],
      [`Authorization: Bearer ${long}\nnext line`, "Authorization: [masked token]\nnext line"],
      // a second Bearer right below the first one
      [`AUTH_HEADER=Bearer ${word}\nAPI_KEY=Bearer ${long}\nNODE_ENV=production\nPORT=3000`, "AUTH_HEADER=[masked token]\nNODE_ENV=production\nPORT=3000"],
      // nothing behind Bearer, and a line of eight letters below it
      ["Authorization: Bearer\nPORT=443\nLANG=en", "Authorization: Bearer\nPORT=443\nLANG=en"],
      ["Authorization: Bearer abcd1234\nLANG=en", "Authorization: [masked token]\nLANG=en"],
      ["Authorization: Basic\nPORT=443\nLANG=en", "Authorization: Basic\nPORT=443\nLANG=en"],
      // an empty value that is a part of the Bearer above it
      [`AUTH_HEADER=Bearer ${word}\nAPI_KEY=\nNODE_ENV=production`, "AUTH_HEADER=[masked token]\nNODE_ENV=production"],
      // the second key is broken over two lines, and the word Bearer stands where a key belongs
      [`Authorization: Basic Bearer\naccess_token: Bearer\n${word}abcd`, "Authorization: Basic [masked token]: [masked key]"],
      [`Authorization: Basic Bearer\nPASSWORD=\nAPI_KEY = Bearer ${word}\nNODE_ENV=production`, "Authorization: Basic [masked token]\nAPI_KEY = [masked key]\nNODE_ENV=production"],
    ];
    for (const [input, output] of cases) {
      expect.soft(shown(input), input).toEqual([output, output]);
      expect.soft(shown(input.replaceAll("\n", "\r\n")), `CRLF ${input}`).toEqual([output, output]);
    }
  });

  it("keeps a last line with three dots below an empty Bearer", () => {
    for (const text of ["Authorization: Bearer\nDone...", "Authorization: Bearer\n\nWait...", "API_KEY=Bearer\r\n\r\nRetrying..."]) {
      const source = chat([{ type: "text", text }]);
      for (const file of [exportMarkdown(source), exportHtml(source)]) expect.soft(file, text).toMatch(/Done|Wait|Retrying/);
    }
    expect(redact("Authorization: Bearer ABC...")).toBe("Authorization: [masked key]...");
  });

  it("keeps numbered file names, with and without a project folder to mask", () => {
    const files = ["a.txt", "v1.txt", "log2.md"];
    for (const root of [null, "/", "/tmp", "/Users/demo/work/app"]) {
      const source = chat([{ type: "text", text: "in /Users/demo/work/app/src" }, { ...call("Custom", "a"), files }]);
      source.session.project_root = root;
      for (const file of [exportMarkdown(source), exportHtml(source)]) {
        expect.soft(files.filter((name) => !file.includes(name)), `${root}`).toEqual([]);
        expect.soft(file.includes("demo/work"), `${root}`).toBe(false);
      }
    }
    // whoever maps a list with them gets the same answer: both take the text alone
    for (const fn of [redact, redactWithin(/\/work\/app/g)]) {
      expect(["a0", "v1", "log2"].map(fn)).toEqual(["a0", "v1", "log2"]);
      expect(fn).toHaveLength(1);
    }
  });

  it("says in the last line what was masked in the file", () => {
    const source = chat([{ type: "text", text: 'const u = base + "token=" + t;' }, { type: "text", text: `a@demo.test, b@demo.test\nDB_PASSWORD=${word}` }]);
    expect(exportMarkdown(source).trimEnd().split("\n").pop()).toBe("Redaction marks in this file: 2 emails, 1 key.");
    expect(exportMarkdown(chat([{ type: "text", text: "Hello." }]))).toContain("\n\nRedaction: nothing recognised.\n");
    // a mark that was in the chat already is a mark in the file too
    expect(exportMarkdown(chat([{ type: "text", text: "See [masked path]." }]))).toContain("\n\nRedaction marks in this file: 1 path.\n");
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
