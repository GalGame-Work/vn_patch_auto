<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { getSources, getStats } from '#lib/api.ts';
  import { aiStatus, normalizeSource, normalizeStats, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import StatCard from '#lib/components/StatCard.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const statsResource = createResource(async () => normalizeStats(await getStats()));
  const sourcesResource = createResource(async () => pickArray(await getSources()).map(normalizeSource));

  onMount(() => {
    statsResource.reload();
    sourcesResource.reload();
  });

  const stats = $derived(statsResource.data);
  const sources = $derived(sourcesResource.data ?? []);
  const ai = $derived(stats ? aiStatus(stats, sources) : 'unknown');

  const aiLabel = $derived(
    ai === 'enabled'
      ? '已启用'
      : ai === 'configured'
        ? '已配置（后端未报告启用状态）'
        : ai === 'missing'
          ? '未配置'
          : '后端未提供 AI 状态'
  );
</script>

<div class="stack">
  <header class="section-head">
    <h1>总览</h1>
    <span class="hint">数据来自 /api/stats 与 /api/sources，后端未提供的内容会显示为「—」。</span>
  </header>

  {#if statsResource.error}
    <StatusMessage tone="error" message={statsResource.error} retry={() => statsResource.reload()} />
  {/if}
  {#if sourcesResource.error}
    <StatusMessage tone="error" message={sourcesResource.error} retry={() => sourcesResource.reload()} />
  {/if}

  <section class="stats-grid" aria-label="统计概览">
    <StatCard
      label="作品总数"
      value={stats?.games ?? null}
      hint={stats?.games === null ? '后端未提供该统计' : '来自 /api/stats.works'}
    />
    <StatCard
      label="补丁总数"
      value={stats?.patches ?? null}
      hint={stats?.patches === null ? '后端未提供该统计' : '来自 /api/stats'}
    />
    <StatCard
      label="待审核"
      value={stats?.pending ?? null}
      hint={stats?.pending === null ? '后端未提供该统计' : '来自 /api/stats'}
      tone={stats && stats.pending !== null && stats.pending > 0 ? 'warn' : 'default'}
    />
    <StatCard
      label="数据源"
      value={stats?.sources ?? sources.length}
      hint={sources.length === 0 ? '尚未配置任何数据源' : '来自 /api/sources'}
      tone={sources.length === 0 ? 'warn' : 'default'}
    />
    <StatCard
      label="运行中任务"
      value={stats?.running ?? null}
      hint={stats?.running === null ? '后端未提供该统计' : 'Agent 正在调用工具'}
    />
    <StatCard
      label="等待审核"
      value={stats?.waiting ?? null}
      hint={stats?.waiting === null ? '后端未提供该统计' : '归档方案待人工处理'}
      tone={stats && stats.waiting !== null && stats.waiting > 0 ? 'warn' : 'default'}
    />
  </section>

  <section class="panel">
    <div class="section-head">
      <h2>运行状态</h2>
      <span class="hint">仅展示后端实际返回的状态，未实现的能力不会显示为可用。</span>
    </div>
    <div class="status-list">
      <div class="status-row">
        <span class="status-label">Agent 运行时</span>
        <span class={['badge', { 'badge-off': ai === 'missing' }]}>{stats?.runtime || aiLabel}</span>
      </div>
      <div class="status-row">
        <span class="status-label">数据源数量</span>
        <span>{sources.length === 0 ? '0（未配置）' : sources.length}</span>
      </div>
      {#if stats?.updatedAt}
        <div class="status-row">
          <span class="status-label">统计更新时间</span>
          <span>{stats.updatedAt}</span>
        </div>
      {/if}
    </div>
    {#if ai === 'missing'}
      <p class="muted small">后端报告 AI 能力未配置，自动解析 / 自动打标等功能当前不可用。</p>
    {:else if ai === 'unknown'}
      <p class="muted small">后端接口尚未返回 AI 相关状态，无法判断是否已配置。</p>
    {/if}
  </section>

  <section class="panel">
    <div class="section-head">
      <h2>数据源状态</h2>
      <a class="hint" href="/admin/sources">前往数据源配置</a>
    </div>

    {#if sourcesResource.loading}
      <Loading label="正在加载数据源…" />
    {:else if sources.length === 0}
      <EmptyState
        title="尚未配置任何数据源"
        description="后端 /api/sources 返回空列表，暂无数据可供检索。"
      />
    {:else}
      <ul class="source-list">
        {#each sources as source}
          <li>
            <span class="source-name">
              {source.name}
              {#if source.isAI}<span class="badge badge-ai">AI</span>{/if}
            </span>
            <span class={['badge', { 'badge-off': source.enabled === false }]}>
              {source.enabled === null ? '状态未知' : source.enabled ? '已启用' : '未启用'}
            </span>
            {#if source.status}<span class="muted small">{source.status}</span>{/if}
          </li>
        {/each}
      </ul>
    {/if}
  </section>
</div>

<style>
  .panel {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 16px 18px;
  }
  .status-list {
    display: grid;
    gap: 10px;
  }
  .status-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 0;
    border-bottom: 1px dashed var(--border);
    font-size: 14px;
  }
  .status-row:last-child {
    border-bottom: none;
  }
  .status-label {
    color: var(--muted);
  }
  .source-list {
    list-style: none;
    display: grid;
    gap: 10px;
  }
  .source-list li {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    padding: 8px 0;
    border-bottom: 1px dashed var(--border);
  }
  .source-list li:last-child {
    border-bottom: none;
  }
  .source-name {
    font-weight: 560;
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
</style>
