<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import '../app.css';
  import { page } from '$app/state';

  let { children } = $props();

  const isActive = (href: string): boolean => {
    const path = page.url.pathname;
    return path === href || path.startsWith(`${href}/`);
  };
</script>

<div class="app-shell">
  <header class="site-header">
    <div class="container header-inner">
      <a class="brand" href="/">
        <span class="brand-mark" aria-hidden="true">V</span>
        <span>VN 补丁工具</span>
      </a>
      <nav class="site-nav" aria-label="主导航">
        <a href="/search" class={{ active: isActive('/search') }}>补丁搜索</a>
        <a href="/admin" class={{ active: isActive('/admin') }}>管理后台</a>
      </nav>
    </div>
  </header>

  <main class="site-main">
    {@render children()}
  </main>

  <footer class="site-footer">
    <div class="container footer-inner">
      <span>VN 补丁工具 · 前端界面</span>
      <span class="muted small">数据来自后端接口，页面仅展示后端实际返回的内容。</span>
    </div>
  </footer>
</div>

<style>
  .app-shell {
    display: flex;
    flex-direction: column;
    min-height: 100vh;
  }
  .site-header {
    border-bottom: 1px solid var(--border);
    background: rgba(15, 17, 21, 0.9);
    backdrop-filter: blur(8px);
    position: sticky;
    top: 0;
    z-index: 10;
  }
  .header-inner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 12px 0;
    flex-wrap: wrap;
  }
  .brand {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    font-weight: 650;
    color: var(--text);
    font-size: 16px;
  }
  .brand:hover {
    text-decoration: none;
  }
  .brand-mark {
    width: 26px;
    height: 26px;
    border-radius: 8px;
    background: var(--accent-soft);
    border: 1px solid rgba(91, 157, 255, 0.4);
    color: var(--accent);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: 14px;
  }
  .site-nav {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .site-nav a {
    color: var(--muted);
    padding: 6px 12px;
    border-radius: 9px;
    font-size: 14px;
  }
  .site-nav a:hover {
    color: var(--text);
    background: var(--panel-2);
    text-decoration: none;
  }
  .site-nav a.active {
    color: var(--text);
    background: var(--accent-soft);
  }
  .site-main {
    flex: 1 1 auto;
    width: 100%;
    padding: 24px 0 40px;
  }
  .site-footer {
    border-top: 1px solid var(--border);
    padding: 16px 0;
    color: var(--muted);
    font-size: 13px;
  }
  .footer-inner {
    display: flex;
    gap: 12px;
    justify-content: space-between;
    flex-wrap: wrap;
  }
</style>
