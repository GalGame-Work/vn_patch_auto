<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { getStats } from '$lib/api';
  import { normalizeStats } from '$lib/normalize';
  import { createResource } from '$lib/resource.svelte';
  import StatCard from '$components/StatCard.svelte';
  import StatusMessage from '$components/StatusMessage.svelte';

  const resource = createResource(async () => normalizeStats(await getStats()));

  onMount(() => {
    resource.reload();
  });

  let keyword = $state('');

  function goSearch(): void {
    const q = keyword.trim();
    goto(q ? `/search?q=${encodeURIComponent(q)}` : '/search');
  }
</script>

<div class="container stack hero-wrap">
  <section class="hero stack">
    <h1>VN 补丁工具</h1>
    <p class="muted">
      集中检索与分发视觉小说补丁：支持多数据源抓取、AI 辅助整理与人工审核。
      数据由后端服务提供，此处为配套的管理与检索界面。
    </p>
    <form class="hero-search" role="search" onsubmit={(event) => { event.preventDefault(); goSearch(); }}>
      <input type="search" bind:value={keyword} placeholder="输入游戏名，例如：千恋万花" aria-label="搜索补丁" />
      <button type="submit" class="btn btn-primary">搜索补丁</button>
    </form>
    <div class="row hero-links">
      <a class="btn btn-ghost btn-sm" href="/admin">进入管理后台</a>
      <a class="btn btn-ghost btn-sm" href="/search#submit">提交补丁线索</a>
    </div>
  </section>

  <section class="stack-sm">
    <div class="section-head">
      <h2>收录概况</h2>
      <span class="hint">数据来自 /api/stats，后端未提供时显示「—」。</span>
    </div>
    {#if resource.error}
      <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
    {:else if resource.loading}
      <p class="muted small">正在获取统计…</p>
    {:else}
      <div class="stats-grid">
        <StatCard label="游戏" value={resource.data?.games ?? null} />
        <StatCard label="补丁" value={resource.data?.patches ?? null} />
        <StatCard label="待审核" value={resource.data?.pending ?? null} />
        <StatCard label="数据源" value={resource.data?.sources ?? null} />
      </div>
    {/if}
  </section>
</div>

<style>
  .hero-wrap {
    padding-top: 28px;
  }
  .hero {
    background: linear-gradient(135deg, rgba(91, 157, 255, 0.1), rgba(91, 157, 255, 0.02));
    border: 1px solid var(--border);
    border-radius: 16px;
    padding: 34px 30px;
    gap: 16px;
  }
  .hero h1 {
    font-size: 30px;
    font-weight: 700;
  }
  .hero p {
    max-width: 640px;
  }
  .hero-search {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    max-width: 560px;
  }
  .hero-search input {
    flex: 1 1 240px;
  }
  .hero-links {
    margin-top: 2px;
  }
</style>
