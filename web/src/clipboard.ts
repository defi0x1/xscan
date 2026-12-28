export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    if (typeof document.execCommand !== "function") return false;
    const focus = document.activeElement as HTMLElement | null;
    const field = document.createElement("textarea");
    field.value = text;
    field.style.position = "fixed";
    field.style.opacity = "0";
    // A modal makes everything outside it inert. Not found through the focus: Safari does not focus a clicked button.
    const container = document.querySelector("dialog[open]") ?? document.body;
    try {
      container.append(field);
      field.select();
      return document.execCommand("copy");
    } catch {
      return false;
    } finally {
      field.remove();
      focus?.focus({ preventScroll: true });
    }
  }
}
