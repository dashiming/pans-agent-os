<script>
  import { Dialog as DialogPrimitive } from "bits-ui";
  import AlertTriangleIcon from "@lucide/svelte/icons/alert-triangle";
  import { Button } from "$lib/components/ui/button/index.js";
  import { Input } from "$lib/components/ui/input/index.js";
  import { cn } from "$lib/utils.js";
  import { confirmState, confirmApproved, confirmCancelled, runConfirmAction } from "$lib/stores/confirm.svelte.js";
  import DialogPortal from "./dialog-portal.svelte";
  import DialogOverlay from "./dialog-overlay.svelte";

  // Hermes-style confirm dialog: no corner X, header title (+ warning icon for
  // destructive), optional description, bordered Cancel beside a solid
  // confirm button. Destructive opens focused on Cancel so a stray Enter can
  // never destroy; Enter activates the focused button; Esc and backdrop clicks
  // dismiss (resolve false). When opened with an async action, the confirm
  // button shows a busy label while it runs, a done label briefly on success,
  // and a throw keeps the dialog open with an inline error.

  let { class: className } = $props();

  let confirmBtn = $state(null);
  let cancelBtn = $state(null);
  let inputEl = $state(null);
  let status = $state(/** @type {'idle' | 'saving' | 'done'} */ ("idle"));
  let errorMsg = $state("");
  let closeTimer = null;
  const isPrompt = $derived(confirmState.mode === "prompt");

  // Local mirror of the store flag so bits-ui's $bindable open prop stays
  // reactive and the presence animations observe the close beat.
  let dialogOpen = $state(false);
  const busy = $derived(status !== "idle");

  $effect(() => {
    if (confirmState.open) {
      status = "idle";
      errorMsg = "";
    }
    dialogOpen = confirmState.open;
  });

  $effect(() => {
    return () => {
      if (closeTimer !== null) clearTimeout(closeTimer);
    };
  });

  async function run() {
    if (busy) return;
    errorMsg = "";
    status = "saving";
    try {
      await runConfirmAction();
      status = "done";
      closeTimer = setTimeout(() => {
        closeTimer = null;
        confirmApproved();
      }, 500);
    } catch (e) {
      status = "idle";
      errorMsg = e instanceof Error ? e.message : String(e);
    }
  }

  function onConfirmClick() {
    // With an action: own the pending → done → close beat. Without: the click
    // resolves the promise immediately and the caller does the work.
    if (confirmState.hasAction) run();
    else confirmApproved();
  }

  function onKeydown(e) {
    // Enter submits from anywhere in the dialog, including from the input;
    // IME composition (e.g. Chinese pinyin) must not submit mid-composition.
    if (e.key === "Enter" && !busy && !e.isComposing) {
      e.preventDefault();
      onConfirmClick();
    }
  }
</script>

<DialogPrimitive.Root
  open={dialogOpen}
  onOpenChange={(next) => {
    // Esc / backdrop can't interrupt a running action or the done beat.
    if (!next && !busy) confirmCancelled();
  }}
>
  <DialogPortal>
    <DialogOverlay />
    <DialogPrimitive.Content
      trapFocus
      onOpenAutoFocus={(e) => {
        e.preventDefault();
        if (isPrompt) {
          inputEl?.focus?.();
        } else {
          const target = confirmState.destructive ? cancelBtn : confirmBtn;
          target?.focus?.();
        }
      }}
      data-slot="dialog-content"
      onkeydown={onKeydown}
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
          {#if !isPrompt && confirmState.description}
            <p class="text-muted-foreground text-xs leading-relaxed whitespace-pre-line">{confirmState.description}</p>
          {/if}
        </div>
        {#if isPrompt}
          <Input
            bind:this={inputEl}
            bind:value={confirmState.inputValue}
            placeholder={confirmState.inputPlaceholder}
            class="h-8"
          />
        {/if}
        {#if errorMsg}
          <div class="border-destructive/30 bg-destructive/10 text-destructive flex items-start gap-2 rounded-md border px-3 py-2 text-xs" role="alert">
            <AlertTriangleIcon class="mt-0.5 size-3.5 shrink-0" />
            <span>{errorMsg}</span>
          </div>
        {/if}
      </div>
      <div class="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
        <Button
          bind:ref={cancelBtn}
          type="button"
          variant="outline"
          disabled={busy}
          onclick={() => confirmCancelled()}
        >
          {confirmState.cancelLabel || "取消"}
        </Button>
        <Button
          bind:ref={confirmBtn}
          type="button"
          variant="default"
          disabled={busy}
          class={cn(confirmState.destructive && "bg-destructive text-white hover:bg-destructive/80")}
          onclick={() => onConfirmClick()}
        >
          {status === "saving" ? confirmState.busyLabel : status === "done" ? confirmState.doneLabel : (confirmState.confirmLabel || "确认")}
        </Button>
      </div>
    </DialogPrimitive.Content>
  </DialogPortal>
</DialogPrimitive.Root>
