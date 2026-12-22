<!-- SPDX-License-Identifier: MPL-2.0 -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { historyRequest, type Message, type Results } from '#lib/history.ts';
  import { hasAdminToken } from '#lib/adminAuth.svelte.ts';

  const labels = { clear: '明确匹配', candidate: '候选匹配', unmatched: '无法匹配' };
  const limit = 10;
  let q = $state('');
  let offset = $state(0);
  let data = $state<Results<Message>>({ items: [], total: 0 });
  let error = $state('');
  let feedback = $state('');
  let busy = $state(false);
  let choices = $state<Record<number, string>>({});
  let reasons = $state<Record<number, string>>({});

  async function refresh(start = 0) {
    busy = true;
    error = '';
    try {
      data = await historyRequest<Results<Message>>('telegram', { query: { q, offset: start, limit } });
      offset = start;
      choices = {};
      reasons = {};
    } catch (e) {
      error = e instanceof Error ? e.message : '加载历史消息失败';
    } finally { busy = false; }
  }

  async function save(message: Message, remove: boolean) {
    const reason = reasons[message.id]?.trim();
    if (!reason) { error = '请填写核对依据。'; return; }
    busy = true;
    feedback = error = '';
    try {
      const entry_id = remove ? null : Number(choices[message.id]);
      await historyRequest('telegram', { method: 'POST', body: { message_id: message.id, event_id: message.event_id, entry_id, reason } });
      feedback = `消息 #${message.external_id} ${remove ? '已解除关联' : `已关联清单记录 #${entry_id}`}。`;
      await refresh(offset);
    } catch (e) {
      error = e instanceof Error ? e.message : '未能保存关联';
    } finally { busy = false; }
  }

  onMount(() => { if (hasAdminToken()) void refresh(); });
</script>

<section class="stack links" aria-busy={busy}>
  <header class="section-head">
    <h2 id="links-heading">清单关联 · {data.total} 条消息</h2>
    <a href="/admin/history">查找清单编号 →</a>
  </header>
  <p class="muted small">按原帖和清单核对，明确匹配也需人工确认。可选择候选，或填写其他压缩文件的记录编号来修正。编辑后的新消息需要重新确认。</p>
  <search>
    <form class="row" method="get" action="/admin/import" aria-labelledby="links-heading" onsubmit={(e) => { e.preventDefault(); feedback = ''; refresh(); }}>
      <input type="search" name="q" aria-label="检索频道历史" placeholder="搜索正文、附件名或原帖链接" bind:value={q} />
      <button class="btn" disabled={busy}>检索消息</button>
    </form>
  </search>
  {#if error}<p role="alert" class="error-text">{error}</p>{/if}
  <p role="status">{busy ? '正在核对…' : feedback}</p>
  {#each data.items as message (message.id)}
    <article class="card">
      <header class="row">
        <a href={message.url} target="_blank" rel="noreferrer">原帖 #{message.external_id}</a>
        <span class="muted small">{message.date || '原始日期未知'}</span>
        <span class="badge">{labels[message.analysis.status]}</span>
      </header>
      {#if message.reply_to_message_id}<p class="muted small">回复原帖 #{message.reply_to_message_id}</p>{/if}
      {#if message.attachment_name}<p>原帖附件 · {message.attachment_name}</p>{/if}
      {#if message.analysis.note}<p class="muted small">{message.analysis.note}</p>{/if}
      <p class="text">{message.text || '无文字内容'}</p>
      {#each message.links as link}<p class="muted small">{link}</p>{/each}
      {#if message.entry_id}
        <p class="confirmed">已确认 #{message.entry_id} · {message.file_name}</p>
      {:else if message.event_id}<p>已人工解除关联</p>{/if}
      {#if message.reason}<p class="muted small">上次依据 · {message.reason}</p>{/if}
      {#if message.analysis.total > 20}<p>仅展示得分最高的 20 条，共 {message.analysis.total} 条候选。</p>{/if}
      {#each message.analysis.candidates as candidate}
        <div class="choice">
          <button type="button" class="btn btn-sm" aria-pressed={choices[message.id] === String(candidate.entry_id)} disabled={busy}
            onclick={() => choices[message.id] = String(candidate.entry_id)}>选择 #{candidate.entry_id}</button>
          <div>
            <p>{candidate.file_name}</p>
            <p class="muted small">{candidate.source} · 第 {candidate.line_no} 行</p>
            <p class="small">{candidate.reasons.join(' · ')}（{candidate.score} 分）</p>
          </div>
        </div>
      {/each}
      <form class="row" method="post" action="/api/history/telegram" aria-label={`人工核对消息 ${message.external_id}`} onsubmit={(e) => { e.preventDefault(); save(message, false); }}>
        <label>清单编号<input name="entry_id" type="text" inputmode="numeric" pattern="[1-9][0-9]*" placeholder="选择或填写编号" bind:value={choices[message.id]} disabled={busy} required /></label>
        <label>核对依据<input type="text" name="reason" required maxlength="500" bind:value={reasons[message.id]} placeholder="说明确认、修正或解除的原因" disabled={busy} /></label>
        <button class="btn btn-primary" disabled={busy}>{message.entry_id ? '修正关联' : '确认关联'}</button>
        {#if message.entry_id}<button type="button" class="btn" disabled={busy} onclick={() => save(message, true)}>解除关联</button>{/if}
      </form>
    </article>
  {/each}
  <div class="row">
    <button class="btn" disabled={busy || offset === 0} onclick={() => refresh(offset - limit)}>上一页</button>
    <span>第 {offset / limit + 1} 页</span>
    <button class="btn" disabled={busy || offset + limit >= data.total} onclick={() => refresh(offset + limit)}>下一页</button>
  </div>
</section>

<style>
  .links { overflow-wrap: anywhere; }
  .text { white-space: pre-wrap; }
  .confirmed { color: var(--ok); }
  .choice { display: flex; align-items: start; flex-wrap: wrap; gap: 12px; border-top: 1px solid var(--border); padding-block: 12px; }
  .choice div, input[type='search'] { flex: 1 1 240px; min-width: 0; }
  button[aria-pressed='true'] { border-color: var(--accent); color: var(--accent); }
  form { align-items: end; }
  label { flex: 1 1 220px; }
  label:first-child { flex-basis: 110px; }
</style>
