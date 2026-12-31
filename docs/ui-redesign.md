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

## Round 2 (2026-12-31) — rejected round 1, full unslop process

Muhammad reviewed the round-1 video and rejected it: "still look
complete AI slop, no UI improvements, no UX improvement — use unslop
at full potential". He was right. Round 1 removed the slop signs but
landed on the template fallback unslop's signs.md warns about:
cleaned-up generic dashboard (sidebar, stat strip, category bars,
empty table), no moment, no world, zero UX change. Removing slop is
only half the job; round 1 stopped there.

Process this time: cloned heydamir/unslop and read SKILL.md plus
references/signs.md, tokens.md, visuals.md, refs.md, effects.md and
examples/ in full, then audit → direction → nine passes.

### Audit of round 1 (against signs.md "Template look")

- Swap the name and the screen fits any disk tool: sidebar + four
  figures + horizontal bars is the template, merely de-purpled.
- No bright element: colour was rationed so hard that nothing
  carried the screen; the chart was five grey bars.
- No UX improvement: same screens, same flows, same 5 demo items
  making every screen look empty; proof panel collapsed the path
  column to zero width; doctor results rendered below the fold.
- Copy said "Dashboard" — a word from every template, not from
  this product ("tidy your dev yard" was in the tagline and
  nowhere in the interface).

### Direction (five lines)

- **Product.** Read-only storage accounting for agentic coding that
  shows what is safe to reclaim and proves why.
- **Character.** Surveyed, stamped, unhurried.
- **World.** A surveyor's plot plan at night: districts, plots,
  boundary lines, mono measurements, a stamp on every verdict.
- **Moments.** (1) The yard map — the whole disk as proportional
  plots grouped into category districts, rose where reclaimable.
  (2) The proof drawer, where the verdict stamp lands rotated,
  like ink on a survey record.
- **Signature.** The verdict stamp (square tick + mono verdict),
  and plots that behave like land: hover reads the boundary,
  click opens the deed (proof).

### Passes / what changed

1. **Spacing** — top bar instead of sidebar (the map needs width);
   4px grid; district labels on the survey grid.
