<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { ApiError, createSource, getSources } from '#lib/api.ts';
  import { normalizeSource, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import SourceCard from '#lib/components/SourceCard.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  const resource = createResource(async () => pickArray(await getSources()).map(normalizeSource));

  onMount(() => {
    resource.reload();
  });

  const sources = $derived(resource.data ?? []);
  const enabledCount = $derived(sources.filter((source) => source.enabled === true).length);

  // ---- 创建数据源表单 ----

  /** 预置 kind 与其配置字段；「custom」支持 API 未来新增的任意 kind。 */
  const KIND_OPTIONS = [
    { value: 'github_releases', label: 'github_releases（GitHub 发布）', configKey: 'repo', configLabel: '仓库', configPlaceholder: 'owner/repo，例如：some-user/some-game-patch' },
    { value: 'rss', label: 'rss（RSS 订阅）', configKey: 'url', configLabel: '订阅地址', configPlaceholder: 'https://example.com/feed.xml' },
    { value: 'atom', label: 'atom（Atom 订阅）', configKey: 'url', configLabel: '订阅地址', configPlaceholder: 'https://example.com/feed.atom' },
    { value: 'website', label: 'website（网页，未实现读取）', configKey: 'url', configLabel: '页面地址', configPlaceholder: 'https://example.com/patches' },
    { value: 'telegram', label: 'telegram（频道，未实现读取）', configKey: 'url', configLabel: '频道地址', configPlaceholder: 'https://t.me/some_channel' }
  ] as const;

  const UNIMPLEMENTED_KINDS = ['website', 'telegram'];
  const URL_KINDS = ['rss', 'atom', 'website', 'telegram'];

  let kind = $state<string>('github_releases');
  let customKind = $state('');
  let name = $state('');
  let configValue = $state('');
  let enabled = $state(true);
  let submitting = $state(false);
  let formFeedback = $state<{ tone: 'success' | 'error'; message: string } | null>(null);
  let attempted = $state(false);

  const isCustom = $derived(kind === 'custom');
  const effectiveKind = $derived(isCustom ? customKind.trim() : kind);
  const option = $derived(KIND_OPTIONS.find((item) => item.value === kind));
  const isUnimplementedKind = $derived(UNIMPLEMENTED_KINDS.includes(effectiveKind));

  function isHttpUrl(value: string): boolean {
    return /^https?:\/\//i.test(value.trim());
  }

  const configValid = $derived.by(() => {
    if (isCustom) {
      const trimmed = configValue.trim();
      if (!trimmed) return true; // 允许空配置对象
      try {
        const parsed: unknown = JSON.parse(trimmed);
        if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return false;
        return Object.values(parsed as Record<string, unknown>).every(
          (item) => typeof item === 'string' || typeof item === 'number' || typeof item === 'boolean'
        );
      } catch {
        return false;
      }
    }
    const key = option?.configKey ?? '';
    if (!key) return true;
    const value = configValue.trim();
    if (!value) return false;
    return URL_KINDS.includes(kind) ? isHttpUrl(value) : true;
  });

  const canSubmit = $derived(!submitting);

  function buildConfig(): Record<string, string> | null {
    if (isCustom) {
      const trimmed = configValue.trim();
      if (!trimmed) return {};
      try {
        const parsed = JSON.parse(trimmed) as Record<string, unknown>;
        const result: Record<string, string> = {};
        for (const [key, value] of Object.entries(parsed)) {
          result[key] = String(value);
        }
        return result;
      } catch {
        return null;
      }
    }
    const key = option?.configKey ?? '';
    if (!key) return {};
    const value = configValue.trim();
    if (!value) return null;
    return { [key]: value };
  }

  function resetForm(): void {
    name = '';
    configValue = '';
    customKind = '';
    enabled = true;
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    formFeedback = null;
    attempted = true;

    const config = buildConfig();
    if (config === null || !configValid || (isCustom && !customKind.trim())) {
      formFeedback = { tone: 'error', message: '配置格式不正确：请检查必填项或 JSON 格式。' };
      return;
    }

    submitting = true;
    try {
      await createSource({
        name: name.trim(),
        kind: effectiveKind,
        config,
        enabled
      });
      formFeedback = {
        tone: 'success',
        message: `数据源「${name.trim()}」已创建（${effectiveKind}），列表已刷新。`
      };
      resetForm();
      await resource.reload();
    } catch (error) {
      formFeedback = {
        tone: 'error',
        message:
          error instanceof ApiError
            ? `创建失败：${error.message}`
            : '创建失败：调用 POST /api/sources 时发生未知错误，请稍后重试。'
      };
    } finally {
      submitting = false;
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>数据源配置</h1>
    <span class="hint">接口：GET /api/sources、POST /api/sources（需管理员令牌）</span>
  </header>

  {#if resource.error}
    <StatusMessage tone="error" message={resource.error} retry={() => resource.reload()} />
  {/if}

  {#if resource.loading}
    <Loading label="正在加载数据源…" />
  {:else if sources.length === 0}
    <EmptyState
      title="尚未配置任何数据源"
      description="可在下方创建第一个数据源，创建后由后端负责抓取。"
    />
  {:else}
    <p class="muted small">
      共 {sources.length} 个数据源，其中 {enabledCount} 个处于已启用状态。
    </p>
    <div class="grid-wide">
      {#each sources as source (source.id || source.name)}
        <SourceCard {source} />
      {/each}
    </div>
  {/if}

  <section class="panel">
    <div class="section-head">
      <h2 id="new-source-title">新增数据源</h2>
      <span class="hint">POST /api/sources，提交 JSON {'{ name, kind, config, enabled }'}</span>
    </div>

    {#if formFeedback}
      <StatusMessage tone={formFeedback.tone} message={formFeedback.message} />
    {/if}

    <form class="source-form" action="/api/sources" method="post" aria-labelledby="new-source-title" onsubmit={handleSubmit}>
      <div class="form-grid">
        <label class="field">
          <span>名称 <span class="field-hint">（必填）</span></span>
          <input id="source-name" name="name" type="text" bind:value={name} maxlength="120" placeholder="例如：某某汉化组发布页" required />
        </label>

        <label class="field">
          <span>类型 kind</span>
          <select id="source-kind" name="kind" bind:value={kind}>
            {#each KIND_OPTIONS as item}
              <option value={item.value}>{item.label}</option>
            {/each}
            <option value="custom">自定义（API 未来新增的 kind）</option>
          </select>
        </label>

        {#if isCustom}
          <label class="field">
            <span>自定义 kind 名称 <span class="field-hint">（必填，需与后端约定一致）</span></span>
            <input id="custom-source-kind" name="custom_kind" type="text" bind:value={customKind} placeholder="例如：github_tags" required />
          </label>
          <label class="field">
            <span id="custom-config-help">config（JSON 对象，值须为字符串/数字/布尔，可为空 {'{}'}）</span>
            <textarea
              id="source-config"
              name="config"
              bind:value={configValue}
              class="mono"
              placeholder={'{"url": "https://example.com"}'}
              aria-invalid={attempted && !configValid}
              aria-describedby={attempted && !configValid ? 'source-config-error' : 'custom-config-help'}
            ></textarea>
            {#if attempted && !configValid}
              <span id="source-config-error" class="field-error">JSON 格式不正确，或包含数组/嵌套对象。</span>
            {/if}
          </label>
        {:else}
          <label class="field">
            <span id="source-config-label">{option?.configLabel ?? '配置'} <span class="field-hint">（必填，写入 config.{option?.configKey}）</span></span>
            <input
              id="source-config"
              name="config"
              type={URL_KINDS.includes(kind) ? 'url' : 'text'}
              bind:value={configValue}
              placeholder={option?.configPlaceholder ?? ''}
              class={{ mono: kind === 'github_releases' }}
              required
              aria-invalid={attempted && !configValid}
              aria-describedby={attempted && !configValid ? 'source-config-error' : 'source-config-label'}
            />
            {#if attempted && !configValid}
              <span id="source-config-error" class="field-error">{URL_KINDS.includes(kind) ? '请输入完整的 HTTP 或 HTTPS 地址。' : '请检查配置内容。'}</span>
            {/if}
          </label>
        {/if}

        <label class="check-field">
          <input id="source-enabled" name="enabled" type="checkbox" bind:checked={enabled} />
          <span>创建后立即启用</span>
        </label>
      </div>

      {#if isUnimplementedKind}
        <div class="kind-note">
          注意：website / telegram 目前仅作为扩展类型占位，后端尚未实现这两类数据源的读取，
          创建后不会产生抓取结果。
        </div>
      {/if}

      <div class="row">
        <button type="submit" class="btn btn-primary" disabled={!canSubmit}>
          {submitting ? '提交中…' : '创建数据源'}
        </button>
        <span class="muted small">提交成功后列表会自动刷新。</span>
      </div>
    </form>
  </section>
</div>

<style>
  .panel {
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 16px 18px;
  }
  .source-form {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .form-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 14px;
    align-items: start;
  }
  .check-field {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 24px;
    font-size: 14px;
    cursor: pointer;
  }
  .check-field input {
    width: auto;
  }
  .field-error {
    color: #ffd9d9;
    font-size: 12px;
  }
  .kind-note {
    background: rgba(242, 181, 68, 0.12);
    border: 1px solid rgba(242, 181, 68, 0.4);
    color: #ffe9c2;
    border-radius: var(--radius);
    padding: 10px 14px;
    font-size: 13px;
  }
</style>
