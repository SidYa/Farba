// Transient messages shown in the status bar (errors stay until replaced).

export const message = $state<{ text: string; kind: "info" | "error" }>({ text: "", kind: "info" });

let timer: ReturnType<typeof setTimeout> | undefined;

export function notify(text: string, kind: "info" | "error" = "info") {
  message.text = text;
  message.kind = kind;
  clearTimeout(timer);
  if (kind === "info") timer = setTimeout(() => (message.text = ""), 5000);
}

/** Shows a failure of a fire-and-forget backend call in the status bar. */
export function notifyFailure(p: Promise<unknown>) {
  p.catch((e: unknown) => notify(e instanceof Error ? e.message : String(e), "error"));
}
