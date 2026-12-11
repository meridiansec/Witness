import { createToastStore, type ToastItem } from "./toast";

export type InfoToast = ToastItem;

const store = createToastStore<InfoToast>();

export const infoToasts = {
  subscribe: store.subscribe,
};

export const infoToast = {
  subscribe(run: (value: InfoToast | null) => void) {
    return store.subscribe((list) => run(list.length ? list[list.length - 1] : null));
  },
};

export function showInfoToast(message: string) {
  const trimmed = message.trim();
  if (!trimmed) return;
  store.show(trimmed);
}

export function dismissInfoToast(id?: number) {
  store.dismiss(id);
}

export function clearInfoToasts() {
  store.clear();
}
