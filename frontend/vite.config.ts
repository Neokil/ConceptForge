import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// During development, `npm run dev` proxies API calls to a running binary.
export default defineConfig({
  plugins: [react()],
  server: { proxy: { "/api": "http://localhost:8080" } },
});
