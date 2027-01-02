<script>
  import { Dialog as DialogPrimitive } from "bits-ui";
  import { cn } from "$lib/utils.js";

  let {
    ref = $bindable(null),
    class: className,
    children,
    ...restProps
  } = $props();
</script>

<DialogPrimitive.Title
  bind:ref
  data-slot="dialog-title"
  class={cn("text-foreground flex items-center gap-2 text-[0.9375rem] font-semibold tracking-tight", className)}
  {...restProps}
>
  {@render children?.()}
</DialogPrimitive.Title>
