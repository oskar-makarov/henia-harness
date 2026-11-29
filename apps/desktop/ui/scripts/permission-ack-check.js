async (page) => {
  const origin = new URL(page.url()).origin;
  const assert = (value, message) => { if (!value) throw Error(message); };
  const results = [];
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto(origin + '/src/e2e/availability.html?mock=&shot=&showcase=&session=demo-7&locale=en');
    await page.locator('.comp textarea').waitFor();
    const setup = async (kind, owner) => page.evaluate(({ kind, owner }) => {
      const store = window.auditStore, s = store.getState(), id = s.activeId;
      const request = { request_id: 'audit-ack-' + kind, call_id: 'own-file-call', kind, tool: kind === 'command' ? 'shell' : 'Editing files',
        command: kind === 'command' ? 'echo own-fixture' : null, path: 'own/notes.txt', title: null,
        can_always: true, paths: kind === 'edit' ? ['own/notes.txt', 'outside/other.txt'] : [], paths_incomplete: kind === 'edit' };
      window.availabilityFixture.reset();
      window.availabilityFixture.holdPermission(owner || id, request.request_id);
      store.setState({ sessions: { ...s.sessions, [id]: { ...s.sessions[id], items: [{ type: 'permission', id: request.request_id, request, owner, decision: null }] } } });
      return { id, request: request.request_id };
    }, { kind, owner });
    const first = await setup('edit');
    await page.locator('.perm').waitFor();
    assert(await page.locator('.perm-paths li').count() === 2, 'All file paths must be displayed');
    assert(await page.locator('.perm').textContent().then((s) => s.includes('The agent did not provide all file paths.')), 'Incomplete paths warning is missing');
    await page.evaluate(() => {
      const button = document.querySelector('.perm .btn-primary');
      button.click(); button.click();
      document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    await page.waitForFunction(() => document.querySelector('.perm')?.getAttribute('aria-busy') === 'true');
    assert(await page.locator('.perm button:enabled').count() === 0, 'Every answer button must wait for ACK');
    assert(await page.evaluate(() => window.availabilityFixture.calls.filter((c) => c.command.type === 'ResolvePermission').length) === 1, 'Duplicate click/Enter sent more than one RPC');
    await page.evaluate(() => window.availabilityFixture.finishPermission(true));
    await page.waitForFunction(() => document.querySelector('.perm')?.getAttribute('aria-busy') === 'false');
    assert(await page.locator('.perm .btn-primary').isEnabled(), 'Rejected ACK must permit retry');
    assert(await page.evaluate(() => window.availabilityFixture.state().toast) === 'Fixture permission ACK failed', 'Existing error toast is missing');
    await page.evaluate(({ id, request }) => window.availabilityFixture.holdPermission(id, request), first);
    await page.locator('.perm').getByRole('button', { name: 'Deny' }).click();
    await page.waitForFunction(() => document.querySelector('.perm')?.getAttribute('aria-busy') === 'true');
    await page.evaluate(() => window.availabilityFixture.finishPermission(false));
    await page.locator('.perm').waitFor({ state: 'detached' });
    const decisions = await page.evaluate(() => window.availabilityFixture.calls.filter((c) => c.command.type === 'ResolvePermission').map((c) => c.command));
    assert(decisions.length === 2 && decisions.every((c) => c.session_id === first.id && c.request_id === first.request), 'ACK targeted another request');
    assert(decisions[1].decision.type === 'Deny', 'Retry decision is wrong');

    await setup('command');
    await page.locator('.perm').getByRole('button', { name: 'Edit command' }).click();
    const input = page.locator('.perm input');
    await input.fill('echo own-modified-fixture');
    await input.press('Enter');
    await page.waitForFunction(() => document.querySelector('.perm')?.getAttribute('aria-busy') === 'true');
    assert(await input.isDisabled(), 'Edited input must wait for ACK');
    await page.evaluate(() => document.querySelector('.perm input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    const commands = await page.evaluate(() => window.availabilityFixture.calls.filter((c) => c.command.type === 'ResolvePermission').map((c) => c.command));
    assert(commands.length === 1 && commands[0].decision.type === 'Modify' && commands[0].decision.command === 'echo own-modified-fixture', 'Modified command or duplicate guard is wrong');
    await page.evaluate(() => window.availabilityFixture.finishPermission(false));
    await page.locator('.perm').waitFor({ state: 'detached' });

    const child = await setup('edit', 'own-child-session');
    await page.locator('.perm').getByRole('button', { name: 'Deny' }).click();
    await page.waitForFunction(() => document.querySelector('.perm')?.getAttribute('aria-busy') === 'true');
    await page.evaluate(async () => {
      const store = window.auditStore, s = store.getState(), id = s.activeId;
      store.setState({ sessions: { ...s.sessions, [id]: { ...s.sessions[id], items: s.sessions[id].items.map((item) => item.type === 'permission' ? { ...item, decision: 'stopped' } : item) } } });
      await store.getState().open('demo-8');
      window.availabilityFixture.finishPermission(false);
    });
    await page.waitForFunction(() => window.availabilityFixture.state().id === 'demo-8');
    const late = await page.evaluate(({ id, request }) => {
      const s = window.auditStore.getState();
      return { decision: s.sessions[id].items.find((item) => item.id === request)?.decision,
        child: window.availabilityFixture.calls.filter((c) => c.command.type === 'ResolvePermission').map((c) => c.command.session_id),
        newPermissions: s.sessions[s.activeId].items.filter((item) => item.type === 'permission').length };
    }, child);
    assert(late.decision === 'stopped' && late.child.join() === 'own-child-session' && late.newPermissions === 0, 'Late ACK corrupted authoritative state or another session');
    results.push({ width, deferred: true, rejectionRetry: true, synchronousDuplicates: true, modifiedInput: true, childRoutingAndLateAck: true });
  }
  return results;
}
