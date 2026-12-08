<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, approveReview, getReviewQueue, rejectReview } from '$lib/api';
  import { normalizeReview, pickArray } from '$lib/normalize';
  import { createResource } from '$lib/resource.svelte';
  import EmptyState from '$components/EmptyState.svelte';
  import Loading from '$components/Loading.svelte';
  import StatusMessage from '$components/StatusMessage.svelte';

  const resource = createResource(async () => pickArray(await getReviewQueue()).map(normalizeReview));

  let busyId = $state<string | null>(null);
  let busyAction = $state<'approve' | 'reject' | null>(null);
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);

  onMount(() => {
    resource.reload();
  });

  async function handleAction(itemId: string, action: 'approve' | 'reject'): Promise<void> {
    busyId = itemId;
    busyAction = action;
    feedback = null;
    try {
      if (action === 'approve') {
        await approveReview(itemId);
      } else {
        await rejectReview(itemId);
      }
      feedback = {
        tone: 'success',
        message: action === 'approve' ? '已通过该提交，队列已刷新。' : '已驳回该提交，队列已刷新。'
      };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message:
          error instanceof ApiError
            ? error.message
            : `操作失败：${action === 'approve' ? '通过' : '驳回'}提交 ${itemId} 时发生未知错误。`
      };
    } finally {
      busyId = null;
      busyAction = null;
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>待审核队列</h1>
    <span class="hint">{'接口：GET /api/review，POST /api/review/{id}/approve、/api/review/{id}/reject'}</span>
  </header>

  {#if feedback}
    <StatusMessage tone={feedback.tone} message={feedback.message} />
  {/if}

  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading}
    <Loading label="正在加载待审核队列…" />
  {:else if (resource.data ?? []).length === 0}
    <EmptyState
      title="待审核队列为空"
      description="后端 /api/review 未返回待处理条目，可能是没有新提交，也可能是后端尚未实现该接口。"
    />
  {:else}
    <ul class="queue">
      {#each resource.data ?? [] as item (item.id || item.title)}
        <li class="card queue-item">
          <header class="item-head">
            <h3 class="item-title">{item.title}</h3>
            <span class="badge">{item.status}</span>
          </header>

          {#if item.url}
            <p class="small source-url">来源链接（仅显示，打开前请先核验）：{item.url}</p>
          {/if}

          {#if item.body}
            <p class="body small">{item.body}</p>
          {/if}

          <p class="meta muted small">
            {#if item.source}来源：{item.source} · {/if}
            {#if item.createdAt}提交时间：{item.createdAt}{/if}
            {#if !item.source && !item.createdAt}后端未返回该条目的来源与时间信息{/if}
          </p>

          <footer class="actions">
            {#if item.actionable}
              <button
                type="button"
                class="btn btn-ok btn-sm"
                disabled={busyId !== null}
                onclick={() => handleAction(item.id, 'approve')}
              >
                {busyId === item.id && busyAction === 'approve' ? '处理中…' : '通过'}
              </button>
              <button
                type="button"
                class="btn btn-danger btn-sm"
                disabled={busyId !== null}
                onclick={() => handleAction(item.id, 'reject')}
              >
                {busyId === item.id && busyAction === 'reject' ? '处理中…' : '驳回'}
              </button>
            {:else}
              <span class="muted small">该条目未返回 id，无法调用审核接口（后端需返回 id 字段）。</span>
            {/if}
          </footer>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .queue {
    list-style: none;
    display: grid;
    gap: 12px;
  }
  .item-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
  }
  .item-title {
    font-size: 16px;
    font-weight: 620;
    word-break: break-word;
  }
  .body {
    color: var(--muted);
    white-space: pre-wrap;
    word-break: break-word;
  }
  .meta {
    word-break: break-word;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
    margin-top: 4px;
  }
</style>
