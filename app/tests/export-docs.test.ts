import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

function repositoryFile(name: string): string {
  return readFileSync(resolve(process.cwd(), "..", name), "utf8");
}

describe("export release wording", () => {
  it("does not put the unfinished export into the released 0.1.9 status", () => {
    const readme = repositoryFile("README.md");
    const status = readme.slice(readme.indexOf("## Status"));
    if (status.includes("Version 0.1.9")) {
      expect(status).toContain("no export yet");
      expect(readme).toContain("Export to Markdown or HTML is planned (not in 0.1.9)");
    }
  });

  it("describes matching growth and warns what reset throws away", () => {
    const guide = repositoryFile("docs/export-import.md");
    expect(guide).toContain("A longer chat grows only if the saved messages still match.");
    expect(guide).toContain("Delete archive and reset also throws away every other saved chat, including ones whose original files are gone.");
    expect(guide).not.toContain("newer reader");
  });

  it("keeps the 0.1.9 release notes about 0.1.9", () => {
    const notes = repositoryFile("RELEASE-NOTES.md");
    if (notes.startsWith("# Armillary 0.1.9")) {
      expect(notes).toContain("No export yet");
      expect(notes).not.toContain("20,000 messages in an export");
      expect(notes).not.toContain("the Folio shows and exports");
    }
  });
});
