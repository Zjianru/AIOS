import { defineConfig } from '@playwright/test';

// 前端接缝测试（页面 ↔ 服务 HTTP/WS 边界替身），与 web/e2e 的真内核 e2e 分开跑。
// 这个目录的用例只证明页面读的是读面字段，不作为 DoD14 的真内核证据。
export default defineConfig({
  testDir: './seam',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  workers: 1,
  use: {
    channel: 'chrome',
    headless: true,
  },
});