2. **Colour** — warm slate ramp (#121311 bg, paper-warm text
   #ece7dd), rose only on reclaimable plots/figures, amber only
   needs-decision, grey keep. No purple tint, no green, no
   gradients/glows (grid paper is hairline rules, not a wash).
3. **Icons** — brand mark is now the yard in miniature (plots, one
   rose); nav is text tabs; no emoji anywhere.
4. **Copy** — "Yard" not "Dashboard"; headline is a sentence with
   the two numbers that matter; plain labels throughout.
5. **Type** — serif (Georgia/system) for headline and figures,
   system sans for UI, mono for measurements/paths/stamps;
   tabular numbers; sentence case.
6. **Layout** — headline + figures, verdict strip (clickable
   filters with counts/bytes), yard map (2fr) beside a rail of
   top offenders / growing fastest / category ledger.
7. **Details** — squarified treemap districts with mono district
   labels and sizes; plot hover readout line; running-total track
   per plan group; nested radii; focus rings.
8. **Visuals** — the yard map is the visual, built from the
   product's own data; no generated imagery (app screen).
9. **Motion** — 140–240ms ease-out, drawer slide, scan sweep on
   the top bar; nothing loops except scan progress.

### UX changes (not just skin)

- Dashboard answers in five seconds: accounted, reclaimable, free,
  growth, top offenders, growing fastest — map is interactive
  (hover readout, click plot → proof, keyboard-focusable plots).
- Verdict chips with counts + bytes filter Items from both Yard
  and Items; filter carries across screens.
- Items: proof is an overlay drawer — path column can no longer
  collapse (round-1 bug fixed by construction); arrow-key
  navigation + Enter/Esc; selected vs focused rows read apart;
  sticky header; denser realistic rows.
- Plan: grouped by category with subtotals and a running-total
  track; safest-first order explained in four lines.
- Settings: two-column grouped sections; doctor results scroll
  into view when they land.
- Scan: stage checklist on first run, progress sweep + stage in
  the strip on rescan, cancel in the top bar; designed empty
  state (unsurveyed plot with corner marks + CTA).
- Demo data: 47 items modelled on a real agentic-coding machine
  (build-cache records, act image, pnpm store, worktree
  node_modules, .codex, trivy-cache volume); totals/plan computed
  from items so the demo cannot contradict itself. Demo strip
  stays small and muted.

Credit: method from unslop by Damir Sokolovsky
([@heydamir](https://x.com/heydamir)),
https://github.com/heydamir/unslop, CC BY 4.0.

## Round 3 (2026-12-31) — simplify for normal people

Muhammad rejected round 2: "complete mess, even more complicated".
His correction on audience: Tidyard's main target users are also
normal, non-technical people who use AI agents (Claude, Codex,
Cursor) and whose disk fills up — not only developers. They do not
know Docker build cache, allocated vs apparent, verdicts or
worktrees. Round 2 optimised for cleverness; round 3 optimises for
being understood in five seconds. Unslop quality bar kept (quiet
chrome, one accent with meaning, no gradients/glows/emoji icons,
4px spacing, sentence case); the surveyor/plot-map theme, serif
type and jargon-first labels are gone.

### Direction (five lines)

- **Product.** Shows a non-technical AI-agent user what is filling
  their disk, what is safe to clean, and why — in plain words.
- **Character.** Calm, friendly, trustworthy.
- **World.** A tidy home, not a survey office: warm off-white
  surfaces, one clear answer per screen, reassurance that nothing
  is deleted without approval.
- **Moments.** (1) The one big number: "15.5 GB can be safely
  cleaned" in rose. (2) The three plain groups — Safe to clean /
  Check first / In use — keep — as the whole mental model.
- **Signature.** Every technical thing gets a plain name plus a
  one-line explanation ("Old build leftovers — apps rebuild them");
  the technical name is small print behind a toggle.

### Plain-language mapping (examples, full table in app/src/plain.ts)

| Technical | Plain name | Plain explanation |
|---|---|---|
| Docker build cache | Old build leftovers | Leftover pieces from building apps. Safe to remove — apps rebuild them |
| Docker image | App copy | A downloaded copy of an app that runs in Docker |
| Docker volume | Saved app data | Data an app saved for later, like a database. Check before removing |
| pnpm store | Shared download store | One shared copy of downloaded code libraries all projects link to |
| ms-playwright | Test browser downloads | Browser copies for automated testing. They re-download when needed |
| node_modules | Project libraries | Downloaded libraries for one project copy |
| .codex / .claude | Codex / Claude history and settings | Your past AI sessions and settings — this is your history |
| Git worktree | Extra project copy | An extra copy of your project, often made by an AI agent |
| REMOVE | Safe to clean | Old leftovers; apps rebuild or re-download them |
| NEEDS-DECISION | Check first | Might matter to you; never touched without you deciding |
| KEEP-ACTIVE | In use — keep | An app is using these, or they hold unsaved work |
| Doctor | Health check | Quick read-only checks Tidyard can see what it needs |

Reasons and evidence are translated too: "ignored .env present"
becomes "Contains a settings or passwords file", "clean, merged,
pushed" becomes "Finished, and the work is saved online — nothing
would be lost", "referenced by container" becomes "An app is using
this right now". The exact technical wording stays in the
technical-details expander.

### Decisions

- **Units:** simple view uses decimal GB (like Explorer and disk
  packaging); technical mode shows exact GiB allocated/apparent.
- **Layout:** light warm surface, large type (16px base, 42px
  headline, 64px safe number), 44px+ targets, works at 1280×800
  and 1440×900 with no horizontal scroll (verified).
- **Flow:** Home ("Your disk is almost full" + big safe number +
  three groups + what's taking space + biggest things) → group or
  item → "Why is this safe?" plain checklist → Cleanup plan
  ("Here's what would be cleaned. Nothing is deleted yet.").
- **Progressive disclosure:** "Technical details" toggle in the
  top bar, default off; proof drawer and plan have their own
  expanders. Paths, verdict codes, evidence and would-run commands
  live there.
- **Safety reassurance is copy, everywhere:** footer, home card,
  plan subtitle and empty states all say Tidyard deletes nothing
  and approval comes first (true for v0.1).
- Removed: treemap/plot map, serif, surveyor copy, verdict stamps,
  allocated/apparent on the home screen, "Yard/Items/Reclaim plan"
  tab names (now Home / Everything found / Cleanup plan / Settings).
- Kept: scan + progress + cancel, search/filter/sort with plain
  labels, keyboard navigation, overlay proof drawer (no column
  collapse), grouped plan with total, grouped settings, health
  check scrolling into view, 47-item realistic demo data, demo
  strip small and muted.

Credit: method from unslop by Damir Sokolovsky
([@heydamir](https://x.com/heydamir)),
https://github.com/heydamir/unslop, CC BY 4.0.
