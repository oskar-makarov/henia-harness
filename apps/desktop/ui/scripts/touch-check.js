async (page) => {
  const origin = new URL(page.url()).origin;
  const path = new URL(page.url()).pathname;
  const browser = page.context().browser();
  const results = [];
  const assert = (ok, reason) => { if (!ok) throw Error(reason); };
  for (const width of [390, 820, 1280]) {
    const touch = width !== 1280;
    const context = await browser.newContext({ viewport: { width, height: 900 }, hasTouch: touch, isMobile: touch });
    try {
      const p = await context.newPage();
      const browserErrors = [];
      p.on('pageerror', (error) => { if (browserErrors.length < 20) browserErrors.push(error.message); });
      await p.goto(origin + path + '?mock=&shot=&showcase=&session=demo-7&locale=en');
      await p.locator('.comp textarea').waitFor();
      await p.evaluate(async () => {
        const useApp = window.auditStore ?? (await import(performance.getEntriesByType('resource').map((e) => e.name).find((n) => n.includes('/src/state/store.ts')))).useApp;
        window.auditStore = useApp;
        const s = useApp.getState(), id = s.activeId, old = s.sessions[id];
        window.auditSummaries = s.summaries;
        useApp.setState({ sessions: { ...s.sessions, [id]: { ...old, items: Array.from({ length: 80 }, (_, i) => ({ type: 'user', id: 'audit-touch-' + i, at: Date.now() + i, text: 'Message ' + i + ' ' + 'details '.repeat(40) })) } } });
      });
      const nav = p.locator('.message-nav button');
      await nav.last().waitFor();
      assert(await nav.count() === 80, 'Message index must include every message');
      for (const offline of [true, false, true]) {
        await p.evaluate((enabled) => window.auditStore.setState({ summaries: enabled ? window.auditSummaries : window.auditSummaries.map((s) => ({ ...s, limit_wait: null })) }), offline);
        if (offline) await p.locator('.offline-bar').waitFor();
        else await p.locator('.offline-bar').waitFor({ state: 'detached' });
        await p.waitForFunction(() => {
          const main = document.querySelector('.main'), bar = main.querySelector('.offline-bar');
          return Number.parseFloat(main.style.getPropertyValue('--offline-h')) === (bar?.offsetHeight ?? 0);
        });
        for (const which of ['last', 'first']) {
          const button = which === 'last' ? nav.last() : nav.first();
          await button.scrollIntoViewIfNeeded();
          assert(await button.evaluate((e) => { const r = e.getBoundingClientRect(); return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === e; }), 'Message index is covered');
          if (touch) await button.tap(); else await button.click();
          await p.waitForFunction((index) => document.querySelectorAll('.message-nav button')[index]?.getAttribute('aria-current') === 'location', which === 'last' ? 79 : 0);
        }
      }
      if (touch) {
        for (const resizedWidth of [width === 390 ? 820 : 390, width]) {
          await p.setViewportSize({ width: resizedWidth, height: 900 });
          await p.waitForFunction(() => {
            const bar = document.querySelector('.offline-bar'), nav = document.querySelector('.message-nav');
            return nav.getBoundingClientRect().top >= bar.getBoundingClientRect().bottom;
          });
          await nav.first().scrollIntoViewIfNeeded();
          assert(await nav.first().evaluate((e) => { const r = e.getBoundingClientRect(); return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === e; }), 'Resized offline banner covers message index');
        }
      }
      await nav.last().focus();
      await p.keyboard.press('Enter');
      const navState = await nav.last().evaluate((e) => {
        const r = e.getBoundingClientRect(), box = e.parentElement.getBoundingClientRect();
        return { width: r.width, height: r.height, visible: r.top >= box.top && r.bottom <= box.bottom, scroll: document.querySelector('.feed').scrollTop };
      });
      assert(navState.visible && navState.scroll > 0, 'Last message must remain reachable by keyboard');
      await p.evaluate(() => window.auditStore.getState().showList());
      const fold = p.locator('.ses-fold').first();
      await fold.scrollIntoViewIfNeeded();
      const before = await fold.getAttribute('aria-expanded');
      const active = await p.evaluate(() => window.auditStore.getState().activeId);
      const foldBox = await fold.boundingBox();
      if (touch) await fold.tap(); else await fold.click();
      assert(await fold.getAttribute('aria-expanded') !== before, 'Fold must toggle');
      assert(await p.evaluate(() => window.auditStore.getState().activeId) === active, 'Fold must not select the row');
      await p.locator('.ses[data-sid="demo-7"]').click();
      await p.locator('.comp textarea').waitFor();
      await p.locator('.comp textarea').evaluate(async (ta) => {
        const canvas = document.createElement('canvas'); canvas.width = 32; canvas.height = 32;
        canvas.getContext('2d').fillRect(0, 0, 32, 32);
        const blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
        const data = new DataTransfer();
        data.items.add(new File([blob], 'audit-touch.png', { type: 'image/png' }));
        ta.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true }));
      });
      await p.locator('.attachment-card:not(.busy)').waitFor();
      const remove = p.locator('.attachment-remove').last();
      const removeBox = await remove.boundingBox();
      if (touch) await remove.tap(); else await remove.click();
      assert(await p.locator('.attachment-card').count() === 0 && await p.locator('.viewer').count() === 0, 'Remove must not open the viewer');
      assert(await p.locator('.comp textarea').inputValue() === '', 'Remove must not submit text');
      if (touch) assert(navState.height >= 24 && foldBox.width >= 24 && foldBox.height >= 24 && removeBox.width >= 24 && removeBox.height >= 24, 'Touch targets must be at least 24px');
      else assert(navState.height === 10 && foldBox.width === 16 && removeBox.width === 16, 'Fine pointer density must stay unchanged');
      results.push({ width, touch, nav: navState, fold: foldBox, remove: removeBox, offlineTransitions: 3, browserErrors });
    } finally { await context.close(); }
  }
  return results;
}
