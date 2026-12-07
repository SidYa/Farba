<script lang="ts">
  // Layer thumbnail (60 x 40 box, the layer fitted inside over a checkerboard), redrawn
  // only when this layer's pixels or size change (`Doc.pixelStamps`), not on every edit of
  // another layer.
  import type { Doc, LayerInfo } from "../../lib/documents.svelte";

  const BOX_W = 60;
  const BOX_H = 40;

  let { doc, layer }: { doc: Doc; layer: LayerInfo } = $props();

  let canvas: HTMLCanvasElement;
  // Primitives: `layer` is a new object after every sync, these change only with the layer.
  const id = $derived(layer.id);
  const lw = $derived(layer.width);
  const lh = $derived(layer.height);
  let size = $derived.by(() => {
    const s = Math.min(BOX_W / lw, BOX_H / lh);
    return {
      w: Math.max(1, Math.round(lw * s)),
      h: Math.max(1, Math.round(lh * s)),
    };
  });

  $effect(() => {
    void doc.pixelStamps[id];
    const { w, h } = size;
    let pixels: Uint8Array;
    try {
      pixels = doc.core.thumbnail(id, w, h);
    } catch {
      return; // the layer was just removed
    }
    canvas.width = w;
    canvas.height = h;
    // `thumbnail` returns a fresh copy: view its bytes instead of copying them again
    // element by element.
    const bytes = new Uint8ClampedArray(
      pixels.buffer as ArrayBuffer,
      pixels.byteOffset,
      pixels.byteLength,
    );
    canvas.getContext("2d")!.putImageData(new ImageData(bytes, w, h), 0, 0);
  });
</script>

<div class="box">
  <canvas bind:this={canvas} style:width="{size.w}px" style:height="{size.h}px"></canvas>
</div>

<style>
  .box {
    width: 62px;
    height: 42px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  canvas {
    display: block;
    outline: 1px solid var(--border-soft);
    background: repeating-conic-gradient(var(--check-a) 0 25%, var(--check-b) 0 50%) 0 0 / 8px 8px;
  }
</style>
