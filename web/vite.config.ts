// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

import { sveltekit } from '@sveltejs/kit/vite';
import adapter from '@sveltejs/adapter-node';
import { defineConfig, loadEnv } from 'vite';

// 开发模式下把 /api 代理到后端，避免本地跨域。
// 后端地址可用 BACKEND_ORIGIN 覆盖，默认与后端一致使用 8080。
export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), '');
  const origin = env.BACKEND_ORIGIN || 'http://127.0.0.1:8080';

  return {
    plugins: [sveltekit({ adapter: adapter() })],
    server: {
      proxy: {
        '/api': {
          target: origin,
          changeOrigin: true
        }
      }
    }
  };
});
