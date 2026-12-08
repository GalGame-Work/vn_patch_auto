<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  import { page } from '$app/state';
</script>

<section class="container error-page">
  <h1>{page.status}</h1>
  <p class="message">{page.error?.message ?? '页面出现未知错误。'}</p>
  <a class="btn btn-primary" href="/">返回首页</a>
</section>

<style>
  .error-page {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 14px;
    padding-top: 40px;
  }
  h1 {
    font-size: 48px;
    font-weight: 700;
  }
  .message {
    color: var(--muted);
  }
</style>
