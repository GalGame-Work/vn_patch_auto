<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { getGames } from '#lib/api.ts';
  import { normalizeGame, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import GameCard from '#lib/components/GameCard.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import SearchBar from '#lib/components/SearchBar.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  let query = $state('');
  let applied = $state('');

  const resource = createResource(async () => pickArray(await getGames(applied)).map(normalizeGame));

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
    <h1>游戏列表</h1>
    <span class="hint">接口：GET /api/games?q=…</span>
  </header>

  <SearchBar
    label="搜索游戏"
    placeholder="输入游戏名或别名后回车"
    bind:value={query}
    busy={resource.loading}
    onsearch={handleSearch}
  />

  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading}
    <Loading label="正在加载游戏列表…" />
  {:else if (resource.data ?? []).length === 0}
    <EmptyState
      title={applied ? '没有匹配的游戏' : '暂无游戏数据'}
      description={applied
        ? `后端未返回与「${applied}」匹配的游戏。`
        : '后端 /api/games 未返回任何游戏记录，可能尚未完成数据抓取。'}
    />
  {:else}
    <p class="muted small">共 {resource.data?.length ?? 0} 条记录{applied ? `（关键词：${applied}）` : ''}</p>
    <div class="grid">
      {#each resource.data ?? [] as game (game.id || game.name)}
        <GameCard {game} />
      {/each}
    </div>
  {/if}
</div>
