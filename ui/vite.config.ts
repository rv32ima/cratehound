import { defineConfig } from "vite";
import preact from "@preact/preset-vite";
import { viteSingleFile } from "vite-plugin-singlefile";

export default defineConfig({
  plugins: [preact(), viteSingleFile()],
  server: {
    proxy: {
      "/api": "http://127.0.0.1:8265",
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
});
