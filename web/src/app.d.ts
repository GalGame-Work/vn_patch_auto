// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

/// <reference types="@sveltejs/kit" />

interface ImportMetaEnv {
  readonly VITE_API_BASE?: string;
}

declare global {
  namespace App {
    // 预留：后续如需全局错误追踪可在此扩展
  }
}

export {};
