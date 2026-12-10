/** Where the phone app sits on the screen, from what the browser reports. */
export function phoneViewport(v: { height: number; offsetTop: number; innerHeight: number; screenHeight: number; safeTop: number; installedIos: boolean }) {
  // What covers the page from below: more than any browser bar, so it is the keyboard.
  const covered = Math.max(0, v.innerHeight - v.height - v.offsetTop);
  if (v.innerHeight - v.height > 150) return { height: v.height, top: v.offsetTop, keyboard: covered };
  // The app on an iPhone's Home Screen draws under the status bar, yet WebKit reports a viewport
  // shorter than the screen by that bar: sized by it, the app leaves an empty band at the bottom.
  const short = v.screenHeight - v.height;
  if (v.installedIos && short > 0 && short <= v.safeTop + 1) return { height: v.screenHeight, top: 0, keyboard: 0 };
  return { height: v.height, top: v.offsetTop, keyboard: 0 };
}
