import { defineConfig } from '@playwright/test'

const port = 18966
const baseURL = process.env.WEBSITE_URL || 'http://127.0.0.1:' + port
export default defineConfig({
  testDir: './tests',
  workers: process.env.BROWSER_PATH ? 1 : 2,
  use: {
    baseURL,
    launchOptions: { executablePath: process.env.BROWSER_PATH },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  projects: [
    { name: 'desktop', use: { viewport: { width: 1440, height: 940 } } },
    { name: 'phone', use: { viewport: { width: 390, height: 844 }, reducedMotion: 'reduce' } },
    { name: 'narrow', use: { viewport: { width: 320, height: 720 }, reducedMotion: 'reduce' } },
  ],
  webServer: process.env.WEBSITE_URL ? undefined : {
    command: 'python3 -m http.server --bind 127.0.0.1 --directory dist ' + port,
    url: baseURL, stderr: 'ignore',
  },
})
