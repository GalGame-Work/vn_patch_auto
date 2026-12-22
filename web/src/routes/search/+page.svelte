<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { onMount } from 'svelte';
  import { page } from '$app/state';
  import { ApiError, getGames, getPatches, submitPatch } from '#lib/api.ts';
  import { normalizeGame, normalizePatch, pickArray } from '#lib/normalize.ts';
  import { createResource } from '#lib/resource.svelte.ts';
  import EmptyState from '#lib/components/EmptyState.svelte';
  import Loading from '#lib/components/Loading.svelte';
  import PatchCard from '#lib/components/PatchCard.svelte';
  import SearchBar from '#lib/components/SearchBar.svelte';
  import StatusMessage from '#lib/components/StatusMessage.svelte';

  // 初始关键词来自 URL 中的 ?q=，之后由本页搜索框维护。
  const initialQuery: string = page.url.searchParams.get('q') ?? '';
  let applied = $state(initialQuery);
  let query = $state(initialQuery);

  // 搜索页只读取游戏与补丁；补丁为主结果，游戏作为匹配到的条目一并展示。
  const patchesResource = createResource(async () => pickArray(await getPatches(applied)).map(normalizePatch));
  const gamesResource = createResource(async () => pickArray(await getGames(applied)).map(normalizeGame));

  onMount(() => {
    patchesResource.reload();
    gamesResource.reload();
  });

  // 停留在本页时 URL 中的 q 变化（如浏览器前进/后退）则重新搜索。
  $effect(() => {
    const urlQuery = page.url.searchParams.get('q') ?? '';
    if (urlQuery && urlQuery !== applied) {
      applied = urlQuery;
      query = urlQuery;
      patchesResource.reload();
      gamesResource.reload();
    }
  });

  function handleSearch(value: string): void {
    applied = value;
    patchesResource.reload();
    gamesResource.reload();
  }

  // 提交补丁
  let url = $state('');
  let title = $state('');
  let body = $state('');
  let submitting = $state(false);
  let submitResult = $state<{ tone: 'success' | 'error'; message: string } | null>(null);

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    submitResult = null;
    submitting = true;
    try {
      await submitPatch({ url: url.trim(), title: title.trim(), body: body.trim() });
      submitResult = {
        tone: 'success',
        message: '提交成功，已进入待审核队列，管理员审核通过后会出现在搜索结果中。'
      };
      url = '';
      title = '';
      body = '';
    } catch (error) {
      submitResult = {
        tone: 'error',
        message:
          error instanceof ApiError
            ? `提交失败：${error.message}`
            : '提交失败：调用 POST /api/submissions 时发生未知错误，请稍后重试。'
      };
    } finally {
      submitting = false;
    }
  }
</script>

<div class="stack">
  <header class="section-head">
    <h1>补丁搜索</h1>
    <span class="hint">公开页面：搜索后端已收录的游戏与补丁。</span>
  </header>

  <SearchBar
    label="搜索补丁或游戏"
    placeholder="输入游戏名、补丁标题或版本号后回车"
    bind:value={query}
    busy={patchesResource.loading || gamesResource.loading}
    onsearch={handleSearch}
  />

  {#if patchesResource.error || gamesResource.error}
    <StatusMessage
      tone="error"
      message={[patchesResource.error, gamesResource.error].filter(Boolean).join('；')}
      retry={() => {
        patchesResource.reload();
        gamesResource.reload();
      }}
    />
  {/if}

  {#if patchesResource.loading || gamesResource.loading}
    <Loading label="正在搜索…" />
  {:else if (patchesResource.data ?? []).length === 0 && (gamesResource.data ?? []).length === 0}
    <EmptyState
      title={applied ? '没有找到匹配的结果' : '暂无可展示的数据'}
      description={applied
        ? `后端没有返回与「${applied}」匹配的补丁或游戏。可以稍后再试，或在下方提交新补丁线索。`
        : '后端暂未收录任何补丁数据，可能数据源尚未配置或尚未完成抓取。'}
    />
  {:else}
    {#if (patchesResource.data ?? []).length > 0}
      <section>
        <div class="section-head">
          <h2>补丁（{patchesResource.data?.length ?? 0}）</h2>
          {#if applied}<span class="hint">关键词：{applied}</span>{/if}
        </div>
        <div class="grid-wide">
          {#each patchesResource.data ?? [] as patch (patch.id || patch.title)}
            <PatchCard {patch} />
          {/each}
        </div>
      </section>
    {/if}

    {#if (gamesResource.data ?? []).length > 0}
      <section>
        <div class="section-head">
          <h2>相关游戏（{gamesResource.data?.length ?? 0}）</h2>
        </div>
        <ul class="game-list">
          {#each gamesResource.data ?? [] as game (game.id || game.name)}
            <li>
              <span class="game-name">{game.name}</span>
              {#if game.aliases.length > 0}
                <span class="muted small">（{game.aliases.join(' / ')}）</span>
              {/if}
              {#if game.source}<span class="tag">来源：{game.source}</span>{/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  {/if}

  <section class="panel" id="submit">
    <div class="section-head">
      <h2 id="submission-title">提交补丁线索</h2>
      <span class="hint">提交后按管理员配置的发布策略处理；可能进入审核，也可能自动发布。</span>
    </div>

    {#if submitResult}
      <StatusMessage tone={submitResult.tone} message={submitResult.message} />
    {/if}

    <p class="hint">
      提交内容会保存在本站数据库。如果管理员配置了 AI 服务，标题、正文和来源链接会发送给该服务进行结构化提取；请勿提交个人资料或保密内容。
    </p>

    <form class="submit-form" action="/api/submissions" method="post" aria-labelledby="submission-title" onsubmit={handleSubmit}>
      <label class="field">
        <span>补丁链接 <span class="field-hint">（必填，http/https 地址）</span></span>
        <input
          id="patch-url"
          name="url"
          type="url"
          bind:value={url}
          placeholder="https://example.com/patch.zip"
          autocomplete="url"
          autocorrect="off"
          autocapitalize="none"
          spellcheck={false}
          maxlength="2048"
          required
        />
      </label>
      <label class="field">
        <span>标题 <span class="field-hint">（选填）</span></span>
        <input id="patch-title" name="title" type="text" bind:value={title} maxlength="1000" placeholder="例如：某某游戏 汉化补丁 v1.2" />
      </label>
      <label class="field">
        <span>说明 <span class="field-hint">（选填，游戏名、版本、适用平台等）</span></span>
        <textarea id="patch-body" name="body" bind:value={body} maxlength="200000" placeholder="补充说明会随提交一起进入审核队列"></textarea>
      </label>
      <div class="row">
        <button type="submit" class="btn btn-primary" disabled={submitting}>
          {submitting ? '提交中…' : '提交'}
        </button>
        <span class="muted small">提交后会按管理员配置的审核与发布策略处理。</span>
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
  .game-list {
    list-style: none;
    display: grid;
    gap: 8px;
  }
  .game-list li {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 8px 12px;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 10px;
  }
  .game-name {
    font-weight: 600;
  }
  .submit-form {
    display: grid;
    gap: 12px;
    margin-top: 6px;
  }
</style>
