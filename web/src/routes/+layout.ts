// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

// 全部数据在浏览器端请求后端接口（后端为相对路径 /api/*），
// 因此关闭 SSR，避免服务端发起相对路径请求。
export const ssr = false;
export const prerender = false;
export const trailingSlash = 'ignore';
