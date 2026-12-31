// The focus a page is given back as VS Code gives the webview the focus
// (#2295, #2678), shared by the map page and render panels, the file page
// and the BUFR page.
//
// VS Code keeps the element last focused in a page (its webview host's
// lastFocusedElements), but it can drop the page's focus to the body as it
// gives the webview the focus: Ctrl+1 (View: Focus First Editor Group), a
// click on the page's tab, the reveal a command makes. So when the page gets
// the focus with nothing in it focused, the focus goes back to the element
// that had it. A press in the page ends that, as the press puts the focus
// where it lands; so does the element going from the page or from the
// screen.
//
// The focus goes back with its ring (`focusVisible`). The page was given the
// focus from outside it, most often by a key, but a script's focus shows a
// ring only when the page's own last input was a key: after a click in the
// list, Ctrl+1 put the focus back on the row drawn with no ring (#2678). A
// browser that does not read the option leaves the ring to its own rule.

/** What a page keeps of its focus. */
export interface FocusReturn {
  /** Put the focus on `el` as a command does, with its ring, and keep it
   *  there. */
  focusForCommand(el: HTMLElement): void;
  /** Forget the element last focused once it is gone from the page or from
   *  the screen (a drawer put away, a control hidden), so it is not given
   *  the focus when it comes back. */
  forgetIfGone(): void;
}

/** Give the page's focus back to the element that had it whenever the page
 *  gets the focus with nothing focused. Call once per page. */
export function keepFocusAcrossVisits(): FocusReturn {
  const doc = document;
  let last: HTMLElement | null = null;
  const forgetIfGone = () => {
    if (last && (!last.isConnected || last.getClientRects().length === 0)) last = null;
  };
  window.addEventListener('focus', () => {
    forgetIfGone();
    const now = doc.activeElement;
    if (last && (!now || now === doc.body)) last.focus({ preventScroll: true, focusVisible: true });
  });
  doc.addEventListener('focusin', (e) => {
    if (e.target instanceof HTMLElement && e.target !== doc.body) last = e.target;
  });
  doc.addEventListener('mousedown', () => {
    last = null;
  }, true);
  return {
    focusForCommand(el) {
      last = el;
      // A command comes from the keyboard or the palette, so its focus
      // shows its ring even after a click in the page.
      el.focus({ focusVisible: true });
    },
    forgetIfGone,
  };
}
