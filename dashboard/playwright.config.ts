import { defineConfig } from "@playwright/test";
export default defineConfig({
  workers: 2,
  reporter: process.env.GITHUB_ACTIONS ? [["list"], ["github"]] : "list",
  timeout: 20000,
  use: {
    baseURL: "http://127.0.0.1:4185",
    launchOptions: {
      executablePath: process.env.CHROME_BIN ?? "/usr/bin/chromium",
    },
  },
  webServer: {
    command:
      "npm exec -- vite preview --host 127.0.0.1 --port 4185 --strictPort --bypass-lock",
    url: "http://127.0.0.1:4185",
  },
});
