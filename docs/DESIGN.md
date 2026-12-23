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
- Gaps longer than the stale limit (three sampling intervals, at least 3 s) break the line
  instead of drawing across an outage.
- At most 450 points per series (about one per pixel). Longer windows draw the peak of each
  group of samples, so short spikes still show, and the chart title says "peak per 2 s".
  The newest point is always the newest sample.
- Text uses text colours, never series colours.

## Accessibility

- Status changes (Live, Degraded, Disconnected, ...) are announced through one polite
  live region; keyboard steps through a chart are announced there too. The visual
  tooltip is hidden from screen readers so it does not repeat every second.
- Meters are decoration (`aria-hidden`); the number beside each is the value.
- Each chart's table toggle names its chart for screen readers.
- Frames pause while text in the page is selected, so names and PIDs can be copied.
- Windows high-contrast mode: lines take the system text colour and differ by dash
  pattern; legend keys follow.

## Colour

The dataviz reference palette, used as validated (no custom hues). It is defined once in
`crates/gpu-mon-web/assets/app.css`.

| Role | Light | Dark |
|---|---|---|
| Series 1–4 (blue, orange, aqua, yellow) | `#257de0` `#f47230` `#00b894` `#f2a600` | `#338ced` `#e76624` `#00a888` `#d28e05` |
| Surface / page | `#ffffff` / `#f9f9f9` | `#191919` / `#0b0b0b` |
| Status good / warning / critical | `#0aac23` / `#fbb315` / `#dc3c3d` | same |

Slots 1–4 in this order pass the adjacent-pair colour-vision checks in both modes.
**Known exception:** in light mode, series 2–4 have 2.9, 2.5 and 2.1 to 1 contrast against
white, under the 3 to 1 that WCAG 1.4.11 asks of graphics. Kept as the validated palette
because every value is also in the legend, the tooltip and the table view; revisit if a
darker light-mode step is added to the palette. Dark
mode uses separately chosen steps, not an inversion. Status colours always come with an icon
and a word. The theme follows the OS, and the header button can force light or dark (saved
in the browser).

## Tray icon

A rounded square holding a vertical bar that fills with GPU load: blue when live, amber
when degraded, red and full when down. The tooltip gives load, temperature, power and VRAM.
