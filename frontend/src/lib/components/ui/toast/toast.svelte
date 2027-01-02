<script>
  import { toasts } from "$lib/stores/toast.svelte.js";
  import ToastItem from "./toast-item.svelte";

  let { class: className } = $props();
</script>

<div
  class={
    "pointer-events-none fixed top-3 left-1/2 z-[100] flex w-[min(28rem,calc(100%-2rem))] -translate-x-1/2 flex-col gap-2 " +
    (className ?? "")
  }
  aria-label="通知"
  role="region"
>
  {#each toasts as item (item.id)}
    <ToastItem {item} />
  {/each}
</div>
