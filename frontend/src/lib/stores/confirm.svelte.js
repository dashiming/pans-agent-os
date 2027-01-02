// Hermes-style confirm store. confirmDialog() opens a promise-backed dialog
// that resolves true on confirm and false on cancel / Esc / backdrop.
// promptDialog() reuses the same shell with a text input; it resolves the
// typed string on submit and null on cancel / Esc / backdrop.

let nextId = 1;

export const confirmState = $state({
  open: false,
  mode: "confirm",
  requestId: 0,
  hasAction: false,
  title: "",
  description: "",
  confirmLabel: "确认",
  cancelLabel: "取消",
  busyLabel: "处理中…",
  doneLabel: "完成",
  destructive: false,
  inputValue: "",
  inputPlaceholder: ""
});

let pendingResolve = null;
let pendingAction = null;
let pendingMode = "confirm";

function settle(result) {
  const resolve = pendingResolve;
  pendingResolve = null;
  pendingAction = null;
  pendingMode = "confirm";
  confirmState.open = false;
  if (resolve) resolve(result);
}

export function confirmDialog(options, action = null) {
  const {
    title,
    description = "",
    confirmLabel = "确认",
    cancelLabel = "取消",
    busyLabel = "处理中…",
    doneLabel = "完成",
    destructive = false
  } = options ?? {};
  if (pendingResolve) settle(false);
  confirmState.requestId = nextId++;
  confirmState.mode = "confirm";
  confirmState.title = title ?? "";
  confirmState.description = description;
  confirmState.confirmLabel = confirmLabel;
  confirmState.cancelLabel = cancelLabel;
  confirmState.busyLabel = busyLabel;
  confirmState.doneLabel = doneLabel;
  confirmState.destructive = destructive;
  confirmState.inputValue = "";
  confirmState.inputPlaceholder = "";
  pendingAction = action;
  pendingMode = "confirm";
  confirmState.hasAction = typeof action === "function";
  confirmState.open = true;
  return new Promise((resolve) => {
    pendingResolve = resolve;
  });
}

// promptDialog(title, { value, placeholder, confirmLabel }) => Promise<string|null>
export function promptDialog(title, options = {}) {
  const { value = "", placeholder = "", confirmLabel = "确定", cancelLabel = "取消" } = options;
  if (pendingResolve) settle(null);
  confirmState.requestId = nextId++;
  confirmState.mode = "prompt";
  confirmState.title = title ?? "";
  confirmState.description = "";
  confirmState.confirmLabel = confirmLabel;
  confirmState.cancelLabel = cancelLabel;
  confirmState.destructive = false;
  confirmState.inputValue = value;
  confirmState.inputPlaceholder = placeholder;
  pendingAction = null;
  pendingMode = "prompt";
  confirmState.hasAction = false;
  confirmState.open = true;
  return new Promise((resolve) => {
    pendingResolve = resolve;
  });
}

export function confirmApproved() {
  if (pendingMode === "prompt") settle(confirmState.inputValue);
  else settle(true);
}

export function confirmCancelled() {
  if (!confirmState.open) return;
  settle(pendingMode === "prompt" ? null : false);
}

export function runConfirmAction() {
  return pendingAction ? pendingAction() : undefined;
}
