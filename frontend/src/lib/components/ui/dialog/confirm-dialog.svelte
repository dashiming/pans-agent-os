<script>
  import { Dialog as DialogPrimitive } from "bits-ui";
  import AlertTriangleIcon from "@lucide/svelte/icons/alert-triangle";
  import { Button } from "$lib/components/ui/button/index.js";
  import { cn } from "$lib/utils.js";
  import { confirmState, confirmApproved, confirmCancelled } from "$lib/stores/confirm.svelte.js";
  import DialogPortal from "./dialog-portal.svelte";
  import DialogOverlay from "./dialog-overlay.svelte";

  // Hermes-style confirm dialog: no corner X, header title (+ warning icon for
  // destructive), optional description, bordered Cancel beside a solid
  // confirm button. Destructive opens focused on Cancel so a stray Enter can
  // never destroy; Enter activates the focused button; Esc and backdrop
  // clicks dismiss (resolve false).

  let { class: className } = $props();

  let confirmBtn = $state(null);
  let cancelBtn = $state(null);

  // Local mirror of the store flag so bits-ui's $bindable open prop stays
  // reactive and the presence animations observe the close beat.
  let dialogOpen = $state(false);

  $effect(() => {
    dialogOpen = confirmState.open;
  });
</script>

<DialogPrimitive.Root
  open={dialogOpen}
  onOpenChange={(next) => {
    if (!next) confirmCancelled();
  }}
>
  <DialogPortal>
    <DialogOverlay />
    <DialogPrimitive.Content
      trapFocus
      onOpenAutoFocus={(e) => {
        e.preventDefault();
        const target = confirmState.destructive ? cancelBtn : confirmBtn;
        target?.focus?.();
      }}
      data-slot="dialog-content"
      class={cn(
        "bg-card text-card-foreground fixed top-1/2 left-1/2 z-50 flex max-h-[85vh] w-full max-w-md -translate-x-1/2 -translate-y-1/2 flex-col gap-4 rounded-xl border border-border p-4 shadow-2xl duration-200 data-open:animate-in data-open:fade-in-0 data-open:zoom-in-95 data-closed:animate-out data-closed:fade-out-0 data-closed:zoom-out-95",
        className
      )}
    >
      <div class="grid min-h-0 grid-cols-[minmax(0,1fr)] gap-3 overflow-y-auto">
        <div class="flex flex-col gap-1.5">
          <h2 class="text-foreground flex items-center gap-2 text-[0.9375rem] font-semibold tracking-tight">
            {#if confirmState.destructive}
              <AlertTriangleIcon class="size-4 shrink-0 text-destructive" />
            {/if}
            {confirmState.title}
          </h2>
          {#if confirmState.description}
            <p class="text-muted-foreground text-xs leading-relaxed whitespace-pre-line">{confirmState.description}</p>
          {/if}
        </div>
      </div>
      <div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
        <Button
          bind:ref={cancelBtn}
          type="button"
          variant="outline"
          onclick={() => confirmCancelled()}
        >
          {confirmState.cancelLabel || "取消"}
        </Button>
        <Button
          bind:ref={confirmBtn}
          type="button"
          variant="default"
          class={cn(confirmState.destructive && "bg-destructive text-white hover:bg-destructive/80")}
          onclick={() => confirmApproved()}
        >
          {confirmState.confirmLabel || "确认"}
        </Button>
      </div>
    </DialogPrimitive.Content>
  </DialogPortal>
</DialogPrimitive.Root>
