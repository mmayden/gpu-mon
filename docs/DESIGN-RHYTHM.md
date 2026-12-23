# Design rhythm

A running log of what the owner's design words turned out to mean, and what landed. Add
an entry after each round of design feedback.

## 2026-12-22: first build

**Owner's words:** "monitors live usage of gpu with whatever info/data and metrics you
want"; "both" (a browser tab and a standalone window or tray app); history "for checking
to see in the moment what's going on"; "as much as you can in rust".

**Read as:**
- "Whatever metrics you want": breadth over depth. Every metric NVML gives for a GeForce
  card on Windows, plus per-app use, with the most-asked number (GPU load) as the hero.
- "In the moment": live first. The page updates every second, history is a short window
  (1, 5 or 15 minutes), and the tray icon itself is a live gauge.
- "Both": one dashboard served to the browser and shown in a native window, so the two
  never drift apart.

**Metaphor tried (open to change):** a heartbeat monitor. The pulse dot beats once per
sample and turns red when the line goes flat (disconnected). The tempo matches the
1-second sample rate, and the tone is calm instrument rather than gaming RGB. Not yet
confirmed by the owner.

**Landed:** not yet reviewed by the owner.

**Questions to ask at the first review:** Is the heartbeat tone right, or should it feel
more like a gaming overlay? Are the warning thresholds (hot, nearly full, at the power
limit) where the owner would want them?
