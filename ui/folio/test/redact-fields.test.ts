import { describe, expect, it } from "vitest";
import { redact } from "../src/redact";

const secret = ["invented", "Blue", "Marble"].join("");
const second = ["second", "Orchid", "Lantern"].join("");

describe("named secret redaction", () => {
  it("masks the whole value for quoted and unquoted fields", () => {
    const cases = [
      `{"password":"${secret}"}`,
      `{'passwd':'${secret}'}`,
      `secret="Demo!${secret}"`,
      `token='${secret}'`,
      `api_key=${secret}`,
      `access-token: ${secret},`,
      `client_secret = "${secret}"`,
    ];
    for (const input of cases) {
      const out = redact(input);
      expect(out, input).not.toContain(secret);
      expect(out, input).toContain("[masked key]");
    }
  });

  it("takes a quoted value to its real closing quote, escapes included", () => {
    const inputs = [
      `password="before\\"${secret}after" tail`,
      `password='one\\'${secret}two' tail`,
      `password="!#$%&()*+-./<>?[]{}|_${secret}" tail`,
    ];
    for (const input of inputs) {
      const out = redact(input);
      expect(out, input).not.toContain(secret);
      expect(out, input).toContain("tail");
    }
  });

  it("stops an unquoted value only at whitespace, comma or semicolon", () => {
    const out = redact(`password=${secret}; token=${second}, next`);
    expect(out).not.toContain(secret);
    expect(out).not.toContain(second);
    expect(out).toContain("next");
  });

  it("masks the bearer key in an assignment line", () => {
    const out = redact(`AUTH=Bearer ${secret}\nnext line`);
    expect(out).toContain("AUTH=[masked token]");
    expect(out).not.toContain(secret);
    expect(out).toContain("next line");
    const named = redact(`api_key=Bearer ${secret}\nnext line`);
    expect(named).toContain("api_key=[masked key]");
    expect(named).not.toContain(secret);
    expect(named).toContain("next line");
  });

  it("keeps ordinary prose readable", () => {
    expect(redact("the password is wrong")).toBe("the password is wrong");
    expect(redact("token count: 12")).toBe("token count: 12");
  });

  it("stays linear on five megabytes full of quotes", () => {
    const piece = `password="quoted\\"signs '${secret} still secret" prose 'with' "quotes" and token count: 12\n`;
    const input = piece.repeat(Math.ceil((5 * 1024 * 1024) / piece.length));
    const start = performance.now();
    const out = redact(input);
    const elapsed = performance.now() - start;
    expect(input.length).toBeGreaterThanOrEqual(5 * 1024 * 1024);
    expect(out).not.toContain(secret);
    expect(elapsed).toBeLessThan(1500);
  });
});
