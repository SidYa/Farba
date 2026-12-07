// Loads the farba-wasm module once and exposes its linear memory for zero-copy tile reads.
import init, { type InitOutput } from "./pkg/farba_wasm";

export * from "./pkg/farba_wasm";

let ready: Promise<InitOutput> | undefined;
let output: InitOutput | undefined;

export function loadCore(): Promise<InitOutput> {
  ready ??= init().then((o) => (output = o));
  return ready;
}

/**
 * View of `len` bytes at `ptr` in WASM memory. Must be re-created after any call into
 * WASM that may allocate (memory growth detaches old views), so never keep it.
 */
export function wasmBytes(ptr: number, len: number): Uint8Array {
  if (!output) throw new Error("farba-wasm is not loaded");
  return new Uint8Array(output.memory.buffer, ptr, len);
}

/**
 * Copies `len` bytes at `ptr` (a document's output buffer, from `layer_pixels`, `flatten`,
 * `selection_pixels`...) into `dst` at `off`, then frees that buffer (`free_pixels`). Call
 * it right after the call that filled the buffer, with no `await` in between: any other
 * call that fills it frees the previous contents. Nothing is copied when `ptr` is 0.
 */
export function copyOut(
  core: { free_pixels(): void },
  ptr: number,
  len: number,
  dst: Uint8Array,
  off = 0,
) {
  try {
    if (ptr) dst.set(wasmBytes(ptr, len), off);
  } finally {
    core.free_pixels();
  }
}
