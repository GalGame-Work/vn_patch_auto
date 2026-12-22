<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { clearAdminToken, getAdminToken, hasAdminToken, setAdminToken } from '#lib/adminAuth.svelte.ts';

  let open = $state(false);
  let draft = $state('');
  let notice = $state('');

  const saved = $derived(hasAdminToken());

  function save(): void {
    const value = draft.trim();
    if (value.length < 32) {
      notice = '管理员令牌至少需要 32 个字符。';
      return;
    }
    setAdminToken(value);
    draft = '';
    notice = '';
    open = false;
  }

  function clear(): void {
    clearAdminToken();
    draft = '';
    notice = '已清除令牌，管理接口请求将不再附带认证信息。';
  }
</script>

<div class="token-panel">
  <div class="row">
    <button type="button" class="btn btn-ghost btn-sm" aria-expanded={open} aria-controls="admin-token-form" onclick={() => (open = !open)}>
      管理员令牌
      <span class={['badge', { 'badge-off': !saved }]}>{saved ? '已设置' : '未设置'}</span>
    </button>
    {#if saved}
      <button type="button" class="btn btn-ghost btn-sm" onclick={clear}>清除令牌</button>
    {/if}
    {#if notice}
      <span class="muted small" role="status">{notice}</span>
    {/if}
  </div>

  {#if open}
    <form
      id="admin-token-form"
      class="token-form"
      aria-label="管理员令牌设置"
      onsubmit={(event) => {
        event.preventDefault();
        save();
      }}
    >
      <label class="field" for="admin-token-input">
        <span>ADMIN_TOKEN <span class="field-hint">（仅保存在当前标签页的 sessionStorage，关闭后失效）</span></span>
        <input id="admin-token-input" class="token-input" name="admin_token" type="password" bind:value={draft} placeholder="输入后端配置的管理员令牌" autocomplete="on" minlength="32" required />
      </label>
      <div class="row">
        <button type="submit" class="btn btn-primary btn-sm">保存</button>
        <button type="button" class="btn btn-ghost btn-sm" onclick={() => (open = false)}>取消</button>
        <span class="muted small">
          {#if getAdminToken()}当前令牌已设置；重复保存会覆盖。{:else}未设置令牌时，管理接口会返回 401。{/if}
        </span>
      </div>
    </form>
  {/if}
</div>

<style>
  .token-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .token-form {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 14px;
    display: grid;
    gap: 10px;
    max-width: 520px;
  }
</style>
