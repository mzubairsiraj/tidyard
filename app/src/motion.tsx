// Round 4 polish: hand-rolled JS micro-interactions + scroll
// reveal. No animation dependency — IntersectionObserver + rAF,
// transform/opacity only, everything off under reduced motion.
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** Animate a number from its previous value to the next (ease-out
 *  cubic, rAF). First mount counts from 0; later changes glide
 *  from wherever the figure currently is. Reduced motion: snap. */
export function useAnimatedNumber(value: number, duration = 700): number {
  const [shown, setShown] = useState(0);
  const shownRef = useRef(0);
  useEffect(() => {
    if (prefersReducedMotion()) {
      shownRef.current = value;
      setShown(value);
      return;
    }
    const from = shownRef.current;
    if (from === value) return;
    let raf = 0;
    const start = performance.now();
    const tick = (t: number) => {
      const k = Math.min(1, (t - start) / duration);
      const next = from + (value - from) * (1 - Math.pow(1 - k, 3));
      shownRef.current = next;
      setShown(next);
      if (k < 1) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [value, duration]);
  return shown;
}

/** Scroll reveal: fade + rise 10px when entering the viewport,
 *  once. Once-only is deliberate — fading back out on the way up
 *  makes re-reading feel unstable, so elements stay settled.
 *  `delay` staggers siblings. Reduced motion / no IO: visible. */
export function Reveal({
  children,
  delay = 0,
  className,
  as: Tag = "div",
}: {
  children: ReactNode;
  delay?: number;
  className?: string;
  as?: "div" | "section";
}) {
  const ref = useRef<HTMLElement | null>(null);
  const [inView, setInView] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el || prefersReducedMotion() || typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (e.isIntersecting) {
            setInView(true);
            io.disconnect();
          }
        }
      },
      { threshold: 0.12, rootMargin: "0px 0px -6% 0px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, []);
  const style: CSSProperties = delay ? { transitionDelay: `${delay}ms` } : {};
  return (
    // @ts-expect-error dynamic tag with ref is fine at runtime
    <Tag ref={ref} className={`reveal${inView ? " in" : ""}${className ? ` ${className}` : ""}`} style={style}>
      {children}
    </Tag>
  );
}

/** True once the page is scrolled past `at` px (rAF-throttled).
 *  Also publishes --scroll-y (capped) for scroll-linked CSS. */
export function useScrolled(at = 8): boolean {
  const [scrolled, setScrolled] = useState(false);
  useEffect(() => {
    let raf = 0;
    const onScroll = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const y = window.scrollY;
        setScrolled(y > at);
        document.documentElement.style.setProperty("--scroll-y", String(Math.min(y, 320)));
      });
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("scroll", onScroll);
    };
  }, [at]);
  return scrolled;
}

/** Material-style ripple on press, delegated: any .btn/.chip/.tab
 *  gets a soft ink ripple from the press point. Transform/opacity
 *  only, node removed after. Skipped under reduced motion. */
export function useRipple() {
  useEffect(() => {
    if (prefersReducedMotion()) return;
    const onDown = (e: PointerEvent) => {
      const host = (e.target as HTMLElement).closest<HTMLElement>(
        ".btn, .chip, .tab",
      );
      if (!host || host.hasAttribute("disabled")) return;
      const rect = host.getBoundingClientRect();
      const size = Math.max(rect.width, rect.height) * 1.6;
      const span = document.createElement("span");
      span.className = "ripple";
      span.style.width = span.style.height = `${size}px`;
      span.style.left = `${e.clientX - rect.left - size / 2}px`;
      span.style.top = `${e.clientY - rect.top - size / 2}px`;
      host.appendChild(span);
      window.setTimeout(() => span.remove(), 550);
    };
    document.addEventListener("pointerdown", onDown);
    return () => document.removeEventListener("pointerdown", onDown);
  }, []);
}

