<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  interface Props {
    title: string;
    description?: string;
    action?: string;
    onaction?: () => void;
  }

  let { title, description = '', action = '', onaction }: Props = $props();
</script>

<div class="empty">
  <p class="empty-title">{title}</p>
  {#if description}
    <p class="empty-desc">{description}</p>
  {/if}
  {#if action && onaction}
    <button type="button" class="btn btn-ghost btn-sm" onclick={onaction}>{action}</button>
  {/if}
</div>

<style>
  .empty {
    border: 1px dashed var(--border);
    border-radius: var(--radius);
    background: rgba(255, 255, 255, 0.015);
    padding: 26px 20px;
    text-align: center;
    color: var(--muted);
  }
  .empty-title {
    margin: 0 0 6px;
    color: var(--text);
    font-size: 15px;
  }
  .empty-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.7;
  }
  .empty + :global(.empty) {
    margin-top: 12px;
  }
</style>
