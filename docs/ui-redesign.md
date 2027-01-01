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

## Round 4 (2027-01-01) — icons, minimal, visual, animated

Muhammad's feedback on round 3 + v0.2: too text-heavy, "I do not
see a single icon"; best UX does not over-explain. Direction:
ClickUp-like calm dashboard — icon + short label + number beats
sentences; visual elements and micro-interactions guide instead
of paragraphs. Audience and plain words unchanged, just concise.

### Direction (five lines)

- **Product.** Shows a non-technical AI-agent user what fills
  their disk and what is safe to clean, at a glance.
- **Character.** Calm, visual, reassuring.
- **World.** A tidy control panel: warm white cards, soft
  borders, status colour only where it means something.
- **Moments.** (1) Disk donut + count-up safe GB in rose.
  (2) Animated share/category bars with category icon chips.
- **Signature.** Status is always icon + colour + short label
  (shield-check Safe, eye Check, lock Keep), everywhere.

### What changed

- **Icon system** (`app/src/icons.tsx`, no new dependency):
  38 inline line icons, 24 grid, 1.5px stroke, round caps —
  nav, verdicts, categories (container, database, bot,
  git-branch, package, globe, hammer, zap…), actions (radar
  scan, sparkles clean, undo, trash, heart-pulse, code).
  No emoji icons. Icon colour = text role or verdict, never
  decoration.
- **Text cut hard.** Home: stat chips, donut, split chips
  ("4.9 GB put-back · 14 days"), group cards = pill + GB +
  icon + count. Explanations moved behind (i) info popovers
  (hover/click, aria-labelled). Page subtitles one short line
  or gone; item rows = icon chip + name + age + GB + pill;
  review rows = reason + age; group blurbs behind (i).
  Safety-critical lines stay visible and short: "nothing
  cleaned yet", no-undo chips, separate irreversible confirms
  (full wording kept), settings safety hints kept.
- **Visuals.** Disk donut (used/free, safe arc rose), animated
  share + category bars, category icon chips, status pills
  with icons, success check disc after cleaning.
- **Motion** (150–300ms, one easing, `prefers-reduced-motion`
  respected): screen fade-rise, card hover lift + chevron
  nudge, count-up GB, bars grow, drawer slide, tick scale,
  scan radar spin + skeleton shimmer, cleaning pulse,
  success pop. No looping decoration, no bounce.
- Kept: all v0.2 flows (scan/cancel, filter/search/sort/
  keyboard, why drawer, approval + separate confirms,
  cleaned restore, history, settings, health check, technical
  toggle, demo strip). No safety logic in frontend.
  1280×800 verified no horizontal scroll.

