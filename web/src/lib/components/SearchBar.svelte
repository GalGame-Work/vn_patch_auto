<!--
SPDX-License-Identifier: MPL-2.0
License terms: https://www.mozilla.org/MPL/2.0/
-->

<script lang="ts">
  interface Props {
    label: string;
    value: string;
    placeholder?: string;
    busy?: boolean;
    onsearch: (value: string) => void;
  }

  let { label, value = $bindable(''), placeholder = '', busy = false, onsearch }: Props = $props();
</script>

<search>
  <form
    class="search-bar"
    action="/search"
    method="get"
    onsubmit={(event) => {
      event.preventDefault();
      onsearch(value.trim());
    }}
  >
    <label class="search-field" for="patch-search-query">
      <span class="sr-only">{label}</span>
      <input
        id="patch-search-query"
        name="q"
        type="search"
        bind:value
        {placeholder}
        enterkeyhint="search"
        autocapitalize="none"
        spellcheck="false"
      />
    </label>
    <button type="submit" class="btn btn-primary" disabled={busy}>
      {busy ? '搜索中…' : '搜索'}
    </button>
  </form>
</search>

<style>
  .search-bar {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
  }
  .search-field {
    flex: 1 1 240px;
  }
  input {
    width: 100%;
  }
</style>
