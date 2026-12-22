<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import type { PatchItem } from '#lib/types.ts';

  interface Props {
    patch: PatchItem;
  }

  let { patch }: Props = $props();

  const meta = $derived(
    [
      patch.game ? `游戏：${patch.game}` : '',
      patch.version ? `版本：${patch.version}` : '',
      patch.platform ? `平台：${patch.platform}` : '',
      patch.size ? `大小：${patch.size}` : '',
      patch.source ? `来源：${patch.source}` : '',
      patch.createdAt ? `时间：${patch.createdAt}` : ''
    ].filter(Boolean)
  );
</script>

<article class="card patch-card">
  <header class="card-head">
    <h3 class="card-title">{patch.title}</h3>
    {#if patch.status}
      <span class="badge">{patch.status}</span>
    {/if}
  </header>

  {#if meta.length > 0}
    <ul class="meta">
      {#each meta as item}
        <li>{item}</li>
      {/each}
    </ul>
  {:else}
    <p class="muted small">后端未返回该补丁的详细字段。</p>
  {/if}
  {#if patch.summary}
    <p class="patch-summary">{patch.summary}</p>
  {/if}

  <footer class="card-foot">
    {#if patch.url}
      <a class="btn btn-ghost btn-sm" href={patch.url} target="_blank" rel="noreferrer noopener">打开链接</a>
    {/if}
    {#if patch.id}<span class="tag mono">ID：{patch.id}</span>{/if}
  </footer>
</article>

<style>
  .patch-summary {
    color: var(--muted);
    font-size: 13px;
    white-space: pre-line;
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
  }
  .meta {
    list-style: none;
    margin: 10px 0 0;
    padding: 0;
    display: grid;
    gap: 4px;
    color: var(--muted);
    font-size: 13px;
  }
</style>
