import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";

function repositoryFile(name: string): string {
  return readFileSync(new URL(`../../${name}`, import.meta.url), "utf8");
}

describe("export release wording", () => {
  it("does not put the unfinished export into the released 0.1.9 status", () => {
    const readme = repositoryFile("README.md");
    const status = readme.slice(readme.indexOf("## Status"));
    if (status.includes("Version 0.1.9")) {
      expect(status).toContain("no export yet");
    }
  });

  it("keeps the 0.1.9 release notes about 0.1.9", () => {
    const notes = repositoryFile("RELEASE-NOTES.md");
    if (notes.startsWith("# Armillary 0.1.9")) {
      expect(notes).toContain("No export yet");
      expect(notes).not.toContain("20,000 messages in an export");
    }
  });
});
