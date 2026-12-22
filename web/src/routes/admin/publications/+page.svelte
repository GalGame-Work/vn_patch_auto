<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, getPublications, publishPublication } from '#lib/api.ts';
  import { normalizePublication, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const resource = createResource(async () =>
    pickArray(await getPublications()).map(normalizePublication)
  );

  let busyId = $state('');
  let armedId = $state('');
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);

  onMount(() => {
    resource.reload();
  });

  function stateClass(state: string): string {
    if (state === 'published') return 'state-ok';
    if (state === 'sending') return 'state-warn';
    if (state === 'failed') return 'state-bad';
    return 'state-idle';
  }

  async function publish(id: string): Promise<void> {
    if (armedId !== id) {
      armedId = id;
      feedback = { tone: 'success', message: '再次点击同一按钮确认发送；发送后不会重复发布同一版本。' };
      return;
    }
    busyId = id;
    armedId = '';
    feedback = null;
    try {
      await publishPublication(id);
      feedback = { tone: 'success', message: '已发送到 Telegram 频道。' };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `发布失败：${error.message}` : '发布失败：未知错误。'
      };
    } finally {
      busyId = '';
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>Telegram 发布</h1>
    <span class="hint">归档审核通过后生成预览；发送是显式提交边界，同一版本不会重复发布。</span>
  </header>

  {#if feedback}
    <StatusMessage tone={feedback.tone} message={feedback.message} />
  {/if}

  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading}
    <Loading label="正在加载发布记录…" />
  {:else if (resource.data ?? []).length === 0}
    <EmptyState title="暂无发布记录" description="审核通过一个归档方案后，发布会出现在这里等待确认。" />
  {:else}
    <ul class="publication-list">
      {#each resource.data ?? [] as item (item.id)}
        <li class="card publication-item">
          <header class="item-head">
            <div>
              <h3 class="item-title">{item.workTitle || item.projectName || '未命名发布'}</h3>
              <p class="muted small">
                {#if item.projectName}项目：{item.projectName} · {/if}
                {#if item.publishedAt}发布于 {item.publishedAt}{/if}
                {#if item.messageId} · 消息 ID {item.messageId}{/if}
              </p>
            </div>
            <span class={`badge ${stateClass(item.state)}`}>{item.state}</span>
          </header>

          <pre class="preview small">{item.text}</pre>

          {#if item.state === 'preview'}
            <div class="actions">
              <button
                type="button"
                class={['btn btn-primary btn-sm', { confirming: armedId === item.id }]}
                disabled={busyId === item.id}
                onclick={() => publish(item.id)}
              >
                {busyId === item.id ? '发送中…' : armedId === item.id ? '再次点击确认发送' : '确认发布到 Telegram'}
              </button>
              {#if armedId === item.id}
                <button type="button" class="btn btn-sm" onclick={() => (armedId = '')}>取消</button>
              {/if}
            </div>
          {:else if item.state === 'sending'}
            <p class="muted small">正在发送，或上一次发送异常中断；请刷新确认最终状态。</p>
          {:else if item.state === 'failed'}
            <p class="error-text small">上次发送失败；请检查 Telegram 配置和后端日志。</p>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .publication-list {
    list-style: none;
    display: grid;
    gap: 12px;
  }
  .item-head {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 10px;
  }
  .item-title {
    font-size: 16px;
    font-weight: 620;
    word-break: break-word;
  }
  .preview {
    margin: 8px 0 0;
    padding: 10px 12px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--panel-2);
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 360px;
    overflow-y: auto;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }
  .confirming {
    outline: 2px solid #b26a00;
    outline-offset: 1px;
  }
  .state-warn {
    color: #b26a00;
    border-color: #b26a00;
  }
  .state-bad,
  .error-text {
    color: #c0392b;
  }
  .state-ok {
    color: #1e8449;
    border-color: #1e8449;
  }
</style>
