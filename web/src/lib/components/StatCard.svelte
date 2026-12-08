<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  interface Props {
    label: string;
    value: string | number | null;
    hint?: string;
    tone?: 'default' | 'warn' | 'muted';
  }

  let { label, value, hint = '', tone = 'default' }: Props = $props();
</script>

<div class="stat-card" class:warn={tone === 'warn'} class:muted={tone === 'muted'}>
  <span class="stat-label">{label}</span>
  <strong class="stat-value">{value === null ? '—' : value}</strong>
  {#if hint}
    <span class="stat-hint">{hint}</span>
  {/if}
</div>

<style>
  .stat-card {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 16px 18px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-height: 104px;
  }
  .stat-card.warn {
    border-color: rgba(242, 181, 68, 0.45);
  }
  .stat-card.muted {
    opacity: 0.75;
  }
  .stat-label {
    color: var(--muted);
    font-size: 13px;
  }
  .stat-value {
    font-size: 28px;
    line-height: 1.2;
    font-weight: 650;
  }
  .stat-hint {
    color: var(--muted);
    font-size: 12px;
  }
</style>
