// Hermes-style confirm store. confirmDialog() opens a promise-backed dialog
// that resolves true on confirm and false on cancel / Esc / backdrop.

let nextId = 1;

export const confirmState = $state({
  open: false,
  requestId: 0,
  title: "",
  description: "",
  confirmLabel: "确认",
  cancelLabel: "取消",
  destructive: false
});

let pendingResolve = null;

function settle(result) {
  const resolve = pendingResolve;
  pendingResolve = null;
  confirmState.open = false;
  if (resolve) resolve(result);
}

export function confirmDialog(options) {
  const {
    title,
    description = "",
    confirmLabel = "确认",
    cancelLabel = "取消",
    destructive = false
  } = options ?? {};
  if (pendingResolve) pendingResolve(false);
  confirmState.requestId = nextId++;
  confirmState.title = title ?? "";
  confirmState.description = description;
  confirmState.confirmLabel = confirmLabel;
  confirmState.cancelLabel = cancelLabel;
  confirmState.destructive = destructive;
  confirmState.open = true;
  return new Promise((resolve) => {
    pendingResolve = resolve;
  });
}

export function confirmApproved() {
  settle(true);
}

export function confirmCancelled() {
  if (!confirmState.open) return;
  settle(false);
}
