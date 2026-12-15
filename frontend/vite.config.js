import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import path from "node:path";

export default defineConfig({
  plugins: [react()],
  base: "/static/",
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  build: {
    outDir: path.resolve(__dirname, "../devicebreeder/static/dist"),
    emptyOutDir: true,
    rollupOptions: { output: { manualChunks: { react: ["react", "react-dom"], controls: ["@ui-sdk/react/date-input", "@ui-sdk/react/segmented-control"] } } },
  },
});