/** Check mark that draws itself (stroke-dashoffset). */
export function DrawCheck({ size = 22 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true" className="draw-check">
      <path d="m4.5 12.5 5 5L19.5 7" stroke="currentColor" strokeWidth="2.4"
        strokeLinecap="round" strokeLinejoin="round" pathLength={100} />
    </svg>
  );
}

/** Rubber tab indicator — TRUE SPRING physics per edge.
 *  Each edge (left, right, top, height) is an independent damped
 *  spring: position + velocity + target, integrated with
 *  semi-implicit Euler in fixed substeps (<=1/240s) at rAF dt
 *  (dt clamped to 33ms so tab-switch pauses cannot explode it).
 *  No time-based easing anywhere.
 *
 *  Rubber behaviour comes from spring params + target sequencing:
 *  moving right, the RIGHT (leading) edge gets its target at once
 *  on a stiff, near-critical spring — it races to the target and
 *  lands with ~1px overshoot. The LEFT (trailing) edge is held
 *  anchored for SPRING_TRAIL_DELAY_MS (its spring target stays at
 *  the old tab, so that side visibly stays), then released onto
 *  a softer, underdamped spring: it springs in after the leading
 *  edge, overshoots ~7% of the travel (compressing the pill),
 *  oscillates once small, and settles. Moving left mirrors it.
 *  Top/height use a plain near-critical spring (wrapped rows).
 *
 *  Velocity continuity: spring state lives in a ref across
 *  retargets, so a rapid click mid-flight keeps each edge's
 *  current position AND velocity — only targets/params change,
 *  direction recomputed from the live centre. The pill stretches
 *  or reverses from its live shape with its live momentum, never
 *  jumps. Rest: every edge |x-target| < 0.1px and |v| < 1px/s
 *  (past any anchor delay) -> snap exact, stop rAF; 2s safeguard
 *  snap. Resize and first mount snap; reduced motion snaps.
 *  Driven by rAF writing transform/width directly to the mark
 *  node — no React re-render per frame. */
type SpringParams = { stiffness: number; damping: number; mass: number };
type Spring = {
  x: number;
  v: number;
  target: number;
  params: SpringParams;
  /** While now < holdUntil, spring pulls toward anchor instead
   *  of target (trailing edge stays on the old tab). */
  anchor: number;
  holdUntil: number;
};
type SpringRect = { left: Spring; right: Spring; top: Spring; height: Spring };
type RubberRect = { left: number; right: number; top: number; height: number };

/** Leading edge: stiff, near-critical (zeta ~0.87) — fast
 *  arrival, ~1px overshoot on a ~390px jump, settled ~450ms. */
export const SPRING_LEAD: SpringParams = { stiffness: 380, damping: 34, mass: 1 };
/** Trailing edge: softer, underdamped (zeta ~0.64) — springs in
 *  after the anchor delay, ~27px overshoot on a 379px jump
 *  (pill compresses), one small oscillation, settled ~700ms. */
export const SPRING_TRAIL: SpringParams = { stiffness: 300, damping: 22, mass: 1 };
/** Top/height: plain near-critical, no rubber. */
export const SPRING_SIDE: SpringParams = { stiffness: 320, damping: 32, mass: 1 };
/** How long the trailing edge stays anchored on the old tab
 *  while the leading edge stretches away. */
export const SPRING_TRAIL_DELAY_MS = 80;

const springAt = (x: number): Spring => ({
  x, v: 0, target: x, params: SPRING_SIDE, anchor: x, holdUntil: 0,
});

