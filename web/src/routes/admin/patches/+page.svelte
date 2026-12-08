<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, getPatches, publishItem } from '$lib/api';
  import { normalizePatch, pickArray } from '$lib/normalize';
  import { createResource } from '$lib/resource.svelte';
  import EmptyState from '$components/EmptyState.svelte';
  import Loading from '$components/Loading.svelte';
  import PatchCard from '$components/PatchCard.svelte';
  import SearchBar from '$components/SearchBar.svelte';
  import StatusMessage from '$components/StatusMessage.svelte';

  let query = $state('');
  let applied = $state('');
  let publishingId = $state('');
  let publishFeedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);

  const resource = createResource(async () => pickArray(await getPatches(applied)).map(normalizePatch));

  onMount(() => {
    resource.reload();
  });

  function handleSearch(value: string): void {
    applied = value;
    resource.reload();
  }

  async function handlePublish(id: string): Promise<void> {
    publishingId = id;
    publishFeedback = null;
    try {
      const result = await publishItem(id);
      publishFeedback = {
        tone: 'success',
        message: result.updated_existing ? '已更新频道中的历史消息。' : '已发布到 Telegram 频道。'
      };
      await resource.reload();
    } catch (error) {
      publishFeedback = {
        tone: 'error',
        message: error instanceof ApiError ? `发布失败：${error.message}` : '发布失败：发生未知错误。'
      };
    } finally {
      publishingId = '';
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>补丁列表</h1>
    <span class="hint">接口：GET /api/patches?q=…</span>
  </header>

  <SearchBar
    label="搜索补丁"
    placeholder="输入补丁标题、游戏名或版本号后回车"
    bind:value={query}
    busy={resource.loading}
    onsearch={handleSearch}
  />

  {#if publishFeedback}
    <StatusMessage tone={publishFeedback.tone} message={publishFeedback.message} />
  {/if}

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
        <article class="patch-admin-item">
          <PatchCard {patch} />
          <button
            type="button"
            class="btn btn-primary"
            disabled={!patch.id || publishingId === patch.id}
            onclick={() => handlePublish(patch.id)}
          >
            {publishingId === patch.id ? '处理中…' : '发布 / 更新到 Telegram'}
          </button>
        </article>
      {/each}
    </div>
  {/if}
</div>

<style>
  .patch-admin-item {
    display: grid;
    grid-template-rows: 1fr auto;
    gap: 10px;
  }
  .patch-admin-item > .btn {
    justify-self: start;
  }
</style>
