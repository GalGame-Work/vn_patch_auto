// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

import type { Json, SourceCreatePayload, SubmissionPayload, TaskCreatePayload } from './types';
import { getAdminToken } from './adminAuth.svelte';

/**
 * 后端 API 根地址。默认同源（空字符串），由反向代理把 /api 转发到后端。
 * 可通过构建期环境变量 VITE_API_BASE 覆盖。
 */
export const API_BASE: string = (import.meta.env.VITE_API_BASE ?? '').trim().replace(/\/+$/, '');

const REQUEST_TIMEOUT_MS = 20_000;

export class ApiError extends Error {
  /** HTTP 状态码；0 表示网络层失败（未拿到响应）。 */
  status: number;
  /** 后端返回的原始响应体（若为文本）。 */
  details?: string;

  constructor(message: string, status = 0, details?: string) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.details = details;
  }
}

export interface RequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  body?: unknown;
  query?: Record<string, string | number | boolean | null | undefined>;
  signal?: AbortSignal;
  /** 管理接口需携带 Authorization: Bearer <token>。 */
  admin?: boolean;
  timeoutMs?: number;
}

function buildUrl(path: string, query?: RequestOptions['query']): string {
  const base = API_BASE.replace(/\/+$/, '');
  const normalizedPath = path.startsWith('/') ? path : `/${path}`;
  if (!query) return `${base}${normalizedPath}`;

  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value === undefined || value === null || value === '') continue;
    params.set(key, String(value));
  }
  const qs = params.toString();
  return `${base}${normalizedPath}${qs ? `?${qs}` : ''}`;
}

function extractMessage(payload: unknown): string | null {
  if (typeof payload === 'string' && payload.trim()) return payload.trim().slice(0, 300);
  if (payload && typeof payload === 'object') {
    const rec = payload as Json;
    for (const key of ['error', 'message', 'detail', 'detail_message', 'msg', 'reason', 'error_message']) {
      const value = rec[key];
      if (typeof value === 'string' && value.trim()) return value.trim();
      if (value && typeof value === 'object') {
        const nested = extractMessage(value);
        if (nested) return nested;
      }
    }
  }
  return null;
}

function statusMessage(status: number, payload: unknown): string {
  const fromBody = extractMessage(payload);
  if (fromBody) return `接口返回错误（HTTP ${status}）：${fromBody}`;
  switch (status) {
    case 400:
      return '请求被后端拒绝（HTTP 400），参数可能不符合后端要求。';
    case 401:
      return '需要管理员令牌（HTTP 401）：令牌未设置、已失效或不正确，请重新输入。';
    case 403:
      return '接口拒绝访问（HTTP 403），当前账号没有该操作权限。';
    case 404:
      return '接口不存在（HTTP 404），后端可能尚未实现该接口。';
    case 405:
      return '接口不支持该请求方法（HTTP 405）。';
    case 429:
      return '请求过于频繁（HTTP 429），请稍后再试。';
    default:
      if (status >= 500) return `后端服务异常（HTTP ${status}），请查看后端日志。`;
      return `请求失败（HTTP ${status}）。`;
  }
}

/** 统一的接口调用：返回解析后的 JSON，无法解析时返回原始文本。 */
export async function apiRequest<T = unknown>(path: string, options: RequestOptions = {}): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), options.timeoutMs ?? REQUEST_TIMEOUT_MS);

  const headers: Record<string, string> = {
    Accept: 'application/json',
    ...(options.body !== undefined ? { 'Content-Type': 'application/json' } : {})
  };
  if (options.admin) {
    const adminToken = getAdminToken();
    if (adminToken) {
      headers.Authorization = `Bearer ${adminToken}`;
    }
  }

  let response: Response;
  try {
    response = await fetch(buildUrl(path, options.query), {
      method: options.method ?? 'GET',
      headers,
      body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
      signal: options.signal ?? controller.signal
    });
  } catch (error) {
    if (controller.signal.aborted) {
      throw new ApiError('请求超时，后端长时间没有响应。', 0);
    }
    throw new ApiError(
      `无法连接后端接口（${buildUrl(path)}）。请确认后端已启动，并检查 VITE_API_BASE 配置。`,
      0
    );
  } finally {
    clearTimeout(timer);
  }

  const raw = await response.text();
  let payload: unknown = null;
  if (raw.trim().length > 0) {
    try {
      payload = JSON.parse(raw);
    } catch {
      payload = raw;
    }
  }

  if (!response.ok) {
    throw new ApiError(statusMessage(response.status, payload), response.status, typeof payload === 'string' ? payload : undefined);
  }

  return payload as T;
}

