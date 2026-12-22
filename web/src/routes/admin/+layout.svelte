<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { page } from '$app/state';
  import AdminTokenPanel from '#lib/components/AdminTokenPanel.svelte';

  let { children } = $props();

  const links = [
    { href: '/admin', label: '总览', exact: true },
    { href: '/admin/agent', label: 'Agent 任务', exact: false },
    { href: '/admin/artifacts', label: '文件隔离区', exact: false },
    { href: '/admin/review', label: '待审核', exact: false },
    { href: '/admin/publications', label: '发布', exact: false },
    { href: '/admin/games', label: '作品', exact: false },
    { href: '/admin/patches', label: '补丁', exact: false },
    { href: '/admin/sources', label: '数据源', exact: false },
    { href: '/admin/history', label: '历史清单', exact: false },
    { href: '/admin/import', label: '频道历史', exact: false }
  ];

  const isActive = (href: string, exact: boolean): boolean => {
    const path = page.url.pathname;
    if (exact) return path === href;
    return path === href || path.startsWith(`${href}/`);
  };
</script>

<div class="container admin-layout">
  <aside class="admin-side">
    <nav class="side-nav" aria-label="管理后台导航">
      {#each links as link}
        <a href={link.href} class={{ active: isActive(link.href, link.exact) }}>{link.label}</a>
      {/each}
    </nav>
    <p class="side-note muted small">
      这是 Agent 工作台：查看工具轨迹、补充指令、审核归档方案并显式发布。
    </p>
    <AdminTokenPanel />
  </aside>

  <section class="admin-main">
    {@render children()}
  </section>
</div>

<style>
  .admin-layout {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    gap: 24px;
    align-items: start;
  }
  .admin-side {
    position: sticky;
    top: 76px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .side-nav {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .side-nav a {
    display: block;
    padding: 8px 12px;
    border-radius: 9px;
    color: var(--muted);
    font-size: 14px;
  }
  .side-nav a:hover {
    background: var(--panel-2);
    color: var(--text);
    text-decoration: none;
  }
  .side-nav a.active {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 600;
  }
  .side-note {
    padding: 0 12px;
  }
  .admin-side :global(.token-panel) {
    padding: 0 12px;
  }
  .admin-main {
    min-width: 0;
  }
  @media (max-width: 760px) {
    .admin-layout {
      grid-template-columns: minmax(0, 1fr);
      gap: 16px;
    }
    .admin-side {
      position: static;
    }
    .side-nav {
      flex-direction: row;
      flex-wrap: wrap;
    }
    .side-note {
      display: none;
    }
    .admin-side :global(.token-panel) {
      padding: 0;
    }
  }
</style>
