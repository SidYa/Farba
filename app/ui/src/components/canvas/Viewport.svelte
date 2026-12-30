<script lang="ts">
  // The canvas area: WebGL2 view of the active document, pan/zoom input (GIMP bindings),
  // the "canvas" drop zone (lib/dragdrop.svelte.ts), the selection tools (shapes in progress
  // on a 2D overlay canvas, the outline of the selection drawn by the renderer), and
  // the paint tools (lib/canvas/painttools.svelte.ts) and the Color Picker.
  import { onMount, untrack } from "svelte";
  import TextStyleEditor from "./TextStyleEditor.svelte";
  import Ruler from "./Ruler.svelte";
  import {
    RULER,
    finishGuideDrag,
    guideAt,
    guideDrag,
    guidePos,
    guidePrefs,
    snap,
    visibleGuides,
  } from "../../lib/guides.svelte";
  import { textTool } from "../../lib/canvas/texttool.svelte";
  import {
    Renderer,
    type DrawLayer,
    type GpuImage,
    type Scene,
    type TileSource,
  } from "../../lib/canvas/renderer";
  import {
    TRANSFORM_TOOLS,
    transformTools,
    type Session,
  } from "../../lib/canvas/transformtools.svelte";
  import { CROP_TOOL, cropTool } from "../../lib/canvas/croptool.svelte";
  import { isTextInput } from "../../lib/actions";
  import { adjustToolOption } from "../../lib/commands";
  import { confirmRasterize, rasterAllowed } from "../../lib/textguard";
  import { moveTool } from "../../lib/canvas/movetool.svelte";
  import { ALT_PICK_TOOLS, PAINT_TOOLS, paintTools } from "../../lib/canvas/painttools.svelte";
  import { drawLoupe } from "../../lib/canvas/loupe";
  import { SELECTION_TOOLS, selectTools } from "../../lib/canvas/selecttools.svelte";
  import { documents, onDocumentClosed, type Doc } from "../../lib/documents.svelte";
  import { dialogs } from "../../lib/dialogs.svelte";
  import { dragState } from "../../lib/dragdrop.svelte";
  import { tile_size } from "../../lib/wasm/core";
  import { palette, type Rgba } from "../../lib/palette.svelte";
  import { cssColor, theme } from "../../lib/theme.svelte";
  import { CHECK_SIZES, canvasPrefs, rgb01 } from "../../lib/canvasprefs.svelte";
  import { tools } from "../../lib/tools.svelte";
  import { openView, pointer, screenToImage, viewport, zoomAt } from "../../lib/view.svelte";
  import { prefs } from "../../lib/prefs.svelte";

  let { onfirstframe }: { onfirstframe?: () => void } = $props();

  let canvasEl: HTMLCanvasElement;
  /** 2D canvas over the WebGL one for tool previews (selection shapes, brush outline). */
  let overlayEl: HTMLCanvasElement;
  let overlay: CanvasRenderingContext2D;
  let renderer: Renderer;
  /** GPU images per document, per layer id; the document drawn last is at the end. */
  const gpu = new Map<number, Map<number, GpuImage>>();
  /** Selection mask textures per document. */
  const masks = new Map<number, GpuImage>();
  /** Documents that keep their textures: the one shown and the one before it, so switching
   *  between two tabs stays instant. The others upload theirs again when shown. */
  const GPU_DOCS = 2;
  let antsPhase = 0;
  let floatTex: { id: number; image: GpuImage } | undefined;
  let textInput: HTMLTextAreaElement;
  // Where the hidden text input sits (at the caret, for the IME window) and the style
  // editor (above the text box), in CSS pixels of the viewport.
  let caretCss = $derived.by(() => {
    void textTool.edit;
    void documents.active?.view;
    const p = textTool.caretScreen();
    return p ? [p[0] / devicePixelRatio, p[1] / devicePixelRatio] : [-100, -100];
  });
  let editorPos = $derived.by(() => {
    const e = textTool.edit;
    if (!e) return [0, 0];
    const v = e.doc.view;
    const dpr = devicePixelRatio;
    return [Math.max(4, (e.x * v.zoom + v.x) / dpr), Math.max(40, (e.y * v.zoom + v.y) / dpr - 8)];
  });
  let frameQueued = false;
  let spaceDown = false;

  let pan: { x: number; y: number; vx: number; vy: number } | undefined;
  /** Color Picker drag; `alt`: picked with Alt from a painting tool; `before`: the
   *  colour it replaces (shown in the loupe ring). */
  let picking:
    { doc: Doc; primary: boolean; alt?: boolean; color?: Rgba; before: Rgba } | undefined;
  /** The pointer over the canvas (device and image pixels), for the loupe. */
  let hover: { sx: number; sy: number; ix: number; iy: number } | undefined;
  /** The pointer is over the canvas (the loupe hides the system pointer). */
  let inside = $state(false);

  const FULL = 0xffffffff;

  /** Frees the textures of a document (its pixels stay in the core). */
  function dropGpu(id: number) {
    for (const img of gpu.get(id)?.values() ?? []) img.dispose();
    masks.get(id)?.dispose();
    masks.delete(id);
    gpu.delete(id);
  }

  function tileSource(doc: Doc, layer: { id: number; width: number; height: number }): TileSource {
    return {
      tilesX: Math.ceil(layer.width / tile_size()),
      tilesY: Math.ceil(layer.height / tile_size()),
      tilePtr: (tx, ty) => doc.core.tile_ptr(layer.id, tx, ty),
    };
  }

  /**
   * Brings the document's GPU images up to date: re-uploads the tiles the core reports as
   * changed, creates images for new or resized layers and drops those of deleted layers.
   */
  function syncGpu(doc: Doc): Map<number, GpuImage> {
    const images = gpu.get(doc.id) ?? new Map<number, GpuImage>();
    gpu.delete(doc.id);
    gpu.set(doc.id, images);
    for (const id of gpu.keys()) {
      if (gpu.size <= GPU_DOCS) break;
      dropGpu(id);
    }
    const changes = doc.core.take_changes();
    const full = new Set<number>();
    for (let i = 0; i < changes.length;) {
      const id = changes[i]!;
      const n = changes[i + 1]!;
      doc.touchLayer(id);
      if (n === FULL) {
        full.add(id);
        i += 2;
        continue;
      }
      const img = images.get(id);
      const layer = doc.layer(id);
      if (img && layer && img.width === layer.width && img.height === layer.height)
        img.uploadTiles(tileSource(doc, layer), changes.subarray(i + 2, i + 2 + n));
      i += 2 + n;
    }
    for (const layer of doc.layers) {
      const img = images.get(layer.id);
      if (img && !full.has(layer.id) && img.width === layer.width && img.height === layer.height)
        continue;
      img?.dispose();
      const fresh = renderer.createImage(layer.width, layer.height);
      fresh.uploadAll(tileSource(doc, layer));
      images.set(layer.id, fresh);
    }
    for (const [id, img] of images) {
      if (!doc.layer(id)) {
        img.dispose();
        images.delete(id);
      }
    }
    return images;
  }

  /** Brings the document's selection texture up to date (dropped when nothing is selected). */
  function syncMask(doc: Doc): GpuImage | undefined {
    const changes = doc.core.take_selection_changes();
    let mask = masks.get(doc.id);
    if (!doc.core.selection_tile_ptr(0, 0)) {
      mask?.dispose();
      masks.delete(doc.id);
      return undefined;
    }
    const src: TileSource = {
      tilesX: Math.ceil(doc.core.width / tile_size()),
      tilesY: Math.ceil(doc.core.height / tile_size()),
      tilePtr: (tx, ty) => doc.core.selection_tile_ptr(tx, ty),
    };
    if (
      !mask ||
      mask.width !== doc.core.width ||
      mask.height !== doc.core.height ||
      changes[0] === FULL
    ) {
      mask?.dispose();
      mask = renderer.createImage(doc.core.width, doc.core.height, true);
      mask.uploadAll(src);
      masks.set(doc.id, mask);
    } else if (changes.length) {
      mask.uploadTiles(src, changes);
    }
    return mask;
  }

  /** Texture of the pixels a transform session lifted (made once per session). */
  function floatImage(doc: Doc, s: Session): GpuImage {
    if (floatTex?.id !== s.id) {
      floatTex?.image.dispose();
      const image = renderer.createImage(s.rect[2], s.rect[3]);
      image.uploadAll({
        tilesX: Math.ceil(s.rect[2] / tile_size()),
        tilesY: Math.ceil(s.rect[3] / tile_size()),
        tilePtr: (tx, ty) => doc.core.transform_tile_ptr(tx, ty),
      });
      floatTex = { id: s.id, image };
    }
    return floatTex.image;
  }

  function scene(doc: Doc): Scene {
    const images = syncGpu(doc);
    // A Move tool drag in progress is drawn by offsetting what moves.
    const mv = moveTool.preview?.doc === doc ? moveTool.preview : undefined;
    const off = (id: number) => (mv?.layers.has(id) ? [mv.dx, mv.dy] : [0, 0]);
    // A transform in progress: the lifted pixels are drawn through its matrix, above the
    // layer (which is shown without them) or instead of it (the whole layer moves).
    textTool.check();
    let ts = transformTools.session?.doc === doc ? transformTools.session : undefined;
    if (ts && doc.core.transform_lifted() === undefined) {
      // The core ended it (undo or another change).
      transformTools.forget();
      ts = undefined;
    }
    if (!ts && floatTex) {
      floatTex.image.dispose();
      floatTex = undefined;
    }
    const layers: DrawLayer[] = [];
    for (const l of doc.layers) {
      if (!l.visible) continue;
      const t = ts && l.id === ts.layer ? ts : undefined;
      if (!t || t.lifted)
        layers.push({
          image: images.get(l.id)!,
          x: l.x + off(l.id)[0]!,
          y: l.y + off(l.id)[1]!,
          opacity: l.opacity,
        });
      if (t)
        layers.push({
          image: floatImage(doc, t),
          x: 0,
          y: 0,
          opacity: l.opacity,
          h: transformTools.previewMatrix(t),
        });
    }
    return {
      width: doc.width,
      height: doc.height,
      layers,
      selection: ts ? undefined : syncMask(doc),
      selectionOffset: mv?.selection ? [mv.dx, mv.dy] : undefined,
      antsPhase,
    };
  }

  /** Guides as dashed lines across the canvas; the one being dragged in the active colour. */
  function drawGuides(doc: Doc) {
    const v = doc.view;
    const dragged = guideDrag.doc === doc ? guideDrag : undefined;
    const lines = visibleGuides(doc)
      .filter((_, i) => i !== dragged?.index)
      .map((g) => ({ ...g, active: false }));
    if (dragged?.pos !== undefined)
      lines.push({ horizontal: dragged.horizontal, pos: dragged.pos, active: true });
    if (!lines.length) return;
    const dpr = devicePixelRatio;
    const { width, height } = overlayEl;
    const c = colors();
    overlay.save();
    overlay.lineWidth = dpr;
    for (const g of lines) {
      const at = Math.round(g.pos * v.zoom + (g.horizontal ? v.y : v.x)) + 0.5;
      overlay.beginPath();
      if (g.horizontal) {
        overlay.moveTo(0, at);
        overlay.lineTo(width, at);
      } else {
        overlay.moveTo(at, 0);
        overlay.lineTo(at, height);
      }
      // Dashes of the guide colour over a dark line, visible on any image.
      overlay.setLineDash([]);
      overlay.strokeStyle = c.guideBack;
      overlay.stroke();
      overlay.setLineDash([4 * dpr, 4 * dpr]);
      overlay.strokeStyle = g.active ? c.guideActive : c.guide;
      overlay.stroke();
    }
    overlay.restore();
  }

  /**
   * The outline of the selected layers that reach outside the image (GIMP's layer boundary:
   * yellow dashes): their pixels are clipped to the image, so without it nothing shows how
   * far a larger layer (a dropped or pasted picture) goes. Layers inside the image have none.
   */
  function drawLayerBounds(doc: Doc) {
    // A transform draws its own frame.
    if (transformTools.session?.doc === doc) return;
    const v = doc.view;
    const dpr = devicePixelRatio;
    const mv = moveTool.preview?.doc === doc ? moveTool.preview : undefined;
    const c = colors();
    overlay.save();
    overlay.lineWidth = dpr;
    for (const l of doc.layers) {
      if (!doc.selected.has(l.id) || !l.visible) continue;
      const moved = mv?.layers.has(l.id);
      const x = l.x + (moved ? mv!.dx : 0);
      const y = l.y + (moved ? mv!.dy : 0);
      if (x >= 0 && y >= 0 && x + l.width <= doc.width && y + l.height <= doc.height) continue;
      overlay.beginPath();
      overlay.rect(
        Math.round(x * v.zoom + v.x) + 0.5,
        Math.round(y * v.zoom + v.y) + 0.5,
        Math.round(l.width * v.zoom),
        Math.round(l.height * v.zoom),
      );
      overlay.setLineDash([]);
      overlay.strokeStyle = c.boundsBack;
      overlay.stroke();
      overlay.setLineDash([4 * dpr, 4 * dpr]);
      overlay.strokeStyle = c.bounds;
      overlay.stroke();
    }
    overlay.restore();
  }

  /** The Color Picker tool, or a painting tool with Alt held: the loupe is shown. */
  function loupeShown(): boolean {
    if (pan || spaceDown || guideHover || !documents.active) return false;
    if (picking) return true;
    return tools.active === "color-picker" || paintTools.picksColor(tools.active);
  }

  /** A theme colour as a CSS rgb() string. */
  function cssRgb(name: string): string {
    return `rgb(${cssColor(name)
      .map((c) => Math.round(c * 255))
      .join(",")})`;
  }

  /** The overlay's theme colours, read once per theme change (getComputedStyle is too slow
   *  for every overlay frame: the loupe redraws on each pointer move). */
  let overlayColors:
    | Record<"canvas" | "guide" | "guideActive" | "guideBack" | "bounds" | "boundsBack", string>
    | undefined;
  function colors() {
    return (overlayColors ??= {
      canvas: cssRgb("--bg-canvas"),
      guide: cssRgb("--guide"),
      guideActive: cssRgb("--guide-active"),
      guideBack: cssRgb("--guide-back"),
      bounds: cssRgb("--layer-bounds"),
      boundsBack: cssRgb("--layer-bounds-back"),
    });
  }

  function drawOverlay(doc: Doc | undefined) {
    overlay.clearRect(0, 0, overlayEl.width, overlayEl.height);
    if (doc) drawLayerBounds(doc);
    if (doc) drawGuides(doc);
    selectTools.drawOverlay(overlay, doc);
    paintTools.drawOverlay(overlay, doc, tools.active);
    transformTools.drawOverlay(overlay, doc);
    if (tools.active === CROP_TOOL) cropTool.drawOverlay(overlay, doc, colors().canvas);
    if (tools.active === "text" || textTool.edit) textTool.drawOverlay(overlay, doc, blinkOn);
    if (doc && hover && loupeShown()) {
      const primary = picking?.primary ?? true;
      const current = picking?.before ?? (primary ? palette.primary : palette.secondary);
      drawLoupe(overlay, doc, hover.sx, hover.sy, hover.ix, hover.iy, current, colors().canvas);
    }
  }

  /** Redraws the overlay only (the loupe follows the pointer), not the image. */
  let overlayQueued = false;
  function requestOverlay() {
    if (overlayQueued) return;
    overlayQueued = true;
    requestAnimationFrame(() => {
      overlayQueued = false;
      if (!frameQueued && overlay) drawOverlay(documents.active);
    });
  }

  function drawNow() {
    if (!renderer) return;
    const doc = documents.active;
    if (doc?.needsFit) {
      openView(doc);
      doc.needsFit = false;
    }
    renderer.draw(doc && scene(doc), doc?.view ?? { zoom: 1, x: 0, y: 0 });
    drawOverlay(doc);
  }

  function requestDraw() {
    if (frameQueued || !renderer) return;
    frameQueued = true;
    requestAnimationFrame(() => {
      frameQueued = false;
      drawNow();
    });
  }

  // Redraw on document switch, document changes (layers, undo...), pan/zoom, guides.
  $effect(() => {
    void documents.active?.view;
    void documents.active?.revision;
    void documents.active?.guides;
    // The outline of a selected layer larger than the image (drawLayerBounds).
    void documents.active?.selected;
    void guidePrefs.show;
    requestDraw();
  });

  // Text editing: the caret blinks, the tool options apply to the text being edited, and
  // the editing ends when the tool or the image changes.
  let blinkOn = $state(true);
  $effect(() => {
    if (!textTool.edit) return;
    blinkOn = true;
    const t = setInterval(() => {
      blinkOn = !blinkOn;
      requestDraw();
    }, 530);
    return () => clearInterval(t);
  });
  $effect(() => {
    void JSON.stringify(tools.values.text);
    untrack(() => textTool.optionsChanged());
  });
  $effect(() => {
    textTool.onchange = requestDraw;
    const e = textTool.edit;
    if (e && (tools.active !== "text" || documents.active !== e.doc))
      untrack(() => textTool.finish());
  });

  // Marching ants: animate while the active document has a selection.
  $effect(() => {
    if (!documents.active?.selection) return;
    const t = setInterval(() => {
      antsPhase = (antsPhase + 0.25) % 2;
      requestDraw();
    }, 100);
    return () => clearInterval(t);
  });

  // A shape in progress is dropped when the tool or the document changes.
  $effect(() => {
    void tools.active;
    void documents.active;
    selectTools.cancel();
    paintTools.cancel();
    // A stroke still held when the image or tool changes ends here: it would go on into
    // its (now hidden) image with the other image's zoom and position.
    untrack(() => paintTools.endStroke());
    moveTool.cancel();
    // A transform in progress is applied (GIMP-like: switching away keeps the result).
    if (
      transformTools.session &&
      (transformTools.session.doc !== documents.active ||
        !TRANSFORM_TOOLS.includes(tools.active) ||
        transformTools.session.tool !== tools.active)
    )
      // Untracked: `apply` reads tool options, and a later change of one must not run
      // this effect again (it dropped the selection handles).
      untrack(() => transformTools.apply());
    // So is a crop frame (Crop tool).
    if (
      cropTool.session &&
      (cropTool.session.doc !== documents.active || tools.active !== CROP_TOOL)
    )
      untrack(() => cropTool.apply());
    cropCursor = "";
    requestDraw();
  });

  // The loupe of a painting tool appears a moment after Alt is pressed.
  $effect(() => {
    void paintTools.picksColor(tools.active);
    requestDraw();
  });

  // Theme or transparency display change (Settings > Canvas).
  $effect(() => {
    void theme.effective;
    void prefs.canvasBack;
    const style = canvasPrefs.transparency;
    const solid = rgb01(canvasPrefs.solid);
    const size = CHECK_SIZES[canvasPrefs.size] ?? 8;
    const dotsBack = canvasPrefs.dotsBack;
    const dotsFore = canvasPrefs.dotsFore;
    // Read the colours on the next frame: App applies data-theme in its own effect, which
    // runs after this (child) effect, and the renderer is created in onMount.
    requestAnimationFrame(() => {
      overlayColors = undefined;
      if (!renderer) return;
      renderer.theme = {
        background: cssColor("--bg-canvas"),
        // Dots may have their own colours (Settings); otherwise the theme's.
        checkA: style === "dots" && dotsBack ? rgb01(dotsBack) : cssColor("--check-a"),
        checkB: style === "dots" && dotsFore ? rgb01(dotsFore) : cssColor("--check-b"),
        checkStyle: style === "dots" ? 1 : style === "solid" ? 2 : 0,
        checkSolid: solid,
        checkSize: size,
      };
      requestDraw();
    });
  });

  /** Image point for the selection tools: Rectangle / Ellipse Select snap to guides. */
  function selectPoint(doc: Doc, p: [number, number]): [number, number] {
    return tools.active === "rect-select" || tools.active === "ellipse-select"
      ? snap(doc, ...p)
      : p;
  }

  /** Cursor over a guide: "row" (horizontal), "col" or "". */
  let guideHover = $state("");
  /** Cursor over the Crop tool's frame or the handles of the last selection shape (resize
   *  at a handle, move inside). */
  let cropCursor = $state("");

  function devicePoint(
    e: { clientX: number; clientY: number },
    r: DOMRect = canvasEl.getBoundingClientRect(),
  ): [number, number] {
    const dpr = devicePixelRatio;
    return [(e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr];
  }

  function onPointerDown(e: PointerEvent) {
    const doc = documents.active;
    if (!doc) return;
    canvasEl.setPointerCapture(e.pointerId);
    if (e.button === 1 || (e.button === 0 && spaceDown)) {
      pan = { x: e.clientX, y: e.clientY, vx: doc.view.x, vy: doc.view.y };
      e.preventDefault();
      return;
    }
    const tool = tools.active;
    // Any tool drags the guide under the pointer (GIMP: only the Move tool, which the owner
    // missed); dragged back onto a ruler or off the canvas it is removed.
    const gi = e.button === 0 && !e.altKey ? guideAt(doc, doc.view, ...devicePoint(e)) : undefined;
    if (gi !== undefined) {
      const g = doc.guides[gi]!;
      guideDrag.doc = doc;
      guideDrag.horizontal = g.horizontal;
      guideDrag.pos = g.pos;
      guideDrag.index = gi;
      requestDraw();
      return;
    }
    if ((e.button === 0 || e.button === 2) && paintTools.pickPress(tool, e)) {
      // A painting tool + Alt: the Color Picker (left: FG, right: BG), of what is
      // seen.
      e.preventDefault();
      const primary = e.button === 0;
      picking = { doc, primary, alt: true, before: primary ? palette.primary : palette.secondary };
      pickAt(e);
    } else if (e.button === 0 && tool === "text") {
      // Keep the keyboard on the hidden text input (a press would move the focus away).
      e.preventDefault();
      textTool.down(doc, e, screenToImage(doc.view, ...devicePoint(e)));
      requestDraw();
    } else if (e.button === 0 && tool === CROP_TOOL) {
      cropTool.down(doc, screenToImage(doc.view, ...devicePoint(e)));
      requestDraw();
    } else if (
      e.button === 0 &&
      (TRANSFORM_TOOLS.includes(tool) || PAINT_TOOLS.includes(tool)) &&
      !rasterAllowed(doc)
    ) {
      // A text layer: ask first (the next press paints).
      void confirmRasterize(doc);
    } else if (e.button === 0 && TRANSFORM_TOOLS.includes(tool)) {
      transformTools.down(doc, tool, e, screenToImage(doc.view, ...devicePoint(e)));
      requestDraw();
    } else if (e.button === 0 && tool === "move") {
      moveTool.down(doc, e, ...screenToImage(doc.view, ...devicePoint(e)));
    } else if (e.button === 0 && PAINT_TOOLS.includes(tool)) {
      paintTools.down(doc, tool, e, ...screenToImage(doc.view, ...devicePoint(e)));
      requestDraw();
    } else if (e.button === 0 && SELECTION_TOOLS.includes(tool)) {
      selectTools.down(
        doc,
        tool,
        e,
        ...selectPoint(doc, screenToImage(doc.view, ...devicePoint(e))),
      );
      requestDraw();
    } else if (tool === "color-picker" && (e.button === 0 || e.button === 2)) {
      const primary = e.button === 0;
      picking = { doc, primary, before: primary ? palette.primary : palette.secondary };
      pickAt(e);
    }
  }

  /**
   * Color Picker: sets the primary (left button) or secondary (right button) colour while
   * dragging; the colour goes to recents only on release (CLAUDE.md "Colors pad").
   */
  function pickAt(e: PointerEvent) {
    if (!picking) return;
    const { doc, primary, alt } = picking;
    const average = tools.option<boolean>("color-picker", "average");
    const radius = average ? tools.option<number>("color-picker", "radius") : 1;
    // The colour on screen (all visible layers, whatever layer is active): picking from the
    // active layer only gave transparent colours with several layers. The Color Picker can
    // still be limited to the active layer ("Active layer only").
    const merged = alt || !tools.option<boolean>("color-picker", "sampleLayer");
    const [ix, iy] = screenToImage(doc.view, ...devicePoint(e));
    const p = doc.core.sample(ix, iy, radius, merged);
    // Nothing visible there: keep the colour instead of picking "transparent".
    if (!p || (merged && p[3] === 0)) return;
    const c = { r: p[0]!, g: p[1]!, b: p[2]!, a: p[3]! / 255 };
    picking.color = c;
    palette.setColor(primary, c, false);
  }

  function onPointerMove(e: PointerEvent) {
    const doc = documents.active;
    if (!doc) return;
    if (pan) {
      const dpr = devicePixelRatio;
      doc.view = {
        ...doc.view,
        x: Math.round(pan.vx + (e.clientX - pan.x) * dpr),
        y: Math.round(pan.vy + (e.clientY - pan.y) * dpr),
      };
      return;
    }
    // One layout read per event (the coalesced events of a stroke share it).
    const r = canvasEl.getBoundingClientRect();
    const [sx, sy] = devicePoint(e, r);
    if (guideDrag.doc === doc && guideDrag.index !== undefined) {
      // A dragged guide; dragged off the canvas it is removed.
      const onCanvas =
        e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom;
      guideDrag.pos = onCanvas ? guidePos(doc.view, guideDrag.horizontal, sx, sy) : undefined;
      requestDraw();
      return;
    }
    const at = screenToImage(doc.view, sx, sy);
    const dragging =
      moveTool.busy ||
      paintTools.busy ||
      selectTools.busy ||
      transformTools.busy ||
      cropTool.busy ||
      textTool.busy ||
      picking !== undefined;
    if (!dragging) {
      const gi = guideAt(doc, doc.view, sx, sy);
      guideHover = gi === undefined ? "" : doc.guides[gi]!.horizontal ? "row" : "col";
    } else guideHover = "";
    if (textTool.busy) {
      textTool.move(e, at);
      requestDraw();
    }
    if (transformTools.busy) {
      transformTools.move(e, at);
      requestDraw();
    }
    if (moveTool.busy) {
      moveTool.move(...at);
      requestDraw();
    }
    if (cropTool.busy) {
      cropTool.move(e, at);
      requestDraw();
    }
    cropCursor =
      tools.active === CROP_TOOL
        ? cropTool.cursor(doc, at)
        : SELECTION_TOOLS.includes(tools.active)
          ? selectTools.cursor(doc, tools.active, e, ...at)
          : "";
    if (PAINT_TOOLS.includes(tools.active) || paintTools.busy) {
      const events = paintTools.busy ? (e.getCoalescedEvents?.() ?? [e]) : [e];
      if (!events.length) events.push(e);
      paintTools.move(
        e,
        events.map((ev) => screenToImage(doc.view, ...devicePoint(ev, r))),
      );
      requestDraw();
    }
    if (picking?.doc === doc) pickAt(e);
    if (selectTools.busy) {
      selectTools.move(e, ...selectPoint(doc, at));
      requestDraw();
    }
    const [ix, iy] = at;
    pointer.x = Math.floor(ix);
    pointer.y = Math.floor(iy);
    hover = { sx, sy, ix, iy };
    inside = true;
    // Ctrl / Alt may have changed without a key event reaching the page (Alt+Tab).
    if (paintTools.setModifiers(e.ctrlKey, e.altKey)) requestDraw();
    if (loupeShown()) requestOverlay();
  }

  function onPointerUp() {
    pan = undefined;
    if (guideDrag.doc && guideDrag.index !== undefined) {
      finishGuideDrag();
      requestDraw();
    }
    if (selectTools.busy) {
      selectTools.up();
      requestDraw();
    }
    if (picking) {
      if (picking.color) palette.setColor(picking.primary, picking.color);
      picking = undefined;
      requestDraw();
    }
    if (transformTools.busy) transformTools.up();
    if (cropTool.busy) {
      cropTool.up();
      requestDraw();
    }
    if (textTool.busy && documents.active) {
      textTool.up(documents.active);
      requestDraw();
    }
    if (moveTool.busy) {
      moveTool.up();
      requestDraw();
    }
    if (paintTools.busy) {
      paintTools.up();
      requestDraw();
    }
  }

  function onWheel(e: WheelEvent) {
    const doc = documents.active;
    if (!doc) return;
    e.preventDefault();
    const dpr = devicePixelRatio;
    if (e.ctrlKey && e.altKey) {
      // Ctrl+Alt+wheel sizes the tool (GIMP): up = bigger, by about 10% per notch.
      if (!tools.def.options.some((o) => o.key === "size")) return;
      const size = tools.option<number>(tools.active, "size");
      const step = Math.max(1, Math.round(size * 0.1));
      adjustToolOption("size", e.deltaY < 0 ? step : -step);
      requestDraw();
      return;
    }
    // Ctrl+wheel zooms, or the plain wheel with Settings > Canvas > "Mouse wheel zooms".
    if (!e.shiftKey && e.ctrlKey !== prefs.wheelZooms) {
      const [sx, sy] = devicePoint(e);
      zoomAt(doc, doc.view.zoom * Math.pow(2, -e.deltaY / 300), sx, sy);
    } else {
      const dx = e.shiftKey ? e.deltaY : e.deltaX;
      const dy = e.shiftKey ? 0 : e.deltaY;
      doc.view = { ...doc.view, x: doc.view.x - dx * dpr, y: doc.view.y - dy * dpr };
    }
  }

  onMount(() => {
    renderer = new Renderer(canvasEl);
    // A lost WebGL context (driver reset, GPU process restart) takes every texture and
    // program with it; the documents live in the core, so everything is uploaded again.
    // Without this the canvas stayed black until a restart.
    const contextLost = (e: Event) => e.preventDefault();
    const contextRestored = () => {
      renderer.restore();
      gpu.clear();
      masks.clear();
      floatTex = undefined;
      requestDraw();
    };
    canvasEl.addEventListener("webglcontextlost", contextLost);
    canvasEl.addEventListener("webglcontextrestored", contextRestored);
    textTool.attach(textInput);
    overlay = overlayEl.getContext("2d")!;
    const ro = new ResizeObserver(() => {
      const dpr = devicePixelRatio;
      const r = canvasEl.getBoundingClientRect();
      canvasEl.width = Math.max(1, Math.round(r.width * dpr));
      canvasEl.height = Math.max(1, Math.round(r.height * dpr));
      overlayEl.width = canvasEl.width;
      overlayEl.height = canvasEl.height;
      viewport.width = canvasEl.width;
      viewport.height = canvasEl.height;
      // Resizing clears the canvas: draw now (before this frame is shown), not on the next
      // frame, or the canvas flashes black while the side panel is dragged.
      drawNow();
    });
    ro.observe(canvasEl);

    const offClosed = onDocumentClosed((doc) => {
      dropGpu(doc.id);
      // (No frame of another image follows when this was the last one.)
      floatTex?.image.dispose();
      floatTex = undefined;
      requestDraw();
    });

    const keys = (e: KeyboardEvent) => {
      // Space pans (not while typing text).
      if (e.code === "Space" && !isTextInput(e.target)) spaceDown = e.type === "keydown";
      if (e.key === "Alt" || e.key === "Control") {
        const down = e.type === "keydown";
        const ctrl = e.key === "Control" ? down : paintTools.ctrl;
        const alt = e.key === "Alt" ? down : paintTools.alt;
        if (paintTools.setModifiers(ctrl, alt)) requestDraw();
      }
      // Alt alone would move the focus to the window menu.
      if (e.key === "Alt" && ALT_PICK_TOOLS.includes(tools.active)) e.preventDefault();
      if (dialogs.isOpen) return;
      // Arrow keys of the Move tool and keys for a selection shape in progress (Enter,
      // Escape, Backspace, Shift, Ctrl) do not reach the global shortcuts.
      const doc = documents.active;
      const moved =
        e.type === "keydown" &&
        doc &&
        tools.active === "move" &&
        !isTextInput(e.target) &&
        moveTool.key(doc, e);
      if (
        moved ||
        // (Enter in a text field is that field's, not the last selection shape's.)
        (SELECTION_TOOLS.includes(tools.active) &&
          (selectTools.busy || !isTextInput(e.target)) &&
          selectTools.key(e)) ||
        // (Enter / Escape in a text field, e.g. a layer being renamed, are that field's.)
        (!isTextInput(e.target) && transformTools.session?.doc === doc && transformTools.key(e)) ||
        (!isTextInput(e.target) &&
          tools.active === CROP_TOOL &&
          cropTool.session?.doc === doc &&
          cropTool.key(e))
      ) {
        e.preventDefault();
        e.stopPropagation();
        requestDraw();
      }
    };
    window.addEventListener("keydown", keys, true);
    window.addEventListener("keyup", keys, true);
    // The button released in another window (Alt+Tab during a drag) never arrives here:
    // the drag ends when the window loses the focus, or it would go on without a button.
    window.addEventListener("blur", onPointerUp);

    requestAnimationFrame(() => onfirstframe?.());

    return () => {
      ro.disconnect();
      offClosed();
      window.removeEventListener("keydown", keys, true);
      window.removeEventListener("keyup", keys, true);
      window.removeEventListener("blur", onPointerUp);
      for (const images of gpu.values()) for (const img of images.values()) img.dispose();
      for (const mask of masks.values()) mask.dispose();
      floatTex?.image.dispose();
      gpu.clear();
      masks.clear();
      floatTex = undefined;
    };
  });
</script>

<div class="area" class:rulers={guidePrefs.show} style:--ruler="{RULER}px">
  {#if guidePrefs.show}
    <div class="corner"></div>
    <div class="ruler-top">
      <Ruler horizontal canvas={() => canvasEl} onchange={requestDraw} />
    </div>
    <div class="ruler-left">
      <Ruler horizontal={false} canvas={() => canvasEl} onchange={requestDraw} />
    </div>
  {/if}
  <div
    class="viewport"
    class:drop-target={dragState.zone === "canvas"}
    data-drop-zone="canvas"
    data-drop-label={documents.active ? "Add as new layers" : "Open as new tabs"}
  >
    <canvas
      bind:this={canvasEl}
      class:picker={tools.active === "color-picker" ||
        SELECTION_TOOLS.includes(tools.active) ||
        PAINT_TOOLS.includes(tools.active)}
      class:brush={documents.active !== undefined && paintTools.showsOutline(tools.active)}
      class:loupe={documents.active !== undefined &&
        inside &&
        !guideHover &&
        (tools.active === "color-picker" || paintTools.picksColor(tools.active))}
      class:mover={tools.active === "move"}
      class:guide-row={guideHover === "row"}
      class:guide-col={guideHover === "col"}
      class:transform={TRANSFORM_TOOLS.includes(tools.active)}
      class:texting={tools.active === "text"}
      class:cropping={tools.active === CROP_TOOL}
      style:cursor={cropCursor && !guideHover ? cropCursor : undefined}
      onpointerdown={onPointerDown}
      onpointermove={onPointerMove}
      onpointerup={onPointerUp}
      onpointercancel={onPointerUp}
      onlostpointercapture={onPointerUp}
      onpointerleave={() => {
        pointer.x = pointer.y = undefined;
        hover = undefined;
        inside = false;
        paintTools.leave();
        requestDraw();
      }}
      onwheel={onWheel}
      ondblclick={() => {
        selectTools.dblclick();
        if (TRANSFORM_TOOLS.includes(tools.active)) transformTools.dblclick();
        if (tools.active === CROP_TOOL) cropTool.dblclick();
        requestDraw();
      }}
      oncontextmenu={(e) => e.preventDefault()}
    ></canvas>
    <canvas class="overlay" bind:this={overlayEl}></canvas>
    <!-- Keyboard input for the Text tool (IME and layouts work); kept at the caret. -->
    <textarea
      class="text-input"
      bind:this={textInput}
      style:left="{caretCss[0]}px"
      style:top="{caretCss[1]}px"
      tabindex="-1"
      aria-label="Text"
      autocomplete="off"
      spellcheck="false"
      onkeydown={(e) => {
        if (e.isComposing) return;
        if (textTool.key(e)) {
          e.preventDefault();
          e.stopPropagation();
          requestDraw();
        }
      }}
      oninput={(e) => {
        if ((e as unknown as InputEvent).isComposing) return;
        textTool.insert(textInput.value);
        textInput.value = "";
      }}
      oncompositionend={() => {
        textTool.insert(textInput.value);
        textInput.value = "";
      }}
      oncopy={(e) => {
        e.preventDefault();
        e.clipboardData?.setData("text/plain", textTool.selectedText());
      }}
      oncut={(e) => {
        e.preventDefault();
        e.clipboardData?.setData("text/plain", textTool.selectedText());
        textTool.deleteSelection();
      }}
      onpaste={(e) => {
        e.preventDefault();
        textTool.insert(e.clipboardData?.getData("text/plain") ?? "");
      }}></textarea>
    {#if textTool.edit && textTool.edit.doc === documents.active}
      <TextStyleEditor left={editorPos[0]!} top={editorPos[1]!} />
    {/if}
    {#if !documents.active}
      <div class="empty">
        <div>Open an image (Ctrl+O) or drop files here</div>
        {#if documents.busy}<div class="busy">{documents.busy}</div>{/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .area {
    flex: 1;
    display: grid;
    grid-template: "view" 1fr / 1fr;
    min-height: 0;
    min-width: 0;
  }
  .area.rulers {
    grid-template:
      "corner top" var(--ruler)
      "left view" 1fr / var(--ruler) 1fr;
  }
  .corner {
    grid-area: corner;
    background: var(--bg-header);
    border-right: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .ruler-top {
    grid-area: top;
    min-width: 0;
  }
  .ruler-left {
    grid-area: left;
    min-height: 0;
  }
  .viewport {
    grid-area: view;
    position: relative;
    flex: 1;
    min-height: 0;
    min-width: 0;
  }
  canvas.overlay {
    position: absolute;
    inset: 0;
    pointer-events: none;
  }
  .text-input {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    border: 0;
    opacity: 0;
    resize: none;
    pointer-events: none;
  }
  canvas.texting {
    cursor: text;
  }
  canvas.transform,
  canvas.cropping {
    cursor: crosshair;
  }
  canvas.mover {
    cursor: move;
  }
  canvas.picker {
    cursor: crosshair;
  }
  /* The brush outline is the pointer. */
  canvas.brush {
    cursor: none;
  }
  /* The loupe is the pointer (its middle pixel is the one picked). */
  canvas.loupe {
    cursor: none;
  }
  /* After the tool cursors: over a guide every tool can drag it. */
  canvas.guide-row {
    cursor: row-resize;
  }
  canvas.guide-col {
    cursor: col-resize;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    touch-action: none;
  }
  .empty {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: center;
    justify-content: center;
    color: var(--fg-faint);
    font-size: 14px;
    pointer-events: none;
  }
</style>
