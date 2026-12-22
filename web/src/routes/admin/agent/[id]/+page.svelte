<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { page } from '$app/state';
  import { onMount } from 'svelte';
  import {
    ApiError,
    addTaskInstruction,
    approveReview,
    getTask,
    publishPublication,
    rejectReview,
    taskAction
  } from '#lib/api.ts';
  import { asRecord, num, str } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import type { Json, TaskDetail } from '#lib/types.ts';
  import Loading from '#lib/components/Loading.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const id = $derived(page.params.id ?? '');
  const resource = createResource(async () => (await getTask(id)) as TaskDetail);
  const detail = $derived(resource.data);
  const task = $derived(asRecord(detail?.task));
  const review = $derived(detail?.review ? asRecord(detail.review) : null);
  const reviewId = $derived(review ? str(review, 'id') : '');
  const plan = $derived(review ? asRecord(review.plan) : null);
  const normalized = $derived(plan ? asRecord(plan.normalized) : null);
  const publication = $derived(detail?.publications?.[0] ? asRecord(detail.publications[0]) : null);
  const publicationId = $derived(publication ? str(publication, 'id') : '');
  const usage = $derived(asRecord(task.usage));

  let busy = $state('');
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);
  let instruction = $state('');
  let correctionsText = $state('{}');
  let reviewInstructions = $state('');

  onMount(() => {
    resource.reload();
    const timer = setInterval(() => {
      const state = str(task, 'state');
      if (state === 'running' || state === 'queued') resource.reload();
    }, 3000);
    return () => clearInterval(timer);
  });

  function parseCorrections(): Json | null {
    try {
      const value: unknown = correctionsText.trim() ? JSON.parse(correctionsText) : {};
      if (!value || typeof value !== 'object' || Array.isArray(value)) {
        feedback = { tone: 'error', message: '纠正内容必须是 JSON 对象。' };
        return null;
      }
      return value as Json;
    } catch {
      feedback = { tone: 'error', message: '纠正内容不是合法 JSON。' };
      return null;
    }
  }

  async function runAction(action: 'pause' | 'resume' | 'cancel' | 'rerun'): Promise<void> {
    busy = action;
    feedback = null;
    try {
      await taskAction(id, action);
      feedback = { tone: 'success', message: `已提交 ${action}。` };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `${action} 失败：${error.message}` : `${action} 失败：未知错误。`
      };
    } finally {
      busy = '';
    }
  }

  async function submitInstruction(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!instruction.trim()) return;
    busy = 'instruction';
    feedback = null;
    try {
      await addTaskInstruction(id, instruction.trim());
      instruction = '';
      feedback = { tone: 'success', message: '已追加人工指令；暂停中的任务需手动恢复。' };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `追加指令失败：${error.message}` : '追加指令失败：未知错误。'
      };
    } finally {
      busy = '';
    }
  }

  async function decide(approve: boolean): Promise<void> {
    if (!reviewId) return;
    const corrections = parseCorrections();
    if (corrections === null) return;
    busy = approve ? 'approve' : 'reject';
    feedback = null;
    try {
      if (approve) {
        const result = asRecord(await approveReview(reviewId, corrections, reviewInstructions || undefined));
        const publicationState = asRecord(result.publication).state;
        feedback = {
          tone: 'success',
          message: `已审核通过，归档已持久化；发布预览状态：${String(publicationState ?? 'preview')}。`
        };
      } else {
        await rejectReview(reviewId, corrections, reviewInstructions || undefined);
        feedback = { tone: 'success', message: '已驳回该归档方案。' };
      }
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `审核失败：${error.message}` : '审核失败：未知错误。'
      };
    } finally {
      busy = '';
    }
  }

  async function publish(): Promise<void> {
    if (!publicationId) return;
    busy = 'publish';
    feedback = null;
    try {
      await publishPublication(publicationId);
      feedback = { tone: 'success', message: '已发送到 Telegram 频道。' };
      await resource.reload();
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `发布失败：${error.message}` : '发布失败：未知错误。'
      };
    } finally {
      busy = '';
    }
  }

  function pretty(value: unknown): string {
    return JSON.stringify(value ?? null, null, 2);
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>任务详情</h1>
    <span class="hint">任务 ID：{id}</span>
  </header>

  {#if feedback}
    <StatusMessage tone={feedback.tone} message={feedback.message} />
  {/if}
  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading && !detail}
    <Loading label="正在加载任务…" />
  {:else if detail}
    <section class="panel">
      <div class="section-head">
        <h2>{str(task, 'goal') || '未命名任务'}</h2>
        <span class="badge">{str(task, 'state') || 'unknown'}</span>
      </div>
      <div class="meta-grid">
        <div><span class="muted small">类型</span><strong>{str(task, 'kind')}</strong></div>
        <div><span class="muted small">触发</span><strong>{str(task, 'trigger')}</strong></div>
        <div><span class="muted small">运行时</span><strong>{str(task, 'runtime')}</strong></div>
        <div><span class="muted small">模型</span><strong>{str(task, 'model') || '—'}</strong></div>
        <div><span class="muted small">步骤</span><strong>{num(task, 'step') ?? 0}</strong></div>
        <div><span class="muted small">开始</span><strong>{str(task, 'started_at') || '—'}</strong></div>
        <div><span class="muted small">结束</span><strong>{str(task, 'finished_at') || '—'}</strong></div>
        <div><span class="muted small">更新时间</span><strong>{str(task, 'updated_at')}</strong></div>
      </div>
      {#if str(task, 'error')}
        <p class="error-text small">错误：{str(task, 'error')}</p>
      {/if}

      <div class="actions">
        {#if ['queued', 'running', 'waiting_review'].includes(str(task, 'state'))}
          <button type="button" class="btn btn-sm" disabled={Boolean(busy)} onclick={() => runAction('pause')}>暂停</button>
        {/if}
        {#if ['paused', 'failed'].includes(str(task, 'state'))}
          <button type="button" class="btn btn-sm" disabled={Boolean(busy)} onclick={() => runAction('resume')}>恢复</button>
        {/if}
        {#if !['succeeded', 'cancelled', 'rejected'].includes(str(task, 'state'))}
          <button type="button" class="btn btn-sm btn-danger" disabled={Boolean(busy)} onclick={() => runAction('cancel')}>取消</button>
        {/if}
        {#if ['failed', 'paused', 'cancelled', 'waiting_review', 'rejected'].includes(str(task, 'state'))}
          <button type="button" class="btn btn-sm" disabled={Boolean(busy)} onclick={() => runAction('rerun')}>重跑</button>
        {/if}
        <button type="button" class="btn btn-sm" onclick={() => resource.reload()}>刷新</button>
      </div>

      <div class="usage-grid">
        <div><span class="muted small">输入 token</span><strong>{num(usage, 'input_tokens') ?? '—'}</strong></div>
        <div><span class="muted small">输出 token</span><strong>{num(usage, 'output_tokens') ?? '—'}</strong></div>
        <div><span class="muted small">总 token</span><strong>{num(usage, 'total_tokens') ?? '—'}</strong></div>
        <div><span class="muted small">模型调用</span><strong>{num(usage, 'model_calls') ?? '—'}</strong></div>
        <div><span class="muted small">工具调用</span><strong>{num(usage, 'tool_calls') ?? '—'}</strong></div>
        <div><span class="muted small">成本 USD</span><strong>{num(usage, 'cost_usd') ?? '—'}</strong></div>
      </div>
    </section>

    <section class="panel">
      <div class="section-head"><h2>人工指令</h2></div>
      <form class="instruction-form" onsubmit={submitInstruction}>
        <textarea bind:value={instruction} rows="3" placeholder="补充说明、纠正方向或要求重新核对某条证据…"></textarea>
        <button type="submit" class="btn btn-primary btn-sm" disabled={busy === 'instruction' || !instruction.trim()}>
          {busy === 'instruction' ? '追加中…' : '追加指令'}
        </button>
      </form>
      {#if str(task, 'instructions')}
        <pre class="pre small">{str(task, 'instructions')}</pre>
      {/if}
    </section>

    {#if review}
      <section class="panel">
        <div class="section-head">
          <h2>归档方案审核</h2>
          <span class="badge">{str(review, 'state')}</span>
        </div>
        {#if normalized}
          <div class="meta-grid">
            <div><span class="muted small">作品</span><strong>{str(asRecord(normalized.work), 'chinese_title') || str(asRecord(normalized.work), 'original_title') || '—'}</strong></div>
            <div><span class="muted small">VNDB</span><strong>{str(asRecord(normalized.work), 'vndb_id') || '—'}</strong></div>
            <div><span class="muted small">项目</span><strong>{str(asRecord(normalized.project), 'canonical_name') || '—'}</strong></div>
            <div><span class="muted small">类型</span><strong>{str(asRecord(normalized.project), 'patch_type') || '—'}</strong></div>
            <div><span class="muted small">版本</span><strong>{str(asRecord(normalized.version), 'version') || '—'}</strong></div>
            <div><span class="muted small">来源</span><strong class="break">{str(asRecord(normalized.version), 'source_url') || '—'}</strong></div>
            <div><span class="muted small">置信度</span><strong>{num(normalized, 'confidence') ?? '—'}</strong></div>
            <div><span class="muted small">归档数</span><strong>{Array.isArray(normalized.archives) ? normalized.archives.length : 0}</strong></div>
          </div>
          {#if str(asRecord(normalized.project), 'summary')}
            <p class="small">{str(asRecord(normalized.project), 'summary')}</p>
          {/if}
          {#if str(normalized, 'notes')}
            <p class="muted small">备注：{str(normalized, 'notes')}</p>
          {/if}
          <details>
            <summary class="small">查看完整方案 JSON</summary>
            <pre class="pre small">{pretty(plan)}</pre>
          </details>
        {:else}
          <pre class="pre small">{pretty(plan)}</pre>
        {/if}

        {#if str(review, 'state') === 'pending' && str(task, 'state') === 'waiting_review'}
          <div class="review-form">
            <label>
              结构化纠正（JSON，可选）
              <textarea bind:value={correctionsText} rows="5" spellcheck="false"></textarea>
            </label>
            <label>
              审核说明（可选）
              <input bind:value={reviewInstructions} placeholder="例如：已核对 DLsite 发行版" autocomplete="off" />
            </label>
            <div class="actions">
              <button type="button" class="btn btn-ok btn-sm" disabled={Boolean(busy)} onclick={() => decide(true)}>
                {busy === 'approve' ? '处理中…' : '审核通过'}
              </button>
              <button type="button" class="btn btn-danger btn-sm" disabled={Boolean(busy)} onclick={() => decide(false)}>
                {busy === 'reject' ? '处理中…' : '驳回'}
              </button>
            </div>
            <p class="muted small">
              纠正只能修改作品、项目、版本的人类可读字段；不能修改来源链接、内容哈希或收录排除声明。
            </p>
          </div>
        {:else}
          <p class="muted small">
            审核人：{str(review, 'reviewer') || '—'} · 决定时间：{str(review, 'decided_at') || '—'}
          </p>
        {/if}
      </section>
    {/if}

    {#if publication}
      <section class="panel">
        <div class="section-head">
          <h2>Telegram 发布预览</h2>
          <span class="badge">{str(publication, 'state')}</span>
        </div>
        <pre class="pre small">{str(publication, 'text')}</pre>
        {#if str(publication, 'state') === 'preview' && publicationId}
          <div class="actions">
            <button type="button" class="btn btn-primary btn-sm" disabled={Boolean(busy)} onclick={publish}>
              {busy === 'publish' ? '发送中…' : '确认发布到 Telegram'}
            </button>
          </div>
          <p class="muted small">发布是显式提交边界；同一版本成功后不可重复发送。</p>
        {:else if str(publication, 'message_id')}
          <p class="muted small">频道消息 ID：{str(publication, 'message_id')}</p>
        {/if}
      </section>
    {/if}

    <section class="panel">
      <div class="section-head">
        <h2>工具调用历史</h2>
        <span class="hint">{detail.tool_calls.length} 次</span>
      </div>
      {#if detail.tool_calls.length === 0}
        <p class="muted small">尚未调用工具。</p>
      {:else}
        <div class="trace">
          {#each detail.tool_calls.map(asRecord) as record, index (index)}
            <details class="trace-item">
              <summary>
                <span class="mono">{str(record, 'tool_name')}</span>
                <span class={['badge', { 'badge-bad': str(record, 'status') === 'error' }]}>
                  {str(record, 'status')}
                </span>
                <span class="muted small">{num(record, 'duration_ms') ?? 0} ms</span>
                {#if str(record, 'error_code')}<span class="error-text small">{str(record, 'error_code')}</span>{/if}
              </summary>
              <div class="trace-body">
                <p class="muted small">参数</p>
                <pre class="pre small">{pretty(record.arguments)}</pre>
                <p class="muted small">结构化结果</p>
                <pre class="pre small">{pretty(record.result)}</pre>
              </div>
            </details>
          {/each}
        </div>
      {/if}
    </section>

    <section class="panel">
      <div class="section-head">
        <h2>事件轨迹</h2>
        <span class="hint">{detail.events.length} 条</span>
      </div>
      <div class="trace">
        {#each detail.events.map(asRecord) as record, index (index)}
          <details class="trace-item">
            <summary>
              <span class="mono">{str(record, 'kind')}</span>
              <span class="muted small">#{num(record, 'seq') ?? index + 1} · {str(record, 'created_at')}</span>
            </summary>
            <pre class="pre small">{pretty(record.payload)}</pre>
          </details>
        {/each}
      </div>
    </section>

    <section class="panel">
      <div class="section-head"><h2>任务输入</h2></div>
      <pre class="pre small">{pretty(task.input)}</pre>
    </section>
  {/if}
</div>

<style>
  .meta-grid,
  .usage-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 10px 16px;
  }
  .meta-grid > div,
  .usage-grid > div {
    display: grid;
    gap: 2px;
    padding: 6px 0;
    border-bottom: 1px dashed var(--border);
  }
  .meta-grid strong,
  .usage-grid strong {
    font-weight: 600;
    word-break: break-word;
  }
  .break {
    word-break: break-all;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 12px;
  }
  .instruction-form,
  .review-form {
    display: grid;
    gap: 10px;
  }
  .instruction-form textarea,
  .review-form textarea,
  .review-form input {
    width: 100%;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--panel-2);
    color: var(--text);
    font: inherit;
  }
  .instruction-form button {
    justify-self: end;
  }
  .review-form label {
    display: grid;
    gap: 6px;
    font-size: 13px;
    color: var(--muted);
  }
  .pre {
    margin: 8px 0 0;
    padding: 10px 12px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--panel-2);
    color: var(--text);
    white-space: pre-wrap;
    word-break: break-word;
    overflow-x: auto;
    max-height: 420px;
    overflow-y: auto;
  }
  .mono {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 13px;
  }
  .trace {
    display: grid;
    gap: 8px;
  }
  .trace-item {
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 10px;
    background: var(--panel-2);
  }
  .trace-item summary {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    align-items: center;
    cursor: pointer;
  }
  .trace-body {
    margin-top: 8px;
  }
  .error-text {
    color: #c0392b;
  }
</style>
