<!-- SPDX-License-Identifier: MPL-2.0 -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { page } from '$app/state';
  import { apiRequest, API_BASE } from '#lib/api.ts';
  import { getAdminToken } from '#lib/adminAuth.svelte.ts';

  type Item = {
    id: string;
    task_id: string;
    file_name: string;
    size_bytes: number;
    sha256: string;
    kind: string;
    parent_id?: string;
    analysis_id?: string;
    scan_status: string;
    active?: boolean;
    review?: string;
    volume?: { key: string; number: number | 'final'; style: string };
  };
  type Manifest = {
    analysis_id: string;
    format: string;
    fingerprint: string;
    file_count: number;
    types: Record<string, number>;
    warnings: string[];
    listed: boolean;
    readable: boolean;
    integrity: boolean;
    complete: boolean;
    documents: string[];
    volumes: string[];
    active_files?: number;
    encrypted?: boolean;
    risk_summary?: { nested_archives: number; unresolved: number };
  };
  type Detail = Item & {
    source: string;
    received_at: number;
    permission: string;
    manifest?: Manifest;
    metadata: {
      text?: {
        encoding: string;
        confidence: string;
        preview: string;
        dependencies: string[];
        truncated: boolean;
      };
      pe?: object;
      encrypted?: boolean;
      sensitive?: boolean;
      risks?: string[];
    };
    coverage?: { files: number; required: number; scanned: number; no_detection: number; status: string };
    scan: {
      configured: boolean;
      error?: string;
      stage?: string;
      expires?: number;
      attempts?: number;
      evidence?: {
        analysis_date: number;
        reputation?: number;
        classification?: { suggested_threat_label?: string };
        stats: Record<string, number>;
        engines: Record<string, { category: string; result?: string; engine_update?: string }>;
      };
    };
  };
  type Job = {
    id: string;
    task_id: string;
    operation: string;
    progress: number;
    expected?: number;
    state: string;
    error?: string;
    result?: Partial<Manifest> & { file_name?: string; last_entry?: string };
  };
  type List = { items: Item[]; total: number; scanner: boolean };
  type NasFile = { root: number; path: string; size_bytes: number };
  type Tree = { folders: Map<string, Tree>; items: Item[] };
  function tree(items: Item[]): Tree {
    const root: Tree = { folders: new Map(), items: [] };
    for (const item of items) {
      const parts = item.file_name.replace(/\/$/, '').split('/');
      parts.pop();
      if (item.parent_id) parts.unshift(`归档 ${item.parent_id.slice(0, 8)}`);
      let node = root;
      for (const part of parts) {
        if (!node.folders.has(part)) node.folders.set(part, { folders: new Map(), items: [] });
        node = node.folders.get(part)!;
      }
      node.items.push(item);
    }
    return root;
  }
  const states: Record<string, string> = {
    none: '未授权',
    hash: '仅查哈希',
    public: '允许一次公开送检',
    queued: '排队',
    running: '处理中',
    complete: '完成',
    cancelled: '已取消',
    paused: '已暂停',
    failed: '失败',
    interrupted: '中断',
    pausing: '暂停中',
    cancelling: '取消中',
    hold: '待调查',
    reviewed: '已复核',
    reject: '已拒绝',
    no_detection: '未检出',
    investigate: '可疑，需调查',
    not_scanned: '未扫描',
    expired: '已过期',
    partial: '部分覆盖',
    unconfigured: '未配置',
    unknown_hash: '无哈希报告',
    authorization_required: '等待授权',
    active_content: '可执行内容或脚本',
    disguised_pe: 'PE 文件扩展名不符',
    self_extracting: '自解压程序',
    installer: '安装器线索',
    double_extension: '双重扩展名',
    unknown_format: '未知格式',
    quota: '服务配额已满',
    upload_denied: '未获上传权限',
    http_error: '服务响应异常',
    polling: '等待报告',
    retry: '等待重试',
    invalidated: '内容变化',
    invalid_response: '报告异常',
    revoked: '已撤销',
    oversize: '超送检上限',
    timeout: '超时',
    access_denied: '服务拒绝',
    upload_uncertain: '上传结果未知',
    directory: '目录',
    inspect: '静态分析',
    download: '网络下载',
    local: '本地上传',
    nas: '只读导入',
    patch: '差分验证',
  };
  const label = (key: string) => states[key] ?? key;
  const bytes = (n: number) =>
    n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KiB` : `${(n / 1048576).toFixed(2)} MiB`;
  const time = (n: number) => new Date(n * 1000).toLocaleString('zh-CN');
  const post = <T,>(path: string, body: unknown = {}) =>
    apiRequest<T>('/api/' + path, { method: 'POST', admin: true, body });
  let task = $state(''),
    query = $state(''),
    source = $state('local'),
    url = $state(''),
    nasPath = $state(''),
    root = $state(0);
  let files = $state<FileList>(),
    credential = $state(''),
    retryCredential = $state(''),
    nasFilter = $state(''),
    candidates = $state<NasFile[]>([]),
    reason = $state(''),
    confirm = $state(false);
  let selected = $state<Item[]>([]),
    detail = $state<Detail>(),
    jobs = $state<Job[]>([]),
    list = $state<List>({ items: [], total: 0, scanner: false });
  let offset = $state(0),
    analysis = $state(''),
    busy = $state(false),
    notice = $state(''),
    error = $state(''),
    active = $state(false);
  let transfer = $state<{ name: string; loaded: number; size: number }>(),
    xhr: XMLHttpRequest | undefined;
  let revision = 0;
  const limit = 25;
  async function refresh() {
    const version = ++revision;
    const [items, work] = await Promise.all([
      apiRequest<List>('/api/artifacts', {
        admin: true,
        query: { task_id: task, analysis_id: analysis, offset, limit, q: query, active },
      }),
      apiRequest<Job[]>('/api/artifact-jobs', { admin: true, query: { task_id: task } }),
    ]);
    if (version === revision) {
      list = items;
      jobs = work;
    }
  }
  async function run(fn: () => Promise<void>) {
    error = '';
    notice = '';
    busy = true;
    try {
      await fn();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
  onMount(() => {
    task = page.url.searchParams.get('task') ?? '';
    void run(refresh);
    const timer = setInterval(() => {
      if (
        !document.hidden &&
        (transfer ||
          jobs.some((j) => ['queued', 'running', 'pausing', 'cancelling'].includes(j.state)) ||
          list.items.some((i) => ['queued', 'running', 'polling', 'retry'].includes(i.scan_status)))
      ) {
        void refresh().catch((e) => {
          error = String(e);
        });
      }
    }, 1800);
    return () => {
      clearInterval(timer);
      xhr?.abort();
    };
  });
  async function focusTask(id: string) {
    task = id;
    selected = [];
    analysis = '';
    offset = 0;
    detail = undefined;
    query = '';
    credential = '';
    retryCredential = '';
    reason = '';
    confirm = false;
    active = false;
    await refresh();
  }
  async function create() {
    await focusTask((await post<{ task_id: string }>('artifacts')).task_id);
    notice = '已建立独立调查任务。启动 Agent 前可先离线检查文件。';
  }
  async function listNas() {
    candidates = [];
    const res = await apiRequest<{
      ok: boolean;
      data: { items: NasFile[]; truncated: boolean };
      error?: { message: string };
    }>('/api/artifact-nas', { admin: true, query: { q: nasFilter }, timeoutMs: 60000 });
    if (!res.ok) throw new Error(res.error?.message ?? '无法列出 NAS 文件');
    candidates = res.data.items;
    notice = res.data.truncated
      ? '只列出前 100 个候选，建议缩小范围。'
      : `已列出 ${candidates.length} 个候选，尚未接收。`;
  }
  function upload(t: string, file: File) {
    transfer = { name: file.name, loaded: 0, size: file.size };
    return new Promise<void>((resolve, reject) => {
      const req = new XMLHttpRequest();
      xhr = req;
      req.open(
        'POST',
        `${API_BASE}/api/artifact-upload/${encodeURIComponent(t)}?name=${encodeURIComponent(file.name)}`,
      );
      req.setRequestHeader('Authorization', 'Bearer ' + getAdminToken());
      req.upload.onprogress = (e) => {
        if (transfer) transfer.loaded = e.loaded;
      };
      req.onerror = () => reject(new Error('上传中断，请重新选择文件。'));
      req.onabort = () => reject(new Error('已取消上传。'));
      req.onload = () => {
        if (req.status === 200) resolve();
        else reject(new Error(`接收失败 ${req.status} ${req.responseText.slice(0, 200)}`));
      };
      req.send(file);
    });
  }
  async function receive() {
    if (!task) await create();
    if (source === 'local') {
      try {
        for (const f of Array.from(files ?? [])) {
          await upload(task, f);
          await refresh();
        }
      } finally {
        transfer = undefined;
        xhr = undefined;
      }
      notice = '已接收，选择原件后开始静态分析。';
    } else {
      await post('artifact-jobs', { operation: source, task_id: task, url, root, path: nasPath });
      notice = '已加入接收队列。';
    }
    await refresh();
  }
  async function inspect() {
    const ids = selected.map((o) => o.id);
    const job = post('artifact-jobs', {
      operation: 'inspect',
      task_id: selected[0].task_id,
      ids,
      credential,
    });
    credential = '';
    await job;
    selected = [];
    notice = '已提交隔离分析，结果见处理记录。';
    await refresh();
  }
  async function show(id: string) {
    reason = '';
    retryCredential = '';
    confirm = false;
    detail = await apiRequest<Detail>('/api/artifacts/' + id, { admin: true, timeoutMs: 300000 });
  }
  async function decide(action: string) {
    if (!detail) return;
    const id = detail.id;
    await post('artifacts/' + id, { action, sha256: detail.sha256, reason, confirm_public_upload: confirm });
    await show(id);
    await refresh();
    notice = '已记录操作。人工复核无法替代完整检测。';
  }
  async function browse(id = '') {
    credential = '';
    retryCredential = '';
    analysis = id;
    offset = 0;
    query = '';
    active = false;
    selected = [];
    await refresh();
  }
  async function control(j: Job, a: string) {
    await post(`artifact-jobs/${j.id}/${a}`);
    await refresh();
  }
  function toggle(o: Item) {
    credential = '';
    if (selected.some((x) => x.id === o.id)) selected = selected.filter((x) => x.id !== o.id);
    else {
      const index = (x: Item) => (x.volume?.number === 'final' ? Infinity : (x.volume?.number ?? 1));
      selected = [...selected, o].sort(
        (a, b) => index(a) - index(b) || a.file_name.localeCompare(b.file_name, 'zh', { numeric: true }),
      );
    }
  }
</script>

<svelte:head><title>文件隔离区 · VN Patch</title></svelte:head>
<div class="stack">
  <div class="section-head">
    <h1>文件隔离区</h1>
    <button class="btn btn-sm" disabled={busy} onclick={() => run(refresh)}>刷新</button>
  </div>
  <section class="card">
    <div class="line">
      <label class="grow">
        调查任务<input
          type="text"
          placeholder="留空查看全部，接收时自动新建"
          value={task}
          disabled={busy}
          onchange={(e) => run(() => focusTask(e.currentTarget.value.trim()))}
        />
      </label>
      <button class="btn" disabled={busy} onclick={() => run(create)}>新建任务</button>
      {#if task}<a href={`/admin/agent/${encodeURIComponent(task)}`}>任务与审计</a><button
          class="btn btn-sm"
          disabled={busy}
          onclick={() => run(() => focusTask(''))}
        >
          全部任务
        </button>{/if}
    </div>
    <form
      class="line"
      aria-label="接收原件"
      onsubmit={(e) => {
        e.preventDefault();
        void run(receive);
      }}
    >
      <label>
        接收方式<select bind:value={source} disabled={busy}>
          <option value="local">本地上传</option><option value="download">网络下载</option><option
            value="nas"
          >
            只读 NAS
          </option>
        </select>
      </label>
      {#if source === 'local'}<label class="grow">
          原件或多卷文件<input type="file" multiple required bind:files disabled={busy} />
        </label>
      {:else if source === 'nas'}<label>
          根目录序号<input type="number" bind:value={root} min="0" required />
        </label><label class="grow">相对路径<input type="text" required bind:value={nasPath} /></label>
      {:else}<label class="grow">
          公开文件地址<input type="url" required bind:value={url} placeholder="https://" />
        </label>{/if}
      <button class="btn btn-primary" disabled={busy}>开始接收</button>
    </form>
    {#if source === 'nas'}
      <details>
        <summary>按名称查找候选文件（仅列目录，会访问配置的挂载）</summary>
        <form
          class="line"
          onsubmit={(e) => {
            e.preventDefault();
            void run(listNas);
          }}
        >
          <label class="grow">文件名包含<input type="search" bind:value={nasFilter} /></label>
          <button class="btn btn-sm" disabled={busy}>列出候选</button>
        </form>
        <div class="jobs">
          {#each candidates as f}
            <div class="row">
              <button
                class="link grow"
                disabled={busy}
                onclick={() => {
                  root = f.root;
                  nasPath = f.path;
                  notice = '已填入路径，确认传输范围后再开始接收。';
                }}
              >
                根 {f.root} · {f.path}
              </button><span>{bytes(f.size_bytes)}</span>
            </div>
          {/each}
        </div>
      </details>
    {/if}
    <p class="muted small">接收会完整复制文件并计算 SHA-256。远程挂载会产生全量传输，请先核对网络成本。</p>
    {#if transfer}<div class="line">
        {transfer.name} · {bytes(transfer.loaded)} / {bytes(transfer.size)}<progress
          aria-label="上传进度"
          value={transfer.loaded}
          max={transfer.size}
        ></progress><button class="btn btn-sm" onclick={() => xhr?.abort()}>取消上传</button>
      </div>{/if}
  </section>
  <div role="status">{notice}</div>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if jobs.length}
    <details class="card" open>
      <summary>处理记录 · 最近 {jobs.length} 项</summary>
      <div class="jobs">
        {#each jobs as j (j.id)}
          <div class="row">
            <button class="link" disabled={busy} onclick={() => run(() => focusTask(j.task_id))}>
              {label(j.operation)} · {j.task_id.slice(0, 8)}
            </button>
            <span>{label(j.state)} · {bytes(j.progress)} {j.expected ? `/ ${bytes(j.expected)}` : ''}</span>
            {#if j.state === 'running'}<progress
                aria-label="处理进度"
                value={j.expected ? j.progress : undefined}
                max={j.expected ?? 1}
              ></progress>{/if}
            {#if j.result?.file_name}<span>{j.result.file_name}</span>{/if}
            {#if j.error}<span class="warn">{j.error} {j.result?.last_entry ?? ''}</span>{/if}
            {#if j.result?.analysis_id && j.state === 'complete'}<button
                class="link"
                onclick={() => run(() => browse(j.result?.analysis_id))}
              >
                {j.result.complete ? '查看清单' : '分析不完整'} · {j.result.file_count} 个文件
              </button>{/if}
            {#if ['running', 'queued'].includes(j.state) && j.operation !== 'local'}<button
                class="btn btn-sm"
                onclick={() => run(() => control(j, 'pause'))}
              >
                暂停
              </button>{/if}
            {#if ['paused', 'failed', 'interrupted'].includes(j.state) && j.operation !== 'local'}<button
                class="btn btn-sm"
                onclick={() => run(() => control(j, 'resume'))}
              >
                从头重试
              </button>{/if}
            {#if ['running', 'queued', 'paused'].includes(j.state)}<button
                class="btn btn-sm"
                onclick={() => run(() => control(j, 'cancel'))}
              >
                取消
              </button>{/if}
          </div>
        {/each}
      </div>
    </details>
  {/if}
  <section class="card">
    <div class="line">
      <h2>{analysis ? '内部目录树' : '隔离原件'} · {list.total}</h2>
      {#if analysis}<button class="btn btn-sm" onclick={() => run(() => browse())}>返回原件</button>{/if}
      <span class="muted small">
        {list.scanner ? 'VirusTotal 需逐文件授权' : '未配置 VirusTotal，仅可隔离调查'}
      </span>
    </div>
    <form
      class="line"
      aria-label="筛选文件"
      onsubmit={(e) => {
        e.preventDefault();
        offset = 0;
        void run(refresh);
      }}
    >
      <input
        class="grow"
        type="search"
        bind:value={query}
        aria-label="搜索文件路径"
        placeholder="按名称或路径搜索"
      />
      {#if analysis}<label><input type="checkbox" bind:checked={active} /> 只看可执行文件与归档</label>{/if}
      <button class="btn btn-sm">筛选</button>
    </form>
    {#if selected.length}
      <div class="selection">
        <b>分析顺序</b>{#each selected as o, i}<p>{i + 1}. {o.file_name}</p>{/each}
        <div class="line">
          <label class="grow">
            解压凭据（可选）<input
              type="password"
              class="token-input"
              autocomplete="off"
              bind:value={credential}
              placeholder="只用用户或原说明明确提供的凭据"
            />
          </label>
          <button class="btn btn-primary" disabled={busy} onclick={() => run(inspect)}>静态分析</button>
          <button
            class="btn btn-sm"
            onclick={() => {
              selected = [];
              credential = '';
            }}
          >
            清空选择
          </button>
        </div>
      </div>
    {/if}
    {#snippet branch(node: Tree)}
      {#each node.folders as [name, child]}<details open class="folder">
          <summary>{name}</summary>{@render branch(child)}
        </details>{/each}
      {#each node.items as o (o.id)}
        <div class={['row', { chosen: detail?.id === o.id }]}>
          {#if !analysis && !o.analysis_id}<input
              type="checkbox"
              aria-label={`选择 ${o.file_name}`}
              checked={selected.some((x) => x.id === o.id)}
              disabled={busy || (!!selected.length && selected[0].task_id !== o.task_id)}
              onchange={() => toggle(o)}
            />{/if}
          <button class="link grow" disabled={busy} onclick={() => run(() => show(o.id))}>
            {o.file_name}
          </button>
          {#if o.volume && (o.volume.style === 'part' || o.volume.style === 'split' || (o.volume.number !== 'final' && o.volume.number > 1))}<span>
              卷 {o.volume.number}
            </span>{/if}
          <span class="muted">{o.kind} · {bytes(o.size_bytes)}</span><span class="badge">
            {label(o.scan_status)}
          </span>
          {#if o.review}<span>{label(o.review)}</span>{/if}
          {#if !analysis && o.analysis_id}<button
              class="btn btn-sm"
              onclick={() => run(() => browse(o.analysis_id))}
            >
              目录树
            </button>{/if}
        </div>
      {/each}
    {/snippet}
    {#if list.items.length}{@render branch(tree(list.items))}{:else}<p class="muted">
        当前没有符合条件的文件。
      </p>{/if}
    <div class="line">
      <button
        class="btn btn-sm"
        disabled={!offset || busy}
        onclick={() => {
          offset -= limit;
          void run(refresh);
        }}
      >
        上一页
      </button><span>第 {1 + offset / limit} 页</span><button
        class="btn btn-sm"
        disabled={offset + limit >= list.total || busy}
        onclick={() => {
          offset += limit;
          void run(refresh);
        }}
      >
        下一页
      </button>
    </div>
  </section>
  {#if detail}
    {const d = $derived(detail)}
    <section class="card">
      <div class="line">
        <h2 class="grow">{d.file_name}</h2>
        <button class="btn btn-sm" disabled={busy} onclick={() => run(() => show(d.id))}>重新核验</button>
      </div>
      <p>{d.kind} · {bytes(d.size_bytes)} · {time(d.received_at)} · {d.source}</p>
      <code>SHA-256 {d.sha256 ?? '目录无哈希'}</code>
      <div class="line">
        {#each d.metadata.risks ?? [] as risk}<span class="warn">{label(risk)}</span>{/each}
        {#if d.metadata.encrypted || d.manifest?.encrypted}<span class="badge">含加密条目</span>{/if}
        {#if d.metadata.sensitive}<span class="warn">疑似含凭据，已隐藏敏感内容并禁止公开送检。</span>{/if}
      </div>
      <div class="line">
        <a href={`/admin/agent/${d.task_id}`}>任务与审计</a>{#if d.parent_id}<button
            class="link"
            onclick={() => run(() => show(d.parent_id!))}
          >
            查看父文件
          </button>{/if}
        {#if d.analysis_id}<button class="link" onclick={() => run(() => browse(d.analysis_id))}>
            查看本组清单
          </button>{/if}
      </div>
      {#if d.manifest}{const m = $derived(d.manifest)}
        <div class="line">
          <b>{m.format}</b>
          {#each m.volumes as id, i}<button
              class="link"
              disabled={busy || d.id === id}
              onclick={() => run(() => show(id))}
            >
              原件 {i + 1} · {id.slice(0, 8)}
            </button>{/each}
        </div>
        <p>
          原件 {m.volumes.length} 份 · 内部 {m.file_count} 个文件 · 列目录 {m.listed ? '是' : '否'} · 可读取 {m.readable
            ? '是'
            : '否'} · 完整性 {m.integrity ? '通过' : '未通过'} · 分析 {m.complete ? '完整' : '不完整'}
        </p>
        {#each m.warnings as warning}<p class="warn">{warning}</p>{/each}
        {#if m.file_count}<code>内容指纹 {m.fingerprint}</code>{/if}
        {#if m.risk_summary}
          <p>
            程序与脚本 {m.active_files ?? 0} 个 · 嵌套归档 {m.risk_summary.nested_archives} 个 · 待核查 {m
              .risk_summary.unresolved} 项
          </p>
        {/if}
        {#if !m.complete}
          <form
            class="line"
            aria-label="补充凭据后重新分析"
            onsubmit={(e) => {
              e.preventDefault();
              void run(async () => {
                const sent = post('artifact-jobs', {
                  task_id: d.task_id,
                  operation: 'inspect',
                  ids: m.volumes,
                  credential: retryCredential,
                });
                retryCredential = '';
                await sent;
                detail = undefined;
                await refresh();
              });
            }}
          >
            <label class="grow">
              补充凭据<input
                class="token-input"
                type="password"
                bind:value={retryCredential}
                autocomplete="off"
              />
            </label>
            <button class="btn btn-sm" disabled={busy}>重新分析整组</button>
          </form>
        {/if}
        <div class="line">
          {#each Object.entries(m.types) as [k, n]}<span class="badge">{k} × {n}</span>{/each}
        </div>
        <div class="line">
          {#each m.documents as id, i}<button class="link" onclick={() => run(() => show(id))}>
              说明 {i + 1}
            </button>{/each}
        </div>
      {/if}
      {#if d.metadata.pe}<h3>PE 静态证据</h3>
        <pre>{JSON.stringify(d.metadata.pe, null, 2)}</pre>{/if}
      {#if d.metadata.text}{const t = $derived(d.metadata.text)}
        <h3>不可信文本预览</h3>
        <p>
          {t.encoding} · {t.confidence}
          {t.truncated ? '· 已截断' : ''} · 依赖线索 {t.dependencies.join('、') || '无'}
        </p>
        <pre>{t.preview}</pre>{/if}
      {#if d.sha256}
        <h3>VirusTotal · {label(d.scan_status)}</h3>
        {#if d.scan.error}<p class="warn">{label(d.scan.error)} · 已尝试 {d.scan.attempts ?? 0} 次</p>{/if}
        {#if d.coverage}<p>
            整组报告 {d.coverage.scanned} / {d.coverage.files} · 重点文件未检出 {d.coverage.no_detection} / {d
              .coverage.required}
          </p>{/if}
        <p>
          授权范围为{label(d.permission)}。{d.review ? label(d.review) : '尚未复核'}。未检出不能证明安全。
        </p>
        {#if d.scan.evidence}{const ev = $derived(d.scan.evidence)}
          <p>分析时间 {time(ev.analysis_date)} {d.scan.expires ? ` · 到期 ${time(d.scan.expires)}` : ''}</p>
          {#if ev.reputation != null}<p>
              社区信誉 {ev.reputation} · 威胁标签 {ev.classification?.suggested_threat_label ?? '无'}
            </p>{/if}
          <div class="line">
            {#each Object.entries(ev.stats) as [key, n]}<span class="badge">{key} {n}</span>{/each}
          </div>
          <details>
            <summary>引擎证据</summary>{#each Object.entries(ev.engines) as [name, e]}<div class="row">
                {name} · {e.category} · {e.result ?? '—'} · {e.engine_update ?? ''}
              </div>{/each}
          </details>
        {/if}
        <label for="scan-reason">操作依据</label>
        <input
          id="scan-reason"
          aria-describedby="scan-disclosure"
          type="text"
          bind:value={reason}
          placeholder="说明授权来源或复核意见，勿填密码或密钥"
          maxlength="1024"
        />
        <p id="scan-disclosure" class="warn small">
          查询会对外披露 SHA-256。公开送检可能向第三方共享完整文件，无法撤回。仅对当前文件生效。
        </p>
        <div class="line">
          <button
            class="btn btn-sm"
            disabled={!reason.trim() || busy || !d.scan.configured}
            onclick={() => run(() => decide('hash'))}
          >
            仅授权哈希查询
          </button>
          <button
            class="btn btn-sm"
            disabled={busy || !d.scan.configured}
            onclick={() => run(() => decide('retry'))}
          >
            重试检测
          </button>
          <button
            class="btn btn-sm"
            disabled={!reason.trim() || busy}
            onclick={() => run(() => decide('none'))}
          >
            撤销授权
          </button>
        </div>
        {#if d.scan.configured && !d.metadata.sensitive && d.manifest?.complete && d.manifest.integrity && d.size_bytes <= 650000000 && d.scan_status !== 'invalidated'}
          <div class="line">
            <input
              id="public-consent"
              type="checkbox"
              aria-describedby="scan-disclosure"
              bind:checked={confirm}
            />
            <label for="public-consent">我有权将当前文件公开送检，接受可能被共享的风险</label>
          </div>
          <button
            class="btn btn-danger"
            disabled={!reason.trim() || !confirm || busy}
            onclick={() => run(() => decide('public'))}
          >
            允许查询无结果后公开上传一次
          </button>
        {:else if d.scan.configured}
          <p class="muted">
            公开上传要求整组分析完整、文件校验有效、不含疑似凭据，并且当前文件不超过 650 MB。
          </p>
        {/if}
        <div class="line">
          {#each ['hold', 'reject', 'reviewed'] as a}<button
              class="btn btn-sm"
              disabled={!reason.trim() || busy}
              onclick={() => run(() => decide(a))}
            >
              标记为{label(a)}
            </button>{/each}
        </div>
      {/if}
    </section>
  {/if}
</div>

<style>
  .stack {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 14px;
    overflow-wrap: anywhere;
  }
  .line,
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    font-size: 14px;
  }
  form,
  .selection .line {
    align-items: end;
  }
  .grow {
    flex: 1 1 13rem;
    min-width: 0;
  }
  .row {
    padding: 10px 0;
    border-bottom: 1px solid var(--border);
  }
  .jobs,
  pre {
    max-height: 19rem;
    overflow: auto;
  }
  .link {
    color: var(--accent);
    background: none;
    cursor: pointer;
    border: 0;
    text-align: left;
    overflow-wrap: anywhere;
    padding: 4px 0;
    font: inherit;
  }
  .link:hover {
    text-decoration: underline;
  }
  input,
  select,
  progress,
  label {
    max-width: 100%;
    min-width: 0;
  }
  input:not([type='checkbox']),
  select {
    display: block;
    width: 100%;
    margin-top: 4px;
  }
  input[type='file'] {
    padding-block: 9px;
  }
  .selection,
  .chosen,
  pre {
    background: var(--panel-2);
    border-radius: 8px;
    padding: 12px;
  }
  pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: 13px;
  }
  summary {
    cursor: pointer;
    padding-block: 6px;
  }
  .folder {
    padding-left: 10px;
    border-left: 1px solid var(--border);
  }
  .warn,
  [role='alert'] {
    color: #ffbd7c;
  }
  h2,
  h3 {
    font-size: 16px;
  }
  [role='status']:empty {
    display: none;
  }
  @media (max-width: 580px) {
    .grow {
      flex-basis: 100%;
    }
    .card {
      padding: 12px;
    }
    .folder {
      padding-left: 3px;
    }
    .row {
      gap: 6px;
    }
  }
</style>
