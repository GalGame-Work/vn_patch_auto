<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { ApiError, importTelegramHistory } from '#lib/api.ts';
  import HistoryLinks from '#lib/components/HistoryLinks.svelte';
  let revision = $state(0);
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const MAX_FILE_BYTES = 45 * 1024 * 1024;
  const MAX_MESSAGES = 5000;

  let channel = $state('');
  let exportData = $state<unknown>(null);
  let fileName = $state('');
  let messageCount = $state(0);
  let fileError = $state('');
  let feedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);
  let submitting = $state(false);

  function hasMessages(value: unknown): value is { messages: unknown[] } {
    return typeof value === 'object' && value !== null && 'messages' in value && Array.isArray(value.messages);
  }

  async function handleFileChange(event: Event): Promise<void> {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    exportData = null;
    fileName = '';
    messageCount = 0;
    fileError = '';
    feedback = null;
    if (!file) return;
    if (file.size > MAX_FILE_BYTES) {
      fileError = '文件不能超过 45 MiB。';
      input.value = '';
      return;
    }
    try {
      const parsed: unknown = JSON.parse(await file.text());
      if (!hasMessages(parsed)) {
        fileError = '文件格式不正确：需要 Telegram Desktop 导出的 JSON，并包含 messages 数组。';
        return;
      }
      if (parsed.messages.length > MAX_MESSAGES) {
        fileError = `单次最多导入 ${MAX_MESSAGES} 条消息，请在 Telegram Desktop 分批导出。`;
        return;
      }
      exportData = parsed;
      fileName = file.name;
      messageCount = parsed.messages.length;
    } catch {
      fileError = '无法解析 JSON 文件，请确认文件完整且格式正确。';
    }
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    feedback = null;
    if (!exportData) {
      fileError = '请选择有效的 Telegram Desktop JSON 文件。';
      return;
    }
    submitting = true;
    try {
      const result = await importTelegramHistory({ channel: channel.trim(), export: exportData });
      revision++;
      feedback = {
        tone: 'success',
        message: `导入完成：建立 ${result.imported} 条历史索引，跳过 ${result.skipped} 条；没有向频道发送消息。`
      };
      exportData = null;
      fileName = '';
      messageCount = 0;
      const input = document.getElementById('telegram-export') as HTMLInputElement | null;
      if (input) input.value = '';
    } catch (error) {
      feedback = {
        tone: 'error',
        message: error instanceof ApiError ? `导入失败：${error.message}` : '导入失败：发生未知错误，请稍后重试。'
      };
    } finally {
      submitting = false;
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>导入频道历史</h1>
    <span class="hint">Telegram Desktop JSON</span>
  </header>

  <div class="notice">
    保存消息证据、日期、附件名和原始链接。可在下方核对与<a href="/admin/history">历史清单</a>的关联，导入和关联均不会发送消息。
  </div>

  {#if feedback}
    <StatusMessage tone={feedback.tone} message={feedback.message} />
  {/if}

  <form class="import-form" action="/api/import/telegram" method="post" aria-labelledby="import-title" onsubmit={handleSubmit}>
    <h3 id="import-title">选择历史导出文件</h3>
    <label class="field" for="import-channel">
      <span>公开频道用户名 <span class="field-hint">（必填，例如 @example_channel）</span></span>
      <input
        id="import-channel"
        name="channel"
        type="text"
        bind:value={channel}
        placeholder="@example_channel"
        minlength="6"
        maxlength="33"
        autocomplete="url"
        autocapitalize="none"
        spellcheck="false"
        required
      />
    </label>

    <label class="field" for="telegram-export">
      <span>Telegram Desktop JSON <span class="field-hint">（最大 45 MiB，每次最多 5000 条消息）</span></span>
      <input
        id="telegram-export"
        name="export_file"
        type="file"
        accept="application/json,.json"
        required
        onchange={handleFileChange}
        aria-invalid={Boolean(fileError)}
        aria-describedby={fileError ? 'export-error' : 'export-help'}
      />
      <span id="export-help" class="field-hint">可选择 Telegram Desktop 导出的 JSON。若只有 messages.html 等分页，请先用仓库的 scripts/telegram_html.py 转换整个目录。</span>
      {#if fileError}
        <span id="export-error" class="field-error">{fileError}</span>
      {/if}
    </label>

    {#if exportData}
      <p class="muted small" role="status">已解析：{fileName}，共 {messageCount} 条消息。</p>
    {/if}

    <button class="btn btn-primary" type="submit" disabled={submitting}>
      {submitting ? '正在导入…' : '导入历史索引'}
    </button>
  </form>
  {#key revision}<HistoryLinks />{/key}
</div>

<style>
  .notice,
  .import-form {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 16px 18px;
  }
  .notice {
    color: var(--muted);
    font-size: 14px;
  }
  .import-form {
    display: grid;
    gap: 16px;
    max-width: 720px;
  }
  .import-form h3 {
    font-size: 17px;
  }
  .field-error {
    color: #ffd9d9;
    font-size: 13px;
  }
  input[type='file'] {
    max-width: 100%;
    color: var(--text);
    font: inherit;
    font-size: 1rem;
  }
</style>
