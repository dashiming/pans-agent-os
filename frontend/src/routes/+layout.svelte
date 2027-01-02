<script>
  import '../chatui.css';
  import '../app.css';
  import * as Tooltip from '$lib/components/ui/tooltip/index.js';
  import { ConfirmDialog } from '$lib/components/ui/dialog/index.js';
  import { Toast } from '$lib/components/ui/toast/index.js';
  let { children } = $props();
</script>

<Tooltip.Provider delayDuration={350}>
  {@render children()}
</Tooltip.Provider>
<ConfirmDialog />
<Toast />
