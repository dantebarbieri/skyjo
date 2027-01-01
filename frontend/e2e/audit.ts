/** One thing wrong with a page: what kind, and where. */
export interface Problem {
  kind: string;
  what: string;
}

/**
 * Measures the page as it stands. Runs inside the browser, so it uses nothing from outside itself.
 * The page scrolls while it works and is put back afterward. Contrast is left to axe.
 * With `header` false it says nothing about the header, which is the same on every page.
 */
export function audit(header: boolean): Problem[] {
  const found: Problem[] = [];
  const vw = document.documentElement.clientWidth;
  const vh = window.innerHeight;
  const touch = matchMedia('(any-pointer: coarse)').matches;
  // WCAG asks for 24 px, and a finger for 44.
  const smallest = touch ? 43.5 : 23.5;
  const nameOf = (el: Element) => (el.getAttribute('aria-label') ?? (el.textContent?.trim() || el.getAttribute('title')) ?? '').replace(/\s+/g, ' ');
  const add = (kind: string, el: Element) => {
    if (!header && up(el, (at) => at.tagName === 'HEADER')) return;
    const what = el.getAttribute('role') ?? (el.getAttribute('type') && el.tagName === 'INPUT' ? `${el.getAttribute('type')} input` : el.tagName.toLowerCase());
    found.push({ kind, what: `${what} "${nameOf(el)}"` });
  };
  const roots: (Document | ShadowRoot)[] = [document];
  for (const el of document.querySelectorAll('*')) if (el.shadowRoot) roots.push(el.shadowRoot);
  const all = (selector: string) => roots.flatMap((r) => [...r.querySelectorAll<HTMLElement>(selector)]);
  const parent = (el: Element): Element | null =>
    el.parentElement ?? ((el.getRootNode() as ShadowRoot).host as Element | undefined) ?? null;
  const up = (el: Element | null, test: (el: Element) => boolean): Element | null => {
    for (let at = el; at; at = parent(at)) if (test(at)) return at;
    return null;
  };
  const modal = document.querySelector('[role=dialog]') ?? all('dialog[open]')[0];
  const visible = (el: Element) => {
    const box = el.getBoundingClientRect();
    if (box.width < 2 || box.height < 2 || !el.checkVisibility()) return false;
    if (modal && !modal.contains(el)) return false;
    return !up(el, (at) => {
      const style = getComputedStyle(at);
      return style.visibility === 'hidden' || style.clipPath === 'inset(50%)';
    });
  };
  const scrolls = (el: Element, axis: 'X' | 'Y') =>
    !!up(el, (at) => at !== document.documentElement && /auto|scroll/.test(getComputedStyle(at)[`overflow${axis}`]));

  // Past the sides of the window. Only the outermost of what sticks out is named.
  const wide = all('body *').filter((el) => {
    if (el.closest('svg') || !visible(el) || scrolls(el, 'X')) return false;
    const box = el.getBoundingClientRect();
    return box.right > vw + 1 || box.left < -1;
  });
  if (document.documentElement.scrollWidth > vw) add('the page scrolls sideways', wide.find((el) => nameOf(el)) ?? document.body);
  else if (wide.length) add('past the edge of the window', wide.find((el) => nameOf(el)) ?? wide[0]);

  /** What is left of `rect` after everything around it that clips or scrolls. */
  const shown = (el: Element, rect: DOMRect) => {
    let { left, top, right, bottom } = rect;
    up(el, (at) => {
      if (at !== document.documentElement && at !== document.body && getComputedStyle(at).overflowX !== 'visible') {
        const box = at.getBoundingClientRect();
        left = Math.max(left, box.left);
        top = Math.max(top, box.top);
        right = Math.min(right, box.right);
        bottom = Math.min(bottom, box.bottom);
      }
      return false;
    });
    return right - left > 2 && bottom - top > 2 ? new DOMRect(left, top, right - left, bottom - top) : null;
  };
  const texts: { el: Element; box: DOMRect }[] = [];
  for (const root of roots) {
    const walker = document.createTreeWalker(root === document ? document.body : root, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const el = walker.currentNode.parentElement;
      if (!el || !walker.currentNode.textContent?.trim()) continue;
      if (el.closest('svg, script, style, noscript, select') || !visible(el)) continue;
      if (parseFloat(getComputedStyle(el).fontSize) < 12) add('text under 12 px', el);
      const range = document.createRange();
      range.selectNodeContents(walker.currentNode);
      for (const rect of range.getClientRects()) {
        const box = shown(el, rect);
        if (box) texts.push({ el, box });
      }
    }
  }
  for (const el of all('*')) {
    if (!visible(el) || el.closest('svg')) continue;
    if (!/hidden|clip/.test(getComputedStyle(el).overflowX) || el.scrollWidth <= el.clientWidth + 2 || el.clientWidth <= 1) continue;
    // Names may end in an ellipsis if the rest is a title.
    if (el.hasAttribute('title')) continue;
    let right = 0;
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      if (!visible(walker.currentNode.parentElement!)) continue;
      const range = document.createRange();
      range.selectNodeContents(walker.currentNode);
      right = Math.max(right, range.getBoundingClientRect().right);
    }
    if (right > el.getBoundingClientRect().right + 2) add('text is cut off', el);
  }
  const layer = (el: Element) => up(el, (at) => /fixed|sticky/.test(getComputedStyle(at).position));
  texts.forEach((a, i) => {
    for (const b of texts.slice(i + 1)) {
      if (a.el === b.el || a.el.contains(b.el) || b.el.contains(a.el)) continue;
      const x = Math.min(a.box.right, b.box.right) - Math.max(a.box.left, b.box.left);
      const y = Math.min(a.box.bottom, b.box.bottom) - Math.max(a.box.top, b.box.top);
      if (x < 3 || y < 5) continue;
      if (layer(a.el) !== layer(b.el) || scrolls(a.el, 'Y') !== scrolls(b.el, 'Y')) continue;
      add('text on other text', a.el);
    }
  });

  // Controls: size, fields that make an iPhone zoom, and whether a finger reaches them.
  const start = window.scrollY;
  const hit = (el: Element, x: number, y: number) => {
    let top = document.elementFromPoint(x, y);
    while (top?.shadowRoot) {
      const inner = top.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === top) break;
      top = inner;
    }
    return !!top && (el.contains(top) || !!up(top, (at) => at === el));
  };
  const seen = new Set<Element>();
  for (const control of all('a[href], button, input, select, textarea, summary, [role=button]')) {
    if ((control as HTMLInputElement).type === 'file') continue;
    const typed = control.matches('input:not([type=radio], [type=checkbox], [type=range]), select, textarea');
    if (touch && typed && visible(control) && parseFloat(getComputedStyle(control).fontSize) < 16) add('zooms on focus', control);
    // A label is part of the target of the box or choice inside it.
    const el = control.matches('[type=radio], [type=checkbox]') ? (control.closest('label') ?? control) : control;
    if (seen.has(el) || !visible(el)) continue;
    seen.add(el);
    el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    const box = el.getBoundingClientRect();
    const inText =
      el.tagName === 'A' &&
      getComputedStyle(el).display === 'inline' &&
      (parent(el)?.textContent?.trim().length ?? 0) > (el.textContent?.trim().length ?? 0) + 5;
    const line = [...el.getClientRects()][0] ?? box;
    const cx = inText ? line.left + line.width / 2 : box.left + box.width / 2;
    const cy = inText ? line.top + line.height / 2 : box.top + box.height / 2;
    const half = smallest / 2 - 1;
    // An invisible border around a small thing counts, as it does for a finger.
    if (
      !inText &&
      ((box.width < smallest && !(hit(el, cx - half, cy) && hit(el, cx + half, cy))) ||
        (box.height < smallest && !(hit(el, cx, cy - half) && hit(el, cx, cy + half))))
    ) {
      add('small target', el);
    }
    if ((el as HTMLButtonElement).disabled) continue;
    if (cx < 0 || cx > vw || cy < 0 || cy > vh) add('off screen', el);
    else if (!hit(el, cx, cy)) add('covered', el);
  }

  // At the end of the page nothing more can be scrolled out from under a bar.
  window.scrollTo(0, document.documentElement.scrollHeight);
  for (const bar of all('*').filter((el) => getComputedStyle(el).position === 'fixed')) {
    if (modal || !visible(bar)) continue;
    const a = bar.getBoundingClientRect();
    if (a.height > vh * 0.8) continue;
    for (const el of all('a[href], button, input, select, p')) {
      if (bar.contains(el) || !visible(el)) continue;
      const b = el.getBoundingClientRect();
      if (b.top < a.bottom - 4 && b.bottom > a.top + 4 && b.left < a.right && b.right > a.left) add('under a bar', el);
    }
  }
  window.scrollTo(0, start);

  if (modal) {
    const box = modal.getBoundingClientRect();
    const fills = box.width >= vw && box.height >= vh;
    if (!fills && (box.top < -1 || box.bottom > vh + 1 || box.left < 0 || box.right > vw + 1)) add('the dialog does not fit', modal);
  }
  return found;
}
