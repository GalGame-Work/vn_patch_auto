<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, approveReview, getReviewQueue, rejectReview } from '#lib/api.ts';
  import { normalizeReview, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const resource = createResource(async () => pickArray(await getReviewQueue()).map(normalizeReview));

  let busyId = $state<string | null>(null);
  let busyAction = $state<'approve' | 'reject' | null>(null);
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);
  let corrections = $state<Record<string, string>>({});

  onMount(() => {
    resource.reload();
  });

  function updateCorrection(itemId: string, event: Event): void {
    const target = event.currentTarget as HTMLTextAreaElement | null;
    corrections[itemId] = target?.value ?? '';
  }

  function parseCorrections(itemId: string): Record<string, unknown> | null {
    const raw = (corrections[itemId] ?? '').trim();
    if (!raw) return {};
    try {
      const value: unknown = JSON.parse(raw);
      if (!value || typeof value !== 'object' || Array.isArray(value)) {
        feedback = { tone: 'error', message: '结构化纠正必须是 JSON 对象。' };
        return null;
      }
      return value as Record<string, unknown>;
    } catch {
      feedback = { tone: 'error', message: '结构化纠正不是合法 JSON。' };
      return null;
    }
  }

  async function handleAction(itemId: string, action: 'approve' | 'reject'): Promise<void> {
    const patch = parseCorrections(itemId);
    if (patch === null) return;
    busyId = itemId;
    busyAction = action;
    feedback = null;
    try {
      if (action === 'approve') {
        await approveReview(itemId, patch);
      } else {
        await rejectReview(itemId, patch);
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
    <span class="hint">Agent 提交的归档方案需要人工确认；通过后写入归档并生成 Telegram 发布预览。</span>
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
      description="当前没有等待人工审核的方案。运行中或暂停的任务可在 Agent 任务中查看。"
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
            {#if item.source}类型：{item.source} · {/if}
            {#if item.confidence !== null}置信度：{item.confidence} · {/if}
            {#if item.archiveCount !== null}归档文件：{item.archiveCount} 个 · {/if}
            {#if item.createdAt}提交时间：{item.createdAt}{/if}
            {#if !item.source && !item.createdAt}后端未返回该条目的来源与时间信息{/if}
          </p>

          {#if item.taskId}
            <a class="small" href={`/admin/artifacts?task=${encodeURIComponent(item.taskId)}`}>核对文件、分卷和查毒证据</a>
            <p class="small"><a href={`/admin/agent/${encodeURIComponent(item.taskId)}`}>查看 Agent 任务详情、工具轨迹与完整方案 →</a></p>
          {/if}

          {#if item.actionable}
            <label class="corrections">
              结构化纠正（JSON，可选，例如 <code>{'{"project":{"canonical_name":"…"}}'}</code>）
              <textarea
                value={corrections[item.id] ?? ''}
                oninput={(event) => updateCorrection(item.id, event)}
                rows="3"
                spellcheck="false"
                placeholder={'{}'}
              ></textarea>
            </label>
          {/if}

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
  .corrections {
    display: grid;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
  }
  .corrections textarea {
    width: 100%;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--panel-2);
    color: var(--text);
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
    margin-top: 4px;
  }
</style>
