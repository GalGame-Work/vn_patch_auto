// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

import type { GameItem, Json, PatchItem, PublicationItem, ReviewItem, SourceItem, StatsSummary, TaskItem } from './types';

/**
 * 后端接口的字段命名尚未最终确定，这里做「宽松解析」：
 * 兼容数组直接返回、`{items: []}`、`{data: []}`、`{data: {items: []}}` 等常见结构，
 * 并在多个候选字段名之间挑选第一个非空值。
 */

export function asRecord(value: unknown): Json {
  return value && typeof value === 'object' && !Array.isArray(value) ? (value as Json) : {};
}

const ARRAY_KEYS = [
  'items',
  'data',
  'results',
  'list',
  'rows',
  'records',
  'entries',
  'games',
  'patches',
  'sources',
  'pending',
  'queue'
];

export function pickArray(payload: unknown): unknown[] {
  if (Array.isArray(payload)) return payload;
  if (!payload || typeof payload !== 'object') return [];

  const rec = payload as Json;
  for (const key of ARRAY_KEYS) {
    const value = rec[key];
    if (Array.isArray(value)) return value;
  }
  for (const key of ARRAY_KEYS) {
    const value = rec[key];
    if (value && typeof value === 'object') {
      const nested = value as Json;
      for (const inner of ['items', 'list', 'rows', 'results', 'records', 'entries']) {
        const innerValue = nested[inner];
        if (Array.isArray(innerValue)) return innerValue;
      }
    }
  }
  return [];
}

export function str(record: Json, ...keys: string[]): string {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'string' && value.trim()) return value.trim();
    if (typeof value === 'number' && Number.isFinite(value)) return String(value);
  }
  return '';
}

export function num(record: Json, ...keys: string[]): number | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'number' && Number.isFinite(value)) return value;
    if (typeof value === 'string' && value.trim() && Number.isFinite(Number(value))) return Number(value);
  }
  return null;
}

export function bool(record: Json, ...keys: string[]): boolean | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'boolean') return value;
    if (value === 'true') return true;
    if (value === 'false') return false;
  }
  return null;
}

export function stringList(value: unknown): string[] {
  if (Array.isArray(value)) {
    return value
      .map((item) => (typeof item === 'string' ? item.trim() : str(asRecord(item), 'name', 'title', 'value')))
      .filter((item): item is string => Boolean(item));
  }
  if (typeof value === 'string' && value.trim()) {
    return value
      .split(/[,、,]/)
      .map((item) => item.trim())
      .filter(Boolean);
  }
  return [];
}

function pickRecord(record: Json, keys: string[]): Json | null {
  for (const key of keys) {
    const value = record[key];
    if (value && typeof value === 'object' && !Array.isArray(value)) return value as Json;
  }
  return null;
}

export function normalizeGame(raw: unknown, index: number): GameItem {
  const record = asRecord(raw);
  const name = str(record, 'chinese_title', 'original_title', 'english_title', 'name', 'title', 'game_name', 'game', 'display_name', 'vndb_id', 'id') || `未命名游戏 #${index + 1}`;
  const aliases = stringList(record.aliases ?? record.names ?? record.tags ?? record.aka);
  const extra: string[] = [];
  const kind = str(record, 'kind', 'type', 'category');
  const updatedAt = str(record, 'updated_at', 'created_at', 'last_sync');
  if (kind) extra.push(kind);
  if (updatedAt) extra.push(`更新于 ${updatedAt}`);

  return {
    id: str(record, 'id', 'game_id', 'vndb_id', 'code'),
    name,
    aliases,
    source: str(record, 'source', 'source_name', 'site', 'from'),
    status: str(record, 'status', 'state'),
    extra
  };
}

export function normalizePatch(raw: unknown, index: number): PatchItem {
  const record = asRecord(raw);
  const title = str(record, 'title', 'name', 'patch_name', 'label') || `未命名补丁 #${index + 1}`;
  const game = str(record, 'game_title', 'game_name', 'game', 'vn_title', 'vndb_title', 'parent_title', 'parent_name');

  return {
    id: str(record, 'id', 'patch_id', 'code'),
    title,
    game,
    version: str(record, 'version', 'ver', 'patch_version', 'revision'),
    platform: str(record, 'applies_to', 'platform', 'platforms', 'os', 'target', 'arch'),
    size: str(record, 'size', 'file_size', 'filesize'),
    url: str(record, 'source_url', 'url', 'download_url', 'file_url', 'link', 'href'),
    source: str(record, 'group_name', 'source', 'source_name', 'site', 'from'),
    status: str(record, 'status', 'state'),
    createdAt: str(record, 'created_at', 'updated_at', 'published_at', 'date', 'time'),
    summary: str(record, 'summary', 'description', 'body')
  };
}

export function normalizeReview(raw: unknown, index: number): ReviewItem {
  const record = asRecord(raw);
  const id = str(record, 'id', 'review_id', 'rid', 'submission_id', 'uid');
  const status = str(record, 'status', 'state', 'decision') || 'pending';

  return {
    id,
    taskId: str(record, 'task_id', 'taskId'),
    title: str(record, 'title', 'name', 'subject', 'goal') || `未命名审核单 #${index + 1}`,
    url: str(record, 'url', 'link', 'source_url', 'download_url'),
    body: str(record, 'summary', 'body', 'content', 'text', 'description', 'comment', 'note'),
    source: str(record, 'kind', 'source', 'source_name', 'site', 'from'),
    status,
    confidence: num(record, 'confidence'),
    archiveCount: num(record, 'archive_count'),
    createdAt: str(record, 'created_at', 'submitted_at', 'updated_at', 'time', 'date'),
    actionable: Boolean(id)
  };
}

