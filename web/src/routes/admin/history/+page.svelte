<!-- SPDX-License-Identifier: MPL-2.0 -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { historyRequest, downloadIssues, type Batch, type Entry, type ListInput, type Preview, type Results } from '#lib/history.ts';
  import { hasAdminToken } from '#lib/adminAuth.svelte.ts';
  import StatCard from '#lib/components/StatCard.svelte';

  const labels = { parsed: '已解析', partial: '部分解析', unparsed: '无法解析', auxiliary: '辅助记录' };
  const pageSize = 20;
  let inputs = $state<ListInput[]>([]);
  let preview = $state<Preview | null>(null);
  let batches = $state<Batch[]>([]);
  let results = $state<Results<Entry>>({ total: 0, items: [] });
  let busy = $state(false);
  let error = $state('');
  let q = $state('');
  let work = $state('');
  let version = $state('');
  let batch = $state('');
  let filter = $state('');
  let offset = $state(0);
  const criteria = () => ({ q: q.trim(), vndb_id: work.trim(), version: version.trim(), list_id: batch, filter });

  async function run(action: () => Promise<void>) {
    if (busy) return;
    error = '';
    busy = true;
    try { await action(); }
    catch (e) { error = e instanceof Error ? e.message : '操作失败，请重新尝试。'; }
    finally { busy = false; }
  }

  async function select(event: Event, directory: boolean) {
    const input = event.currentTarget as HTMLInputElement;
    const files = Array.from(input.files ?? []).filter((file) => !directory || file.name === 'Filelist.txt');
    input.value = '';
    if (!files.length) { error = '没有选中 Filelist.txt 清单。'; return; }
    await run(async () => {
      if (files.length + inputs.length > 100 || files.reduce((sum, file) => sum + file.size, 0) > 45 * 1024 * 1024) {
        throw new Error('最多 100 份清单，每次选择请控制在 45 MiB 内。');
      }
      const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
      const added = await Promise.all(files.map(async (file) => {
        const path = file.webkitRelativePath.split('/');
        const batch = path.at(-2) || file.name.replace(/\.txt$/i, '');
        const source = path.length > 2 ? path.slice(1).join('/') : file.webkitRelativePath || file.name;
        return { source, batch, content: decoder.decode(await file.arrayBuffer()) };
      }));
      inputs.push(...added);
      preview = null;
    });
  }

  async function search(start = 0) {
    const query = { ...criteria(), limit: pageSize, offset: start };
    results = await historyRequest<Results<Entry>>('entries', { query });
    offset = start;
  }
  async function refresh() {
    batches = await historyRequest<Batch[]>('batches');
    await search();
  }
  function submit(dry_run: boolean) {
    return run(async () => {
      preview = await historyRequest<Preview>('import', { method: 'POST', body: { lists: inputs, dry_run } });
      if (!dry_run) { inputs = []; await refresh(); }
    });
  }
  function exportSaved() {
    return run(async () => {
      const rows: Entry[] = [];
      let count;
      do {
        const data = await historyRequest<Results<Entry>>('entries', { query: { ...criteria(), filter: 'issues', limit: 200, offset: rows.length } });
        count = data.total;
        rows.push(...data.items);
      } while (rows.length < count);
      if (!rows.length) throw new Error('当前关键词、作品、版本和批次下没有异常。');
      downloadIssues(rows);
    });
  }
  onMount(() => { if (hasAdminToken()) void run(refresh); });
</script>

