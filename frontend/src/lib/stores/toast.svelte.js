// Hermes-style toast store: top-center stack of auto-dismissing notices.
// Mirrors the API shape of the Hermes desktop notification store, but keyed to
// this project's Svelte 5 runes conventions.

let nextId = 1;

export const toasts = $state([]);

export function toast(message, type = "info") {
  const id = nextId++;
  toasts.push({ id, message, type });
  const timer = setTimeout(() => {
    dismissToast(id);
  }, 4500);
  return () => {
    clearTimeout(timer);
    dismissToast(id);
  };
}

export function dismissToast(id) {
  const idx = toasts.findIndex((t) => t.id === id);
  if (idx !== -1) toasts.splice(idx, 1);
}