// ---- 公开接口（无需令牌） ----

export const getGames = (q = '') => apiRequest<unknown>('/api/games', { query: { q } });

export const getPatches = (q = '') => apiRequest<unknown>('/api/patches', { query: { q } });

export const submitPatch = (payload: SubmissionPayload) =>
  apiRequest<unknown>('/api/submissions', { method: 'POST', body: payload });

// ---- 管理接口（需 Authorization: Bearer <ADMIN_TOKEN>） ----

export const getStats = () => apiRequest<unknown>('/api/stats', { admin: true });

export const getReviewQueue = () => apiRequest<unknown>('/api/reviews', { admin: true });

export const getSources = () => apiRequest<unknown>('/api/sources', { admin: true });

export const approveReview = (id: string, corrections?: Json, instructions?: string) =>
  apiRequest<unknown>(`/api/reviews/${encodeURIComponent(id)}/approve`, {
    method: 'POST',
    admin: true,
    body: { corrections: corrections ?? {}, instructions }
  });

export const rejectReview = (id: string, corrections?: Json, instructions?: string) =>
  apiRequest<unknown>(`/api/reviews/${encodeURIComponent(id)}/reject`, {
    method: 'POST',
    admin: true,
    body: { corrections: corrections ?? {}, instructions }
  });

export const createSource = (payload: SourceCreatePayload) =>
  apiRequest<unknown>('/api/sources', { method: 'POST', body: payload, admin: true });

// 预留：后端已实现但前端暂无对应界面，供后续页面接入。
export const getJobs = () => apiRequest<unknown>('/api/jobs', { admin: true });

export const publishItem = (id: string) =>
  apiRequest<{ published: boolean; updated_existing?: boolean; message_id: number }>(
    `/api/publish/${encodeURIComponent(id)}`,
    { method: 'POST', admin: true }
  );

// ---- Agent 工作台 ----

export const getTasks = (state = '') =>
  apiRequest<unknown>('/api/tasks', { admin: true, query: { state, limit: 200 } });

export const getTask = (id: string) =>
  apiRequest<unknown>(`/api/tasks/${encodeURIComponent(id)}`, { admin: true });

export const createTask = (payload: TaskCreatePayload) =>
  apiRequest<unknown>('/api/tasks', { method: 'POST', body: payload, admin: true });

export const taskAction = (id: string, action: 'pause' | 'resume' | 'cancel' | 'rerun') =>
  apiRequest<unknown>(`/api/tasks/${encodeURIComponent(id)}/${action}`, {
    method: 'POST',
    admin: true
  });

export const addTaskInstruction = (id: string, instruction: string) =>
  apiRequest<unknown>(`/api/tasks/${encodeURIComponent(id)}/instructions`, {
    method: 'POST',
    body: { instruction },
    admin: true
  });

export const getReviewDetail = (id: string) =>
  apiRequest<unknown>(`/api/reviews/${encodeURIComponent(id)}`, { admin: true });

export const getPublications = () =>
  apiRequest<unknown>('/api/publications', { admin: true, query: { limit: 200 } });

export const publishPublication = (id: string) =>
  apiRequest<unknown>(`/api/publications/${encodeURIComponent(id)}/publish`, {
    method: 'POST',
    admin: true
  });

export const getSkills = () => apiRequest<unknown>('/api/skills', { admin: true });

export const getTools = () => apiRequest<unknown>('/api/tools', { admin: true });

export const getAgentConfig = () => apiRequest<unknown>('/api/agent/config', { admin: true });

export const getEvidence = (query: { q?: string; source_kind?: string; limit?: number } = {}) =>
  apiRequest<unknown>('/api/evidence', { admin: true, query });

export const importTelegramHistory = (payload: { channel: string; export: unknown }) =>
  apiRequest<{ imported: number; skipped: number; published_to_channel: false }>(
    '/api/import/telegram',
    { method: 'POST', body: payload, admin: true, timeoutMs: 180_000 }
  );