<svelte:head><title>历史清单 · VN Patch</title></svelte:head>
<div class="stack history" aria-busy={busy}>
  <header class="section-head">
    <h1>历史清单</h1>
    <div class="row"><a href="/admin/import">核对频道历史 →</a>
      <button class="btn btn-sm" disabled={busy} onclick={() => run(refresh)}>刷新</button>
    </div>
  </header>
  <p class="muted">保留每条来源和原始行。同名只表示文件名相同，历史清单无法证明文件存在、内容一致或已发布。</p>
  {#if error}<p role="alert" class="error-text">{error}</p>{/if}
  <section class="card">
    <h2 id="select-lists">导入 Filelist.txt</h2>
    <p class="muted small">支持多次选择文件或整个目录。目录只读取 Filelist.txt。单独选择同名文件时，请补全所在目录和批次以区分来源。</p>
    <div class="fields">
      <label>添加清单文件<input type="file" accept=".txt" multiple disabled={busy} onchange={(e) => select(e, false)} /></label>
      <label>添加清单目录<input type="file" webkitdirectory multiple disabled={busy} onchange={(e) => select(e, true)} /></label>
    </div>
    {#if inputs.length}
      <form class="stack-sm" method="post" action="/api/history/import" aria-labelledby="select-lists" onsubmit={(e) => { e.preventDefault(); submit(true); }}>
        {#each inputs as item, i}
          <div class="fields">
            <label>来源路径 {i + 1}<input type="text" required name="source" disabled={busy} bind:value={item.source} oninput={() => preview = null} /></label>
            <label>批次<input type="text" required name="batch" disabled={busy} bind:value={item.batch} oninput={() => preview = null} /></label>
            <button class="btn" type="button" disabled={busy} onclick={() => { inputs.splice(i, 1); preview = null; }}>移除</button>
          </div>
        {/each}
        <div><button class="btn btn-primary" type="submit" disabled={busy}>预览 {inputs.length} 份清单</button></div>
      </form>
    {/if}
    <div role="status">{busy ? '正在处理…' : preview ? (preview.dry_run ? '预览完成，尚未写入' : `已新增 ${preview.inserted} 条记录`) : ''}</div>
    {#if preview}
      <div class="stats-grid">
        <StatCard label="非空记录" value={preview.stats.records} />
        <StatCard label="压缩文件记录" value={preview.stats.archives} />
        <StatCard label="不同压缩文件名" value={preview.unique_names.records} />
        <StatCard label="不同 VNDB ID" value={preview.distinct_vndb_ids} />
      </div>
      <p>多作品 {preview.stats.multiple_ids} 条 · 分卷 {preview.stats.volumes} 条 / {preview.volume_sets} 组 · 辅助记录 {preview.stats.statuses.auxiliary ?? 0} 条</p>
      {#each preview.lists as list}
        <details>
          <summary>{list.source} · {list.stats.records} 条 · 异常 {list.issues.length} 条 {list.existing ? '（已导入）' : ''}</summary>
          <p class="muted small">前 3 条样本</p>
          {#each list.sample as row}<p>第 {row.line_no} 行 · {labels[row.status]} · {row.raw_line}</p>{/each}
          {#each list.issues as row}<p class="issue">第 {row.line_no} 行 · {row.fields.issues.join('、')} · {row.raw_line}</p>{/each}
        </details>
      {/each}
      <div class="row">
        {#if preview.dry_run}<button class="btn btn-primary" disabled={busy || preview.lists.every((l) => l.existing)} onclick={() => submit(false)}>确认导入</button>{/if}
        {#if preview.lists.some((l) => l.issues.length)}
          <button class="btn" onclick={() => downloadIssues(preview!.lists.flatMap((l) => l.issues.map((r) => ({ source: l.source, batch: l.batch, ...r }))))}>导出本次异常</button>
        {/if}
      </div>
    {/if}
  </section>
  <details class="card">
    <summary>批次统计（{batches.length}）</summary>
    {#each batches as item}
      <section class="batch">
        <h3>{item.batch} · #{item.id}</h3>
        <p>{item.source} · {item.imported_at}</p>
        <p>共 {item.stats.records} 行 · 压缩文件 {item.stats.archives} · 已解析 {item.stats.statuses.parsed ?? 0} · 部分 {item.stats.statuses.partial ?? 0} · 无法解析 {item.stats.statuses.unparsed ?? 0} · 辅助 {item.stats.statuses.auxiliary ?? 0}</p>
        <p class="small muted">清单 SHA-256 {item.list_digest}</p>
        {#if item.copies > 1}<span class="issue">另有 {item.copies - 1} 份内容相同的清单</span>{/if}
      </section>
    {/each}
  </details>
  <search class="card">
    <h2 id="search-index">检索归档记录</h2>
    <form method="get" action="/admin/history" class="fields" aria-labelledby="search-index" onsubmit={(e) => { e.preventDefault(); run(() => search()); }}>
      <label>标题、组名或来源<input type="search" name="q" bind:value={q} /></label>
      <label>VNDB ID<input type="search" name="vndb_id" bind:value={work} placeholder="v14" /></label>
      <label>版本标记<input type="search" name="version" bind:value={version} placeholder="V1.0" /></label>
      <label>批次<select name="batch" bind:value={batch}><option value="">全部批次</option>{#each batches as b}<option value={String(b.id)}>#{b.id} {b.batch}</option>{/each}</select></label>
      <label>记录类别<select name="filter" bind:value={filter}>
        <option value="">全部记录</option><option value="issues">全部异常</option><option value="unparsed">无法解析</option>
        <option value="duplicates">同名重复</option><option value="similar">疑似重复</option><option value="volumes">分卷</option><option value="auxiliary">辅助记录</option>
      </select></label>
      <button class="btn btn-primary" type="submit" disabled={busy}>检索</button>
      <button class="btn" type="button" disabled={busy} onclick={exportSaved}>导出异常 JSONL</button>
    </form>
  </search>
  <div class="section-head">
    <h2 aria-live="polite">共 {results.total} 条记录</h2>
    <div class="row">
      <button class="btn btn-sm" disabled={busy || offset === 0} onclick={() => run(() => search(offset - pageSize))}>上一页</button>
      <span>第 {1 + offset / pageSize} 页</span>
      <button class="btn btn-sm" disabled={busy || offset + pageSize >= results.total} onclick={() => run(() => search(offset + pageSize))}>下一页</button>
    </div>
  </div>
  {#each results.items as entry (entry.id)}
    <article class="card">
      <div class="row"><h3>#{entry.id} {entry.fields.title || entry.file_name}</h3>
        <span class="badge">{labels[entry.status]}</span>
        {#if entry.copies > 1}<span class="issue">同名 {entry.copies} 条</span>{/if}
        {#if entry.similar}<span class="issue">疑似重复</span>{/if}
        {#if entry.volume_no}<span class="badge">第 {entry.volume_no} 卷</span>{/if}
      </div>
      <p class="muted small">{entry.batch} · {entry.source} · 第 {entry.line_no} 行</p>
      {#if entry.fields.vndb_ids.length}
        <div class="row">
          {#each entry.fields.vndb_ids as id}
            <button class="btn btn-sm" disabled={busy} onclick={() => { work = id; q = version = filter = batch = ''; run(() => search()); }}>{id} 全部版本</button>
          {/each}
          <span>{entry.fields.groups.join(' × ') || '组名未知'} · {entry.fields.versions.join(' / ') || '版本未标明'}</span>
        </div>
        <p>品牌 {entry.fields.brand || '未知'} · 发售 {entry.fields.released || '未知'} · 汉化 {entry.fields.dates.join(' / ') || '未知'}</p>
        <p>{[...entry.fields.platforms, ...entry.fields.editions, ...entry.fields.languages].join(' · ')} · {entry.format.toUpperCase()}</p>
      {/if}
      {#if entry.fields.issues.length}<p class="issue">{entry.fields.issues.join('、')}</p>{/if}
      <details><summary>查看原始行和解析字段</summary><p class="raw">{entry.raw_line}</p>
        {#if entry.volume_set}<p>分卷组 {entry.volume_set}</p>{/if}
        <pre>{JSON.stringify(entry.fields, null, 2)}</pre>
      </details>
    </article>
  {/each}
</div>

<style>
  .history { overflow-wrap: anywhere; }
  h2 { font-size: 1.1rem; }
  h3 { font-size: 1rem; }
  .fields { display: flex; flex-wrap: wrap; align-items: end; gap: 12px; }
  label { display: grid; gap: 4px; flex: 1 1 200px; min-width: 0; }
  input, select { min-width: 0; max-width: 100%; }
  input[type='file'] { font: inherit; color: var(--muted); }
  input::file-selector-button { color: var(--text); background: var(--panel-2); border: 1px solid #667085; padding: 12px; border-radius: 8px; cursor: pointer; }
  summary { cursor: pointer; padding-block: 5px; color: var(--accent); }
  .batch { border-top: 1px solid var(--border); padding-block: 12px; }
  .issue { color: var(--warn); }
  .raw, pre { white-space: pre-wrap; background: var(--bg-soft); padding: 10px; border-radius: 8px; }
</style>