Credit: method from unslop by Damir Sokolovsky
([@heydamir](https://x.com/heydamir)),
https://github.com/heydamir/unslop, CC BY 4.0.

## Round 4 polish — scroll + JS micro-interactions (2027-01-01)

Muhammad: round 4 "now feels real and readable" but needs subtle
scroll animation (fade in/out) and JS micro-interactions. Added
hand-rolled (no animation dependency; `app/src/motion.tsx`):
IntersectionObserver scroll reveal (fade + 12px rise, 420ms,
staggered siblings; **once-only** — fading back out on scroll-up
hurts re-reading, so elements settle), sliding nav indicator
(measured + transform glide), press ripple (delegated, buttons/
chips/tabs), animated numbers gliding from previous value (hero,
group cards, confirm total), JS-interpolated donut arcs, bars
transition on data change, drawer backdrop fade + slide-out exit,
why-rows / category rows / biggest rows / outcome rows stagger,
Items rows fade-stagger on filter/search/sort change (virtualizer
untouched), tick check draw-in (stroke-dashoffset, native checkbox
kept focusable underneath), success check draw, error shake,
scan stage check-in + skeleton stagger, sticky top bar shadow on
scroll, headline scroll-linked fade/rise, back-to-top button,
subtle cursor-tracked glow on the hero card. No tilt (slop risk).
Transform/opacity only; observers/listeners cleaned up;
`prefers-reduced-motion` disables all of it (verified: reveal
opacity 1, numbers snap, checks pre-drawn). Evidence: build
strict clean, plain-language tests 13/13, cargo 376 passed,
1280x800 scrollWidth = 1280. Video:
`your_files/tidyard-ui-review/tidyard-ui-review-v4b.mp4`
(demo data, browser preview; native window still unverified).

## Round 4 rubber tab indicator (2027-01-01)

Muhammad asked for a rubber tab-jump: moving Home -> History,
the indicator stretches from one side to History while the other
side stays on Home; once the leading edge arrives, the trailing
side jumps in after it. Implemented as `useRubberMark` in
`app/src/motion.tsx`: the pill's left and right edges animate
independently via rAF writing transform/width directly (no React
re-render per frame, no CSS transition). Moving right, the right
edge races to the target in 300ms easeOutQuint while the left
edge stays; the left edge then springs in after a 150ms delay,
370ms easeOutBack (overshoot ~1.35, a few px snap), settling at
~520ms total. Moving left mirrors it. Verified by sampling the
mark during Home -> History: left pinned at 0 while width
stretched 97px -> 468px, then left sprang to 403px (24px
overshoot past the 379px target, width compressing to 81px)
before settling exactly on History (379px / 106px). Rapid
clicks retarget from the current interpolated rect (direction
recomputed from its live centre), so mid-stretch clicks stretch
from the live shape, never jump. Resize and first mount snap;
`prefers-reduced-motion` snaps instantly. Same rubber mark on
the verdict filter chips in Everything (dark pill; pill-pop
removed there so it does not fight the stretch). Screen
fade-rise retimed to 420ms starting with the stretch so content
and indicator feel connected. Evidence: build strict clean,
plain-language tests 13/13, cargo 376 passed. Video:
`your_files/tidyard-ui-review/tidyard-ui-review-v4c.mp4`
(30.8s, demo data; Home<->History, Home->Settings, chips, rapid
tab clicks at normal speed — the 520ms stretch spans ~16 frames
at 30fps), mid-stretch frames `v4c-01..03-*.png` extracted
from the screencast.

## Round 4 spring tab indicator (2027-01-01)

Muhammad: rubber is good "but it should be spring animation".
Replaced the time-based easing (easeOutQuint/easeOutBack
keyframes) in `useRubberMark` with a true damped-spring
integrator per edge. Each edge (left, right, top, height) is an
independent spring — position, velocity, target — integrated
with semi-implicit Euler in substeps of at most 1/240s at rAF
dt (dt clamped to 33ms for tab-switch safety). Named constants
in `app/src/motion.tsx`: `SPRING_LEAD` k=380 c=34 m=1
(zeta ~0.87, near-critical: leading edge races to target,
~1px overshoot), `SPRING_TRAIL` k=300 c=22 m=1 (zeta ~0.64,
underdamped: trailing edge springs in with natural overshoot
and one small oscillation), `SPRING_SIDE` k=320 c=32 (top/
height), `SPRING_TRAIL_DELAY_MS` = 80 (trailing edge anchored
on the old tab while the leading edge stretches away, then
released). Spring state lives in a ref across retargets, so
rapid clicks keep position AND velocity — only targets and
params change; the pill reverses with its live momentum.
Rest detection: every edge |x-target| < 0.1px and |v| < 1px/s
past any anchor delay -> snap exact and stop rAF (2s safeguard
snap). Resize/first mount/reduced-motion snap. Same hook on
nav pill and verdict chips.

Sampled live Home -> History (target left 379px, width 106px):
left edge pinned at 0 through ~92ms while width stretched
97px -> 313px max; trailing edge then sprang in, overshooting
to left 405px (+26px, width compressed to 81px), oscillated
once small (dip to 377px), visually settled ~540ms, exact
rest snap by ~890ms. Rapid reversal (Home, then Settings at
180ms, then Home at 360ms) stayed continuous — no position
jumps, momentum carried through each retarget, settled exactly
on Home. Evidence: build strict clean, plain-language tests
13/13, cargo 376 passed. Video:
`your_files/tidyard-ui-review/tidyard-ui-review-v4d.mp4`
(30.5s, demo data; tab jumps + chips + rapid clicks),
mid-stretch frames `v4d-01..03-*.png`.
