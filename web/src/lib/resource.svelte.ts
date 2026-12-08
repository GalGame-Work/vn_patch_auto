// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

import { ApiError } from './api';

export interface Resource<T> {
  readonly data: T | null;
  readonly error: string | null;
  readonly loading: boolean;
  reload: () => Promise<void>;
  clear: () => void;
}

/**
 * 简单的异步数据容器：负责 loading / error / data 三态，
 * 错误信息统一转成可展示的中文提示。
 */
export function createResource<T>(loader: () => Promise<T>): Resource<T> {
  let data = $state<T | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(false);

  async function reload(): Promise<void> {
    loading = true;
    error = null;
    try {
      data = await loader();
    } catch (err) {
      error = err instanceof ApiError ? err.message : '发生未知错误，请稍后重试。';
    } finally {
      loading = false;
    }
  }

  function clear(): void {
    data = null;
    error = null;
  }

  return {
    get data() {
      return data;
    },
    get error() {
      return error;
    },
    get loading() {
      return loading;
    },
    reload,
    clear
  };
}
