# Dashboard design

## Purpose

Answer "what is my GPU doing right now?" at a glance, and "what just happened?" over the
last 1, 5 or 15 minutes.

## Layout, top to bottom

1. **Header:** name with the pulse dot, then the one filter row (time window, GPU when there
   are several, theme). Filters sit above everything they scope.
2. **Status row:** state badge (icon and word, never colour alone), GPU name, driver,
   current PCIe link, sample number and how long the sample took.
3. **Figures:** one hero number (GPU load), then tiles (VRAM, temperature, power, fan,
   graphics clock, clock limits, video engines, PCIe traffic). Each tile is label, value
   and, where it helps, a meter and a line of context.
4. **Charts:** utilization (four series on one 0–100 % axis), VRAM, temperature with the
   slowdown line, power with the limit line, graphics clock with the max line, and PCIe
   traffic (in and out). Each has a table view.
5. **Apps using the GPU:** the top 12 by load, then by VRAM.

## Chart rules

From the dataviz method this project follows:

- One y-axis per chart, never two. Different units go in separate charts.
- 2 px lines; an end dot with a 2 px surface ring and the value at the line's end on
  single-series charts; a 10 % area wash on single-series charts only.
- Hairline solid grid. A dashed 1.5 px reference line in the secondary text colour that
  carries its name and number ("Limit 450 W").
- A legend for two or more series. No end labels where series converge (utilization):
  the legend and tooltip carry identity.
- Hover: a crosshair snaps to the nearest sample; the tooltip lists every series, values
  first. Keyboard: focus a chart, then Left/Right/Home/End. Tooltips never hold the only
  copy of a value: every chart has a table view.
- Gaps longer than three sampling intervals break the line instead of drawing across an
  outage.
- Text uses text colours, never series colours.

## Colour

The dataviz reference palette, used as validated (no custom hues). It is defined once in
`crates/gpu-mon-web/assets/app.css`.

| Role | Light | Dark |
|---|---|---|
| Series 1–4 (blue, orange, aqua, yellow) | `#257de0` `#f47230` `#00b894` `#f2a600` | `#338ced` `#e76624` `#00a888` `#d28e05` |
| Surface / page | `#ffffff` / `#f9f9f9` | `#191919` / `#0b0b0b` |
| Status good / warning / critical | `#0aac23` / `#fbb315` / `#dc3c3d` | same |

Slots 1–4 in this order pass the adjacent-pair colour-vision checks in both modes. Dark
mode uses separately chosen steps, not an inversion. Status colours always come with an icon
and a word. The theme follows the OS, and the header button can force light or dark (saved
in the browser).

## Tray icon

A rounded square holding a vertical bar that fills with GPU load: blue when live, amber
when degraded, red and full when down. The tooltip gives load, temperature, power and VRAM.
