import { defineConfig } from "vitest/config";

export default defineConfig({
  // Tests run the source with the live code in (see scripts/build.mjs).
  define: { __LIVE__: "true" },
  test: {
    environment: "jsdom",
    globals: false,
    include: ["tests/**/*.test.ts"],
  },
});
