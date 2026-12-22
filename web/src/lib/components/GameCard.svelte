<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import type { GameItem } from '#lib/types.ts';

  interface Props {
    game: GameItem;
  }

  let { game }: Props = $props();
</script>

<article class="card game-card">
  <header class="card-head">
    <h3 class="card-title">{game.name}</h3>
    {#if game.status}
      <span class="badge">{game.status}</span>
    {/if}
  </header>

  {#if game.aliases.length > 0}
    <p class="aliases">别名：{game.aliases.join(' / ')}</p>
  {/if}

  <footer class="card-foot">
    {#if game.source}<span class="tag">来源：{game.source}</span>{/if}
    {#each game.extra as item}
      <span class="tag">{item}</span>
    {/each}
    {#if game.id}<span class="tag mono">ID：{game.id}</span>{/if}
  </footer>
</article>

<style>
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
  .aliases {
    margin: 8px 0 0;
    color: var(--muted);
    font-size: 13px;
    word-break: break-word;
  }
</style>
