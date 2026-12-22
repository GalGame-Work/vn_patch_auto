<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import type { SourceItem } from '#lib/types.ts';

  interface Props {
    source: SourceItem;
  }

  let { source }: Props = $props();

  const enabledText = $derived(
    source.enabled === null ? '状态未知' : source.enabled ? '已启用' : '未启用'
  );
</script>

<article class={['card source-card', { 'disabled': source.enabled === false }]}>
  <header class="card-head">
    <h3 class="card-title">
      {source.name}
      {#if source.isAI}<span class="badge badge-ai">AI</span>{/if}
    </h3>
    <span class={['badge', { 'badge-off': source.enabled === false }]}>{enabledText}</span>
  </header>

  <dl class="detail">
    {#if source.kind}
      <div><dt>类型</dt><dd>{source.kind}</dd></div>
    {/if}
    {#if source.url}
      <div><dt>地址</dt><dd class="break">{source.url}</dd></div>
    {/if}
    {#if source.status}
      <div><dt>状态</dt><dd>{source.status}</dd></div>
    {/if}
    {#if source.lastSync}
      <div><dt>最近同步</dt><dd>{source.lastSync}</dd></div>
    {/if}
  </dl>

  {#if source.note}
    <p class="note">{source.note}</p>
  {/if}
</article>

<style>
  .source-card.disabled {
    opacity: 0.72;
  }
  .card-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 10px;
  }
  .card-title {
    margin: 0;
    font-size: 16px;
    font-weight: 620;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .detail {
    margin: 12px 0 0;
    display: grid;
    gap: 6px;
    font-size: 13px;
  }
  .detail > div {
    display: flex;
    gap: 10px;
  }
  dt {
    color: var(--muted);
    flex: 0 0 68px;
  }
  dd {
    margin: 0;
    min-width: 0;
  }
  .break {
    word-break: break-all;
  }
  .note {
    margin: 10px 0 0;
    color: var(--muted);
    font-size: 13px;
  }
</style>
