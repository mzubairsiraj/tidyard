# UI redesign — Phase B (unslop pass)

Method: the unslop skill by Damir Sokolovsky
([@heydamir](https://x.com/heydamir)), https://github.com/heydamir/unslop,
licensed CC BY 4.0. Audit → direction → nine passes (spacing, colour,
icons, copy, type, layout, details, visuals, motion). Muhammad's
verdict on the previous UI (2026-12-29): "completely AI slop".

## Audit — slop signs found in the old UI

- 🌿 emoji leaf as the brand mark — green, in an app whose accent is
  rose and whose owner explicitly rejected green (`App.tsx` brand).
- Purple-tinted surfaces everywhere (`#0c0a0f` bg, `#16131c` panel,
  `#a79fc0` lavender muted text): the chrome itself was coloured, so
  nothing could stand out.
- Rose spread over decoration: gradient accent card, every category
  bar solid rose, solid rose pill badges, rose primary buttons, rose
  nav highlight, rose focus outlines. The one colour that means
  "reclaimable" meant everything.
- Four equal stat cards in a row, each label uppercase with wide
  tracking, values at weight 700 — the template dashboard.
- Pill badges (radius 999px) for verdicts and evidence status,
  uppercase 11px bold text inside.
- Checkbox soup in Settings: seven checkboxes in one wrapping row,
  no grouping, no explanation of what any of them does.
- Demo-data banner as the biggest element on first screen in a
  browser — the fake state was the product's first impression.
- Copy tells: "Scan now", "Inspect items →", "Scanning your dev
  yard…", "DRY RUN — nothing is deleted in v0.1" banner shouting in
  a rose box.
- Spacing off-grid (9px, 11px, 14px, 18px, 26px, 28px values mixed),
  sibling elements with different paddings.
- No icons at all in nav; the only icon was the emoji.
- Category bars: one series in full accent, no distinction between
  accounted bytes and the reclaimable part of them.

## Direction

- **Product.** Read-only storage accounting for agentic coding —
  Docker, local CI, worktrees, caches — that shows what is safe to
  reclaim and proves why, for developers whose disks fill up.
- **Character.** Exact, quiet, forensic.
- **World.** A surveyor's ledger: measured plots, stamped verdicts,
  evidence entered line by line. Graphite neutrals, mono figures.
- **Moments.** (1) The reclaimable figure and the rose segment inside
  each category bar — the only saturated colour on the dashboard.
  (2) The proof panel: an evidence ledger where every check is a
  line with a status, like entries in a survey record.
- **Signature.** The verdict stamp: a small square tick in the
  verdict colour plus the verdict word in mono, used identically in
  tables, plan and proof panel. Rose appears only where bytes are
  provably reclaimable.

## Passes applied

1. **Spacing** — everything on a 4px grid; nav rows 36px, table rows
   40px, cards 20px padding, page padding 32px, groups separated by
   hairlines and 24–32px, inside groups 8–12px.
2. **Colour** — one graphite ramp (sidebar `#0c0c0d`, page `#101012`,
   card `#17171a`, raised `#1f1f23`, hairlines at 8% white, three
   text roles). Rose `#F43F5E` reserved for REMOVE verdicts and
   reclaimable figures/segments. Amber only for NEEDS-DECISION.
   Primary buttons are off-white with dark text. No gradients, no
   glows, no green anywhere.
3. **Icons** — emoji removed; flat SVG yard-plot mark in one colour;
   16px line icons (stroke 1.5, muted) in nav, one column, fixed gap.
4. **Copy** — plain labels ("Scan", "Inspect items"), sentence case,
   no exclamation, dry-run stated once quietly, demo state demoted
   to a small muted strip.
5. **Type** — system sans (offline app, no webfont fetch), weights
   400/500 with 600 only for the wordmark; mono for paths, commands,
   verdict stamps and figures; tabular numbers throughout; no
   uppercase tracked labels.
6. **Layout** — sidebar 248px; dashboard leads with one large
   accounted figure and the reclaimable figure beside it, then the
   category ledger; settings grouped into Roots / Policy /
   Categories / Doctor sections instead of one form soup.
7. **Details** — radius by size (controls 8, cards 12, panel 0 —
   it is a docked ledger, not a floating card); verdict stamp
   signature; category bars neutral with a rose reclaimable segment;
   counts as quiet mono text; visible focus rings.
8. **Visuals** — none decorative. The chart is the category ledger
   itself; the proof panel is the visual moment.
9. **Motion** — 140ms colour/surface transitions, press scale 0.98,
   one short fade on screen change; nothing loops.

Function is unchanged: scan with progress/cancel, Docker toggle,
virtualized items with search/filter/sort, proof panel, dry-run
plan, settings save/load with validation, doctor. No safety logic
in the frontend; named Tauri commands only.
