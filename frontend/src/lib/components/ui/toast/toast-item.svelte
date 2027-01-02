<script>
  import { cn } from "$lib/utils.js";
  import { dismissToast } from "$lib/stores/toast.svelte.js";

  let { toast: item, class: className } = $props();

  const tone = $derived(
    item.type === "error"
      ? { icon: "text-destructive", ring: "border-destructive/30" }
      : item.type === "success"
        ? { icon: "text-[#56e3c2]", ring: "border-border" }
        : { icon: "text-muted-foreground", ring: "border-border" }
  );
</script>

<button
  type="button"
  role={item.type === "error" ? "alert" : "status"}
  class={cn(
    "pointer-events-auto flex w-full items-start gap-2 rounded-lg border bg-popover/95 px-3 py-2 text-left text-xs text-popover-foreground shadow-lg backdrop-blur-md transition-colors hover:bg-popover",
    tone.ring,
    className
  )}
  onclick={() => dismissToast(item.id)}
>
  {#if item.type === "error"}
    <svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class={cn("mt-0.5 shrink-0", tone.icon)}>
      <circle cx="12" cy="12" r="10" /><line x1="12" y1="8" x2="12" y2="12" /><line x1="12" y1="16" x2="12.01" y2="16" />
    </svg>
  {:else if item.type === "success"}
    <svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class={cn("mt-0.5 shrink-0", tone.icon)}>
      <path d="M21.801 10A10 10 0 1 1 17 3.335" /><path d="m9 11 3 3L22 4" />
    </svg>
  {:else}
    <svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class={cn("mt-0.5 shrink-0", tone.icon)}>
      <circle cx="12" cy="12" r="10" /><path d="M12 16v-4" /><path d="M12 8h.01" />
    </svg>
  {/if}
  <span class="min-w-0 wrap-break-word">{item.message}</span>
</button>