export function normalizeSource(raw: unknown, index: number): SourceItem {
  const record = asRecord(raw);
  const name = str(record, 'name', 'title', 'label', 'source_name', 'id') || `未命名数据源 #${index + 1}`;
  const kind = str(record, 'kind', 'type', 'provider', 'source_type');
  const note = str(record, 'note', 'description', 'message', 'error', 'last_error');
  const haystack = `${name} ${kind} ${str(record, 'id')}`.toLowerCase();
  const isAI = bool(record, 'is_ai', 'ai') ?? /ai|llm|openai|claude|gpt|gemini|ollama|deepseek/.test(haystack);

  return {
    id: str(record, 'id', 'source_id', 'key', 'name'),
    name,
    kind,
    url: str(record, 'url', 'base_url', 'endpoint', 'homepage', 'api_url'),
    enabled: bool(record, 'enabled', 'active', 'is_active', 'available'),
    status: str(record, 'status', 'state', 'health'),
    lastSync: str(record, 'last_sync', 'last_sync_at', 'last_run', 'updated_at'),
    note,
    isAI
  };
}

export function normalizeStats(payload: unknown): StatsSummary {
  const top = asRecord(payload);
  const nested = pickRecord(top, ['stats', 'data', 'summary', 'overview', 'counts']);
  const rec = nested ?? top;

  // 只信任统计接口明确给出的数字，不做猜测，避免展示错误的 0。
  const sourcesCount =
    num(rec, 'total_sources', 'sources_count', 'source_count', 'sources') ??
    num(top, 'total_sources', 'sources_count', 'source_count');

  return {
    games: num(rec, 'works', 'total_games', 'game_count', 'games_count', 'games', 'totalGames') ?? num(top, 'works', 'total_games', 'game_count'),
    patches: num(rec, 'patches', 'total_patches', 'patch_count', 'patches_count', 'totalPatches') ?? num(top, 'patches', 'total_patches', 'patch_count'),
    pending:
      num(rec, 'pending_review', 'pending_count', 'pending', 'awaiting_review', 'todo', 'review_pending') ??
      num(top, 'pending_review', 'pending_count', 'pending'),
    sources: sourcesCount ?? num(rec, 'active_sources'),
    running: num(rec, 'tasks_running', 'running') ?? num(top, 'tasks_running'),
    waiting: num(rec, 'tasks_waiting_review', 'waiting') ?? num(top, 'tasks_waiting_review'),
    aiEnabled: bool(rec, 'agent_configured', 'ai_enabled', 'aiEnabled', 'ai_ready', 'ai_available'),
    aiConfigured: bool(rec, 'agent_configured', 'ai_configured', 'aiConfigured', 'ai_set', 'has_ai'),
    runtime: str(rec, 'runtime') || str(top, 'runtime'),
    updatedAt: str(rec, 'updated_at', 'generated_at', 'last_updated', 'time') || str(top, 'updated_at', 'generated_at')
  };
}

export function normalizeTask(raw: unknown, index: number): TaskItem {
  const record = asRecord(raw);
  const usage = asRecord(record.usage);
  return {
    id: str(record, 'id', 'task_id') || `task-${index + 1}`,
    kind: str(record, 'kind'),
    goal: str(record, 'goal', 'title') || '未命名任务',
    trigger: str(record, 'trigger'),
    state: str(record, 'state') || 'unknown',
    runtime: str(record, 'runtime'),
    model: str(record, 'model'),
    step: num(record, 'step'),
    error: str(record, 'error'),
    reviewId: str(record, 'review_id'),
    createdAt: str(record, 'created_at'),
    updatedAt: str(record, 'updated_at'),
    usage
  };
}

export function normalizePublication(raw: unknown, index: number): PublicationItem {
  const record = asRecord(raw);
  return {
    id: str(record, 'id') || `publication-${index + 1}`,
    state: str(record, 'state'),
    text: str(record, 'text', 'preview_text'),
    publishedAt: str(record, 'published_at'),
    messageId: str(record, 'message_id'),
    workTitle: str(record, 'work_title'),
    projectName: str(record, 'project_name', 'canonical_name')
  };
}

/** 判断统计中的 AI 能力状态：'enabled' | 'configured' | 'missing' | 'unknown' */
export function aiStatus(stats: StatsSummary, sources: SourceItem[]): 'enabled' | 'configured' | 'missing' | 'unknown' {
  if (stats.aiEnabled === true) return 'enabled';
  if (stats.aiConfigured === true) return 'configured';
  const aiSources = sources.filter((source) => source.isAI);
  if (aiSources.length === 0) return stats.aiEnabled === false || stats.aiConfigured === false ? 'missing' : 'unknown';
  const enabledAi = aiSources.find((source) => source.enabled === true);
  if (enabledAi) return 'enabled';
  if (aiSources.some((source) => source.enabled === false)) return 'missing';
  return 'configured';
}