export function useRubberMark(
  containerRef: { current: HTMLElement | null },
  markRef: { current: HTMLElement | null },
  activeKey: string,
  activeSelector = ".active",
) {
  const springsRef = useRef<SpringRect | null>(null);
  const rafRef = useRef(0);
  const firstRef = useRef(true);

  useEffect(() => {
    const container = containerRef.current;
    const mark = markRef.current;
    if (!container || !mark) return;

    const apply = (r: RubberRect) => {
      mark.style.opacity = "1";
      mark.style.width = `${Math.max(0, r.right - r.left)}px`;
      mark.style.height = `${Math.max(0, r.height)}px`;
      mark.style.transform = `translate(${r.left}px, ${r.top}px)`;
    };
    const measure = (): RubberRect | null => {
      const active = container.querySelector<HTMLElement>(activeSelector);
      if (!active) return null;
      return {
        left: active.offsetLeft,
        right: active.offsetLeft + active.offsetWidth,
        top: active.offsetTop,
        height: active.offsetHeight,
      };
    };
    const snapTo = (t: RubberRect) => {
      cancelAnimationFrame(rafRef.current);
      springsRef.current = {
        left: springAt(t.left),
        right: springAt(t.right),
        top: springAt(t.top),
        height: springAt(t.height),
      };
      apply(t);
    };
    const snap = () => {
      const target = measure();
      if (target) snapTo(target);
    };

    const target = measure();
    if (!target) return;
    const springs = springsRef.current;
    if (firstRef.current || !springs || prefersReducedMotion()) {
      firstRef.current = false;
      snapTo(target);
    } else {
      // Retarget: keep every edge's position and velocity.
      const now = performance.now();
      const centre = (springs.left.x + springs.right.x) / 2;
      const movingRight = (target.left + target.right) / 2 >= centre;
      const lead = movingRight ? springs.right : springs.left;
      const trail = movingRight ? springs.left : springs.right;
      lead.target = movingRight ? target.right : target.left;
      lead.params = SPRING_LEAD;
      lead.holdUntil = 0;
      trail.target = movingRight ? target.left : target.right;
      trail.params = SPRING_TRAIL;
      trail.anchor = trail.x; // stays on the old tab, briefly
      trail.holdUntil = now + SPRING_TRAIL_DELAY_MS;
      springs.top.target = target.top;
      springs.top.params = SPRING_SIDE;
      springs.top.holdUntil = 0;
      springs.height.target = target.height;
      springs.height.params = SPRING_SIDE;
      springs.height.holdUntil = 0;

      cancelAnimationFrame(rafRef.current);
      const started = now;
      let last = now;
      const edges = [springs.left, springs.right, springs.top, springs.height];
      const step = (s: Spring, dt: number, tNow: number) => {
        const goal = tNow < s.holdUntil ? s.anchor : s.target;
        const { stiffness: k, damping: c, mass: m } = s.params;
        const accel = (-k * (s.x - goal) - c * s.v) / m;
        s.v += accel * dt; // semi-implicit Euler: v first...
        s.x += s.v * dt; //   ...then x from the new v (stable)
      };
      const tick = (tNow: number) => {
        const dt = Math.min((tNow - last) / 1000, 0.033); // clamp
        last = tNow;
        const sub = Math.max(1, Math.ceil(dt / (1 / 240)));
        const h = dt / sub;
        for (let i = 0; i < sub; i++) {
          for (const s of edges) step(s, h, tNow);
        }
        apply({
          left: springs.left.x,
          right: springs.right.x,
          top: springs.top.x,
          height: springs.height.x,
        });
        const atRest = edges.every(
          (s) =>
            tNow >= s.holdUntil &&
            Math.abs(s.x - s.target) < 0.1 &&
            Math.abs(s.v) < 1,
        );
        if (atRest || tNow - started > 2000) {
          snapTo(target); // exact landing, no sub-pixel drift
        } else {
          rafRef.current = requestAnimationFrame(tick);
        }
      };
      rafRef.current = requestAnimationFrame(tick);
    }

    window.addEventListener("resize", snap);
    return () => {
      window.removeEventListener("resize", snap);
      // Safe to cancel: springsRef keeps live position+velocity,
      // the next effect retargets from exactly there.
      cancelAnimationFrame(rafRef.current);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeKey]);
}
