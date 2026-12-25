import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    globals: true,
    environment: "jsdom",
    setupFiles: ["./tests/setup.ts"],
    // Longer than one wait in tests/setup.ts, so a wait that is never met says what was missing.
    testTimeout: 20000,
  },
});
