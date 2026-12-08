// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

import adapter from '@sveltejs/adapter-node';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

/** @type {import('@sveltejs/kit').Config} */
const config = {
  preprocess: vitePreprocess(),
  kit: {
    // ssr=false（见 src/routes/+layout.ts）：adapter-node 会为所有页面路由
    // 返回客户端壳，由浏览器端完成渲染；/api 由同域反向代理转发到后端。
    adapter: adapter(),
    alias: {
      $components: 'src/lib/components'
    }
  }
};

export default config;
