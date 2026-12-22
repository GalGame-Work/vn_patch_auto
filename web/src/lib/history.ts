// SPDX-License-Identifier: MPL-2.0
import { apiRequest, type RequestOptions } from './api';

export type ListInput = { source: string; batch: string; content: string };
export type Counts = {
  records: number; archives: number; single_id: number; multiple_ids: number; volumes: number;
  statuses: Record<string, number>; formats: Record<string, number>;
};
export type Batch = {
  id: number; source: string; batch: string; imported_at: string; stats: Counts; copies: number; list_digest: string;
};
type Row = {
  raw_line: string; line_no: number; file_name: string; format: string; status: 'parsed' | 'partial' | 'unparsed' | 'auxiliary';
  volume_no: number | null; volume_set: string | null;
  fields: {
    title: string | null; brand: string | null; released: string | null; vndb_ids: string[];
    groups: string[]; versions: string[]; platforms: string[]; languages: string[]; dates: string[];
    editions: string[]; issues: string[]; extra: string[];
  };
};
export type Entry = Row & { id: number; source: string; batch: string; copies: number; similar: boolean };
export type Preview = {
  stats: Counts; unique_names: Counts; distinct_vndb_ids: number; volume_sets: number;
  inserted: number; dry_run: boolean;
  lists: (Pick<Batch, 'source' | 'batch' | 'stats'> & { existing: boolean; sample: Row[]; issues: Row[] })[];
};
export type Message = {
  id: number; event_id: number; entry_id: number | null; file_name: string | null; reason: string | null;
  external_id: string; url: string; date: string | null; text: string; links: string[];
  attachment_name: string | null; reply_to_message_id: number | null;
  analysis: {
    status: 'clear' | 'candidate' | 'unmatched'; total: number; note?: string;
    candidates: { entry_id: number; file_name: string; source: string; line_no: number; reasons: string[]; score: number }[];
  };
};
export type Results<T> = { total: number; items: T[] };

export function historyRequest<T>(endpoint: 'entries' | 'batches' | 'telegram' | 'import', options: RequestOptions = {}) {
  return apiRequest<T>(`/api/history/${endpoint}`, { timeoutMs: 180_000, ...options, admin: true });
}

export function downloadIssues(rows: unknown[]) {
  const body = rows.map((item) => JSON.stringify(item) + '\n');
  const url = URL.createObjectURL(new Blob(body, { type: 'application/x-ndjson;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = 'filelist-issues.jsonl';
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
