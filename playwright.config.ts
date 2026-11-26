import { defineConfig } from '@playwright/test';

// The preview server's port. Workers running the suite side by side each pick
// their own (RHYTHM_UI_PORT=4190 npm run test:ui); 4178 otherwise.
const port = Number(process.env.RHYTHM_UI_PORT ?? 4178);
if (!Number.isInteger(port) || port < 1024 || port > 65535) throw new Error(`RHYTHM_UI_PORT must be a port from 1024 to 65535, not ${process.env.RHYTHM_UI_PORT}`);
const origin = `http://127.0.0.1:${port}`;
// Android's WebView (PHASE6-PLAN §2.8): `Android` in the user agent puts the app in its phone shell.
const android = 'Mozilla/5.0 (Linux; Android 16; Pixel 6 Build/BP2A.250605.031; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/133.0.6943.137 Mobile Safari/537.36';
const phoneSpec = /\.phone\.spec\.ts$/;

export default defineConfig({
  testDir: './tests/ui',
  fullyParallel: true,
  workers: 2,
  timeout: 20_000,
  expect: { timeout: 5_000 },
  reporter: 'list',
  outputDir: 'node_modules/.cache/playwright-results',
  use: {
    baseURL: origin, viewport: { width: 1180, height: 800 }, trace: 'retain-on-failure',
    // Shared IPC fixtures exercise macOS regardless of the test runner's OS.
    // windows.spec.ts explicitly overrides this for the Windows UI contract.
    userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15',
  },
  projects: [
    { name: 'chromium', testIgnore: phoneSpec, use: { browserName: 'chromium' } },
    { name: 'webkit', testIgnore: phoneSpec, use: { browserName: 'webkit' } },
    // The phone shell runs only *.phone.spec.ts. Android's WebView is Chromium, so there is no WebKit phone.
    { name: 'phone', testMatch: phoneSpec, use: { browserName: 'chromium', viewport: { width: 412, height: 915 }, deviceScaleFactor: 2.625, isMobile: true, hasTouch: true, userAgent: android } },
  ],
  webServer: {
    command: `npm run build && npm exec vite preview -- --host 127.0.0.1 --port ${port} --strictPort`,
    url: origin,
    timeout: 120_000,
    reuseExistingServer: false,
  },
});
