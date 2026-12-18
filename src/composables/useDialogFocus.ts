import { nextTick, onBeforeUnmount, onMounted, watch, type Ref } from "vue";

const FOCUSABLE = [
  "button:not(:disabled)",
  "input:not(:disabled)",
  "select:not(:disabled)",
  "textarea:not(:disabled)",
  "a[href]",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

/** 覆盖层打开时圈定焦点，Esc 关闭，关闭后恢复入口按钮焦点。 */
export function useDialogFocus(
  open: () => boolean,
  root: Ref<HTMLElement | null>,
  close: () => void,
) {
  let previous: HTMLElement | null = null;

  function focusable(): HTMLElement[] {
    return [...(root.value?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])].filter(
      (element) => element.getClientRects().length > 0 && !element.closest("[inert]"),
    );
  }

  function onKeydown(event: KeyboardEvent) {
    if (!open()) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (event.key !== "Tab") return;
    const elements = focusable();
    if (elements.length === 0) {
      event.preventDefault();
      root.value?.focus({ preventScroll: true });
      return;
    }
    const first = elements[0];
    const last = elements[elements.length - 1];
    const active = document.activeElement;
    if (event.shiftKey && (active === first || !root.value?.contains(active))) {
      event.preventDefault();
      last.focus({ preventScroll: true });
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus({ preventScroll: true });
    }
  }

  watch(open, async (isOpen) => {
    if (isOpen) {
      previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      await nextTick();
      const target = root.value?.querySelector<HTMLElement>("[data-autofocus]") ?? focusable()[0];
      target?.focus({ preventScroll: true });
    } else if (previous) {
      previous.focus({ preventScroll: true });
      previous = null;
    }
  });

  onMounted(() => window.addEventListener("keydown", onKeydown));
  onBeforeUnmount(() => window.removeEventListener("keydown", onKeydown));
}
