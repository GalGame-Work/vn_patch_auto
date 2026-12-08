// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

export type Json = Record<string, unknown>;

/** 后端返回的游戏条目（已归一化，字段可能缺失）。 */
export interface GameItem {
  id: string;
  name: string;
  aliases: string[];
  source: string;
  status: string;
  extra: string[];
}

/** 后端返回的补丁条目（已归一化）。 */
export interface PatchItem {
  id: string;
  title: string;
  game: string;
  version: string;
  platform: string;
  size: string;
  url: string;
  source: string;
  status: string;
  createdAt: string;
  summary: string;
}

/** 待审核队列条目（已归一化）。 */
export interface ReviewItem {
  id: string;
  taskId: string;
  title: string;
  url: string;
  body: string;
  source: string;
  status: string;
  confidence: number | null;
  archiveCount: number | null;
  createdAt: string;
  /** 后端未返回 id 时为 false，此时不允许调用审核接口。 */
  actionable: boolean;
}

/** 数据源条目（已归一化）。 */
export interface SourceItem {
  id: string;
  name: string;
  kind: string;
  url: string;
  enabled: boolean | null;
  status: string;
  lastSync: string;
  note: string;
  isAI: boolean;
}

/** 总览统计（已归一化）。 */
export interface StatsSummary {
  games: number | null;
  patches: number | null;
  pending: number | null;
  sources: number | null;
  running: number | null;
  waiting: number | null;
  aiEnabled: boolean | null;
  aiConfigured: boolean | null;
  runtime: string;
  updatedAt: string;
}

/** 提交补丁请求体。 */
export interface SubmissionPayload {
  url: string;
  title: string;
  body: string;
}

/** 创建数据源请求体（POST /api/sources，需管理员令牌）。 */
export interface SourceCreatePayload {
  name: string;
  kind: string;
  config: Record<string, string>;
  enabled: boolean;
}

/** Agent 任务列表条目。 */
export interface TaskItem {
  id: string;
  kind: string;
  goal: string;
  trigger: string;
  state: string;
  runtime: string;
  model: string;
  step: number | null;
  error: string;
  reviewId: string;
  createdAt: string;
  updatedAt: string;
  usage: Json;
}

/** Agent 任务详情。 */
export interface TaskDetail {
  task: Json;
  events: Json[];
  /** 后端字段名为 tool_calls，保持原样。 */
  tool_calls: Json[];
  review: Json | null;
  publications: Json[];
}

/** 发布记录条目。 */
export interface PublicationItem {
  id: string;
  state: string;
  text: string;
  publishedAt: string;
  messageId: string;
  workTitle: string;
  projectName: string;
}

/** 创建任务请求体。 */
export interface TaskCreatePayload {
  kind?: string;
  goal?: string;
  evidence_id?: string;
  url?: string;
  title?: string;
  body?: string;
  instructions?: string;
  runtime?: string;
  model?: string;
  context?: Json;
}
