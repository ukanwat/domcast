import { resolve } from "node:path";
import { defineConfig } from "vitest/config";

export default defineConfig({
  resolve: {
    alias: {
      "@domcast/player": resolve(__dirname, "../player/src/index.ts"),
      "@domcast/capture": resolve(__dirname, "../capture/src/index.ts"),
    },
  },
  test: {
    environment: "node",
    include: ["tests/**/*.test.ts"],
  },
});
