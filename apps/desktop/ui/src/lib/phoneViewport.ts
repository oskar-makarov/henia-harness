/** Where the phone app sits on the screen, from what the browser reports. */
export function phoneViewport(v: { height: number; offsetTop: number; innerHeight: number }) {
  // What covers the page from below: more than any browser bar, so it is the keyboard.
  const covered = Math.max(0, v.innerHeight - v.height - v.offsetTop);
  if (v.innerHeight - v.height > 150) return { height: v.height, top: v.offsetTop, keyboard: covered };
  // Never taller than the viewport reported: what reaches past it is cut off, not shown.
  return { height: v.height, top: v.offsetTop, keyboard: 0 };
}
