<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { getPatches } from '#lib/api.ts';
  import { normalizePatch, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import PatchCard from '#lib/components/PatchCard.svelte';
  import SearchBar from '#lib/components/SearchBar.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  let query = $state('');
  let applied = $state('');

  const resource = createResource(async () => pickArray(await getPatches(applied)).map(normalizePatch));

  onMount(() => {
    resource.reload();
  });

  function handleSearch(value: string): void {
    applied = value;
    resource.reload();
  }

</script>

<div class="stack">
  <header class="section-head">
    <h1>补丁列表</h1>
    <a href="/admin/publications">查看预览和发布记录 →</a>
  </header>

  <SearchBar
    label="搜索补丁"
    placeholder="输入补丁标题、游戏名或汉化组后回车"
    bind:value={query}
    busy={resource.loading}
    onsearch={handleSearch}
  />

  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading}
    <Loading label="正在加载补丁列表…" />
  {:else if (resource.data ?? []).length === 0}
    <EmptyState
      title={applied ? '没有匹配的补丁' : '暂无补丁数据'}
      description={applied
        ? `后端未返回与「${applied}」匹配的补丁。`
        : '后端 /api/patches 未返回任何补丁记录，可能尚未完成数据抓取。'}
    />
  {:else}
    <p class="muted small">共 {resource.data?.length ?? 0} 条记录{applied ? `（关键词：${applied}）` : ''}</p>
    <div class="grid-wide">
      {#each resource.data ?? [] as patch (patch.id || patch.title)}
        <PatchCard {patch} />
      {/each}
    </div>
  {/if}
</div>
