<script>
  import '../chatui.css';
  import '../app.css';
  import * as Tooltip from '$lib/components/ui/tooltip/index.js';
  let { children } = $props();
</script>

<Tooltip.Provider delayDuration={350}>
  {@render children()}
</Tooltip.Provider>
