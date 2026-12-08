<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  interface Props {
    message: string;
    tone?: 'error' | 'success' | 'info' | 'warning';
    retry?: () => void;
  }

  let { message, tone = 'error', retry }: Props = $props();
</script>

<div class="status status-{tone}" role={tone === 'error' ? 'alert' : 'status'}>
  <div class="status-text">{message}</div>
  {#if retry}
    <button type="button" class="btn btn-ghost btn-sm" onclick={retry}>重试</button>
  {/if}
</div>

<style>
  .status {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    border-radius: var(--radius);
    padding: 12px 14px;
    font-size: 14px;
    border: 1px solid transparent;
  }
  .status-text {
    flex: 1 1 240px;
    min-width: 0;
    word-break: break-word;
  }
  .status-error {
    background: rgba(242, 109, 109, 0.12);
    border-color: rgba(242, 109, 109, 0.4);
    color: #ffd9d9;
  }
  .status-success {
    background: rgba(62, 207, 142, 0.12);
    border-color: rgba(62, 207, 142, 0.4);
    color: #cdfbe6;
  }
  .status-info {
    background: var(--accent-soft);
    border-color: rgba(91, 157, 255, 0.4);
    color: #d6e5ff;
  }
  .status-warning {
    background: rgba(242, 181, 68, 0.12);
    border-color: rgba(242, 181, 68, 0.4);
    color: #ffe9c2;
  }
</style>
