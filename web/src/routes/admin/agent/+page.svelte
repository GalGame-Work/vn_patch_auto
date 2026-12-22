<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { goto } from '$app/navigation';
  import { onMount } from 'svelte';
  import { ApiError, createTask, getTasks, taskAction } from '#lib/api.ts';
  import { asRecord, normalizeTask, pickArray, str } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  let stateFilter = $state('');
  let appliedFilter = $state('');
  let busyId = $state('');
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);

  let evidenceId = $state('');
  let url = $state('');
  let title = $state('');
  let body = $state('');
  let goal = $state('');
  let instructions = $state('');
  let runtime = $state('native');
  let model = $state('');
  let creating = $state(false);

  const resource = createResource(async () =>
    pickArray(await getTasks(appliedFilter)).map(normalizeTask)
  );

  onMount(() => {
    resource.reload();
  });

  function applyFilter(): void {
    appliedFilter = stateFilter;
    resource.reload();
  }

  async function handleCreate(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    feedback = null;
    if (!evidenceId.trim() && !url.trim()) {
      feedback = { tone: 'error', message: '需要填写已有证据 ID 或来源 URL 之一。' };
      return;
    }
    creating = true;
    try {
      const result = asRecord(
        await createTask({
          evidence_id: evidenceId.trim() || undefined,
          url: url.trim() || undefined,
          title: title.trim() || undefined,
          body,
          goal: goal.trim() || undefined,
          instructions: instructions.trim(),
          runtime,
          model: model.trim() || undefined,
          kind: 'ingest_source'
        })
      );
      const id = str(result, 'id', 'task_id');
      if (!id) {
        feedback = { tone: 'error', message: '后端未返回任务 ID，请查看服务日志。' };
        return;
      }
      await goto(`/admin/agent/${encodeURIComponent(id)}`);
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `创建任务失败：${error.message}` : '创建任务失败：未知错误。'
      };
    } finally {
      creating = false;
    }
  }

  async function handleAction(id: string, action: 'pause' | 'resume' | 'cancel' | 'rerun'): Promise<void> {
    busyId = id;
    feedback = null;
    try {
      await taskAction(id, action);
      feedback = { tone: 'success', message: `已提交 ${action} 操作。` };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `${action} 失败：${error.message}` : `${action} 失败：未知错误。`
      };
    } finally {
      busyId = '';
    }
  }

  function stateClass(state: string): string {
    if (state === 'running') return 'state-running';
    if (state === 'waiting_review' || state === 'paused') return 'state-warn';
    if (state === 'failed' || state === 'rejected' || state === 'cancelled') return 'state-bad';
    if (state === 'succeeded') return 'state-ok';
    return 'state-idle';
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>Agent 任务</h1>
    <span class="hint">输入一条来源记录后，Agent 自主选择工具；这里展示任务、状态与人工干预入口。</span>
  </header>

  {#if feedback}
    <StatusMessage tone={feedback.tone} message={feedback.message} />
  {/if}

  <section class="panel create-panel">
    <div class="section-head">
      <h2>导入来源并开始任务</h2>
      <span class="hint">已有证据 ID 与来源 URL 二选一；正文属于不可信数据，只作为材料。</span>
    </div>
    <form class="create-form" onsubmit={handleCreate}>
      <label>
        证据 ID
        <input bind:value={evidenceId} placeholder="已导入 evidence 的 ID（可选）" autocomplete="off" />
      </label>
      <label>
        来源 URL
        <input bind:value={url} placeholder="https://…（公开页面，可选）" autocomplete="off" />
      </label>
      <label>
        标题
        <input bind:value={title} placeholder="来源标题" autocomplete="off" />
      </label>
      <label class="wide">
        正文摘录
        <textarea bind:value={body} rows="4" placeholder="粘贴来源正文；不要包含凭据。"></textarea>
      </label>
      <label class="wide">
        任务目标
        <input bind:value={goal} placeholder="留空则自动生成" autocomplete="off" />
      </label>
      <label class="wide">
        人工追加指令
        <input bind:value={instructions} placeholder="例如：优先核对 DLsite 版发行信息" autocomplete="off" />
      </label>
      <label>
        运行时
        <select bind:value={runtime}>
          <option value="native">native（Rust 原生循环）</option>
          <option value="opencode">opencode（MCP 回传）</option>
        </select>
      </label>
      <label>
        模型
        <input bind:value={model} placeholder="留空使用后端配置" autocomplete="off" />
      </label>
      <div class="wide form-actions">
        <button type="submit" class="btn btn-primary" disabled={creating}>
          {creating ? '创建中…' : '创建任务'}
        </button>
      </div>
    </form>
    {#if url.trim() || evidenceId.trim()}
      <p class="muted small">
        导入会先写入一条证据记录。若来源是游戏本体、体验版或纯 AI 翻译，Agent 应拒绝归档。
      </p>
    {/if}
  </section>

  <section class="panel">
    <div class="section-head">
      <h2>任务列表</h2>
      <div class="filters">
        <select bind:value={stateFilter}>
          <option value="">全部状态</option>
          <option value="queued">queued</option>
          <option value="running">running</option>
          <option value="waiting_review">waiting_review</option>
          <option value="paused">paused</option>
          <option value="succeeded">succeeded</option>
          <option value="failed">failed</option>
          <option value="cancelled">cancelled</option>
          <option value="rejected">rejected</option>
        </select>
        <button type="button" class="btn btn-sm" onclick={applyFilter}>筛选</button>
        <button type="button" class="btn btn-sm" onclick={() => resource.reload()}>刷新</button>
      </div>
    </div>

    {#if resource.error}
      <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
    {:else if resource.loading}
      <Loading label="正在加载任务…" />
    {:else if (resource.data ?? []).length === 0}
      <EmptyState title="暂无任务" description="导入一条来源记录后，任务会出现在这里。" />
    {:else}
      <div class="task-list">
        {#each resource.data ?? [] as task (task.id)}
          <article class="task-row">
            <div class="task-main">
              <a class="task-title" href={`/admin/agent/${encodeURIComponent(task.id)}`}>{task.goal}</a>
              <div class="task-meta muted small">
                <span class={`state ${stateClass(task.state)}`}>{task.state}</span>
                <span>{task.kind} · {task.trigger}</span>
                <span>{task.runtime || 'runtime?'}{task.model ? ` · ${task.model}` : ''}</span>
                <span>step {task.step ?? 0}</span>
                <span>{task.updatedAt || task.createdAt}</span>
              </div>
              {#if task.error}<p class="error-text small">{task.error}</p>{/if}
            </div>
            <div class="task-actions">
              <a class="btn btn-sm" href={`/admin/agent/${encodeURIComponent(task.id)}`}>详情</a>
              <a class="btn btn-sm" href={`/admin/artifacts?task=${encodeURIComponent(task.id)}`}>隔离文件</a>
              {#if task.reviewId}
                <a class="btn btn-sm btn-ok" href={`/admin/review`}>审核</a>
              {/if}
              {#if ['queued', 'running', 'waiting_review'].includes(task.state)}
                <button type="button" class="btn btn-sm" disabled={busyId === task.id} onclick={() => handleAction(task.id, 'pause')}>暂停</button>
              {/if}
              {#if ['paused', 'failed'].includes(task.state)}
                <button type="button" class="btn btn-sm" disabled={busyId === task.id} onclick={() => handleAction(task.id, 'resume')}>恢复</button>
              {/if}
              {#if !['succeeded', 'cancelled', 'rejected'].includes(task.state)}
                <button type="button" class="btn btn-sm btn-danger" disabled={busyId === task.id} onclick={() => handleAction(task.id, 'cancel')}>取消</button>
              {/if}
              {#if !['queued', 'running'].includes(task.state)}
                <button type="button" class="btn btn-sm" disabled={busyId === task.id} onclick={() => handleAction(task.id, 'rerun')}>重跑</button>
              {/if}
            </div>
          </article>
        {/each}
      </div>
    {/if}
  </section>
</div>

<style>
  .create-form {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
  }
  .create-form label {
    display: grid;
    gap: 6px;
    font-size: 13px;
    color: var(--muted);
  }
  .create-form .wide {
    grid-column: 1 / -1;
  }
  .create-form input,
  .create-form textarea,
  .create-form select,
  .filters select {
    width: 100%;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--panel-2);
    color: var(--text);
    font: inherit;
  }
  .form-actions {
    display: flex;
    justify-content: flex-end;
  }
  .filters {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .filters select {
    width: auto;
    padding: 6px 8px;
  }
  .task-list {
    display: grid;
    gap: 10px;
  }
  .task-row {
    display: flex;
    gap: 12px;
    justify-content: space-between;
    align-items: flex-start;
    padding: 12px 0;
    border-bottom: 1px dashed var(--border);
  }
  .task-row:last-child {
    border-bottom: none;
  }
  .task-main {
    min-width: 0;
    display: grid;
    gap: 6px;
  }
  .task-title {
    font-weight: 600;
    word-break: break-word;
  }
  .task-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 12px;
    align-items: center;
  }
  .task-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    justify-content: flex-end;
  }
  .state {
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    font-size: 12px;
  }
  .state-running {
    color: var(--accent);
    border-color: var(--accent);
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
  @media (max-width: 760px) {
    .create-form {
      grid-template-columns: minmax(0, 1fr);
    }
    .task-row {
      flex-direction: column;
    }
    .task-actions {
      justify-content: flex-start;
    }
  }
</style>
