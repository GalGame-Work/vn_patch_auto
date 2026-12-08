// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

/**
 * 管理员令牌（ADMIN_TOKEN）管理：
 * - 保存在 sessionStorage 中，关闭浏览器标签页后自动失效，不写入磁盘；
 * - api.ts 对管理接口请求附带 Authorization: Bearer <token>。
 */
const STORAGE_KEY = 'vnpatch.admin_token';

function readStoredToken(): string {
  if (typeof window === 'undefined') return '';
  try {
    return window.sessionStorage.getItem(STORAGE_KEY) ?? '';
  } catch {
    return '';
  }
}

const stored = readStoredToken();
let token = $state<string>(stored);

/** 当前管理员令牌（未设置时为空串）。 */
export function getAdminToken(): string {
  return token.trim();
}

export function hasAdminToken(): boolean {
  return token.trim().length > 0;
}

/** 保存令牌到内存与 sessionStorage；空串表示清除。 */
export function setAdminToken(value: string): void {
  const next = value.trim();
  token = next;
  if (typeof window === 'undefined') return;
  try {
    if (next) {
      window.sessionStorage.setItem(STORAGE_KEY, next);
    } else {
      window.sessionStorage.removeItem(STORAGE_KEY);
    }
  } catch {
    // sessionStorage 不可用（隐私模式等）时仅保留在内存中
  }
}

export function clearAdminToken(): void {
  setAdminToken('');
}
