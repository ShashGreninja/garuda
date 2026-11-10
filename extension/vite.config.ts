import { resolve } from "node:path";
import preact from "@preact/preset-vite";
import { defineConfig } from "vitest/config";

const src = resolve(__dirname, "src");

export default defineConfig({
  root: src,
  publicDir: resolve(__dirname, "public"),
  base: "",
  plugins: [preact()],
  build: {
    outDir: resolve(__dirname, "dist"),
    emptyOutDir: true,
    target: "chrome116",
    // The preload polyfill uses fetch, which the extension's CSP (connect-src 'none') blocks.
    modulePreload: false,
    sourcemap: false,
    rollupOptions: {
      input: {
        sidepanel: resolve(src, "pages/sidepanel.html"),
        approval: resolve(src, "pages/approval.html"),
        options: resolve(src, "pages/options.html"),
        sw: resolve(src, "sw/index.ts"),
      },
      output: {
        entryFileNames: (chunk) => (chunk.name === "sw" ? "sw.js" : "assets/[name]-[hash].js"),
        chunkFileNames: "assets/[name]-[hash].js",
        // Keep page-only code (preact, the UI) out of the chunks the service worker imports.
        manualChunks(id) {
          if (/node_modules\/(preact|@preact)\//.test(id)) return "preact";
          if (/node_modules\/(viem|ox|abitype|@noble|@scure|valibot|idb)\//.test(id)) return "chain";
          return undefined;
        },
        assetFileNames: "assets/[name]-[hash][extname]",
      },
    },
  },
  test: {
    root: __dirname,
    include: ["tests/**/*.test.ts"],
    environment: "node",
    setupFiles: ["tests/setup.ts"],
    testTimeout: 60_000,
    hookTimeout: 60_000,
  },
});
